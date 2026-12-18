// SPDX-License-Identifier: MPL-2.0
//! What a backend reports, applied to [`AppState`].
//!
//! A backend's adapter translates its protocol's events into [`Event`]:
//! it reads protocol syntax (CTCP, formatting codes, mentions), folds
//! nothing and writes the lines the user reads in the user's language.
//! [`AppState::apply`] updates conversations, logs, members and unread
//! marks and returns the [`Effect`]s only the host can carry out: it shows
//! no window, writes no file and starts no timer itself.

use std::{
    collections::{HashMap, HashSet},
    time::SystemTime,
};

use cayenchat_model::{
    ConversationId, ConversationKind, Member, NetworkId, Provenance, names::NameRule,
};

use crate::{
    AppState, Command, ConnectionStatus, Kind, MessageMeta, Missing, Selection, Unread,
    notice_marked,
    notifications::{IncomingMessage, NotificationRules, Trigger},
    timeline::TimelineLine,
};

/// Channels asked to be joined and not answered yet that are remembered.
const MAX_PENDING_JOINS: usize = 32;
/// Sent messages waiting for the server's confirmation that are remembered.
const MAX_PENDING_SENDS: usize = 64;
/// Our nickname where the backend has not said it.
const UNKNOWN_NICKNAME: &str = "me";

/// Something that happened on one network.
#[derive(Clone, Debug)]
pub enum Event {
    /// A connection diagnostic for the server log.
    Diagnostic(String),
    /// A line of the server log.
    ServerNotice(String),
    /// A server log line that the combined log shows too.
    SystemNotice(String),
    /// How the network compares names from now on.
    NameRule(NameRule),
    /// The adapter's identity for a conversation, before an event refers to
    /// it. Every subscriber applies this same ID instead of allocating locally.
    ConversationIdentified {
        id: ConversationId,
        name: String,
        kind: ConversationKind,
    },
    /// The transport is up and the sign-in starts, comparing names by
    /// `name_rule` until the server says otherwise.
    SigningIn {
        name_rule: NameRule,
        line: String,
    },
    Online {
        nickname: String,
        line: String,
    },
    /// What was tied to the connection that ended: sent messages that were
    /// never confirmed, what was known about users, their avatars.
    SessionEnded,
    /// The network is disconnected. `reason` and `line` are what the user
    /// reads; `diagnostic` is logged before them.
    Disconnected {
        diagnostic: String,
        reason: String,
        line: String,
    },
    /// We joined `channel`. A `replayed` join is history and confirms no
    /// join the user asked for.
    Joined {
        channel: String,
        replayed: bool,
        line: String,
    },
    /// A JOIN resolved by the adapter to the channel the server accepted.
    ConversationJoined {
        conversation: Option<ConversationId>,
        channel: String,
        replayed: bool,
        line: String,
    },
    /// A channel update resolved by the adapter. The state update is applied
    /// to this conversation ID without consulting its folded name index.
    ConversationChannelUpdate {
        conversation: Option<ConversationId>,
        channel: String,
        update: Box<Event>,
    },
    /// A join was refused and the host answers it itself: nothing is logged.
    JoinRefusedQuietly {
        channel: String,
    },
    Parted {
        channel: String,
        line: String,
    },
    /// Our own departure and its channel activity, kept atomic across servers.
    OwnParted {
        channel: String,
        line: String,
        activity: String,
        meta: MessageMeta,
        log: Vec<ActivityLog>,
    },
    ChannelModes {
        channel: String,
        label: String,
    },
    /// Our own nickname changed.
    NickChanged {
        nickname: String,
        line: String,
    },
    ChannelMessage {
        channel: String,
        message: Incoming,
    },
    /// A channel message resolved by the backend adapter. Subscribers apply
    /// it to this ID without resolving the channel name again. `None` means
    /// the server log is the only safe destination.
    ConversationChannelMessage {
        conversation: Option<ConversationId>,
        channel: String,
        message: Incoming,
    },
    /// A message another user sent to us.
    PrivateMessage(Incoming),
    /// A private message whose conversation was resolved by the backend
    /// adapter. Subscribers apply it to this ID without resolving the name;
    /// `None` keeps it in the server log.
    ConversationPrivateMessage {
        conversation: Option<ConversationId>,
        message: Incoming,
    },
    /// A message of ours to `target`, sent from somewhere else.
    OwnPrivateMessage {
        target: String,
        text: String,
        kind: Kind,
        meta: MessageMeta,
    },
    /// An echoed private message resolved by the backend adapter. `None`
    /// keeps the echo in the server log when no conversation can be created.
    ConversationOwnPrivateMessage {
        conversation: Option<ConversationId>,
        target: String,
        text: String,
        kind: Kind,
        meta: MessageMeta,
    },
    /// A join, part, mode change… in a channel.
    ChannelActivity {
        channel: String,
        text: String,
        level: ActivityLevel,
        meta: MessageMeta,
        /// What a conversation log records for it, when it records anything.
        log: Vec<ActivityLog>,
    },
    /// Another user changed nickname. `line` is noted in a private
    /// conversation with them.
    UserNickChanged {
        from: String,
        to: String,
        line: String,
    },
    /// A nickname change resolved to its existing conversation by the
    /// backend adapter.
    ConversationNickChanged {
        conversation: ConversationId,
        from: String,
        to: String,
        line: String,
    },
    UserQuit {
        nickname: String,
        /// The reason they gave, for the conversation log.
        reason: String,
        line: String,
    },
    /// A quit resolved by the backend adapter to a private conversation.
    ConversationUserQuit {
        conversation: ConversationId,
        nickname: String,
        reason: String,
        line: String,
    },
    Members {
        channel: String,
        members: Vec<Member>,
    },
    MemberJoined {
        channel: String,
        nickname: String,
    },
    MemberLeft {
        channel: String,
        nickname: String,
    },
    MemberRenamed {
        channel: String,
        from: String,
        to: String,
    },
    MemberRole {
        channel: String,
        member: Member,
    },
    Topic {
        channel: String,
        topic: String,
        changed_by: Option<String>,
        server_time: Option<SystemTime>,
    },
    /// History of `name` was asked for: all recent lines, or with `resumed`
    /// the ones missed while disconnected.
    HistoryRequested {
        name: String,
        channel: bool,
        resumed: bool,
    },
    /// A history request resolved by the backend adapter to its conversation.
    ConversationHistoryRequested {
        conversation: ConversationId,
        resumed: bool,
    },
    /// One line of the answer; `request` is the older-page request it
    /// answers.
    HistoryLine {
        name: String,
        channel: bool,
        request: Option<u64>,
        line: Box<TimelineLine>,
    },
    /// The recent lines of `name` are complete.
    HistoryEnded {
        name: String,
        channel: bool,
        gap_note: Option<String>,
    },
    /// A history line resolved by the adapter to the conversation that
    /// started the request. `request` identifies an older-page request.
    ConversationHistoryLine {
        conversation: ConversationId,
        request: Option<u64>,
        line: Box<TimelineLine>,
    },
    /// Completion of a history request, pinned to its original conversation.
    ConversationHistoryEnded {
        conversation: ConversationId,
        gap_note: Option<String>,
    },
    HistoryAvailable(bool),
    OlderHistoryEnded {
        channel: String,
        request: u64,
        outcome: OlderHistory,
    },
    /// A message of ours was queued for `target`.
    OutgoingAccepted {
        /// Set when the server's confirmation follows.
        local_id: Option<u64>,
        target: String,
        place: Place,
        text: String,
        notice: bool,
        /// The text of a `/me` action, which `text` only describes.
        action: Option<String>,
    },
    /// A send accepted by the backend, pinned to its resolved row. `None`
    /// keeps it in the server log when no conversation can be created.
    ConversationOutgoingAccepted {
        conversation: Option<ConversationId>,
        place: Place,
        local_id: Option<u64>,
        target: String,
        text: String,
        notice: bool,
        action: Option<String>,
    },
    OutgoingConfirmed {
        local_id: u64,
        text: Option<String>,
        action: Option<String>,
        meta: MessageMeta,
    },
    OutgoingFailed {
        local_id: u64,
        line: String,
    },
    /// What is known about a user we share a channel with.
    UserAccount {
        nickname: String,
        account: Option<String>,
        realname: Option<String>,
    },
    UserAccountForgotten {
        nickname: String,
    },
    Avatar {
        nickname: String,
        url: Option<String>,
    },
    /// An avatar another client told us about, kept by name.
    PeerAvatar {
        nickname: String,
        url: Option<String>,
    },
    AvatarMoved {
        from: String,
        to: String,
    },
    AvatarsReset,
}

