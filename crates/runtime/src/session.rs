// SPDX-License-Identifier: MPL-2.0
//! GPUI-free state for one configured IRC connection.

use std::{
    collections::{HashMap, HashSet},
    time::{Instant, SystemTime},
};

use cayenchat_app::{AppState, lifecycle::Lifecycle, own_avatar::OwnAvatar};
use cayenchat_irc_core::{ChannelEvent, Connection, ConnectionConfig, ConnectionEvent};
use cayenchat_model::NetworkId;
use cayenchat_model::names::NameRule;
use cayenchat_storage::Secret;

/// A connection stage log line with the elapsed time since it started.
pub fn stage_line(elapsed: Option<std::time::Duration>, text: &str) -> String {
    match elapsed {
        Some(elapsed) => format!("[{:.1}s] {text}", elapsed.as_secs_f32()),
        None => text.to_owned(),
    }
}

/// A session's avatar state as confirmed by its IRC server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerAvatarConnection {
    pub enabled: bool,
    pub advertised: bool,
    pub answering: Option<String>,
}

/// The host action after an IRC connection ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndDisposition {
    Retry,
    Refused,
    PasswordRefused,
}

/// Password refusals are answered by the credential flow; other refusals
/// stop automatic retries to avoid repeated credential attempts.
pub fn end_disposition(refused: bool, password_refused: bool) -> EndDisposition {
    if password_refused {
        EndDisposition::PasswordRefused
    } else if refused {
        EndDisposition::Refused
    } else {
        EndDisposition::Retry
    }
}

/// A channel JOIN waiting for the server's answer.
pub struct KeyJoin {
    /// Channel spelling sent to IRC, compared under the server's casemapping.
    pub channel: String,
    /// A key typed for the current JOIN, if any.
    pub typed: Option<Secret>,
    /// Whether to save `typed` after JOIN succeeds.
    pub remember: bool,
    /// Whether a saved key was used and refused.
    pub stale: bool,
}

impl KeyJoin {
    pub fn untyped(channel: &str, stale: bool) -> Self {
        Self {
            channel: channel.to_owned(),
            typed: None,
            remember: false,
            stale,
        }
    }
}

/// Connection and lifecycle state for one saved server profile.
pub struct Session {
    /// Settings profile this session belongs to.
    pub profile_id: String,
    /// The live IRC connection, when one is running.
    pub irc: Option<Connection>,
    /// Configuration of the last attempt, reused by reconnects. It holds no passwords.
    pub active_config: Option<ConnectionConfig>,
    /// Whether the last attempt sent a server password.
    pub server_password_used: bool,
    /// Unsaved credentials held only until registration or disconnect.
    pub sent_secrets: (Option<Secret>, Option<Secret>),
    /// Retry and stale-attempt state for this connection only.
    pub lifecycle: Lifecycle,
    pub starting: bool,
    pub reading_saved: bool,
    pub pending_whois: HashSet<String>,
    pub pending_parts: HashMap<String, Instant>,
    pub key_joins: Vec<KeyJoin>,
    pub connection_started: Option<Instant>,
    pub disconnected_at: Option<SystemTime>,
    pub channel_key_revision: u64,
    pub channel_key_write_revisions: HashMap<String, u64>,
    pub channel_key_writes_pending: usize,
    pub key_read_failed: HashSet<String>,
    pub own_avatar: OwnAvatar,
    pub metadata_requested: bool,
    pub filehost: Option<String>,
    pub peer_avatars: PeerAvatarConnection,
}

impl Session {
    pub fn new(profile_id: String) -> Self {
        Self {
            profile_id,
            irc: None,
            active_config: None,
            server_password_used: false,
            sent_secrets: (None, None),
            lifecycle: Lifecycle::default(),
            starting: false,
            reading_saved: false,
            pending_whois: HashSet::new(),
            pending_parts: HashMap::new(),
            key_joins: Vec::new(),
            connection_started: None,
            disconnected_at: None,
            channel_key_revision: 0,
            channel_key_write_revisions: HashMap::new(),
            channel_key_writes_pending: 0,
            key_read_failed: HashSet::new(),
            own_avatar: OwnAvatar::default(),
            metadata_requested: false,
            filehost: None,
            peer_avatars: PeerAvatarConnection::default(),
        }
    }

