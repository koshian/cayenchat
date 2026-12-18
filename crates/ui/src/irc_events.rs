// SPDX-License-Identifier: GPL-3.0-only
//! The IRC boundary of the chat window: translates `irc-core` events into
//! [`cayenchat_app::events`], and carries out the effects applying them
//! returns. What concerns only this window or the connection (dialogs, the
//! session's connection fields) is handled here.

use cayenchat_app::events::{
    self as app, ActivityLevel, ActivityLog, Effect, EventContext, Incoming, LogKind as NoteKind,
    LogLine, OlderHistory, OwnMessage, Place, Received,
};

use super::*;

mod conversation_ids;
pub(crate) use conversation_ids::ConversationIds;

pub(crate) enum BatchConnectionEvent {
    Other,
    Disconnected,
    Refused(Option<connect_auth::Refusal>),
}

/// What a conversation log records for channel activity: joins, parts, nick
/// changes, kicks and operator or voice (`+o`, `-v`) changes. Other modes
/// and refused joins are not logged; [`activity_event`] drops replayed lines.
fn activity_log(actor: &str, kind: &ChannelActivityKind) -> Vec<ActivityLog> {
    let detail = |reason: &Option<String>| reason.clone().unwrap_or_default();
    let (kind, body) = match kind {
        ChannelActivityKind::Joined { .. } => (NoteKind::Join, String::new()),
        ChannelActivityKind::Left { reason } => (NoteKind::Part, detail(reason)),
        ChannelActivityKind::Quit { reason } => (NoteKind::Quit, detail(reason)),
        ChannelActivityKind::NickChanged { to } => (NoteKind::Nick, to.clone()),
        ChannelActivityKind::Kicked { target, reason, .. } => {
            let body = match reason.as_deref().filter(|reason| !reason.is_empty()) {
                Some(reason) => format!("{target} {reason}"),
                None => target.clone(),
            };
            (NoteKind::Kick, body)
        }
        ChannelActivityKind::ModeChanged { privileges, .. } => {
            return privileges
                .iter()
                .map(|change| {
                    let sign = if change.granted { '+' } else { '-' };
                    ActivityLog {
                        kind: NoteKind::Mode,
                        nick: actor.to_owned(),
                        body: format!("{sign}{} {}", change.mode, change.target),
                    }
                })
                .collect();
        }
        ChannelActivityKind::JoinFailed { .. } => return Vec::new(),
    };
    vec![ActivityLog {
        kind,
        nick: actor.to_owned(),
        body,
    }]
}

/// The fact that `actor` did `kind` in `channel`: what is shown and what a
/// log would record. It does not depend on the log settings; whether the
/// lines are written is decided where they are written.
fn activity_event(
    channel: String,
    actor: &str,
    kind: ChannelActivityKind,
    server_time: Option<std::time::SystemTime>,
    replayed: bool,
) -> app::Event {
    let level = if matches!(kind, ChannelActivityKind::JoinFailed { .. }) {
        ActivityLevel::JoinFailed
    } else if kind.is_alert() {
        ActivityLevel::Alert
    } else {
        ActivityLevel::Note
    };
    app::Event::ChannelActivity {
        channel,
        // A replayed line is already in the log it was replayed from.
        log: if replayed {
            Vec::new()
        } else {
            activity_log(actor, &kind)
        },
        text: channel_activity_text(actor, kind),
        level,
        meta: MessageMeta {
            server_time,
            ..MessageMeta::with_provenance(event_provenance(replayed))
        },
    }
}