/// A message from someone else, as the adapter read it.
#[derive(Clone, Debug)]
pub struct Incoming {
    pub sender: String,
    /// What is shown: of a `/me` action, its own text.
    pub text: String,
    pub kind: Kind,
    /// Its time, identity, provenance and the ranges to highlight.
    pub meta: MessageMeta,
    /// It mentions our nickname, as the protocol defines a mention.
    pub mentioned: bool,
    /// It contains one of the user's keywords.
    pub keyword: bool,
}

/// How much attention a line of channel activity needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityLevel {
    Note,
    /// Something not to be missed, such as being kicked.
    Alert,
    /// A join was refused.
    JoinFailed,
}

/// Where a message of ours went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Channel,
    Private,
    /// Neither: the server log notes it with `line`.
    Elsewhere {
        line: String,
    },
}

/// How an older history page ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OlderHistory {
    Failed,
    More,
    /// There is nothing older.
    Beginning,
}

/// What a conversation log records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogKind {
    Text(Kind),
    Join,
    Part,
    Quit,
    Nick,
    Kick,
    Mode,
    Topic,
}

/// One record a channel activity adds to the conversation log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityLog {
    pub kind: LogKind,
    pub nick: String,
    pub body: String,
}

/// A line for the conversation log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub private: bool,
    /// The channel or peer, as the server wrote it.
    pub conversation: String,
    pub kind: LogKind,
    pub nick: String,
    /// The text, formatting codes included.
    pub body: String,
    pub time: Option<SystemTime>,
}

/// A message received just now that the host may have to record or
/// announce.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    /// `None` for a private message.
    pub channel: Option<String>,
    pub sender: String,
    pub text: String,
    pub kind: Kind,
    pub server_time: Option<SystemTime>,
    /// Write it to the conversation log.
    pub log: bool,
    /// Show a desktop notification for this reason.
    pub notify: Option<Trigger>,
}

/// A message of ours to record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnMessage {
    /// Record it only when the server confirms it.
    pub local_id: Option<u64>,
    pub private: bool,
    pub conversation: String,
    pub own_nickname: String,
    pub text: String,
    pub notice: bool,
    pub action: Option<String>,
}

/// What the host has to do after an event, in the order given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Received(Received),
    Log(LogLine),
    OwnMessage(OwnMessage),
    /// The server confirmed a held message of ours; `text` or `action` is
    /// set when it changed it.
    ReleaseOwnMessage {
        local_id: u64,
        text: Option<String>,
        action: Option<String>,
        server_time: Option<SystemTime>,
    },
    DropOwnMessage {
        local_id: u64,
    },
    DropOwnMessages,
    /// Members left the conversation's list or were renamed.
    MembersChanged(ConversationId),
    /// We left the conversation's channel.
    Parted(ConversationId),
    /// A join the user typed was confirmed and its channel selected.
    JoinSelected(ConversationId),
}

/// What of the host's situation decides an event's effects.
#[derive(Clone, Copy, Debug)]
pub struct EventContext<'a> {
    pub notifications: &'a NotificationRules,
    /// The user has the window that shows the selection in front of them.
    pub window_active: bool,
}

/// What a typed join waits for before it selects a channel. Only the user's
/// own join creates one; auto-joins, rejoins and replayed history never do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinSwitch {
    /// Folded channels still waiting for our join.
    pub channels: HashSet<String>,
    /// The selection this request left or set. Anything else means the user
    /// chose a view meanwhile, which a join must not override.
    pub expected: Selection,
}

