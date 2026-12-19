// SPDX-License-Identifier: MPL-2.0
//! Applies shared session events without a frontend or executor.

use cayenchat_app::{ActivityChange, AppState, Kind, MessageMeta, RoleChange, events as app};
use cayenchat_model::{NetworkId, Provenance};

use crate::ConversationIds;

/// Routes one translated backend event, applies it to `AppState`, and returns
/// the host effects that remain (logging, notifications and view updates).
pub fn apply_event(
    ids: &mut ConversationIds,
    state: &mut AppState,
    network: NetworkId,
    event: app::Event,
    context: &app::EventContext<'_>,
) -> Vec<app::Effect> {
    ids.apply_event(state, network, event, context, &mut |_| {})
}

/// UI-dependent inputs needed while translating an IRC message into an app
/// event. Mention rules and localized wording remain with the host.
pub trait MessageContext {
    fn is_channel(&self, network: NetworkId, name: &str) -> bool;

    #[allow(clippy::too_many_arguments)]
    fn incoming(
        &self,
        network: NetworkId,
        sender: String,
        text: String,
        notice: bool,
        server_time: Option<std::time::SystemTime>,
        msgid: Option<&str>,
        account: Option<&str>,
        replayed: bool,
    ) -> app::Incoming;

    fn queued_notice(&self, target: &str) -> String;
    fn failed_notice(&self, reason: String) -> String;
}

pub trait HistoryContext {
    fn is_channel(&self, network: NetworkId, name: &str) -> bool;
    fn history_line(
        &self,
        network: NetworkId,
        channel: bool,
        message: cayenchat_irc_core::HistoryMessage,
    ) -> Option<cayenchat_app::timeline::TimelineLine>;
    fn gap_note(&self) -> String;
}

pub trait ConnectionContext {
    fn transport_connected_line(&self) -> String;
    fn registered_line(&self, nickname: &str) -> String;
    fn real_name_changed_line(&self, realname: &str) -> String;
    fn real_name_failed_line(&self, failure: cayenchat_irc_core::RealNameFailure) -> String;
    fn nickname_rejected_line(&self, nickname: &str) -> String;
}

pub trait ChannelContext {
    fn op_regain_line(&self, channel: &str, status: cayenchat_irc_core::OpRegainStatus) -> String;
}

/// Converts shared channel facts; pending PART bookkeeping is recorded by
/// `Session::observe_channel_event` before translation.
pub fn translate_channel_event(
    event: cayenchat_irc_core::ChannelEvent,
    context: &impl ChannelContext,
) -> Option<app::Event> {
    use cayenchat_irc_core::ChannelEvent as E;
    Some(match event {
        E::Joined { channel } => app::Event::Joined {
            channel,
            replayed: false,
        },
        E::ChannelModes { channel, label } => app::Event::ChannelModes { channel, label },
        E::OpRegain { channel, status } => {
            app::Event::ServerNotice(context.op_regain_line(&channel, status))
        }
        E::Parted { channel } => app::Event::Parted { channel },
        E::OwnParted {
            channel,
            actor,
            reason,
            server_time,
        } => app::Event::OwnParted {
            channel,
            actor,
            reason,
            meta: MessageMeta::at(server_time),
        },
        E::Topic {
            channel,
            topic,
            changed_by,
            server_time,
        } => app::Event::Topic {
            channel,
            topic,
            changed_by,
            server_time,
        },
    })
}

/// Converts connection status events into the app's shared status and log
/// values. Connection lifecycle facts are recorded by `Session` first.
pub fn translate_connection_event(
    event: cayenchat_irc_core::ConnectionEvent,
    context: &impl ConnectionContext,
) -> Option<app::Event> {
    use cayenchat_irc_core::ConnectionEvent as E;
    Some(match event {
        E::NameRule(rule) => app::Event::NameRule(rule),
        E::FileHost(_) => return None,
        E::TransportConnected => app::Event::SigningIn {
            name_rule: cayenchat_irc_core::CaseMapping::default().rule(),
            line: context.transport_connected_line(),
        },
        E::Registered { nickname } => app::Event::Online {
            line: context.registered_line(&nickname),
            nickname,
        },
        E::NickChanged { nickname } => app::Event::NickChanged { nickname },
        E::RealNameChanged { realname } => {
            app::Event::ServerNotice(context.real_name_changed_line(&realname))
        }
        E::RealNameFailed(failure) => {
            app::Event::ServerNotice(context.real_name_failed_line(failure))
        }
        E::NicknameRejected { nickname } => {
            app::Event::ServerNotice(context.nickname_rejected_line(&nickname))
        }
        E::Disconnected(_) | E::Closed(_) | E::Refused(_) => return None,
    })
}

