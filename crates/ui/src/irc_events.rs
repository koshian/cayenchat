// SPDX-License-Identifier: GPL-3.0-only
//! The desktop adapter for IRC session events. Shared translation, app-state
//! application and persistence routing live in `cayenchat-runtime`; dialogs,
//! notifications and window effects stay here.

use super::*;
use cayenchat_app::events::{self as app, EventContext, Incoming, Received};
#[cfg(test)]
use cayenchat_app::events::{Effect, Place};

pub(crate) use cayenchat_runtime::ConversationIds;
use cayenchat_runtime::{events::DisconnectWording, session::SessionEnd};

use crate::conversation_log::LogSource;
use cayenchat_runtime::events::received_kind;

#[cfg(test)]
#[path = "irc_events/conversation_ids_tests.rs"]
mod conversation_ids_tests;

impl ChatWindow {
    /// Handles connection side effects that must happen before the event is
    /// translated and applied.
    pub(crate) fn handle_connection_batch_event(
        &mut self,
        network: NetworkId,
        event: &Event,
        cx: &mut Context<Self>,
    ) {
        use cayenchat_irc_core::ConnectionEvent as E;

        match event {
            Event::Connection(E::NicknameRejected { nickname }) => {
                self.show_nick_prompt(network, nickname.clone(), cx);
            }
            Event::Connection(E::Registered { .. }) => {
                self.nick_prompts.retain(|prompt| prompt.network != network);
                // Connected, so a password dialog left open is stale.
                self.credential_prompts
                    .retain(|prompt| prompt.network != network);
                self.start_key_tracking(network, cx);
            }
            _ => {}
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
            Event::Channel(cayenchat_irc_core::ChannelEvent::Joined { channel }) => {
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
        let effects = self.state.update(cx, |state, _| {
            cayenchat_runtime::events::apply_event(
                &mut self.conversation_ids,
                state,
                network,
                event,
                &context,
            )
        });
        self.run_effects(network, effects, cx);
    }

    /// Logs what the effects ask for, then does the rest of them here.
    fn run_effects(&mut self, network: NetworkId, effects: Vec<app::Effect>, cx: &mut App) {
        for effect in effects {
            let source = LogSource {
                ids: &self.conversation_ids,
                state: self.state.read(cx),
                servers: &self.saved.servers,
                profile_id: self
                    .sessions
                    .get(&network)
                    .map(|session| session.profile_id.as_str()),
            };
            self.conversation_logs.persist(&source, network, &effect);
            self.run_effect(network, effect, cx);
        }
    }

    fn run_effect(&mut self, network: NetworkId, effect: app::Effect, cx: &mut App) {
        match effect {
            app::Effect::Received(received) => self.announce(received),
            app::Effect::MembersChanged(id) => self.retain_chosen_members(network, id, cx),
            app::Effect::Parted(id) => self.member_list.update(cx, |list, _| {
                if list.selection.forget_conversation(id) {
                    list.selection_revision = list.selection_revision.wrapping_add(1);
                }
            }),
            app::Effect::JoinSelected { view, conversation } => {
                if view == cayenchat_app::ViewId::PRIMARY {
                    self.join_selected = Some(conversation);
                }
            }
            // Only for the conversation logs.
            app::Effect::Log(_)
            | app::Effect::OwnMessage(_)
            | app::Effect::ReleaseOwnMessage { .. }
            | app::Effect::DropOwnMessage { .. }
            | app::Effect::DropOwnMessages => {}
        }
    }

    /// Shows the desktop notification a received message asks for.
    fn announce(&mut self, received: Received) {
        if let Some(trigger) = received.notify {
            self.notify_message(trigger, &received);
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
        let affected = |pane| avatar_event && self.avatar_event_affects(pane, network, &event, cx);
        let member_avatar_changed = affected(avatars::Pane::MemberList);
        let log_avatar_changed = affected(avatars::Pane::ChannelLog);
        // Our own joins, parts and renames are facts with no words; the
        // server tab's note of each is the window's own wording.
        let own_note = match &event {
            Event::Channel(
                cayenchat_irc_core::ChannelEvent::OwnParted { channel, .. }
                | cayenchat_irc_core::ChannelEvent::Parted { channel },
            ) => Some(self.i18n.event_parted(channel)),
            Event::Channel(cayenchat_irc_core::ChannelEvent::Joined { channel }) => {
                Some(self.i18n.event_joined(channel))
            }
            Event::Connection(cayenchat_irc_core::ConnectionEvent::NickChanged { nickname }) => {
                Some(self.i18n.event_nick_changed(nickname))
            }
            _ => None,
        };
        if let Some(event) = self.translate_event(network, event, cx) {
            self.apply_event(network, event, cx);
            if let Some(note) = own_note {
                self.apply_event(network, app::Event::ServerNotice(note), cx);
            }
            if log_avatar_changed {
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
                self.member_list_needs_redraw(cx)
            };
            if member_list_changed {
                App::notify(cx, self.member_list.entity_id());
            }
        }
    }

    fn avatar_event_affects(
        &self,
        pane: avatars::Pane,
        network: NetworkId,
        event: &Event,
        cx: &App,
    ) -> bool {
        let state = self.state.read(cx);
        let Some(channel) = state.selected_channel() else {
            return false;
        };
        if channel.network != network || !self.avatars_shown(network) {
            return false;
        }
        let mapping = state.name_rule(network);
        let matches_sender = |nickname: &str| {
            self.avatars
                .rows
                .pane_shows_nickname(pane, mapping, nickname)
        };
        match event {
            Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar { nickname, .. })
            | Event::Metadata(cayenchat_irc_core::MetadataEvent::PeerAvatar { nickname, .. }) => {
                matches_sender(nickname)
            }
            Event::Metadata(cayenchat_irc_core::MetadataEvent::AvatarMoved { from, to }) => {
                matches_sender(from) || matches_sender(to)
            }
            Event::Metadata(cayenchat_irc_core::MetadataEvent::AvatarsReset) => {
                self.avatars.rows.pane_has_avatar_sources(pane)
            }
            _ => false,
        }
    }

    /// The application event an IRC event stands for; `None` when this
    /// window has dealt with it by itself.
    pub(crate) fn translate_event(
        &mut self,
        network: NetworkId,
        event: Event,
        cx: &mut Context<Self>,
    ) -> Option<app::Event> {
        match event {
            Event::Connection(event) => self.connection_event(network, event, cx),
            Event::Channel(event) => self.channel_event(network, event, cx),
            Event::Roster(event) => Some(cayenchat_runtime::events::translate_roster_event(event)),
            Event::Message(event) => Some(cayenchat_runtime::events::translate_message_event(
                network,
                event,
                &self.incoming_context(cx),
            )),
            Event::History(event) => cayenchat_runtime::events::translate_history_event(
                network,
                event,
                &self.incoming_context(cx),
            ),
            Event::Metadata(event) => self.metadata_event(network, event, cx),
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
        if let Some(session) = self.sessions.get_mut(&network) {
            session.observe_connection_event(&event);
        }
        if let Some(end) = SessionEnd::of(&event, self.server_password_used(network)) {
            self.connection_ended(network, end, cx);
            return None;
        }
        cayenchat_runtime::events::translate_connection_event(event, self)
    }

    pub(crate) fn server_password_used(&self, network: NetworkId) -> bool {
        self.sessions
            .get(&network)
            .is_some_and(|session| session.server_password_used)
    }

    fn connection_ended(&mut self, network: NetworkId, end: SessionEnd, cx: &mut Context<Self>) {
        // Only a refusal (no automatic reconnect) needs the user; a
        // connection that ended by itself is reconnected and logged.
        // A refused password is answered by its dialog instead.
        let announce = end.refused && end.password.is_none();
        // A refused key has no dialog to ask again; the error says what to check.
        let reason = if end.reason == cayenchat_irc_core::SASL_KEY_REFUSED {
            self.i18n.text(Key::SaslKeyRefused)
        } else {
            end.reason
        };
        let wording = self.disconnect_wording(reason);
        let line = wording.line.clone();
        let context = EventContext {
            notifications: &self.notification_rules,
            window_active: self.window_active,
        };
        let effects = self.state.update(cx, |state, _| {
            cayenchat_runtime::events::apply_session_end(
                &mut self.conversation_ids,
                state,
                network,
                wording,
                &context,
            )
        });
        self.run_effects(network, effects, cx);
        let selected_dm = self
            .state
            .read(cx)
            .selected_channel()
            .is_some_and(|channel| {
                channel.network == network && channel.is_private() && self.avatars_shown(network)
            });
        if selected_dm {
            self.member_list.update(cx, |list, _| {
                list.avatar_revision = list.avatar_revision.wrapping_add(1);
            });
            App::notify(cx, self.member_list.entity_id());
        }
        self.announce_disconnect(network, line, announce, cx);
    }

    pub(crate) fn disconnect_wording(&self, reason: String) -> DisconnectWording {
        let localized = failure_reason::localized(&self.i18n, reason.clone());
        DisconnectWording {
            line: self.i18n.status_disconnected(&localized),
            diagnostic_reason: reason,
            reason: localized,
        }
    }

    /// Raises the end of the selected server's connection as a notice when
    /// `announce`; another server's is shown in its tree row and log only.
    pub(crate) fn announce_disconnect(
        &mut self,
        network: NetworkId,
        line: String,
        announce: bool,
        cx: &mut Context<Self>,
    ) {
        if announce && self.selected_network_id(cx) == Some(network) {
            self.raise_error(Some(network), line, notices::Origin::Background, cx);
        }
    }

    fn channel_event(
        &mut self,
        network: NetworkId,
        event: cayenchat_irc_core::ChannelEvent,
        cx: &App,
    ) -> Option<app::Event> {
        if let Some(session) = self.sessions.get_mut(&network) {
            session.observe_channel_event(&event, self.state.read(cx).name_rule(network));
        }
        cayenchat_runtime::events::translate_channel_event(event, self)
    }

    pub(super) fn incoming_context<'a>(&'a self, cx: &'a App) -> IncomingContext<'a> {
        IncomingContext {
            state: self.state.read(cx),
            notification_rules: &self.notification_rules,
            sessions: &self.sessions,
            i18n: &self.i18n,
        }
    }

    fn metadata_event(
        &mut self,
        network: NetworkId,
        event: cayenchat_irc_core::MetadataEvent,
        cx: &mut Context<Self>,
    ) -> Option<app::Event> {
        use cayenchat_irc_core::MetadataEvent as E;

        Some(match event {
            E::UserAvatar { nickname, url } => {
                let route = cayenchat_irc_core::AvatarRoute::Metadata;
                self.note_avatar_answer(network, &nickname, route, url.as_deref(), cx);
                app::Event::Avatar { nickname, url }
            }
            E::PeerAvatar { nickname, url } => {
                let route = cayenchat_irc_core::AvatarRoute::Ctcp;
                self.note_avatar_answer(network, &nickname, route, url.as_deref(), cx);
                app::Event::PeerAvatar { nickname, url }
            }
            E::AvatarLookup {
                nickname,
                route,
                step,
            } => {
                self.note_avatar_step(network, &nickname, route, step, cx);
                return None;
            }
            E::AvatarLookupRenamed { from, to } => {
                self.note_avatar_rename(network, &from, &to, cx);
                return None;
            }
            E::AvatarMoved { from, to } => app::Event::AvatarMoved { from, to },
            E::AvatarsReset => {
                self.avatar_lookups
                    .update(cx, |lookups, _| lookups.set_metadata(network, false));
                self.update_own_avatar(network, OwnAvatar::capability_lost);
                app::Event::AvatarsReset
            }
            // Our own avatar: shown on the IRCv3 settings tab only.
            E::MetadataReady => {
                self.avatar_lookups
                    .update(cx, |lookups, _| lookups.set_metadata(network, true));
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
        let state = self.state.read(cx);
        let mut info = *info;
        // Live tracking fills what WHOIS did not report.
        if let Some(session) = state.session(network) {
            complete_whois(state.name_rule(network), &mut info, &session.user_accounts);
        }
        let key = (network, state.name_rule(network).fold(&info.nickname));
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

/// Borrow only what is needed to interpret live messages and history.
/// The borrow ends before the translated event is applied.
pub(super) struct IncomingContext<'a> {
    state: &'a AppState,
    notification_rules: &'a NotificationRules,
    sessions: &'a HashMap<NetworkId, ServerSession>,
    i18n: &'a Localizer,
}

impl IncomingContext<'_> {
    /// Whether `name` is a channel on `network`, by its server's
    /// `CHANTYPES`.
    fn is_channel(&self, network: NetworkId, name: &str) -> bool {
        self.sessions
            .get(&network)
            .and_then(|session| session.irc.as_ref())
            .map_or_else(
                || valid_channel(name),
                |connection| connection.is_channel(name),
            )
    }

    /// Mentions of our nickname and keywords in an incoming message, looked
    /// for in its text (the action's own text for a `/me`) without formatting
    /// codes. Our own lines have none; where a line came from does not matter.
    pub(super) fn find_mentions(&self, network: NetworkId, sender: &str, body: &str) -> Found {
        use cayenchat_irc_core::text::{mention_ranges, plain_ranges};

        let mapping = self.state.name_rule(network);
        if self.state.is_own_nickname(network, sender) {
            return Found::default();
        }
        let own = self.state.own_nickname(network);
        let keywords = &self.notification_rules.keywords;
        let (mut mentioned, mut keyword) = (false, false);
        let ranges = plain_ranges(body, |plain| {
            let mut ranges = own
                .map(|own| mention_ranges(mapping, plain, own))
                .unwrap_or_default();
            // A nickname inside a link is part of the address, not a mention.
            if !ranges.is_empty() {
                let links = cayenchat_app::links::find(plain);
                // Both lists ascend, so one forward sweep suffices.
                let mut next = 0;
                ranges.retain(|range| {
                    while next < links.len() && links[next].0.end <= range.start {
                        next += 1;
                    }
                    links
                        .get(next)
                        .is_none_or(|(link, _)| range.end <= link.start)
                });
            }
            // The excluded text is searched once for both kinds of match.
            let excluded = &self.notification_rules.exclude_keywords;
            let cuts = notifications::keyword_ranges(plain, excluded);
            let ranges = notifications::ranges_outside(ranges, &cuts);
            mentioned = !ranges.is_empty();
            let matches = notifications::keyword_ranges_outside(plain, keywords, &cuts);
            keyword = !matches.is_empty();
            let mut ranges = ranges;
            ranges.extend(matches);
            ranges.sort_by_key(|range| range.start);
            ranges
        });
        Found {
            mentioned,
            keyword,
            ranges,
        }
    }
}

impl cayenchat_runtime::events::MessageContext for IncomingContext<'_> {
    fn is_channel(&self, network: NetworkId, name: &str) -> bool {
        self.is_channel(network, name)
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

    fn queued_notice(&self, target: &str) -> String {
        self.i18n.event_message_queued(target)
    }

    fn failed_notice(&self, reason: String) -> String {
        let reason = failure_reason::localized(self.i18n, reason);
        self.i18n.event_message_failed(&reason)
    }
}

impl cayenchat_runtime::events::HistoryContext for IncomingContext<'_> {
    fn is_channel(&self, network: NetworkId, name: &str) -> bool {
        self.is_channel(network, name)
    }

    fn history_line(
        &self,
        network: NetworkId,
        channel: bool,
        message: HistoryMessage,
    ) -> Option<cayenchat_app::timeline::TimelineLine> {
        let (kind, shown) = received_kind(&message.text, message.notice);
        let found = if kind.is_notice() {
            Found::default()
        } else {
            self.find_mentions(network, &message.sender, shown)
        };
        let attention = self
            .notification_rules
            .attention(IncomingMessage {
                channel,
                notice: kind.is_notice(),
                from_self: self.state.is_own_nickname(network, &message.sender),
                mentioned: found.mentioned,
                keyword: found.keyword,
                replayed: true,
            })
            .is_some();
        let action = kind.is_action().then(|| shown.to_owned());
        Some(cayenchat_runtime::events::history_timeline_line(
            message,
            action,
            found.ranges,
            attention,
        ))
    }

    fn gap_note(&self) -> String {
        cayenchat_runtime::events::HISTORY_GAP_NOTE.to_owned()
    }
}

impl cayenchat_runtime::events::ConnectionContext for ChatWindow {
    fn transport_connected_line(&self) -> String {
        self.i18n.text(Key::EventTransportConnected)
    }

    fn registered_line(&self, nickname: &str) -> String {
        self.i18n.event_registered(nickname)
    }

    fn real_name_changed_line(&self, realname: &str) -> String {
        self.i18n.event_realname_changed(realname)
    }

    fn real_name_failed_line(&self, failure: RealNameFailure) -> String {
        match failure {
            RealNameFailure::Unsupported => self.i18n.text(Key::EventRealnameUnsupported),
            RealNameFailure::Busy => self.i18n.text(Key::EventRealnameBusy),
            RealNameFailure::Rejected(reason) => {
                let reason = failure_reason::localized(&self.i18n, reason);
                self.i18n.event_realname_rejected(&reason)
            }
        }
    }

    fn nickname_rejected_line(&self, nickname: &str) -> String {
        self.i18n.event_nick_rejected(nickname)
    }
}

impl cayenchat_runtime::events::ChannelContext for ChatWindow {
    fn op_regain_line(&self, channel: &str, status: OpRegainStatus) -> String {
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
        self.i18n.format(key, &[("channel", channel)])
    }
}