    /// Records the runtime features requested when a connection starts.
    pub fn connection_starting(&mut self, config: &ConnectionConfig) {
        self.filehost = None;
        self.metadata_requested = config.ircv3.metadata;
        self.peer_avatars = PeerAvatarConnection {
            enabled: config.ircv3.peer_avatars,
            advertised: config.marks_avatar(),
            answering: config
                .shared_avatar
                .clone()
                .filter(|_| config.ircv3.peer_avatars),
        };
    }

    /// Keeps the GPUI-free session facts synchronized with connection events.
    pub fn observe_connection_event(&mut self, event: &ConnectionEvent) {
        match event {
            ConnectionEvent::TransportConnected => {
                self.lifecycle.transport_up();
                self.filehost = None;
            }
            ConnectionEvent::Registered { .. } => {
                self.lifecycle.registered();
                self.disconnected_at = None;
            }
            ConnectionEvent::FileHost(endpoint) => self.filehost.clone_from(endpoint),
            _ => {}
        }
    }

    /// Clears per-channel PART tracking when the server confirms a departure.
    pub fn observe_channel_event(&mut self, event: &ChannelEvent, rule: NameRule) {
        let channel = match event {
            ChannelEvent::Parted { channel } | ChannelEvent::OwnParted { channel, .. } => channel,
            _ => return,
        };
        self.pending_parts.remove(&rule.fold(channel));
    }

    /// Writes a diagnostic to the network's server log.
    pub fn push_diagnostic(&self, state: &mut AppState, network: NetworkId, text: String) {
        let elapsed = self
            .connection_started
            .filter(|_| self.lifecycle.opening())
            .map(|started| started.elapsed());
        state.append_diagnostic_message(network, stage_line(elapsed, &text));
    }

    /// Whether this profile has an active connection or a prior attempt.
    pub fn used(&self) -> bool {
        self.irc.is_some() || self.active_config.is_some()
    }

    /// Decides whether an ended connection can be retried with its saved
    /// configuration and records that retry in the lifecycle state.
    pub fn schedule_retry(&mut self) -> Option<cayenchat_app::lifecycle::Effect> {
        self.lifecycle.schedule_retry(self.active_config.is_some())
    }

    /// Stops the worker and cancels retry state, returning the connection so
    /// a host that is exiting can wait for its QUIT flush.
    pub fn close(&mut self) -> Option<Connection> {
        self.sent_secrets = (None, None);
        self.lifecycle.close();
        self.filehost = None;
        self.own_avatar.connection_ended();
        let connection = self.irc.take()?;
        let _ = connection.disconnect();
        Some(connection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_policy_keeps_auth_refusals_distinct_from_transport_ends() {
        assert_eq!(end_disposition(false, false), EndDisposition::Retry);
        assert_eq!(end_disposition(true, false), EndDisposition::Refused);
        assert_eq!(end_disposition(true, true), EndDisposition::PasswordRefused);
    }

    #[test]
    fn connection_events_update_session_lifecycle_and_filehost_state() {
        let mut session = Session::new("profile".into());
        session.lifecycle.connecting();
        session.observe_connection_event(&ConnectionEvent::TransportConnected);
        assert!(!session.lifecycle.opening());

        session.observe_connection_event(&ConnectionEvent::FileHost(Some(
            "https://files.example".into(),
        )));
        assert_eq!(session.filehost.as_deref(), Some("https://files.example"));

        session.disconnected_at = Some(SystemTime::UNIX_EPOCH);
        session.observe_connection_event(&ConnectionEvent::Registered {
            nickname: "me".into(),
        });
        assert!(session.disconnected_at.is_none());
    }
}