/// What events of one network depend on besides its conversations.
#[derive(Clone, Debug, Default)]
pub struct NetworkSession {
    pub own_nickname: Option<String>,
    /// Services account and real name of the users we share a channel with,
    /// by folded nickname. The backend bounds it and reports removals.
    pub user_accounts: HashMap<String, (Option<String>, Option<String>)>,
    /// Folded channels we asked to join and have no answer for yet,
    /// bounded, so a refusal of a new channel can be shown.
    pub pending_joins: HashSet<String>,
    pub join_switch: Option<JoinSwitch>,
    /// Our messages waiting for the server's confirmation, by the
    /// backend's id: the conversation, the line's sequence and its kind.
    pub pending_sends: HashMap<u64, (ConversationId, u64, Kind)>,
}

impl AppState {
    pub fn session(&self, network: NetworkId) -> Option<&NetworkSession> {
        self.sessions.get(&network)
    }

    fn session_mut(&mut self, network: NetworkId) -> &mut NetworkSession {
        self.sessions.entry(network).or_default()
    }

    /// Forgets what belonged to `network`'s previous connection.
    pub fn connection_starting(&mut self, network: NetworkId) {
        let session = self.session_mut(network);
        session.pending_sends.clear();
        session.user_accounts.clear();
    }

    pub fn own_nickname(&self, network: NetworkId) -> Option<&str> {
        self.session(network)?.own_nickname.as_deref()
    }

    pub fn set_own_nickname(&mut self, network: NetworkId, nickname: String) {
        self.session_mut(network).own_nickname = Some(nickname);
    }

    pub fn is_own_nickname(&self, network: NetworkId, nickname: &str) -> bool {
        self.own_nickname(network)
            .is_some_and(|own| self.name_rule(network).same(own, nickname))
    }

    /// A join of `channel` was asked for.
    pub fn expect_join(&mut self, network: NetworkId, channel: &str) {
        let folded = self.name_rule(network).fold(channel);
        let pending = &mut self.session_mut(network).pending_joins;
        if pending.len() >= MAX_PENDING_JOINS {
            pending.clear();
        }
        pending.insert(folded);
    }

    pub fn join_expected(&self, network: NetworkId, channel: &str) -> bool {
        let folded = self.name_rule(network).fold(channel);
        self.session(network)
            .is_some_and(|session| session.pending_joins.contains(&folded))
    }

    pub fn set_join_switch(&mut self, network: NetworkId, switch: Option<JoinSwitch>) {
        self.session_mut(network).join_switch = switch;
    }

    /// The channel log lines for our own quit from every channel we are in.
    /// Take them before the status changes, while the channels still count
    /// as joined.
    pub fn own_quit_lines(
        &self,
        network: NetworkId,
        reason: &str,
    ) -> impl Iterator<Item = LogLine> {
        let own = self.own_nickname(network);
        self.conversations
            .iter()
            .filter(move |conversation| {
                conversation.network == network
                    && !conversation.is_private()
                    && self.is_active_channel(conversation.id)
            })
            .filter_map(move |conversation| {
                Some(LogLine {
                    private: false,
                    conversation: conversation.name.clone(),
                    kind: LogKind::Quit,
                    nick: own?.to_owned(),
                    body: reason.to_owned(),
                    time: None,
                })
            })
    }

    /// What follows our own departure from the channel `id`, whose
    /// membership the caller already ended: the activity and log lines.
    #[allow(clippy::too_many_arguments)]
    fn own_parted_for(
        &mut self,
        id: ConversationId,
        channel: &str,
        activity: String,
        meta: MessageMeta,
        log: Vec<ActivityLog>,
        effects: &mut Vec<Effect>,
    ) {
        effects.push(Effect::Parted(id));
        let time = meta.server_time;
        effects.extend(log.into_iter().map(|entry| {
            Effect::Log(LogLine {
                private: false,
                conversation: channel.to_owned(),
                kind: entry.kind,
                nick: entry.nick,
                body: entry.body,
                time,
            })
        }));
        self.append_to_conversation(
            id,
            crate::new_message(String::new(), activity, crate::Line::Activity, meta),
        );
    }

    /// Records channel activity for `activity_id`, the conversation the
    /// caller resolved (none when the channel is unknown).
    fn channel_activity_for(
        &mut self,
        network: NetworkId,
        activity_id: Option<ConversationId>,
        resolved_by_adapter: bool,
        activity: (String, String, ActivityLevel, MessageMeta, Vec<ActivityLog>),
        effects: &mut Vec<Effect>,
    ) {
        let (channel, text, level, meta, log) = activity;
        if activity_id.is_some() {
            let time = meta.server_time;
            effects.extend(log.into_iter().map(|entry| {
                Effect::Log(LogLine {
                    private: false,
                    conversation: channel.clone(),
                    kind: entry.kind,
                    nick: entry.nick,
                    body: entry.body,
                    time,
                })
            }));
        }
        let requested = level == ActivityLevel::JoinFailed && self.join_refused(network, &channel);
        if requested {
            if let Some(id) = activity_id.filter(|id| self.channel_is(network, *id)) {
                self.append_requested_join_alert_for(network, id, text, meta);
            } else if !resolved_by_adapter {
                self.append_requested_join_alert_at(network, &channel, text, meta);
            } else {
                self.append_server_message_at(network, text, meta);
            }
        } else if level == ActivityLevel::Note {
            if let Some(id) = activity_id {
                self.append_to_conversation(
                    id,
                    crate::new_message(String::new(), text, crate::Line::Activity, meta),
                );
            }
        } else if let Some(id) = activity_id {
            self.append_to_conversation(
                id,
                crate::new_message(String::new(), text, crate::Line::Alert, meta),
            );
        }
    }

