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

/// Why a connection is over, as the host words it.
pub struct DisconnectWording {
    /// The reason for the diagnostic line.
    pub diagnostic_reason: String,
    /// The reason the user reads.
    pub reason: String,
    /// The line saying that the server is disconnected.
    pub line: String,
}

/// The event that marks a network disconnected, also for a connection that
/// could not be started.
pub fn disconnected(wording: DisconnectWording) -> app::Event {
    app::Event::Disconnected {
        diagnostic: format!("Disconnected: {}", wording.diagnostic_reason),
        reason: wording.reason,
        line: wording.line,
    }
}

/// Applies the end of a connection that was started: what the server never
/// confirmed is failed, then the network is marked disconnected.
pub fn apply_session_end(
    ids: &mut ConversationIds,
    state: &mut AppState,
    network: NetworkId,
    wording: DisconnectWording,
    context: &app::EventContext<'_>,
) -> Vec<app::Effect> {
    let mut effects = apply_event(ids, state, network, app::Event::SessionEnded, context);
    effects.extend(apply_event(
        ids,
        state,
        network,
        disconnected(wording),
        context,
    ));
    effects
}

/// The host supplies channel recognition, optional attention rules and wording.
pub trait MessageContext {
    fn is_channel(&self, network: NetworkId, name: &str) -> bool;

    fn attention(&self) -> Option<(&AppState, &cayenchat_app::notifications::NotificationRules)> {
        None
    }

    fn find_mentions(
        &self,
        network: NetworkId,
        sender: &str,
        kind: Kind,
        text: &str,
    ) -> crate::mentions::Mentions {
        self.attention()
            .map(|(state, rules)| {
                crate::mentions::find_mentions(state, rules, network, sender, kind, text)
            })
            .unwrap_or_default()
    }

    /// A message from someone else, with our mentions and keywords found.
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
    ) -> app::Incoming {
        let (kind, shown) = received_kind(&text, notice);
        let found = self.find_mentions(network, &sender, kind, shown);
        // Only an action's own text is a part of what arrived.
        let action = (shown.len() != text.len()).then(|| shown.to_owned());
        app::Incoming {
            sender,
            text: action.unwrap_or(text),
            kind,
            meta: MessageMeta {
                highlights: found.ranges,
                ..message_meta(server_time, msgid, account, event_provenance(replayed))
            },
            mentioned: found.mentioned,
            keyword: found.keyword,
        }
    }

    fn queued_notice(&self, target: &str) -> String;
    fn failed_notice(&self, reason: String) -> String;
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
    context: &impl MessageContext,
) -> app::Event {
    use cayenchat_irc_core::HistoryEvent as E;
    match event {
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
            let (kind, shown) = received_kind(&message.text, message.notice);
            let found = context.find_mentions(network, &message.sender, kind, shown);
            let attention = context.attention().is_some_and(|(state, rules)| {
                rules
                    .attention(cayenchat_app::notifications::IncomingMessage {
                        channel: channel_kind,
                        notice: kind.is_notice(),
                        from_self: state.is_own_nickname(network, &message.sender),
                        mentioned: found.mentioned,
                        keyword: found.keyword,
                        replayed: true,
                    })
                    .is_some()
            });
            let action = kind.is_action().then(|| shown.to_owned());
            let line = history_timeline_line(message, action, found.ranges, attention);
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
            gap_note: incomplete.then(|| HISTORY_GAP_NOTE.to_owned()),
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
    }
}