/// Converts IRCv3 history events into the shared application event model.
pub fn translate_history_event(
    network: NetworkId,
    event: cayenchat_irc_core::HistoryEvent,
    context: &impl HistoryContext,
) -> Option<app::Event> {
    use cayenchat_irc_core::HistoryEvent as E;
    Some(match event {
        E::HistoryRequested { channel, resumed } => app::Event::HistoryRequested {
            channel: context.is_channel(network, &channel),
            name: channel,
            resumed,
        },
        E::HistoryLine {
            channel,
            request,
            message,
        } => {
            let channel_kind = context.is_channel(network, &channel);
            let line = context.history_line(network, channel_kind, message)?;
            app::Event::HistoryLine {
                name: channel,
                channel: channel_kind,
                request,
                line: Box::new(line),
            }
        }
        E::ChannelHistory {
            channel,
            incomplete,
        } => app::Event::HistoryEnded {
            channel: context.is_channel(network, &channel),
            name: channel,
            gap_note: incomplete.then(|| context.gap_note()),
        },
        E::HistoryAvailable(available) => app::Event::HistoryAvailable(available),
        E::OlderChannelHistory {
            channel,
            request,
            status,
        } => app::Event::OlderHistoryEnded {
            channel,
            request,
            outcome: match status {
                cayenchat_irc_core::OlderHistoryStatus::Failed => app::OlderHistory::Failed,
                cayenchat_irc_core::OlderHistoryStatus::Beginning => app::OlderHistory::Beginning,
                cayenchat_irc_core::OlderHistoryStatus::More => app::OlderHistory::More,
            },
        },
    })
}

/// Converts IRC roster events and channel activity into shared app values.
pub fn translate_roster_event(event: cayenchat_irc_core::RosterEvent) -> app::Event {
    use cayenchat_irc_core::{ChannelActivityKind, RosterEvent as E};

    match event {
        E::ChannelActivity {
            channel,
            actor,
            kind,
            server_time,
            replayed,
            members,
        } => {
            let change = match kind {
                ChannelActivityKind::Joined { mask } => ActivityChange::Joined { mask },
                ChannelActivityKind::Left { reason } => ActivityChange::Left { reason },
                ChannelActivityKind::Quit { reason } => ActivityChange::Quit { reason },
                ChannelActivityKind::NickChanged { to } => ActivityChange::NickChanged { to },
                ChannelActivityKind::ModeChanged { modes, privileges } => {
                    ActivityChange::ModeChanged {
                        modes,
                        roles: privileges
                            .into_iter()
                            .map(|change| RoleChange {
                                granted: change.granted,
                                mode: change.mode,
                                target: change.target,
                            })
                            .collect(),
                    }
                }
                ChannelActivityKind::Kicked {
                    target,
                    reason,
                    own,
                } => ActivityChange::Kicked {
                    target,
                    reason,
                    own,
                },
                ChannelActivityKind::JoinFailed { banned, reason, .. } => {
                    ActivityChange::JoinFailed { banned, reason }
                }
            };
            app::Event::ChannelActivity {
                channel,
                actor,
                change,
                members,
                meta: MessageMeta {
                    server_time,
                    ..MessageMeta::with_provenance(event_provenance(replayed))
                },
            }
        }
        E::UserNickChanged { from, to } => app::Event::UserNickChanged { from, to },
        E::UserQuit { nickname, reason } => app::Event::UserQuit { nickname, reason },
        E::Names { channel, users } => app::Event::Members {
            channel,
            members: users,
        },
        E::UserAccount {
            nickname,
            account,
            realname,
        } => app::Event::UserAccount {
            nickname,
            account,
            realname,
        },
        E::UserAccountForgotten { nickname } => app::Event::UserAccountForgotten { nickname },
    }
}