    /// Applies `event` of `network` and returns what the host has to do.
    pub fn apply(
        &mut self,
        network: NetworkId,
        event: Event,
        context: &EventContext,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        match event {
            Event::Diagnostic(line) => self.append_diagnostic_message(network, line),
            Event::ServerNotice(line) => self.append_server_message(network, line),
            Event::SystemNotice(line) => self.append_system_message(network, line),
            Event::NameRule(rule) => self.set_name_rule(network, rule),
            Event::ConversationIdentified { id, name, kind } => match kind {
                ConversationKind::Channel => {
                    self.ensure_channel_with_id(network, &name, id);
                }
                ConversationKind::Private { peer_key } => {
                    self.adopt_private_with_id(network, &peer_key, &name, id);
                }
            },
            Event::SigningIn { name_rule, line } => {
                self.set_name_rule(network, name_rule);
                self.set_status(network, ConnectionStatus::SigningIn);
                self.append_server_message(network, line);
            }
            Event::Online { nickname, line } => {
                // A new connection: nobody's avatar is known yet, and joins
                // answered on it are not typed ones.
                self.end_avatars(network);
                let session = self.session_mut(network);
                session.own_nickname = Some(nickname);
                session.join_switch = None;
                self.set_status(network, ConnectionStatus::Online);
                self.append_server_message(network, line);
            }
            Event::SessionEnded => {
                // What the server never confirmed is shown as not delivered.
                effects.push(Effect::DropOwnMessages);
                let session = self.session_mut(network);
                session.user_accounts.clear();
                let unconfirmed: Vec<_> = session.pending_sends.drain().collect();
                for (_, (id, sequence, _)) in unconfirmed {
                    self.fail_message(id, sequence);
                }
                self.end_avatars(network);
            }
            Event::Disconnected {
                diagnostic,
                reason,
                line,
            } => {
                self.append_diagnostic_message(network, diagnostic);
                // Only a lost registered connection marks the conversations;
                // failed retries would repeat the line in every log.
                let was_online = self.is_online(network);
                if was_online {
                    effects.extend(self.own_quit_lines(network, &reason).map(Effect::Log));
                }
                self.set_status(network, ConnectionStatus::Disconnected(reason));
                if was_online {
                    self.append_network_activity(network, &line);
                }
                self.append_server_message(network, line);
            }
            Event::Joined {
                channel,
                replayed,
                line,
            } => {
                let folded = self.name_rule(network).fold(&channel);
                self.session_mut(network).pending_joins.remove(&folded);
                self.joined_channel(network, &channel);
                if !replayed {
                    self.join_confirmed(network, &channel, &mut effects);
                }
                self.append_server_message(network, line);
            }
            Event::ConversationJoined {
                conversation,
                channel,
                replayed,
                line,
            } => {
                let folded = self.name_rule(network).fold(&channel);
                self.session_mut(network).pending_joins.remove(&folded);
                if let Some(id) = conversation
                    && self.joined_channel_with_id(network, id)
                    && !replayed
                {
                    self.join_confirmed_for(network, &channel, Some(id), &mut effects);
                }
                self.append_server_message(network, line);
            }
            Event::ConversationChannelUpdate {
                conversation,
                channel,
                update,
            } => {
                let conversation = conversation.filter(|id| self.channel_is(network, *id));
                match (*update, conversation) {
                    (Event::Parted { line, .. }, Some(id)) => {
                        if self.parted_channel_for(network, id) {
                            effects.push(Effect::Parted(id));
                        }
                        self.append_server_message(network, line);
                    }
                    (Event::ChannelModes { label, .. }, Some(id)) => {
                        self.set_channel_mode_label_for(network, id, &label);
                    }
                    (Event::Members { members, .. }, Some(id)) => {
                        self.set_members_for(network, id, members);
                        effects.push(Effect::MembersChanged(id));
                    }
                    (Event::MemberJoined { nickname, .. }, Some(id)) => {
                        self.member_joined_for(network, id, &nickname);
                    }
                    (Event::MemberLeft { nickname, .. }, Some(id)) => {
                        self.member_left_for(network, id, &nickname);
                        effects.push(Effect::MembersChanged(id));
                    }
                    (Event::MemberRenamed { from, to, .. }, Some(id)) => {
                        self.member_renamed_for(network, id, &from, &to);
                        effects.push(Effect::MembersChanged(id));
                    }
                    (Event::MemberRole { member, .. }, Some(id)) => {
                        self.member_role_for(network, id, member);
                    }
                    (
                        Event::Topic {
                            topic,
                            changed_by,
                            server_time,
                            ..
                        },
                        Some(id),
                    ) => {
                        self.set_topic_for(network, id, &topic);
                        if let Some(nick) = changed_by {
                            effects.push(Effect::Log(LogLine {
                                private: false,
                                conversation: channel,
                                kind: LogKind::Topic,
                                nick,
                                body: topic,
                                time: server_time,
                            }));
                        }
                    }
                    (Event::Topic { .. }, None) | (Event::ChannelModes { .. }, None) => {}
                    (Event::Parted { line, .. }, None) => self.append_server_message(network, line),
                    (
                        Event::OwnParted {
                            line,
                            activity,
                            meta,
                            log,
                            ..
                        },
                        id,
                    ) => {
                        if let Some(id) = id.filter(|id| self.parted_channel_for(network, *id)) {
                            self.own_parted_for(id, &channel, activity, meta, log, &mut effects);
                        }
                        self.append_server_message(network, line);
                    }
                    (
                        Event::ChannelActivity {
                            text,
                            level,
                            meta,
                            log,
                            ..
                        },
                        id,
                    ) => self.channel_activity_for(
                        network,
                        id,
                        true,
                        (channel, text, level, meta, log),
                        &mut effects,
                    ),
                    _ => {}
                }
            }
            Event::JoinRefusedQuietly { channel } => {
                self.join_refused(network, &channel);
            }
            Event::Parted { channel, line } => {
                if let Some(id) = self.parted_channel(network, &channel) {
                    effects.push(Effect::Parted(id));
                }
                self.append_server_message(network, line);
            }
            Event::OwnParted {
                channel,
                line,
                activity,
                meta,
                log,
            } => {
                if let Some(id) = self.parted_channel(network, &channel) {
                    self.own_parted_for(id, &channel, activity, meta, log, &mut effects);
                }
                self.append_server_message(network, line);
            }
            Event::ChannelModes { channel, label } => {
                self.set_channel_mode_label(network, &channel, &label);
            }
            Event::NickChanged { nickname, line } => {
                self.set_own_nickname(network, nickname);
                self.append_server_message(network, line);
            }
            Event::ChannelMessage { channel, message } => {
                self.apply_channel_message(network, channel, message, context, &mut effects);
            }
            Event::ConversationChannelMessage {
                conversation,
                channel,
                message,
            } => match conversation {
                Some(conversation)
                    if self.conversation(conversation).is_some_and(|row| {
                        row.network == network && row.kind == ConversationKind::Channel
                    }) =>
                {
                    self.apply_channel_message_to(
                        network,
                        conversation,
                        message,
                        context,
                        &mut effects,
                    )
                }
                _ => self.append_unrouted_channel_message(network, &channel, message),
            },
            Event::PrivateMessage(message) => {
                self.apply_private_message(network, message, context, &mut effects);
            }
            Event::ConversationPrivateMessage {
                conversation,
                message,
            } => {
                self.apply_private_message_to(
                    network,
                    conversation,
                    message,
                    context,
                    &mut effects,
                );
            }
            Event::OwnPrivateMessage {
                target,
                text,
                kind,
                meta,
            } => {
                self.append_own_private(network, &target, &text, kind, meta.clone());
                if meta.provenance != Provenance::Replayed {
                    effects.push(Effect::Log(LogLine {
                        private: true,
                        conversation: target,
                        kind: LogKind::Text(kind),
                        nick: self.own_nickname_or_unknown(network),
                        body: text,
                        time: meta.server_time,
                    }));
                }
            }
            Event::ConversationOwnPrivateMessage {
                conversation,
                target,
                text,
                kind,
                meta,
            } => {
                let own = self.own_nickname_or_unknown(network);
                let conversation = conversation.filter(|id| {
                    self.conversation(*id)
                        .is_some_and(|row| row.network == network && row.is_private())
                });
                let appended = match conversation {
                    Some(conversation) => self.append_conversation_message(
                        conversation,
                        &own,
                        &text,
                        kind,
                        meta.clone(),
                        Unread::Leave,
                    ),
                    None => {
                        let line = if kind.is_action() {
                            format!("→ {target} * {own} {text}")
                        } else {
                            format!("→ {target} <{own}> {text}")
                        };
                        self.append_server_message_at(network, line, meta.clone());
                        true
                    }
                };
                if appended && conversation.is_some() && meta.provenance != Provenance::Replayed {
                    effects.push(Effect::Log(LogLine {
                        private: true,
                        conversation: target,
                        kind: LogKind::Text(kind),
                        nick: own,
                        body: text,
                        time: meta.server_time,
                    }));
                }
            }
            Event::ChannelActivity {
                channel,
                text,
                level,
                meta,
                log,
            } => {
                let activity_id = self.channel_id(network, &channel);
                self.channel_activity_for(
                    network,
                    activity_id,
                    false,
                    (channel, text, level, meta, log),
                    &mut effects,
                );
            }
            Event::UserNickChanged { from, to, line } => {
                let rule = self.name_rule(network);
                let from_key = rule.fold(&from);
                if let Some(id) = self.private_id(network, &from_key) {
                    self.rename_private(network, &from_key, &rule.fold(&to), &to);
                    self.append_conversation_activity(id, line);
                    effects.push(Effect::Log(LogLine {
                        private: true,
                        conversation: from.clone(),
                        kind: LogKind::Nick,
                        nick: from,
                        body: to,
                        time: None,
                    }));
                }
            }
            Event::ConversationNickChanged {
                conversation,
                from,
                to,
                line,
            } => {
                self.rename_private_id(network, conversation, &to);
                self.append_conversation_activity(conversation, line);
                effects.push(Effect::Log(LogLine {
                    private: true,
                    conversation: from.clone(),
                    kind: LogKind::Nick,
                    nick: from,
                    body: to,
                    time: None,
                }));
            }
            Event::UserQuit {
                nickname,
                reason,
                line,
            } => {
                let key = self.name_rule(network).fold(&nickname);
                if let Some(id) = self.private_id(network, &key) {
                    self.append_conversation_activity(id, line);
                    effects.push(Effect::Log(LogLine {
                        private: true,
                        conversation: nickname.clone(),
                        kind: LogKind::Quit,
                        nick: nickname,
                        body: reason,
                        time: None,
                    }));
                }
            }
            Event::ConversationUserQuit {
                conversation,
                nickname,
                reason,
                line,
            } => {
                if self
                    .conversation(conversation)
                    .is_some_and(|row| row.network == network && row.is_private())
                {
                    self.append_conversation_activity(conversation, line);
                    effects.push(Effect::Log(LogLine {
                        private: true,
                        conversation: nickname.clone(),
                        kind: LogKind::Quit,
                        nick: nickname,
                        body: reason,
                        time: None,
                    }));
                }
            }
            Event::Members { channel, members } => {
                self.set_members(network, &channel, members);
                self.members_changed(network, &channel, &mut effects);
            }
            Event::MemberJoined { channel, nickname } => {
                self.member_joined(network, &channel, &nickname);
            }
            Event::MemberLeft { channel, nickname } => {
                self.member_left(network, &channel, &nickname);
                self.members_changed(network, &channel, &mut effects);
            }
            Event::MemberRenamed { channel, from, to } => {
                self.member_renamed(network, &channel, &from, &to);
                self.members_changed(network, &channel, &mut effects);
            }
            Event::MemberRole { channel, member } => {
                self.member_role(network, &channel, member);
            }
            Event::Topic {
                channel,
                topic,
                changed_by,
                server_time,
            } => {
                self.set_topic(network, &channel, &topic);
                if let Some(by) = changed_by
                    && self.channel_id(network, &channel).is_some()
                {
                    effects.push(Effect::Log(LogLine {
                        private: false,
                        conversation: channel,
                        kind: LogKind::Topic,
                        nick: by,
                        body: topic,
                        time: server_time,
                    }));
                }
            }
            // A peer's nickname is a direct-message conversation the backend
            // found: it is shown from now on, its history follows.
            Event::HistoryRequested {
                name,
                channel: false,
                resumed: false,
            } => {
                let key = self.name_rule(network).fold(&name);
                if let Some(id) = self.private_conversation(network, &key, &name, Missing::Create) {
                    self.history_requested_for(id);
                }
            }
            Event::ConversationHistoryRequested {
                conversation,
                resumed,
            } => {
                if self.conversation(conversation).is_some() {
                    if resumed {
                        self.history_resumed_for(conversation);
                    } else {
                        self.history_requested_for(conversation);
                    }
                }
            }
            Event::HistoryRequested {
                name,
                resumed: false,
                ..
            } => self.history_requested(network, &name),
            // Lines missed while disconnected follow the log in processing
            // order.
            Event::HistoryRequested {
                name,
                resumed: true,
                ..
            } => self.history_resumed(network, &name),
            // Requested history is context, not news: no notification,
            // highlight or unread mark. Lines are held until the reply ends.
            Event::HistoryLine {
                name,
                channel,
                request,
                line,
            } => {
                if let Some(request) = request {
                    if let Some(id) = self.older_history_target(network, request) {
                        self.push_older_history_line(id, request, *line);
                    }
                } else if let Some(id) = self.history_target(network, &name, channel) {
                    self.push_history_line(id, *line);
                }
            }
            Event::ConversationHistoryLine {
                conversation,
                request,
                line,
            } => {
                if self.conversation(conversation).is_some() {
                    match request {
                        Some(request) => self.push_older_history_line(conversation, request, *line),
                        None => self.push_history_line(conversation, *line),
                    };
                }
            }
            Event::HistoryEnded {
                name,
                channel,
                gap_note,
            } => {
                if let Some(id) = self.history_target(network, &name, channel) {
                    self.finish_history_for(id, gap_note);
                }
            }
            Event::ConversationHistoryEnded {
                conversation,
                gap_note,
            } => {
                if self.conversation(conversation).is_some() {
                    self.finish_history_for(conversation, gap_note);
                }
            }
            Event::HistoryAvailable(available) => self.set_history_paging(network, available),
            Event::OlderHistoryEnded {
                channel: _,
                request,
                outcome,
            } => {
                if let Some(id) = self.older_history_target(network, request) {
                    if outcome == OlderHistory::Failed {
                        self.older_history_failed(id, request);
                    } else {
                        self.finish_older_history(id, request, outcome == OlderHistory::Beginning);
                    }
                }
            }
            Event::OutgoingAccepted {
                local_id,
                target,
                place,
                text,
                notice,
                action,
            } => {
                let before = self.latest_sequence();
                // A `/me` is shown by its own text like a received one.
                let (kind, shown) = match action.as_deref() {
                    Some(action) => (Kind::Action, action),
                    None => (Kind::from_notice(notice), text.as_str()),
                };
                match &place {
                    Place::Channel => {
                        let own = self.own_nickname_or_unknown(network);
                        self.append_channel_message(
                            network,
                            &target,
                            &own,
                            shown,
                            kind,
                            Provenance::Live,
                        );
                    }
                    Place::Private => {
                        self.append_own_private(network, &target, shown, kind, MessageMeta::live());
                    }
                    Place::Elsewhere { line } => {
                        self.append_server_message(network, line.clone());
                    }
                }
                if self.latest_sequence() == before {
                    return effects;
                }
                // Find the line just added again when the server's
                // confirmation arrives.
                if let Some(local_id) = local_id {
                    let channel = place == Place::Channel;
                    let sequence = self.latest_sequence();
                    if let Some(id) = self.history_target(network, &target, channel) {
                        let pending = &mut self.session_mut(network).pending_sends;
                        if pending.len() < MAX_PENDING_SENDS {
                            pending.insert(local_id, (id, sequence, kind));
                        }
                    }
                }
                effects.push(Effect::OwnMessage(OwnMessage {
                    local_id,
                    private: place != Place::Channel,
                    conversation: target,
                    own_nickname: self.own_nickname_or_unknown(network),
                    text,
                    notice,
                    action,
                }));
            }
            Event::ConversationOutgoingAccepted {
                conversation,
                place,
                local_id,
                target,
                text,
                notice,
                action,
            } => {
                let before = self.latest_sequence();
                let (kind, shown) = match action.as_deref() {
                    Some(action) => (Kind::Action, action),
                    None => (Kind::from_notice(notice), text.as_str()),
                };
                let own = self.own_nickname_or_unknown(network);
                let conversation = conversation.filter(|id| {
                    self.conversation(*id).is_some_and(|row| {
                        row.network == network
                            && match place {
                                Place::Channel => row.kind == ConversationKind::Channel,
                                Place::Private => row.is_private(),
                                Place::Elsewhere { .. } => false,
                            }
                    })
                });
                let appended = match (&place, conversation) {
                    (Place::Channel, Some(id)) => self.append_conversation_message(
                        id,
                        &own,
                        shown,
                        kind,
                        MessageMeta::live(),
                        Unread::Leave,
                    ),
                    (Place::Private, Some(id)) => self.append_conversation_message(
                        id,
                        &own,
                        shown,
                        kind,
                        MessageMeta::live(),
                        Unread::Leave,
                    ),
                    (Place::Channel, None) => {
                        self.append_server_message(network, format!("{target} <{own}> {shown}"));
                        true
                    }
                    (Place::Private, None) => {
                        let line = if kind.is_action() {
                            format!("→ {target} * {own} {shown}")
                        } else {
                            format!("→ {target} <{own}> {shown}")
                        };
                        self.append_server_message(network, line);
                        true
                    }
                    (Place::Elsewhere { line }, _) => {
                        self.append_server_message(network, line.clone());
                        true
                    }
                };
                if !appended || self.latest_sequence() == before {
                    return effects;
                }
                if let (Some(local_id), Some(conversation)) = (local_id, conversation) {
                    let sequence = self.latest_sequence();
                    let pending = &mut self.session_mut(network).pending_sends;
                    if pending.len() < MAX_PENDING_SENDS {
                        pending.insert(local_id, (conversation, sequence, kind));
                    }
                }
                effects.push(Effect::OwnMessage(OwnMessage {
                    local_id,
                    private: place != Place::Channel,
                    conversation: target,
                    own_nickname: self.own_nickname_or_unknown(network),
                    text,
                    notice,
                    action,
                }));
            }
            Event::OutgoingConfirmed {
                local_id,
                text,
                action,
                meta,
            } => {
                effects.push(Effect::ReleaseOwnMessage {
                    local_id,
                    text: text.clone(),
                    action: action.clone(),
                    server_time: meta.server_time,
                });
                if let Some((id, sequence, kind)) =
                    self.session_mut(network).pending_sends.remove(&local_id)
                {
                    // The final text of an action is its own text.
                    let text = if kind.is_action() { action } else { text };
                    self.confirm_message(id, sequence, text, kind, meta);
                }
            }
            Event::OutgoingFailed { local_id, line } => {
                effects.push(Effect::DropOwnMessage { local_id });
                if let Some((id, sequence, _)) =
                    self.session_mut(network).pending_sends.remove(&local_id)
                {
                    self.fail_message(id, sequence);
                }
                self.append_server_message(network, line);
            }
            Event::UserAccount {
                nickname,
                account,
                realname,
            } => {
                let key = self.name_rule(network).fold(&nickname);
                self.session_mut(network)
                    .user_accounts
                    .insert(key, (account, realname));
            }
            Event::UserAccountForgotten { nickname } => {
                let key = self.name_rule(network).fold(&nickname);
                self.session_mut(network).user_accounts.remove(&key);
            }
            // Avatar references are recorded whether or not they are shown.
            Event::Avatar { nickname, url } => {
                let key = self.name_rule(network).fold(&nickname);
                self.set_avatar(network, &key, url.as_deref());
            }
            Event::PeerAvatar { nickname, url } => {
                let key = self.name_rule(network).fold(&nickname);
                self.set_peer_avatar(network, &key, url.as_deref());
            }
            Event::AvatarMoved { from, to } => {
                let rule = self.name_rule(network);
                self.rename_avatar(network, &rule.fold(&from), &rule.fold(&to));
            }
            Event::AvatarsReset => self.end_avatars(network),
        }
        effects
    }

