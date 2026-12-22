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
    ConversationId, ConversationKind, Member, MemberChange, NetworkId, Provenance, names::NameRule,
};

use crate::{
    ActivityChange, AppState, Command, ConnectionStatus, Kind, MessageMeta, Selection, Unread,
    ViewId, notice_marked,
    notifications::{IncomingMessage, NotificationRules, Trigger},
    timeline::TimelineLine,
};

/// Channels asked to be joined and not answered yet that are remembered.
const MAX_PENDING_JOINS: usize = 32;
/// Sent messages waiting for the server's confirmation that are remembered.
const MAX_PENDING_SENDS: usize = 64;
/// Our nickname where the backend has not said it.
const UNKNOWN_NICKNAME: &str = "me";

/// What a connection that starts a network again replaces it with.
#[derive(Debug)]
pub struct Restart {
    /// The nickname asked for.
    pub nickname: String,
    /// The conversations that stay or appear, by the backend's identities;
    /// the others are removed and every log is emptied.
    pub channels: Vec<(String, ConversationId)>,
}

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
    /// The adapter announces this row before delivering its first event.
    Identified {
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
    },
    /// A join was refused and the host answers it itself: nothing is logged.
    JoinRefusedQuietly {
        channel: String,
    },
    Parted {
        channel: String,
    },
    /// Our own departure and its channel activity, kept atomic across servers.
    OwnParted {
        channel: String,
        actor: String,
        reason: Option<String>,
        meta: MessageMeta,
    },
    ChannelModes {
        channel: String,
        label: String,
    },
    /// Our own nickname changed.
    NickChanged {
        nickname: String,
    },
    ChannelMessage {
        channel: String,
        message: Incoming,
    },
    /// A message another user sent to us.
    PrivateMessage(Incoming),
    /// A message of ours to `target`, sent from somewhere else.
    OwnPrivateMessage {
        target: String,
        text: String,
        kind: Kind,
        meta: MessageMeta,
    },
    /// `actor` did `change` in a channel. The words shown and the lines a
    /// log keeps are made from it ([`ActivityChange`]); a replayed one is
    /// shown but not logged again. `members` is how the same activity
    /// changed the channel's member list, applied under the same
    /// conversation; a replayed activity has none.
    ChannelActivity {
        channel: String,
        actor: String,
        change: ActivityChange,
        members: Vec<MemberChange>,
        meta: MessageMeta,
    },
    /// Another user changed nickname; a private conversation with them notes
    /// it.
    UserNickChanged {
        from: String,
        to: String,
    },
    UserQuit {
        nickname: String,
        /// The reason they gave.
        reason: Option<String>,
    },
    Members {
        channel: String,
        members: Vec<Member>,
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
        /// Conversation selected when the send request was made. A delayed
        /// acceptance must not be reassigned after that conversation closes.
        conversation: Option<ConversationId>,
        target: String,
        place: Place,
        text: String,
        notice: bool,
        /// The text of a `/me` action, which `text` only describes.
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

/// One adapter decision for all subscribers. A missing ID never permits a
/// receiver to infer a conversation from a spelling in the payload.
#[derive(Clone, Debug)]
pub struct RoutedEvent {
    pub conversation: Option<ConversationId>,
    pub event: Event,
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
    /// The resolved channel whose joined spelling identifies its log file.
    pub channel_id: Option<ConversationId>,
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
    /// The resolved destination for a channel message.
    pub channel_id: Option<ConversationId>,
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
    /// The resolved destination when this is a channel message.
    pub channel_id: Option<ConversationId>,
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
    /// A join the user typed in `view` was confirmed and its channel selected
    /// there. Other views did not move.
    JoinSelected {
        view: ViewId,
        conversation: ConversationId,
    },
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
    /// Identifies the command that created this reservation.
    pub request_id: u64,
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

    /// Whether `network`'s connection reached the server's sign-in. Such a
    /// connection ends through [`Self::apply`], so announcing or giving up a
    /// start leaves it alone.
    fn reached_sign_in(&self, network: NetworkId) -> bool {
        matches!(
            self.status(network),
            Some(ConnectionStatus::SigningIn | ConnectionStatus::Online)
        )
    }

    /// A connection to `network` was announced, before there is anything to
    /// connect with: `line` says so in its server log and it shows as
    /// connecting. [`Self::connection_starting`] or
    /// [`Self::connection_not_started`] follows. Does nothing to a connection
    /// that reached the server's sign-in.
    pub fn connection_pending(&mut self, network: NetworkId, line: String) {
        if self.reached_sign_in(network) {
            return;
        }
        self.append_server_message(network, line);
        self.change_status(network, ConnectionStatus::Connecting);
    }

    /// `network` is starting a connection: what belonged to the previous one
    /// is forgotten and it shows as connecting. With `restart` the
    /// conversations and logs start again too (a reconnect keeps them).
    /// Returns the removed conversation IDs.
    pub fn connection_starting(
        &mut self,
        network: NetworkId,
        restart: Option<Restart>,
    ) -> Vec<ConversationId> {
        let session = self.session_mut(network);
        session.pending_sends.clear();
        session.user_accounts.clear();
        let removed = restart.map_or_else(Vec::new, |restart| {
            self.set_own_nickname(network, restart.nickname);
            self.restart_network(network, restart.channels)
        });
        self.change_status(network, ConnectionStatus::Connecting);
        removed
    }

    /// A start that was announced or tried did not become a connection:
    /// `network` shows as disconnected with `reason`. Does nothing to a
    /// connection that reached the server's sign-in.
    pub fn connection_not_started(&mut self, network: NetworkId, reason: String) {
        if !self.reached_sign_in(network) {
            self.change_status(network, ConnectionStatus::Disconnected(reason));
        }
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

    /// Sets what the primary view's typed join waits for.
    pub fn set_join_switch(&mut self, network: NetworkId, switch: Option<JoinSwitch>) {
        self.set_join_switch_in(ViewId::PRIMARY, network, switch);
    }

    /// What the primary view's typed join of `network` waits for.
    pub fn join_switch(&self, network: NetworkId) -> Option<&JoinSwitch> {
        self.join_switch_in(ViewId::PRIMARY, network)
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
        self.chat
            .conversations
            .iter()
            .filter(move |conversation| {
                conversation.network == network
                    && !conversation.is_private()
                    && self.is_active_channel(conversation.id)
            })
            .filter_map(move |conversation| {
                Some(LogLine {
                    private: false,
                    channel_id: Some(conversation.id),
                    conversation: conversation.name.clone(),
                    kind: LogKind::Quit,
                    nick: own?.to_owned(),
                    body: reason.to_owned(),
                    time: None,
                })
            })
    }

    /// The log lines of `change` by `actor` in `channel`: none for a past
    /// event, which the log it was replayed from already has.
    fn activity_log_lines(
        channel_id: ConversationId,
        channel: &str,
        actor: &str,
        change: &ActivityChange,
        meta: &MessageMeta,
    ) -> Vec<Effect> {
        if meta.provenance == Provenance::Replayed {
            return Vec::new();
        }
        change
            .log(actor)
            .into_iter()
            .map(|entry| {
                Effect::Log(LogLine {
                    private: false,
                    channel_id: Some(channel_id),
                    conversation: channel.to_owned(),
                    kind: entry.kind,
                    nick: entry.nick,
                    body: entry.body,
                    time: meta.server_time,
                })
            })
            .collect()
    }

    /// What follows our own departure from the channel `id`, whose
    /// membership the caller already ended: the activity and log lines.
    fn own_parted_for(
        &mut self,
        id: ConversationId,
        channel: &str,
        actor: &str,
        change: &ActivityChange,
        meta: MessageMeta,
        effects: &mut Vec<Effect>,
    ) {
        effects.push(Effect::Parted(id));
        effects.extend(Self::activity_log_lines(id, channel, actor, change, &meta));
        self.append_to_conversation(
            id,
            crate::new_message(
                String::new(),
                change.text(actor),
                crate::Line::Activity,
                meta,
            ),
        );
    }

    /// Records channel activity for `activity_id`, the conversation the
    /// caller resolved (none when the channel is unknown).
    fn channel_activity_for(
        &mut self,
        network: NetworkId,
        activity_id: Option<ConversationId>,
        activity: (String, String, ActivityChange, MessageMeta),
        effects: &mut Vec<Effect>,
    ) {
        let (channel, actor, change, meta) = activity;
        if let Some(id) = activity_id {
            effects.extend(Self::activity_log_lines(
                id, &channel, &actor, &change, &meta,
            ));
        }
        let (text, level) = (change.text(&actor), change.level());
        let requested = level == ActivityLevel::JoinFailed && self.join_refused(network, &channel);
        if requested {
            if let Some(id) = activity_id.filter(|id| self.channel_is(network, *id)) {
                self.append_requested_join_alert_for(network, id, text, meta);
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

    fn member_change_for(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        change: MemberChange,
        effects: &mut Vec<Effect>,
    ) {
        match change {
            MemberChange::Joined { nickname } => self.member_joined_for(network, id, &nickname),
            MemberChange::Left { nickname } => {
                self.member_left_for(network, id, &nickname);
                effects.push(Effect::MembersChanged(id));
            }
            MemberChange::Renamed { from, to } => {
                self.member_renamed_for(network, id, &from, &to);
                effects.push(Effect::MembersChanged(id));
            }
            MemberChange::Role(member) => self.member_role_for(network, id, member),
        }
    }

    /// Apply an event to the adapter's destination on this network.
    pub fn apply(
        &mut self,
        network: NetworkId,
        routed: RoutedEvent,
        context: &EventContext,
    ) -> Vec<Effect> {
        let RoutedEvent {
            conversation,
            event,
        } = routed;
        let row = conversation
            .and_then(|id| self.conversation(id))
            .filter(|row| row.network == network);
        let resolved = row.map(|row| row.id);
        let channel_id = row.filter(|row| !row.is_private()).map(|row| row.id);
        let private_id = row.filter(|row| row.is_private()).map(|row| row.id);
        let mut effects = Vec::new();
        match event {
            Event::Diagnostic(line) => self.append_diagnostic_message(network, line),
            Event::ServerNotice(line) => self.append_server_message(network, line),
            Event::SystemNotice(line) => self.push_system_message(network, line),
            Event::NameRule(rule) => self.set_name_rule(network, rule),
            Event::Identified { name, kind } => {
                if let Some(id) = conversation {
                    match kind {
                        ConversationKind::Channel => {
                            self.ensure_channel_with_id(network, &name, id);
                        }
                        ConversationKind::Private { peer_key } => {
                            self.private_conversation_with_id(network, &peer_key, &name, id);
                        }
                    }
                }
            }

            Event::SigningIn { name_rule, line } => {
                self.set_name_rule(network, name_rule);
                self.change_status(network, ConnectionStatus::SigningIn);
                self.append_server_message(network, line);
            }
            Event::Online { nickname, line } => {
                // A new connection: nobody's avatar is known yet, and joins
                // answered on it are not typed ones.
                self.end_avatars(network);
                let session = self.session_mut(network);
                session.own_nickname = Some(nickname);
                for state in self.views.values_mut() {
                    state.join_switches.remove(&network);
                }
                self.change_status(network, ConnectionStatus::Online);
                self.append_server_message(network, line);
            }
            Event::SessionEnded => {
                // What the server never confirmed is shown as not delivered.
                effects.push(Effect::DropOwnMessages);
                let session = self.session_mut(network);
                session.user_accounts.clear();
                let unconfirmed: Vec<_> = session.pending_sends.drain().collect();
                for (_, (id, sequence, _)) in unconfirmed {
                    self.fail_line(id, sequence);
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
                self.change_status(network, ConnectionStatus::Disconnected(reason));
                if was_online {
                    self.append_network_activity(network, &line);
                }
                self.append_server_message(network, line);
            }
            Event::Joined { channel, replayed } => {
                let folded = self.name_rule(network).fold(&channel);
                self.session_mut(network).pending_joins.remove(&folded);
                if let Some(id) = channel_id
                    && self.joined_channel_with_id(network, id)
                    && !replayed
                {
                    self.join_confirmed_for(network, &channel, Some(id), &mut effects);
                }
            }
            Event::JoinRefusedQuietly { channel } => {
                self.join_refused(network, &channel);
            }

            Event::Parted { .. } => {
                if let Some(id) = channel_id.filter(|id| self.parted_channel_for(network, *id)) {
                    effects.push(Effect::Parted(id));
                }
            }
            Event::OwnParted {
                channel,
                actor,
                reason,
                meta,
            } => {
                if let Some(id) = channel_id.filter(|id| self.parted_channel_for(network, *id)) {
                    let change = ActivityChange::Left { reason };
                    self.own_parted_for(id, &channel, &actor, &change, meta, &mut effects);
                }
            }
            Event::ChannelModes { label, .. } => {
                if let Some(id) = channel_id {
                    self.set_channel_mode_label_for(network, id, &label);
                }
            }
            Event::ChannelActivity {
                channel,
                actor,
                change,
                members,
                meta,
            } => {
                self.channel_activity_for(
                    network,
                    channel_id,
                    (channel, actor, change, meta),
                    &mut effects,
                );
                if let Some(id) = channel_id {
                    for member in members {
                        self.member_change_for(network, id, member, &mut effects);
                    }
                }
            }
            Event::Members { members, .. } => {
                if let Some(id) = channel_id {
                    self.set_members_for(network, id, members);
                    effects.push(Effect::MembersChanged(id));
                }
            }
            Event::Topic {
                channel,
                topic,
                changed_by,
                server_time,
            } => {
                if let Some(id) = channel_id {
                    self.set_topic_for(network, id, &topic);
                    if let Some(nick) = changed_by {
                        effects.push(Effect::Log(LogLine {
                            private: false,
                            channel_id: Some(id),
                            conversation: channel,
                            kind: LogKind::Topic,
                            nick,
                            body: topic,
                            time: server_time,
                        }));
                    }
                }
            }
            Event::NickChanged { nickname } => self.set_own_nickname(network, nickname),

            Event::ChannelMessage { channel, message } => match channel_id {
                Some(id) => self.apply_channel_message_to(
                    network,
                    id,
                    channel,
                    message,
                    context,
                    &mut effects,
                ),
                None => self.append_unrouted_channel_message(network, &channel, message),
            },
            Event::PrivateMessage(message) => {
                self.apply_private_message_to(network, private_id, message, context, &mut effects)
            }
            Event::OwnPrivateMessage {
                target,
                text,
                kind,
                meta,
            } => {
                let own = self.own_nickname_or_unknown(network);
                let conversation = private_id;
                let appended = match conversation {
                    Some(conversation) => self.push_conversation_message(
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
                        channel_id: None,
                        conversation: target,
                        kind: LogKind::Text(kind),
                        nick: own,
                        body: text,
                        time: meta.server_time,
                    }));
                }
            }

            Event::UserNickChanged { from, to } => {
                if let Some(conversation) = private_id {
                    self.rename_private_id(network, conversation, &to);
                    let change = ActivityChange::NickChanged { to: to.clone() };
                    self.append_conversation_activity(conversation, change.text(&from));
                    effects.push(Effect::Log(LogLine {
                        private: true,
                        channel_id: None,
                        conversation: from.clone(),
                        kind: LogKind::Nick,
                        nick: from,
                        body: to,
                        time: None,
                    }));
                }
            }
            Event::UserQuit { nickname, reason } => {
                if let Some(conversation) = private_id {
                    let change = ActivityChange::Quit {
                        reason: reason.clone(),
                    };
                    self.append_conversation_activity(conversation, change.text(&nickname));
                    effects.push(Effect::Log(LogLine {
                        private: true,
                        channel_id: None,
                        conversation: nickname.clone(),
                        kind: LogKind::Quit,
                        nick: nickname,
                        body: reason.unwrap_or_default(),
                        time: None,
                    }));
                }
            }

            Event::HistoryRequested { resumed, .. } => {
                if let Some(id) = resolved {
                    if resumed {
                        self.history_resumed_for(id)
                    } else {
                        self.history_requested_for(id)
                    }
                }
            }
            Event::HistoryLine { request, line, .. } => {
                if let Some(conversation) = resolved {
                    match request {
                        Some(request) => self.push_older_history_line(conversation, request, *line),
                        None => self.push_history_line(conversation, *line),
                    };
                }
            }
            Event::HistoryEnded { gap_note, .. } => {
                if let Some(id) = resolved {
                    self.finish_history_for(id, gap_note);
                }
            }
            Event::HistoryAvailable(available) => self.change_history_paging(network, available),
            Event::OlderHistoryEnded {
                channel: _,
                request,
                outcome,
            } => {
                if let Some(id) = resolved {
                    if outcome == OlderHistory::Failed {
                        self.older_history_failed(id, request);
                    } else {
                        self.finish_older_history(id, request, outcome == OlderHistory::Beginning);
                    }
                }
            }
            Event::OutgoingAccepted {
                place,
                local_id,
                conversation: _,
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
                let conversation = match &place {
                    Place::Channel => channel_id,
                    Place::Private => private_id,
                    Place::Elsewhere { .. } => None,
                };
                let appended = match (&place, conversation) {
                    (Place::Channel | Place::Private, Some(id)) => self.push_conversation_message(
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
                    channel_id: if place == Place::Channel {
                        conversation
                    } else {
                        None
                    },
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
                    self.confirm_line(id, sequence, text, kind, meta);
                }
            }
            Event::OutgoingFailed { local_id, line } => {
                effects.push(Effect::DropOwnMessage { local_id });
                if let Some((id, sequence, _)) =
                    self.session_mut(network).pending_sends.remove(&local_id)
                {
                    self.fail_line(id, sequence);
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
                self.change_avatar(network, &key, url.as_deref());
            }
            Event::PeerAvatar { nickname, url } => {
                let key = self.name_rule(network).fold(&nickname);
                self.change_peer_avatar(network, &key, url.as_deref());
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

    /// A join of `channel` was confirmed. Each view that typed it and still
    /// shows what it showed then selects the channel; no other view moves.
    fn join_confirmed_for(
        &mut self,
        network: NetworkId,
        channel: &str,
        target: Option<ConversationId>,
        effects: &mut Vec<Effect>,
    ) {
        let folded = self.name_rule(network).fold(channel);
        for view in self.view_ids() {
            let selection = self.selection_in(view);
            let Some(switch) = self
                .views
                .get_mut(&view)
                .and_then(|state| state.join_switches.get_mut(&network))
            else {
                continue;
            };
            if !switch.channels.remove(&folded) {
                continue;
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
                self.set_join_switch_in(view, network, None);
            }
            if let Some(id) = selected {
                self.dispatch_in(view, Command::SelectChannel(id));
                effects.push(Effect::JoinSelected {
                    view,
                    conversation: id,
                });
            }
        }
    }

    /// A join of `channel` was refused: no view will select it. Whether it
    /// was one we asked for.
    fn join_refused(&mut self, network: NetworkId, channel: &str) -> bool {
        let folded = self.name_rule(network).fold(channel);
        for state in self.views.values_mut() {
            if let Some(switch) = state.join_switches.get_mut(&network) {
                switch.channels.remove(&folded);
                if switch.channels.is_empty() {
                    state.join_switches.remove(&network);
                }
            }
        }
        self.session_mut(network).pending_joins.remove(&folded)
    }

    fn apply_channel_message_to(
        &mut self,
        network: NetworkId,
        conversation: ConversationId,
        // The name the server used: the log and notification belong to it,
        // not to the registered name of a conversation another JOIN may share.
        channel: String,
        message: Incoming,
        context: &EventContext,
        effects: &mut Vec<Effect>,
    ) {
        let server_time = message.meta.server_time;
        let replayed = message.meta.provenance == Provenance::Replayed;
        if !self.push_conversation_message(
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
                channel_id: Some(conversation),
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

    fn apply_private_message_to(
        &mut self,
        network: NetworkId,
        conversation: Option<ConversationId>,
        message: Incoming,
        context: &EventContext,
        effects: &mut Vec<Effect>,
    ) {
        let server_time = message.meta.server_time;
        let replayed = message.meta.provenance == Provenance::Replayed;
        let notice = message.kind.is_notice();
        // A message opens a private conversation; a notice (usually services
        // and bots) joins one only if it already exists, and otherwise stays
        // in the server log.
        match conversation {
            Some(id) => {
                if !self.push_conversation_message(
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
                channel_id: None,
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
        let shown = conversation.map_or(Selection::Server(network), Selection::Channel);
        // Whether the user has the line in front of them in `view`.
        let visible_in = |state: &AppState, view: ViewId| {
            let in_front = if view == ViewId::PRIMARY {
                context.window_active
            } else {
                state.views.get(&view).is_some_and(|v| v.in_front)
            };
            in_front && state.selection_in(view) == shown
        };
        // Visitable with desktop notifications off; a line in front of the
        // user needs no visit. Each view keeps its own list.
        if let Some(conversation) = conversation
            && let Some(sequence) = self.newest_sequence(conversation)
        {
            for view in self.view_ids() {
                if !visible_in(self, view) {
                    self.note_attention_in(view, conversation, sequence);
                }
            }
        }
        // The host shows the desktop notification once, for the primary
        // window. Replayed history is visitable but never shown to the
        // desktop.
        let visible = visible_in(self, ViewId::PRIMARY);
        (context.notifications.enabled && !incoming.replayed && !visible).then_some(trigger)
    }
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