/// Converts an IRC message event into the shared application event model.
pub fn translate_message_event(
    network: NetworkId,
    event: cayenchat_irc_core::MessageEvent,
    context: &impl MessageContext,
) -> app::Event {
    use cayenchat_irc_core::MessageEvent as E;

    match event {
        E::ChannelMessage {
            channel,
            sender,
            text,
            notice,
            server_time,
            msgid,
            account,
            replayed,
        } => app::Event::ChannelMessage {
            channel,
            message: context.incoming(
                network,
                sender,
                text,
                notice,
                server_time,
                msgid.as_deref(),
                account.as_deref(),
                replayed,
            ),
        },
        E::PrivateMessage {
            sender,
            text,
            notice,
            server_time,
            msgid,
            account,
            replayed,
        } => app::Event::PrivateMessage(context.incoming(
            network,
            sender,
            text,
            notice,
            server_time,
            msgid.as_deref(),
            account.as_deref(),
            replayed,
        )),
        E::OwnPrivateMessage {
            target,
            text,
            notice,
            server_time,
            msgid,
            replayed,
        } => {
            let (kind, text) = received_kind(&text, notice);
            app::Event::OwnPrivateMessage {
                target,
                text: text.to_owned(),
                kind,
                meta: message_meta(
                    server_time,
                    msgid.as_deref(),
                    None,
                    event_provenance(replayed),
                ),
            }
        }
        E::OutgoingAccepted {
            local_id,
            conversation,
            channel,
            text,
            notice,
            action,
        } => {
            let place = if context.is_channel(network, &channel) {
                app::Place::Channel
            } else if cayenchat_irc_core::valid_nickname(&channel) {
                app::Place::Private
            } else {
                app::Place::Elsewhere {
                    line: context.queued_notice(&channel),
                }
            };
            app::Event::OutgoingAccepted {
                local_id,
                conversation,
                target: channel,
                place,
                text,
                notice,
                action,
            }
        }
        E::OutgoingConfirmed {
            local_id,
            text,
            action,
            msgid,
            server_time,
        } => app::Event::OutgoingConfirmed {
            local_id,
            text,
            action,
            meta: message_meta(server_time, msgid.as_deref(), None, Provenance::Live),
        },
        E::OutgoingFailed { local_id, reason } => app::Event::OutgoingFailed {
            local_id,
            line: context.failed_notice(reason),
        },
    }
}

pub fn event_provenance(replayed: bool) -> Provenance {
    if replayed {
        Provenance::Replayed
    } else {
        Provenance::Live
    }
}

pub fn message_meta(
    server_time: Option<std::time::SystemTime>,
    msgid: Option<&str>,
    account: Option<&str>,
    provenance: Provenance,
) -> MessageMeta {
    MessageMeta {
        server_time,
        native_id: msgid.and_then(cayenchat_model::NativeMessageId::new),
        account: account.and_then(cayenchat_model::ServicesAccount::new),
        ..MessageMeta::with_provenance(provenance)
    }
}

pub fn received_kind(text: &str, notice: bool) -> (Kind, &str) {
    if notice {
        (Kind::Notice, text)
    } else if let Some(action) = cayenchat_irc_core::text::action_text(text) {
        (Kind::Action, action)
    } else {
        (Kind::Message, text)
    }
}

/// File persistence work selected by applying one session event.
pub enum LogAction {
    Received(app::Received),
    Line(app::LogLine),
    OwnMessage(app::OwnMessage),
    ReleaseOwnMessage {
        local_id: u64,
        text: Option<String>,
        action: Option<String>,
        server_time: Option<std::time::SystemTime>,
    },
    DropOwnMessage {
        local_id: u64,
    },
    DropOwnMessages,
}