    fn own_nickname_or_unknown(&self, network: NetworkId) -> String {
        self.own_nickname(network)
            .unwrap_or(UNKNOWN_NICKNAME)
            .to_owned()
    }

    /// The conversation of `name`: a channel, or a private peer.
    fn history_target(
        &self,
        network: NetworkId,
        name: &str,
        channel: bool,
    ) -> Option<ConversationId> {
        if channel {
            self.channel_id(network, name)
        } else {
            self.private_id(network, &self.name_rule(network).fold(name))
        }
    }

    fn members_changed(&self, network: NetworkId, channel: &str, effects: &mut Vec<Effect>) {
        if let Some(id) = self.channel_id(network, channel) {
            effects.push(Effect::MembersChanged(id));
        }
    }

    /// Our join of `channel` was confirmed: selects it if a typed join asked
    /// for it and the user has not chosen another view since.
    fn join_confirmed(&mut self, network: NetworkId, channel: &str, effects: &mut Vec<Effect>) {
        let target = self.channel_id(network, channel);
        self.join_confirmed_for(network, channel, target, effects);
    }

    fn join_confirmed_for(
        &mut self,
        network: NetworkId,
        channel: &str,
        target: Option<ConversationId>,
        effects: &mut Vec<Effect>,
    ) {
        let folded = self.name_rule(network).fold(channel);
        let selection = self.selection();
        let session = self.session_mut(network);
        let Some(switch) = session.join_switch.as_mut() else {
            return;
        };
        if !switch.channels.remove(&folded) {
            return;
        }
        let selected = match target {
            Some(id) if switch.expected == selection => {
                switch.expected = Selection::Channel(id);
                Some(id)
            }
            _ => {
                switch.channels.clear();
                None
            }
        };
        if switch.channels.is_empty() {
            session.join_switch = None;
        }
        if let Some(id) = selected {
            self.dispatch(Command::SelectChannel(id));
            effects.push(Effect::JoinSelected(id));
        }
    }

