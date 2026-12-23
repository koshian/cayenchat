// SPDX-License-Identifier: MPL-2.0
//! The session and application state updates of starting a connection, the
//! same for every host (D137).
//!
//! A host calls [`begin`] with the complete configuration, then
//! [`crate::connection::connect`] with it. On success it schedules the
//! returned receiver and watchdog ([`lifecycle`](cayenchat_app::lifecycle));
//! on failure it calls [`failed`]. A reconnect first adds what to recover with
//! [`crate::host::resume_history`]. Wording, dialogs, focus and timers are the
//! host's.

use std::time::Instant;

use cayenchat_app::{AppState, events as app, lifecycle};
use cayenchat_irc_core::ConnectionConfig;
use cayenchat_model::{ConversationId, NetworkId};

use crate::{
    ConversationIds, Session,
    connection::{same_server, sent_passwords},
    events::{DisconnectWording, apply_event, disconnected},
};

/// Which connection is starting.
pub enum Start<'a> {
    /// One the user or startup asks for with a newly prepared configuration,
    /// replacing what the session had. The network's logs start again.
    Fresh {
        ids: &'a mut ConversationIds,
        /// Whether the configuration reconnects start from keeps the channel
        /// keys. A host that reconnects from it, or looks in it for which
        /// JOINs sent a key, needs them; one holding its own configuration
        /// does not keep a second copy.
        keep_channel_keys: bool,
    },
    /// The last configuration again. The logs and the kept configuration stay,
    /// except that its channel keys become those of this connection.
    Reconnect { keep_channel_keys: bool },
}

/// The conversations a fresh start changed, for the host's views of them.
/// Empty for a reconnect.
#[derive(Debug, Default)]
pub struct Reset {
    /// Conversations that are gone.
    pub removed: Vec<ConversationId>,
    /// Conversations that stay, with their logs emptied.
    pub kept: Vec<ConversationId>,
    /// Configured names that stand for more than one conversation and were
    /// therefore given none.
    pub ambiguous: Vec<(NetworkId, String)>,
}

/// Records that `session` is starting a connection with `config`. A fresh
/// start also carries into `config` what the last connection learned that
/// still holds.
pub fn begin(
    session: &mut Session,
    state: &mut AppState,
    network: NetworkId,
    config: &mut ConnectionConfig,
    start: Start<'_>,
) -> Reset {
    let fresh = match start {
        Start::Fresh {
            ids,
            keep_channel_keys,
        } => {
            session.close();
            session.lifecycle.connect_anew();
            if let Some(previous) = &session.active_config {
                // CTCP AVATAR pictures remembered by mask outlive
                // connections of the same network (D058).
                config.peer_avatar_cache = previous.peer_avatar_cache.clone();
                // Only a server that announced it: another one starts unknown.
                if same_server(previous, config) {
                    config.nicklen = previous.nicklen.clone();
                }
            }
            // The copy reconnects start from never holds a password: the
            // saved ones are read from the store again, and an unsaved one is
            // asked for again (#635). `sent_secrets` covers refusals only.
            let mut kept = config.clone();
            kept.forget_secrets();
            if !keep_channel_keys {
                kept.channel_keys.clear();
            }
            session.active_config = Some(kept);
            session.pending_whois.clear();
            session.pending_parts.clear();
            Some(ids)
        }
        Start::Reconnect { keep_channel_keys } => {
            // The keys read for where this connection goes (D090), so that a
            // key the read refused does not stay for the next one.
            if keep_channel_keys && let Some(kept) = &mut session.active_config {
                kept.channel_keys.clone_from(&config.channel_keys);
            }
            if let Some(connection) = session.irc.take() {
                let _ = connection.disconnect();
            }
            session.lifecycle.connecting();
            session.own_avatar.connection_ended();
            None
        }
    };
    // Set again once the new connection is made (`connection::connect`).
    session.connected_to = None;
    session.server_password_used = config.server_password.is_some();
    session.sent_secrets = sent_passwords(config);
    session.connection_starting(config);
    session.connection_started = Some(Instant::now());
    match fresh {
        Some(ids) => restart(state, ids, network, config),
        None => {
            state.connection_starting(network, None);
            Reset::default()
        }
    }
}

/// Restarts `network`'s conversations from the configured channels, keeping
/// the identities of those that remain and the private conversations.
fn restart(
    state: &mut AppState,
    ids: &mut ConversationIds,
    network: NetworkId,
    config: &ConnectionConfig,
) -> Reset {
    let channels = ids.configured_channels(state, network, config.channels.clone());
    let ambiguous = channels
        .iter()
        .filter(|(_, id)| id.is_none())
        .map(|(name, _)| (network, name.clone()))
        .collect();
    let mut channels: Vec<_> = channels
        .into_iter()
        .filter_map(|(name, id)| id.map(|id| (name, id)))
        .collect();
    let configured: Vec<_> = channels.iter().map(|(_, id)| *id).collect();
    channels.extend(
        state
            .conversations()
            .iter()
            .filter(|conversation| conversation.network == network && !conversation.is_private())
            .filter(|conversation| !configured.contains(&conversation.id))
            .map(|conversation| (conversation.name.clone(), conversation.id)),
    );
    let kept: Vec<_> = channels.iter().map(|(_, id)| *id).collect();
    let removed = state.connection_starting(
        network,
        Some(app::Restart {
            nickname: config.nickname.clone(),
            channels,
        }),
    );
    ids.forget_except(&removed, &kept);
    Reset {
        removed,
        kept,
        ambiguous,
    }
}

/// What the host does after a connection could not be started.
pub struct Failed {
    /// What applying the disconnect asks of the host.
    pub effects: Vec<app::Effect>,
    /// The retry to run, when there is one.
    pub retry: Option<lifecycle::Effect>,
}