/// Effects that remain for a frontend after persistence work is extracted.
pub enum HostEffect {
    Received(app::Received),
    MembersChanged(cayenchat_model::ConversationId),
    Parted(cayenchat_model::ConversationId),
    JoinSelected {
        view: cayenchat_app::ViewId,
        conversation: cayenchat_model::ConversationId,
    },
}

/// One effect in the order produced by `AppState`.
pub enum SessionEffect {
    Host(HostEffect),
    Log(LogAction),
}

/// Separates persistence work from effects that need a frontend. The
/// `Received::log` bit is decided by `AppState` from live versus replayed
/// provenance, so hosts cannot accidentally persist history.
pub fn route_effects(effects: Vec<app::Effect>) -> Vec<SessionEffect> {
    let mut routed = Vec::with_capacity(effects.len());
    for effect in effects {
        match effect {
            app::Effect::Received(received) => {
                if received.log {
                    routed.push(SessionEffect::Log(LogAction::Received(received.clone())));
                }
                routed.push(SessionEffect::Host(HostEffect::Received(received)));
            }
            app::Effect::Log(line) => routed.push(SessionEffect::Log(LogAction::Line(line))),
            app::Effect::OwnMessage(message) => {
                routed.push(SessionEffect::Log(LogAction::OwnMessage(message)))
            }
            app::Effect::ReleaseOwnMessage {
                local_id,
                text,
                action,
                server_time,
            } => routed.push(SessionEffect::Log(LogAction::ReleaseOwnMessage {
                local_id,
                text,
                action,
                server_time,
            })),
            app::Effect::DropOwnMessage { local_id } => {
                routed.push(SessionEffect::Log(LogAction::DropOwnMessage { local_id }))
            }
            app::Effect::DropOwnMessages => {
                routed.push(SessionEffect::Log(LogAction::DropOwnMessages))
            }
            app::Effect::MembersChanged(id) => {
                routed.push(SessionEffect::Host(HostEffect::MembersChanged(id)))
            }
            app::Effect::Parted(id) => routed.push(SessionEffect::Host(HostEffect::Parted(id))),
            app::Effect::JoinSelected { view, conversation } => {
                routed.push(SessionEffect::Host(HostEffect::JoinSelected {
                    view,
                    conversation,
                }))
            }
        }
    }
    routed
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_app::{Kind, MessageMeta, NetworkConfig};
    use cayenchat_model::{Provenance, names::NameRule};

    struct TestMessageContext;

    impl MessageContext for TestMessageContext {
        fn is_channel(&self, _: NetworkId, name: &str) -> bool {
            name.starts_with('#')
        }

        fn incoming(
            &self,
            _: NetworkId,
            sender: String,
            text: String,
            notice: bool,
            server_time: Option<std::time::SystemTime>,
            msgid: Option<&str>,
            account: Option<&str>,
            replayed: bool,
        ) -> app::Incoming {
            let (kind, text) = received_kind(&text, notice);
            app::Incoming {
                sender,
                text: text.to_owned(),
                kind,
                meta: message_meta(server_time, msgid, account, event_provenance(replayed)),
                mentioned: false,
                keyword: false,
            }
        }

        fn queued_notice(&self, target: &str) -> String {
            format!("queued {target}")
        }

        fn failed_notice(&self, reason: String) -> String {
            format!("failed {reason}")
        }
    }

    struct TestConnectionContext;

    impl ConnectionContext for TestConnectionContext {
        fn transport_connected_line(&self) -> String {
            "connected".into()
        }

        fn registered_line(&self, nickname: &str) -> String {
            format!("registered {nickname}")
        }

        fn real_name_changed_line(&self, realname: &str) -> String {
            format!("real name {realname}")
        }

        fn real_name_failed_line(&self, _: cayenchat_irc_core::RealNameFailure) -> String {
            "real name failed".into()
        }

        fn nickname_rejected_line(&self, nickname: &str) -> String {
            format!("nickname rejected {nickname}")
        }
    }

    #[test]
    fn live_message_updates_app_state_and_requests_persistence() {
        let network = NetworkId(1);
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = app::EventContext {
            notifications: &notifications,
            window_active: false,
        };
        let mut state = AppState::with_networks_and_ids(
            vec![NetworkConfig {
                id: network,
                name: "test".into(),
                channels: Vec::new(),
                name_rule: NameRule::ascii_caseless(&[]),
            }],
            Vec::new(),
        );
        let mut ids = ConversationIds::empty();

        apply_event(
            &mut ids,
            &mut state,
            network,
            app::Event::Joined {
                channel: "#room".into(),
                replayed: false,
            },
            &context,
        );
        let effects = apply_event(
            &mut ids,
            &mut state,
            network,
            app::Event::ChannelMessage {
                channel: "#room".into(),
                message: app::Incoming {
                    sender: "alice".into(),
                    text: "hello".into(),
                    kind: Kind::Message,
                    meta: MessageMeta::live(),
                    mentioned: false,
                    keyword: false,
                },
            },
            &context,
        );

        assert!(state.conversations().iter().any(|row| row.name == "#room"));
        assert!(matches!(
            route_effects(effects).as_slice(),
            [
                SessionEffect::Log(LogAction::Received(_)),
                SessionEffect::Host(HostEffect::Received(_))
            ]
        ));
    }

    #[test]
    fn translated_irc_message_updates_app_and_selects_file_persistence() {
        let network = NetworkId(1);
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = app::EventContext {
            notifications: &notifications,
            window_active: false,
        };
        let mut state = AppState::with_networks_and_ids(
            vec![NetworkConfig {
                id: network,
                name: "test".into(),
                channels: Vec::new(),
                name_rule: NameRule::ascii_caseless(&[]),
            }],
            Vec::new(),
        );
        let mut ids = ConversationIds::empty();
        apply_event(
            &mut ids,
            &mut state,
            network,
            app::Event::Joined {
                channel: "#room".into(),
                replayed: false,
            },
            &context,
        );
        let event = cayenchat_irc_core::MessageEvent::ChannelMessage {
            channel: "#room".into(),
            sender: "alice".into(),
            text: "hello".into(),
            notice: false,
            server_time: None,
            msgid: Some("message-1".into()),
            account: None,
            replayed: false,
        };
        let translated = translate_message_event(network, event, &TestMessageContext);
        let routed = route_effects(apply_event(
            &mut ids, &mut state, network, translated, &context,
        ));

        assert!(matches!(
            routed.as_slice(),
            [SessionEffect::Log(LogAction::Received(message)), SessionEffect::Host(HostEffect::Received(_))]
                if message.text == "hello" && message.log
        ));
    }

    #[test]
    fn translated_connection_status_is_a_shared_app_event() {
        let event = translate_connection_event(
            cayenchat_irc_core::ConnectionEvent::Registered {
                nickname: "me".into(),
            },
            &TestConnectionContext,
        );
        assert!(matches!(
            event,
            Some(app::Event::Online { nickname, line })
                if nickname == "me" && line == "registered me"
        ));
    }

    #[test]
    fn replayed_message_updates_state_without_requesting_file_log() {
        let network = NetworkId(1);
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = app::EventContext {
            notifications: &notifications,
            window_active: false,
        };
        let mut state = AppState::with_networks_and_ids(
            vec![NetworkConfig {
                id: network,
                name: "test".into(),
                channels: Vec::new(),
                name_rule: NameRule::ascii_caseless(&[]),
            }],
            Vec::new(),
        );
        let mut ids = ConversationIds::empty();
        apply_event(
            &mut ids,
            &mut state,
            network,
            app::Event::Joined {
                channel: "#room".into(),
                replayed: false,
            },
            &context,
        );
        let effects = apply_event(
            &mut ids,
            &mut state,
            network,
            app::Event::ChannelMessage {
                channel: "#room".into(),
                message: app::Incoming {
                    sender: "alice".into(),
                    text: "history".into(),
                    kind: Kind::Message,
                    meta: MessageMeta::with_provenance(Provenance::Replayed),
                    mentioned: false,
                    keyword: false,
                },
            },
            &context,
        );
        assert!(state.conversations().iter().any(|row| row.name == "#room"));
        assert!(route_effects(effects).is_empty());
    }
}