    /// A join of `channel` was refused: it will not be selected. Whether it
    /// was one we asked for.
    fn join_refused(&mut self, network: NetworkId, channel: &str) -> bool {
        let folded = self.name_rule(network).fold(channel);
        let session = self.session_mut(network);
        if let Some(switch) = session.join_switch.as_mut() {
            switch.channels.remove(&folded);
            if switch.channels.is_empty() {
                session.join_switch = None;
            }
        }
        session.pending_joins.remove(&folded)
    }

    fn apply_channel_message(
        &mut self,
        network: NetworkId,
        channel: String,
        message: Incoming,
        context: &EventContext,
        effects: &mut Vec<Effect>,
    ) {
        let server_time = message.meta.server_time;
        let replayed = message.meta.provenance == Provenance::Replayed;
        // A copy of a message the conversation already has (overlapping
        // history) neither notifies nor highlights again.
        if !self.append_channel_message_at(
            network,
            &channel,
            &message.sender,
            &message.text,
            message.kind,
            message.meta,
        ) {
            return;
        }
        let conversation = self.channel_id(network, &channel);
        let notify = self.notice_attention(
            network,
            conversation,
            IncomingMessage {
                channel: true,
                notice: message.kind.is_notice(),
                from_self: self.is_own_nickname(network, &message.sender),
                mentioned: message.mentioned,
                keyword: message.keyword,
                replayed,
            },
            context,
        );
        // Replayed lines are marked unread like any, but a channel is not
        // flagged as mentioning us for old news.
        if !replayed && (message.mentioned || message.keyword) {
            self.mark_highlighted(network, &channel);
        }
        let log = !replayed && conversation.is_some();
        if log || notify.is_some() {
            effects.push(Effect::Received(Received {
                channel: Some(channel),
                sender: message.sender,
                text: message.text,
                kind: message.kind,
                server_time,
                log,
                notify,
            }));
        }
    }