/// Records that the connection [`begin`] announced could not be started.
pub fn failed(
    session: &mut Session,
    ids: &mut ConversationIds,
    state: &mut AppState,
    network: NetworkId,
    wording: DisconnectWording,
    context: &app::EventContext<'_>,
) -> Failed {
    // Nothing was sent, so nothing is left to send again.
    session.sent_secrets = (None, None);
    session.ended();
    let effects = apply_event(ids, state, network, disconnected(wording), context);
    Failed {
        effects,
        retry: session.schedule_retry(),
    }
}

#[cfg(test)]
mod tests {
    use cayenchat_app::{ConnectionStatus, notifications::NotificationRules};
    use cayenchat_irc_core::SaslCredentials;
    use cayenchat_storage::{ServerProfile, Settings};

    use super::*;
    use crate::host::{Configured, configured_networks};

    const NET: NetworkId = NetworkId(1);

    fn setup() -> (Configured, ConnectionConfig) {
        let mut settings = Settings::default();
        settings.servers.push(ServerProfile {
            id: "p".into(),
            host: "irc.example".into(),
            channels: "#a".into(),
            ..ServerProfile::default()
        });
        let mut config =
            ConnectionConfig::tls("irc.example".into(), "me".into(), vec!["#a".into()]);
        config.server_password = Some("server".into());
        config.sasl = Some(SaslCredentials {
            mechanism: cayenchat_irc_core::SaslMechanism::Plain,
            username: "me".into(),
            password: "sasl".into(),
        });
        config.channel_keys.insert("#a".into(), "key".into());
        (configured_networks(&settings), config)
    }

    fn start(
        configured: &mut Configured,
        config: &mut ConnectionConfig,
        keep_channel_keys: Option<bool>,
    ) -> Reset {
        let start = match keep_channel_keys {
            Some(keep_channel_keys) => Start::Fresh {
                ids: &mut configured.conversation_ids,
                keep_channel_keys,
            },
            None => Start::Reconnect {
                keep_channel_keys: true,
            },
        };
        begin(
            configured.sessions.get_mut(&NET).unwrap(),
            &mut configured.state,
            NET,
            config,
            start,
        )
    }

    #[test]
    fn a_fresh_start_replaces_the_session_and_keeps_no_password() {
        let (mut configured, mut config) = setup();
        let conversation = configured.state.conversations()[0].id;
        configured.state.append_server_message(NET, "old".into());

        let reset = start(&mut configured, &mut config, Some(true));

        assert_eq!(reset.kept, [conversation]);
        assert!(reset.removed.is_empty() && reset.ambiguous.is_empty());
        assert!(configured.state.server_messages(NET).is_empty());
        assert_eq!(configured.state.own_nickname(NET), Some("me"));
        assert_eq!(
            configured.state.status(NET),
            Some(&ConnectionStatus::Connecting)
        );
        let session = &configured.sessions[&NET];
        let kept = session.active_config.as_ref().unwrap();
        assert_eq!(kept.server_password, None);
        assert_eq!(kept.sasl.as_ref().unwrap().password, "");
        assert_eq!(kept.channel_keys["#a"], "key");
        assert_eq!(config.server_password.as_deref(), Some("server"));
        assert!(session.server_password_used);
        assert!(session.sent_secrets.0.is_some() && session.sent_secrets.1.is_some());
        assert!(session.connection_started.is_some());

        start(&mut configured, &mut config, Some(false));
        let kept = configured.sessions[&NET].active_config.as_ref().unwrap();
        assert!(kept.channel_keys.is_empty());
    }

    #[test]
    fn a_reconnect_keeps_logs_and_configuration_and_starts_a_new_generation() {
        let (mut configured, mut config) = setup();
        start(&mut configured, &mut config, Some(true));
        let before = configured.sessions[&NET].lifecycle.generation();
        configured.state.append_server_message(NET, "kept".into());
        config.server_password = None;
        // The read for this connection did not allow the key any more.
        config.channel_keys.clear();
        config.realname = "not kept".into();

        let reset = start(&mut configured, &mut config, None);

        assert!(reset.kept.is_empty() && reset.removed.is_empty());
        assert_eq!(configured.state.server_messages(NET).len(), 1);
        let session = &configured.sessions[&NET];
        assert!(!session.lifecycle.is_current(before));
        assert!(!session.server_password_used);
        let kept = session.active_config.as_ref().unwrap();
        assert!(kept.channel_keys.is_empty());
        assert_ne!(kept.realname, "not kept");
    }

    #[test]
    fn a_failed_start_drops_the_sent_secrets_and_retries_later_each_time() {
        let (mut configured, mut config) = setup();
        let rules = NotificationRules::default();
        let context = app::EventContext {
            notifications: &rules,
            window_active: false,
        };
        let mut delays = Vec::new();
        for kind in [Some(true), None] {
            start(&mut configured, &mut config, kind);
            let session = configured.sessions.get_mut(&NET).unwrap();
            let outcome = failed(
                session,
                &mut configured.conversation_ids,
                &mut configured.state,
                NET,
                DisconnectWording {
                    diagnostic_reason: "refused".into(),
                    reason: "refused".into(),
                    line: "Disconnected: refused".into(),
                },
                &context,
            );
            assert!(session.sent_secrets.0.is_none() && session.sent_secrets.1.is_none());
            assert!(session.lifecycle.retry_pending());
            let Some(lifecycle::Effect::StartTimer { after, .. }) = outcome.retry else {
                panic!("no retry");
            };
            delays.push(after);
        }
        assert!(delays[1] > delays[0]);
        assert_eq!(
            configured.state.status(NET),
            Some(&ConnectionStatus::Disconnected("refused".into()))
        );
    }
}