/// Converts IRC roster events and channel activity into shared app values.
/// When the host handles a refusal with a prompt, clear the request without
/// also writing the ordinary refusal line.
pub fn translate_roster_event(
    event: cayenchat_irc_core::RosterEvent,
    on_refusal: impl FnOnce(&str, bool) -> bool,
) -> app::Event {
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
                ChannelActivityKind::JoinFailed {
                    banned,
                    reason,
                    bad_key,
                } => {
                    if on_refusal(&channel, bad_key) {
                        return app::Event::JoinRefusedQuietly { channel };
                    }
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

/// Shown where a reconnect recovered only the most recent missed lines of a
/// channel; like other channel activity, in English.
pub const HISTORY_GAP_NOTE: &str = "Some messages sent while disconnected are not shown.";

/// A requested history line as a timeline item. `action` is the text of a
/// `/me`; what was found in the line and whether it asks for attention are
/// the host's to say.
pub fn history_timeline_line(
    message: cayenchat_irc_core::HistoryMessage,
    action: Option<String>,
    highlights: Vec<std::ops::Range<usize>>,
    attention: bool,
) -> cayenchat_app::timeline::TimelineLine {
    let meta = MessageMeta {
        highlights,
        ..message_meta(
            message.server_time,
            message.msgid.as_deref(),
            message.account.as_deref(),
            Provenance::Replayed,
        )
    };
    cayenchat_app::timeline::TimelineLine {
        attention,
        action: action.is_some(),
        text: match action {
            Some(action) => action,
            None if message.notice => format!("[NOTICE] {}", message.text),
            None => message.text,
        },
        sender: message.sender,
        notice: message.notice,
        meta,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Session,
        logs::{ConversationLogs, LogSource},
        session::{AfterEnd, Refusal},
    };
    use cayenchat_app::{ConnectionStatus, NetworkConfig};
    use cayenchat_irc_core::{ConnectionEvent, ConnectionRefusal};
    use cayenchat_model::names::NameRule;
    use cayenchat_storage::Secret;

    struct TestMessageContext;

    impl MessageContext for TestMessageContext {
        fn is_channel(&self, _: NetworkId, name: &str) -> bool {
            name.starts_with('#')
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

    const NETWORK: NetworkId = NetworkId(1);
    const OFFLINE: NetworkId = NetworkId(2);

    /// A session with a configuration to reconnect with, joined to `#room`.
    struct Host {
        session: Session,
        state: AppState,
        ids: ConversationIds,
        rules: cayenchat_app::notifications::NotificationRules,
    }

    impl Host {
        fn new() -> Self {
            let mut session = Session::new("profile".into());
            session.active_config = Some(cayenchat_irc_core::ConnectionConfig::tls(
                "irc.example".into(),
                "me".into(),
                Vec::new(),
            ));
            session.lifecycle.connecting();
            let mut host = Self {
                session,
                state: AppState::with_networks_and_ids(
                    [NETWORK, OFFLINE]
                        .into_iter()
                        .map(|id| NetworkConfig {
                            id,
                            name: format!("test-{}", id.0),
                            channels: Vec::new(),
                            name_rule: NameRule::ascii_caseless(&[]),
                        })
                        .collect(),
                    Vec::new(),
                ),
                ids: ConversationIds::empty(),
                rules: Default::default(),
            };
            host.apply(app::Event::Online {
                line: "registered".into(),
                nickname: "me".into(),
            });
            host.apply(app::Event::Joined {
                channel: "#room".into(),
                replayed: false,
            });
            host
        }

        fn apply(&mut self, event: app::Event) -> Vec<app::Effect> {
            let context = app::EventContext {
                notifications: &self.rules,
                window_active: false,
            };
            apply_event(&mut self.ids, &mut self.state, NETWORK, event, &context)
        }

        /// The whole way from a connection event to what follows it.
        fn end(&mut self, event: ConnectionEvent) -> AfterEnd {
            let end = self.session.observe_connection_event(&event).unwrap();
            let context = app::EventContext {
                notifications: &self.rules,
                window_active: false,
            };
            apply_session_end(
                &mut self.ids,
                &mut self.state,
                NETWORK,
                DisconnectWording {
                    diagnostic_reason: end.reason.clone(),
                    reason: end.reason.clone(),
                    line: "disconnected".into(),
                },
                &context,
            );
            end.finish(&mut self.state, NETWORK, Some(&mut self.session))
                .unwrap()
        }
    }

    #[test]
    fn intermediate_roster_then_refusal_then_one_roster_update() {
        use crate::session::{BatchEnd, Delivery};
        use cayenchat_irc_core::{ChannelActivityKind, Event, RosterEvent};
        let names = |users| {
            Event::Roster(RosterEvent::Names {
                channel: "#room".into(),
                users,
            })
        };
        for prompt in [false, true] {
            let mut host = Host::new();
            let id = host
                .ids
                .joined_channel(&host.state, NETWORK, "#room")
                .unwrap();
            host.state.expect_join(NETWORK, "#locked");
            let refusal = Event::Roster(RosterEvent::ChannelActivity {
                channel: "#locked".into(),
                actor: String::new(),
                kind: ChannelActivityKind::JoinFailed {
                    bad_key: true,
                    banned: false,
                    reason: "bad key".into(),
                },
                server_time: None,
                replayed: false,
                members: Vec::new(),
            });
            let events = vec![
                names(vec![]),
                refusal,
                names(vec![cayenchat_model::Member::plain("alice")]),
            ];
            let mut end = BatchEnd::default();
            let mut trace = Vec::new();
            for item in end.ordered(events, Some(&host.session)) {
                match item {
                    Delivery::RetainPresent { channel, users } => {
                        assert_eq!(channel, "#room");
                        assert!(users.is_empty());
                        trace.push("left");
                    }
                    Delivery::Apply(Event::Roster(event)) => {
                        let translated = translate_roster_event(event, |name, bad_key| {
                            assert_eq!(name, "#locked");
                            assert!(bad_key);
                            trace.push("refusal");
                            prompt
                        });
                        if !matches!(translated, app::Event::Members { .. }) {
                            assert_eq!(
                                matches!(translated, app::Event::JoinRefusedQuietly { .. }),
                                prompt
                            );
                        }
                        for effect in host.apply(translated) {
                            assert!(
                                matches!(effect, app::Effect::MembersChanged(actual) if actual == id)
                            );
                            trace.push("members");
                        }
                    }
                    _ => panic!("unexpected delivery"),
                }
            }
            assert_eq!(trace, ["left", "refusal", "members"]);
            assert!(end.end().is_none());
        }
    }

    #[test]
    fn typed_input_and_confirmed_pastes_keep_their_own_destinations() {
        use crate::send::{self, Outcome};
        use cayenchat_app::{Command, ViewId};
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            time::Duration,
        };

        let mut host = Host::new();
        let view = ViewId::PRIMARY;
        let room = host
            .ids
            .joined_channel(&host.state, NETWORK, "#room")
            .unwrap();
        host.state.dispatch(Command::SelectChannel(room));
        // Local requests, even malformed ones, must not try a connection.
        for text in ["/help", "/charset nonsense"] {
            assert!(matches!(
                send::typed(
                    &mut host.state,
                    view,
                    &host.ids,
                    |_| panic!(),
                    text,
                    false,
                    None
                ),
                Ok(Outcome::Help(_) | Outcome::Charset(Err(_)))
            ));
        }
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut config =
            cayenchat_irc_core::ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec![]);
        config.use_tls = false;
        config.port = server.local_addr().unwrap().port();
        let mut irc = cayenchat_irc_core::Connection::connect(config).unwrap();
        let (mut stream, _) = server.accept().unwrap();
        let timeout = Duration::from_secs(5);
        stream.set_read_timeout(Some(timeout)).unwrap();
        stream
            .write_all(b":s CAP me LS :\r\n:s 001 me :welcome\r\n:s 422 me :no motd\r\n")
            .unwrap();
        let start = std::time::Instant::now();
        while !matches!(
            irc.try_recv(),
            Some(cayenchat_irc_core::Event::Connection(
                ConnectionEvent::Registered { .. }
            ))
        ) {
            assert!(start.elapsed() < timeout, "registration timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
        let connection = |id| (id == NETWORK).then_some(&irc);
        send::typed(
            &mut host.state,
            view,
            &host.ids,
            connection,
            "first line",
            false,
            None,
        )
        .unwrap();
        host.apply(app::Event::Joined {
            channel: "#other".into(),
            replayed: false,
        });
        let other = host
            .ids
            .joined_channel(&host.state, NETWORK, "#other")
            .unwrap();
        // Only the second view has a usable network and an implicit target.
        host.state.dispatch(Command::SelectServer(OFFLINE));
        let view = host.state.open_view();
        host.state.dispatch_in(view, Command::SelectChannel(other));
        assert_eq!(
            host.state.selected_network_in(ViewId::PRIMARY).unwrap().id,
            OFFLINE
        );
        send::typed(
            &mut host.state,
            view,
            &host.ids,
            connection,
            "/notice :second line",
            false,
            None,
        )
        .unwrap();
        send::paste(
            &host.state,
            &host.ids,
            connection,
            NETWORK,
            room,
            &["/join #literal".into()],
            false,
        )
        .unwrap();
        let lines: Vec<_> = BufReader::new(stream)
            .lines()
            .map(|line| line.unwrap())
            .filter(|line| {
                line.starts_with("PRIVMSG ")
                    || line.starts_with("NOTICE ")
                    || line.starts_with("JOIN ")
            })
            .take(3)
            .collect();
        assert_eq!(
            lines,
            [
                "PRIVMSG #room :first line",
                "NOTICE #other :second line",
                "PRIVMSG #room :/join #literal"
            ]
        );
    }

    #[test]
    fn ended_connections_update_state_and_differ_in_what_follows() {
        for (event, expected) in [
            (ConnectionEvent::Closed("bye".into()), "stopped"),
            (ConnectionEvent::Disconnected("lost".into()), "retry"),
            (
                ConnectionEvent::Refused(ConnectionRefusal::SaslFailed),
                "password",
            ),
            (
                ConnectionEvent::Refused(ConnectionRefusal::ServerPassword),
                "server password",
            ),
            (
                ConnectionEvent::Refused(ConnectionRefusal::SaslKey),
                "refused",
            ),
            (ConnectionEvent::Refused("banned".into()), "refused"),
        ] {
            let mut host = Host::new();
            host.session.sent_secrets = (Some(Secret::new("server")), None);
            let after = host.end(event.clone());

            let followed = match after {
                AfterEnd::Retry(Some(_)) => "retry",
                AfterEnd::Retry(None) => "stopped",
                AfterEnd::PasswordRefused(Refusal::Sasl) => "password",
                AfterEnd::Refused => "refused",
                AfterEnd::PasswordRefused(_) => "server password",
            };
            assert_eq!(followed, expected, "{event:?}");
            assert_eq!(
                host.session.sent_secrets.0.is_some(),
                matches!(expected, "password" | "server password")
            );
            assert_eq!(
                host.session.lifecycle.manual_disconnect(),
                expected == "stopped"
            );
            assert!(!host.session.lifecycle.opening());
            assert!(host.session.disconnected_at.is_some());
            assert!(!host.state.is_online(NETWORK));
            assert!(matches!(
                host.state.status(NETWORK),
                Some(ConnectionStatus::Disconnected(_))
            ));
        }
    }

    #[test]
    fn only_what_arrives_live_is_written_to_the_log_files_once() {
        let temporary = tempfile::tempdir().unwrap();
        // Created by the writer, so it is private as it requires.
        let directory = temporary.path().join("logs");
        let mut settings = cayenchat_storage::Settings::default();
        settings.add_server("irc.example").display_name = "Example".into();
        let profile_id = settings.servers.last().unwrap().id.clone();
        let mut logs = ConversationLogs::new(
            &cayenchat_storage::ConversationLog {
                channels: true,
                private: true,
                directory: Some(directory.clone()),
            },
            std::sync::Arc::new(|| {}),
        );
        let mut host = Host::new();

        for (text, replayed) in [
            ("live line", false),
            ("replayed line", true),
            ("\u{1}VERSION\u{1}", false),
            ("\u{1}ACTION waves\u{1}", false),
        ] {
            let event = translate_message_event(
                NETWORK,
                cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#room".into(),
                    sender: "alice".into(),
                    text: text.into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed,
                },
                &TestMessageContext,
            );
            for effect in host.apply(event) {
                let source = LogSource {
                    ids: &host.ids,
                    state: &host.state,
                    servers: &settings.servers,
                    profile_id: Some(&profile_id),
                };
                logs.persist(&source, NETWORK, &effect);
            }
        }
        logs.finish(std::time::Duration::from_secs(5));

        let mut written = String::new();
        let mut pending = vec![directory];
        while let Some(path) = pending.pop() {
            if path.is_dir() {
                pending.extend(
                    std::fs::read_dir(path)
                        .unwrap()
                        .map(|entry| entry.unwrap().path()),
                );
            } else if path.extension().is_some_and(|extension| extension == "log") {
                written.push_str(&std::fs::read_to_string(path).unwrap());
            }
        }
        assert_eq!(written.matches("live line").count(), 1, "{written}");
        assert_eq!(written.matches("waves").count(), 1, "{written}");
        assert!(!written.contains("replayed line"), "{written}");
        assert!(!written.contains("VERSION"), "{written}");
    }
}