    fn apply_channel_message_to(
        &mut self,
        network: NetworkId,
        conversation: ConversationId,
        message: Incoming,
        context: &EventContext,
        effects: &mut Vec<Effect>,
    ) {
        if !self
            .conversation(conversation)
            .is_some_and(|row| row.network == network && row.kind == ConversationKind::Channel)
        {
            return;
        }
        let server_time = message.meta.server_time;
        let replayed = message.meta.provenance == Provenance::Replayed;
        if !self.append_conversation_message(
            conversation,
            &message.sender,
            &message.text,
            message.kind,
            message.meta,
            if message.kind.is_notice() {
                Unread::Leave
            } else {
                Unread::Mark
            },
        ) {
            return;
        }
        let channel = self.conversation(conversation).unwrap().name.clone();
        let notify = self.notice_attention(
            network,
            Some(conversation),
            IncomingMessage {
                channel: true,
                notice: message.kind.is_notice(),
                from_self: self.is_own_nickname(network, &message.sender),
                mentioned: message.mentioned,
                keyword: message.keyword,
                replayed,
            },
            context,
        );
        if !replayed && (message.mentioned || message.keyword) {
            self.highlight(conversation);
        }
        let log = !replayed;
        if log || notify.is_some() {
            effects.push(Effect::Received(Received {
                channel: Some(channel),
                sender: message.sender,
                text: message.text,
                kind: message.kind,
                server_time,
                log,
                notify,
            }));
        }
    }