impl ChatWindow {
    /// Handles connection side effects that must happen before the event is
    /// translated and applied, while returning what the batch aggregates.
    pub(crate) fn handle_connection_batch_event(
        &mut self,
        network: NetworkId,
        event: &Event,
        cx: &mut Context<Self>,
    ) -> BatchConnectionEvent {
        use cayenchat_irc_core::ConnectionEvent as E;

        match event {
            Event::Connection(E::Disconnected(_)) => BatchConnectionEvent::Disconnected,
            Event::Connection(E::Closed(_)) => {
                if let Some(session) = self.sessions.get_mut(&network) {
                    session.lifecycle.closed_by_us();
                }
                BatchConnectionEvent::Disconnected
            }
            Event::Connection(E::Refused(reason)) => {
                let sent = self
                    .sessions
                    .get(&network)
                    .is_some_and(|session| session.server_password_used);
                BatchConnectionEvent::Refused(connect_auth::Refusal::of(reason, sent))
            }
            Event::Connection(E::NicknameRejected { nickname }) => {
                self.show_nick_prompt(network, nickname.clone(), cx);
                BatchConnectionEvent::Other
            }
            Event::Connection(E::Registered { .. }) => {
                if let Some(session) = self.sessions.get_mut(&network) {
                    // Registered: no refusal can follow, so sent passwords
                    // are not needed again.
                    session.sent_secrets = (None, None);
                }
                self.nick_prompts.retain(|prompt| prompt.network != network);
                // Connected, so a password dialog left open is stale.
                self.credential_prompts
                    .retain(|prompt| prompt.network != network);
                self.start_key_tracking(network, cx);
                BatchConnectionEvent::Other
            }
            _ => BatchConnectionEvent::Other,
        }
    }

    /// Handles JOIN key bookkeeping before normal translation. A key prompt
    /// consumes the refusal notice, which must not also enter the channel log.
    pub(crate) fn handle_join_batch_event(
        &mut self,
        network: NetworkId,
        event: &Event,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            Event::Channel(cayenchat_irc_core::ChannelEvent::Joined { channel })
            | Event::Channel(cayenchat_irc_core::ChannelEvent::JoinedReplayed { channel }) => {
                self.key_join_succeeded(network, channel, cx);
            }
            Event::Roster(cayenchat_irc_core::RosterEvent::ChannelActivity {
                channel,
                kind: ChannelActivityKind::JoinFailed { bad_key, .. },
                ..
            }) if self.key_join_refused(network, channel, *bad_key, cx) => {
                self.apply_event(
                    network,
                    app::Event::JoinRefusedQuietly {
                        channel: channel.clone(),
                    },
                    cx,
                );
                return true;
            }
            _ => {}
        }
        false
    }

    /// Applies an event to the application state and does what it asks for.
    pub(crate) fn apply_event(&mut self, network: NetworkId, event: app::Event, cx: &mut App) {
        let context = EventContext {
            notifications: &self.notification_rules,
            window_active: self.window_active,
        };
        let effects = self.conversation_ids.apply_event(
            &mut self.state,
            network,
            event,
            &context,
            &mut |_| {},
        );
        for effect in effects {
            self.run_effect(network, effect, cx);
        }
    }

    fn run_effect(&mut self, network: NetworkId, effect: Effect, cx: &mut App) {
        match effect {
            Effect::Received(received) => self.announce(network, received),
            Effect::Log(line) => self.write_log_line(network, line),
            Effect::OwnMessage(message) => self.log_own_message(network, message),
            Effect::ReleaseOwnMessage {
                local_id,
                text,
                action,
                server_time,
            } => self.release_own_message(
                network,
                local_id,
                text.as_deref(),
                action.as_deref(),
                server_time,
            ),
            Effect::DropOwnMessage { local_id } => self.drop_own_message(network, local_id),
            Effect::DropOwnMessages => self.drop_own_messages(network),
            Effect::MembersChanged(id) => self.retain_chosen_members(network, id, cx),
            Effect::Parted(id) => self.member_list.update(cx, |list, _| {
                if list.selection.forget_conversation(id) {
                    list.selection_revision = list.selection_revision.wrapping_add(1);
                }
            }),
            Effect::JoinSelected(id) => self.join_selected = Some(id),
        }
    }

    pub(crate) fn write_log_line(&self, network: NetworkId, line: LogLine) {
        let scope = if line.private {
            Scope::Private
        } else {
            Scope::Channel
        };
        let kind = match line.kind {
            NoteKind::Text(kind) => {
                self.log_message(
                    network,
                    scope,
                    &line.conversation,
                    &line.nick,
                    &line.body,
                    kind,
                    line.time,
                );
                return;
            }
            NoteKind::Join => LogKind::Join,
            NoteKind::Part => LogKind::Part,
            NoteKind::Quit => LogKind::Quit,
            NoteKind::Nick => LogKind::Nick,
            NoteKind::Kick => LogKind::Kick,
            NoteKind::Mode => LogKind::Mode,
            NoteKind::Topic => LogKind::Topic,
        };
        self.log_event(
            network,
            scope,
            &line.conversation,
            kind,
            &line.nick,
            &line.body,
            line.time,
        );
    }

    /// Logs a received message and shows its desktop notification.
    fn announce(&mut self, network: NetworkId, received: Received) {
        if received.log {
            let (scope, conversation) = match &received.channel {
                Some(channel) => (Scope::Channel, channel),
                None => (Scope::Private, &received.sender),
            };
            self.log_message(
                network,
                scope,
                conversation,
                &received.sender,
                &received.text,
                received.kind,
                received.server_time,
            );
        }
        if let Some(trigger) = received.notify {
            self.notify_message(trigger, &received);
        }
    }

    /// Our line is logged once the server's echo confirms it, or at once
    /// when the server sends none.
    fn log_own_message(&mut self, network: NetworkId, message: OwnMessage) {
        let scope = if message.private {
            Scope::Private
        } else {
            Scope::Channel
        };
        let record = self.own_message_record(
            network,
            scope,
            &message.conversation,
            &message.own_nickname,
            &message.text,
            message.notice,
            message.action.as_deref(),
        );
        match (message.local_id, record) {
            (Some(local_id), Some(record)) => self.hold_own_message(network, local_id, record),
            (None, record) => self.write_own_message(record),
            _ => {}
        }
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
    ) -> Incoming {
        let (kind, shown) = received_kind(&text, notice);
        // NOTICE is displayed, but never runs normal chat attention rules.
        let found = if kind.is_notice() {
            Found::default()
        } else {
            self.find_mentions(network, &sender, shown)
        };
        // Only an action's own text is a part of what arrived.
        let action = (shown.len() != text.len()).then(|| shown.to_owned());
        Incoming {
            sender,
            text: action.unwrap_or(text),
            kind,
            meta: MessageMeta {
                highlights: found.ranges,
                ..irc_message_meta(server_time, msgid, account, event_provenance(replayed))
            },
            mentioned: found.mentioned,
            keyword: found.keyword,
        }
    }

    pub(crate) fn handle_event(
        &mut self,
        network: NetworkId,
        event: Event,
        cx: &mut Context<Self>,
    ) {
        let avatar_event = matches!(
            event,
            Event::Metadata(
                cayenchat_irc_core::MetadataEvent::UserAvatar { .. }
                    | cayenchat_irc_core::MetadataEvent::PeerAvatar { .. }
                    | cayenchat_irc_core::MetadataEvent::AvatarMoved { .. }
                    | cayenchat_irc_core::MetadataEvent::AvatarsReset
            )
        );
        let member_avatar_changed = self.member_list.read_with(cx, |list, _| {
            list.avatar_event_affects(self, network, &event)
        });
        let log_avatar_changed = self.log_avatar_event_affects(network, &event);
        if let Some(event) = self.translate_event(network, event, cx) {
            self.apply_event(network, event, cx);
            if avatar_event && self.avatars_shown(network) && log_avatar_changed {
                self.redraw_channel_log(cx);
            }
            if member_avatar_changed {
                self.member_list.update(cx, |list, _| {
                    list.avatar_revision = list.avatar_revision.wrapping_add(1);
                });
            }
            let member_list_changed = if avatar_event {
                member_avatar_changed
            } else {
                self.member_list
                    .read_with(cx, |list, _| list.needs_redraw(self))
            };
            if member_list_changed {
                App::notify(cx, self.member_list.entity_id());
            }
        }
    }

    fn log_avatar_event_affects(&self, network: NetworkId, event: &Event) -> bool {
        let Some(channel) = self.state.selected_channel() else {
            return false;
        };
        if channel.network != network || !self.avatars_shown(network) {
            return false;
        }
        let mapping = self.state.name_rule(network);
        let matches_sender = |nickname: &str| {
            self.avatars
                .pane_shows_nickname(avatars::Pane::ChannelLog, mapping, nickname)
        };
        match event {
            Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar { nickname, .. })
            | Event::Metadata(cayenchat_irc_core::MetadataEvent::PeerAvatar { nickname, .. }) => {
                matches_sender(nickname)
            }
            Event::Metadata(cayenchat_irc_core::MetadataEvent::AvatarMoved { from, to }) => {
                matches_sender(from) || matches_sender(to)
            }
            Event::Metadata(cayenchat_irc_core::MetadataEvent::AvatarsReset) => self
                .avatars
                .pane_has_avatar_sources(avatars::Pane::ChannelLog),
            _ => false,
        }
    }

    /// The application event an IRC event stands for; `None` when this
    /// window has dealt with it by itself.
    fn translate_event(
        &mut self,
        network: NetworkId,
        event: Event,
        cx: &mut Context<Self>,
    ) -> Option<app::Event> {
        match event {
            Event::Connection(event) => self.connection_event(network, event, cx),
            Event::Channel(event) => self.channel_event(network, event),
            Event::Roster(event) => self.roster_event(event),
            Event::Message(event) => self.message_event(network, event),
            Event::History(event) => self.history_event(network, event),
            Event::Metadata(event) => self.metadata_event(network, event),
            Event::Diagnostic(event) => self.diagnostic_event(network, event, cx),
            Event::Whois(cayenchat_irc_core::WhoisEvent::Whois(info)) => {
                self.whois_event(network, info, cx);
                None
            }
        }
    }

    fn diagnostic_event(
        &mut self,
        network: NetworkId,
        event: cayenchat_irc_core::DiagnosticEvent,
        cx: &mut Context<Self>,
    ) -> Option<app::Event> {
        Some(match event {
            cayenchat_irc_core::DiagnosticEvent::Diagnostic {
                elapsed, message, ..
            } => app::Event::Diagnostic(session::stage_line(Some(elapsed), &message)),
            cayenchat_irc_core::DiagnosticEvent::Wire {
                direction, line, ..
            } => {
                let arrow = match direction {
                    WireDirection::Sent => "→",
                    WireDirection::Received => "←",
                };
                app::Event::Diagnostic(format!("{arrow} {line}"))
            }
            cayenchat_irc_core::DiagnosticEvent::ServerLine(line) => app::Event::ServerNotice(line),
            cayenchat_irc_core::DiagnosticEvent::SendFailed { command, reason } => {
                let key = if command {
                    Key::EventCommandFailed
                } else {
                    Key::EventSendFailed
                };
                let reason = failure_reason::localized(&self.i18n, reason);
                app::Event::ServerNotice(self.i18n.format(key, &[("reason", &reason)]))
            }
            cayenchat_irc_core::DiagnosticEvent::CommandRejected {
                code,
                command,
                reason,
            } => {
                self.server_rejected(network, code, command, reason, cx);
                return None;
            }
            cayenchat_irc_core::DiagnosticEvent::CtcpLine(line) => app::Event::SystemNotice(line),
        })
    }

    fn connection_event(
        &mut self,
        network: NetworkId,
        event: cayenchat_irc_core::ConnectionEvent,
        cx: &mut Context<Self>,
    ) -> Option<app::Event> {
        use cayenchat_irc_core::ConnectionEvent as E;

        Some(match event {
            E::NameRule(rule) => app::Event::NameRule(rule),
            E::FileHost(endpoint) => {
                if let Some(session) = self.sessions.get_mut(&network) {
                    session.filehost = endpoint;
                }
                return None;
            }
            E::TransportConnected => {
                if let Some(session) = self.sessions.get_mut(&network) {
                    session.lifecycle.transport_up();
                    session.filehost = None;
                }
                // A new connection compares names as RFC 1459 until the
                // server advertises otherwise.
                app::Event::SigningIn {
                    name_rule: CaseMapping::default().rule(),
                    line: self.i18n.text(Key::EventTransportConnected),
                }
            }
            E::Registered { nickname } => {
                if let Some(session) = self.sessions.get_mut(&network) {
                    session.lifecycle.registered();
                    session.disconnected_at = None;
                }
                app::Event::Online {
                    line: self.i18n.event_registered(&nickname),
                    nickname,
                }
            }
            E::NickChanged { nickname } => app::Event::NickChanged {
                line: self.i18n.event_nick_changed(&nickname),
                nickname,
            },
            E::RealNameChanged { realname } => {
                app::Event::ServerNotice(self.i18n.event_realname_changed(&realname))
            }
            E::RealNameFailed(failure) => app::Event::ServerNotice(match failure {
                RealNameFailure::Unsupported => self.i18n.text(Key::EventRealnameUnsupported),
                RealNameFailure::Busy => self.i18n.text(Key::EventRealnameBusy),
                RealNameFailure::Rejected(reason) => {
                    let reason = failure_reason::localized(&self.i18n, reason);
                    self.i18n.event_realname_rejected(&reason)
                }
            }),
            E::NicknameRejected { nickname } => {
                app::Event::ServerNotice(self.i18n.event_nick_rejected(&nickname))
            }
            E::Disconnected(reason) | E::Closed(reason) => {
                self.connection_ended(network, reason, false, cx);
                return None;
            }
            E::Refused(reason) => {
                self.connection_ended(network, reason, true, cx);
                return None;
            }
        })
    }

    fn connection_ended(
        &mut self,
        network: NetworkId,
        reason: String,
        refused: bool,
        cx: &mut Context<Self>,
    ) {
        // Only a refusal (no automatic reconnect) needs the user; a
        // connection that ended by itself is reconnected and logged.
        // A refused password is answered by its dialog instead.
        let announce = refused && connect_auth::Refusal::of(&reason, false).is_none();
        // A refused key has no dialog to ask again; the error says what to check.
        let reason = if reason == cayenchat_irc_core::SASL_KEY_REFUSED {
            self.i18n.text(Key::SaslKeyRefused)
        } else {
            reason
        };
        self.apply_event(network, app::Event::SessionEnded, cx);
        let selected_dm = self.state.selected_channel().is_some_and(|channel| {
            channel.network == network && channel.is_private() && self.avatars_shown(network)
        });
        if selected_dm {
            self.member_list.update(cx, |list, _| {
                list.avatar_revision = list.avatar_revision.wrapping_add(1);
            });
            App::notify(cx, self.member_list.entity_id());
        }
        if let Some(session) = self.sessions.get_mut(&network) {
            session.filehost = None;
        }
        self.update_own_avatar(network, OwnAvatar::connection_ended);
        self.record_disconnect(network, reason, announce, cx);
    }

    fn channel_event(
        &mut self,
        network: NetworkId,
        event: cayenchat_irc_core::ChannelEvent,
    ) -> Option<app::Event> {
        use cayenchat_irc_core::ChannelEvent as E;

        Some(match event {
            E::Joined { channel } => app::Event::Joined {
                line: self.i18n.event_joined(&channel),
                channel,
                replayed: false,
            },
            E::JoinedReplayed { channel } => app::Event::Joined {
                line: self.i18n.event_joined(&channel),
                channel,
                replayed: true,
            },
            E::ChannelModes { channel, label } => app::Event::ChannelModes { channel, label },
            E::OpRegain { channel, status } => {
                let key = match status {
                    OpRegainStatus::Rejoining => Key::EventOpRegainRejoining,
                    OpRegainStatus::Regained { modes, topic } => match (modes, topic) {
                        (true, true) => Key::EventOpRegainedModesTopic,
                        (true, false) => Key::EventOpRegainedModes,
                        (false, true) => Key::EventOpRegainedTopic,
                        (false, false) => Key::EventOpRegained,
                    },
                    OpRegainStatus::RestoreFailed { modes, topic } => match (modes, topic) {
                        (true, true) => Key::EventOpRestoreFailedModesTopic,
                        (true, false) => Key::EventOpRestoreFailedModes,
                        _ => Key::EventOpRestoreFailedTopic,
                    },
                    OpRegainStatus::TopicTooLong => Key::EventOpTopicTooLong,
                    OpRegainStatus::NotRegained => Key::EventOpNotRegained,
                    OpRegainStatus::RejoinFailed => Key::EventOpRejoinFailed,
                };
                app::Event::ServerNotice(self.i18n.format(key, &[("channel", &channel)]))
            }
            E::Parted { channel } => {
                let folded = self.state.name_rule(network).fold(&channel);
                if let Some(session) = self.sessions.get_mut(&network) {
                    session.pending_parts.remove(&folded);
                }
                app::Event::Parted {
                    line: self.i18n.event_parted(&channel),
                    channel,
                }
            }
            E::OwnParted {
                channel,
                actor,
                reason,
                server_time,
            } => {
                let folded = self.state.name_rule(network).fold(&channel);
                if let Some(session) = self.sessions.get_mut(&network) {
                    session.pending_parts.remove(&folded);
                }
                // What the log records is part of the fact; whether it is
                // written is decided where the line is written.
                let kind = ChannelActivityKind::Left { reason };
                let log = activity_log(&actor, &kind);
                app::Event::OwnParted {
                    line: self.i18n.event_parted(&channel),
                    activity: channel_activity_text(&actor, kind),
                    channel,
                    meta: MessageMeta::at(server_time),
                    log,
                }
            }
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

    fn roster_event(&self, event: cayenchat_irc_core::RosterEvent) -> Option<app::Event> {
        use cayenchat_irc_core::RosterEvent as E;

        Some(match event {
            E::ChannelActivity {
                channel,
                actor,
                kind,
                server_time,
                replayed,
            } => activity_event(channel, &actor, kind, server_time, replayed),
            E::UserNickChanged { from, to } => app::Event::UserNickChanged {
                line: format!("{from} is now known as {to}"),
                from,
                to,
            },
            E::UserQuit { nickname, reason } => app::Event::UserQuit {
                reason: reason.clone().unwrap_or_default(),
                line: channel_activity_text(&nickname, ChannelActivityKind::Quit { reason }),
                nickname,
            },
            E::Names { channel, users } => app::Event::Members {
                channel,
                members: users,
            },
            E::MemberJoined { channel, nickname } => app::Event::MemberJoined { channel, nickname },
            E::MemberLeft { channel, nickname } => app::Event::MemberLeft { channel, nickname },
            E::MemberRenamed { channel, from, to } => {
                app::Event::MemberRenamed { channel, from, to }
            }
            E::MemberRole { channel, member } => app::Event::MemberRole { channel, member },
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
        })
    }

    fn message_event(
        &self,
        network: NetworkId,
        event: cayenchat_irc_core::MessageEvent,
    ) -> Option<app::Event> {
        use cayenchat_irc_core::MessageEvent as E;

        Some(match event {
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
                message: self.incoming(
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
            } => app::Event::PrivateMessage(self.incoming(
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
                    meta: irc_message_meta(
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
                let place = if self.is_channel(network, &channel) {
                    Place::Channel
                } else if cayenchat_irc_core::valid_nickname(&channel) {
                    Place::Private
                } else {
                    Place::Elsewhere {
                        line: self.i18n.event_message_queued(&channel),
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
                meta: irc_message_meta(server_time, msgid.as_deref(), None, Provenance::Live),
            },
            E::OutgoingFailed { local_id, reason } => {
                let reason = failure_reason::localized(&self.i18n, reason);
                app::Event::OutgoingFailed {
                    local_id,
                    line: self.i18n.event_message_failed(&reason),
                }
            }
        })
    }

    fn history_event(
        &self,
        network: NetworkId,
        event: cayenchat_irc_core::HistoryEvent,
    ) -> Option<app::Event> {
        use cayenchat_irc_core::HistoryEvent as E;

        Some(match event {
            E::HistoryRequested { channel, resumed } => app::Event::HistoryRequested {
                channel: self.is_channel(network, &channel),
                name: channel,
                resumed,
            },
            E::HistoryLine {
                channel,
                request,
                message,
            } => {
                let is_channel = self.is_channel(network, &channel);
                let line = self
                    .history_lines(network, is_channel, vec![message])
                    .pop()?;
                app::Event::HistoryLine {
                    name: channel,
                    channel: is_channel,
                    request,
                    line: Box::new(line),
                }
            }
            E::ChannelHistory {
                channel,
                incomplete,
            } => app::Event::HistoryEnded {
                channel: self.is_channel(network, &channel),
                name: channel,
                gap_note: incomplete.then(|| HISTORY_GAP_NOTE.to_owned()),
            },
            E::HistoryAvailable(available) => app::Event::HistoryAvailable(available),
            // Older pages go above everything the log holds; the channel log
            // keeps its top row in place (`LogList::sync`).
            E::OlderChannelHistory {
                channel,
                request,
                status,
            } => app::Event::OlderHistoryEnded {
                channel,
                request,
                outcome: match status {
                    OlderHistoryStatus::Failed => OlderHistory::Failed,
                    OlderHistoryStatus::Beginning => OlderHistory::Beginning,
                    OlderHistoryStatus::More => OlderHistory::More,
                },
            },
        })
    }

    fn metadata_event(
        &mut self,
        network: NetworkId,
        event: cayenchat_irc_core::MetadataEvent,
    ) -> Option<app::Event> {
        use cayenchat_irc_core::MetadataEvent as E;

        Some(match event {
            E::UserAvatar { nickname, url } => app::Event::Avatar { nickname, url },
            E::PeerAvatar { nickname, url } => app::Event::PeerAvatar { nickname, url },
            E::AvatarMoved { from, to } => app::Event::AvatarMoved { from, to },
            E::AvatarsReset => {
                self.update_own_avatar(network, OwnAvatar::capability_lost);
                app::Event::AvatarsReset
            }
            // Our own avatar: shown on the IRCv3 settings tab only.
            E::MetadataReady => {
                self.update_own_avatar(network, OwnAvatar::set_ready);
                return None;
            }
            E::OwnAvatar { url, request } => {
                self.update_own_avatar(network, |own| own.reported(url, request));
                return None;
            }
            E::OwnAvatarFailed { request, failure } => {
                let failure = own_avatar_failure(failure);
                self.update_own_avatar(network, |own| own.failed(request, failure));
                return None;
            }
        })
    }

    fn whois_event(&mut self, network: NetworkId, info: Box<WhoisInfo>, cx: &mut Context<Self>) {
        let mut info = *info;
        // Live tracking fills what WHOIS did not report.
        if let Some(session) = self.state.session(network) {
            complete_whois(
                self.state.name_rule(network),
                &mut info,
                &session.user_accounts,
            );
        }
        let key = (network, self.state.name_rule(network).fold(&info.nickname));
        let requested = self
            .sessions
            .get_mut(&network)
            .is_some_and(|session| session.pending_whois.remove(&key.1));
        if requested && !info.found() && !self.whois_windows.contains_key(&key) {
            let message = self
                .i18n
                .format_nickname(Key::WhoisNotFound, &info.nickname);
            self.raise_error(Some(network), message, notices::Origin::User, cx);
        }
        if requested || self.whois_windows.contains_key(&key) {
            self.whois_replies.push((network, info, requested));
        }
    }
}