    fn append_unrouted_channel_message(
        &mut self,
        network: NetworkId,
        channel: &str,
        message: Incoming,
    ) {
        let (text, meta) = notice_marked(&message.text, message.kind, message.meta);
        let prefix = if message.kind.is_action() {
            format!("{channel} * {} ", message.sender)
        } else {
            format!("{channel} <{}> ", message.sender)
        };
        let meta = meta.after_prefix(prefix.len());
        self.append_server_message_at(network, prefix + &text, meta);
    }

    fn apply_private_message(
        &mut self,
        network: NetworkId,
        message: Incoming,
        context: &EventContext,
        effects: &mut Vec<Effect>,
    ) {
        let key = self.name_rule(network).fold(&message.sender);
        let missing = if message.kind.is_notice() {
            Missing::Ignore
        } else {
            Missing::Create
        };
        let conversation = self.private_conversation(network, &key, &message.sender, missing);
        self.apply_private_message_to(network, conversation, message, context, effects);
    }

    fn apply_private_message_to(
        &mut self,
        network: NetworkId,
        conversation: Option<ConversationId>,
        message: Incoming,
        context: &EventContext,
        effects: &mut Vec<Effect>,
    ) {
        let conversation = conversation.filter(|id| {
            self.conversation(*id)
                .is_some_and(|row| row.network == network && row.is_private())
        });
        let server_time = message.meta.server_time;
        let replayed = message.meta.provenance == Provenance::Replayed;
        let notice = message.kind.is_notice();
        // A message opens a private conversation; a notice (usually services
        // and bots) joins one only if it already exists, and otherwise stays
        // in the server log.
        match conversation {
            Some(id) => {
                if !self.append_conversation_message(
                    id,
                    &message.sender,
                    &message.text,
                    message.kind,
                    message.meta,
                    if notice { Unread::Leave } else { Unread::Mark },
                ) {
                    return;
                }
                if !notice && !replayed {
                    self.highlight(id);
                }
            }
            None => {
                let prefix = if notice {
                    format!("-{}- ", message.sender)
                } else if message.kind.is_action() {
                    format!("* {} ", message.sender)
                } else {
                    format!("<{}> ", message.sender)
                };
                let meta = message.meta.after_prefix(prefix.len());
                self.append_server_message_at(network, prefix + &message.text, meta);
            }
        }
        let notify = self.notice_attention(
            network,
            conversation,
            IncomingMessage {
                channel: false,
                notice,
                from_self: self.is_own_nickname(network, &message.sender),
                mentioned: message.mentioned,
                keyword: message.keyword,
                replayed,
            },
            context,
        );
        // A line that only the server log keeps is never written to a file.
        let log = !replayed && conversation.is_some();
        if log || notify.is_some() {
            effects.push(Effect::Received(Received {
                channel: None,
                sender: message.sender,
                text: message.text,
                kind: message.kind,
                server_time,
                log,
                notify,
            }));
        }
    }

    /// Notes a line worth visiting and says why to notify of it on the
    /// desktop, when it is not already in front of the user.
    fn notice_attention(
        &mut self,
        network: NetworkId,
        conversation: Option<ConversationId>,
        incoming: IncomingMessage,
        context: &EventContext,
    ) -> Option<Trigger> {
        let trigger = context.notifications.attention(incoming)?;
        let visible = context.window_active
            && self.selection()
                == conversation.map_or(Selection::Server(network), Selection::Channel);
        // Visitable with desktop notifications off; a line in front of the
        // user needs no visit.
        if let (Some(conversation), false) = (conversation, visible) {
            self.note_attention(conversation);
        }
        // Replayed history is visitable but never shown to the desktop.
        (context.notifications.enabled && !incoming.replayed && !visible).then_some(trigger)
    }

    /// Our own message to `target`, in its private conversation (created if
    /// needed); the server log keeps it when there is no room for one.
    fn append_own_private(
        &mut self,
        network: NetworkId,
        target: &str,
        text: &str,
        kind: Kind,
        meta: MessageMeta,
    ) {
        let own = self.own_nickname_or_unknown(network);
        let key = self.name_rule(network).fold(target);
        match self.private_conversation(network, &key, target, Missing::Create) {
            Some(id) => {
                self.append_conversation_message(id, &own, text, kind, meta, Unread::Leave);
            }
            None => self.append_server_message_at(
                network,
                if kind.is_action() {
                    format!("→ {target} * {own} {text}")
                } else {
                    format!("→ {target} <{own}> {text}")
                },
                meta,
            ),
        }
    }
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
