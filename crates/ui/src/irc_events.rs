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
use cayenchat_model::ConversationKind;
use cayenchat_model::names::NameRule;
use std::collections::{HashMap, HashSet};

/// Host-owned IRC conversation identities. One instance covers every IRC
/// network in the window, so discovery order on one network cannot collide
/// with another. Removed keys are forgotten, but `next` never moves back.
pub(crate) struct ConversationIds {
    next: u32,
    /// Channel IDs by the folded name each is looked up with: its joined
    /// name, else its last joined name, else its registered name.
    channels: HashMap<(NetworkId, String), Vec<ConversationId>>,
    /// The name each channel was registered with, in its original spelling.
    channel_names: HashMap<(NetworkId, ConversationId), String>,
    /// The complete channel name the server confirmed on our JOIN, for the
    /// channels we are in now. Cleared when we leave or the session ends.
    joined_names: HashMap<(NetworkId, ConversationId), String>,
    /// The most recent joined name, kept after we leave.
    last_joined: HashMap<(NetworkId, ConversationId), String>,
    /// Networks whose server has sent an explicit comparison rule.
    known_rules: HashSet<NetworkId>,
    /// A departure and its immediately following activity (the IRC core emits
    /// these as a pair for a self KICK). Kept by channel spelling for this
    /// network so resolving the activity cannot select a different join.
    departed_activity: HashMap<(NetworkId, String), ConversationId>,
    peers: HashMap<(NetworkId, String), Vec<ConversationId>>,
    /// The current, unfolded peer name for every routable private ID. The
    /// folded lookup is rebuilt from this source when CASEMAPPING changes.
    peer_names: HashMap<(NetworkId, ConversationId), String>,
    /// IRC core allows one recent history request per connection. Pin its
    /// reply to the conversation resolved when the request starts.
    pending_history: HashMap<NetworkId, ConversationId>,
    announced: HashSet<ConversationId>,
}

/// How a channel name resolves among the channels of one network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Found(ConversationId),
    Missing,
    /// Several candidates and no exact spelling: nothing is chosen, and no
    /// ID or order decides.
    Ambiguous,
}

impl Pick {
    fn id(self) -> Option<ConversationId> {
        match self {
            Pick::Found(id) => Some(id),
            _ => None,
        }
    }
}

impl ConversationIds {
    pub(crate) fn empty() -> Self {
        Self {
            next: 1,
            channels: HashMap::new(),
            channel_names: HashMap::new(),
            joined_names: HashMap::new(),
            last_joined: HashMap::new(),
            known_rules: HashSet::new(),
            departed_activity: HashMap::new(),
            peers: HashMap::new(),
            peer_names: HashMap::new(),
            pending_history: HashMap::new(),
            announced: HashSet::new(),
        }
    }

    #[cfg(test)]
    fn new(state: &AppState) -> Self {
        let mut ids = Self {
            next: state.next_conversation_id_hint(),
            channels: HashMap::new(),
            channel_names: HashMap::new(),
            joined_names: HashMap::new(),
            last_joined: HashMap::new(),
            known_rules: HashSet::new(),
            departed_activity: HashMap::new(),
            peers: HashMap::new(),
            peer_names: HashMap::new(),
            pending_history: HashMap::new(),
            announced: state
                .conversations()
                .iter()
                .map(|conversation| conversation.id)
                .collect(),
        };
        for conversation in state.conversations() {
            match &conversation.kind {
                ConversationKind::Channel => {
                    let key = state
                        .name_rule(conversation.network)
                        .fold(&conversation.name);
                    ids.channels
                        .entry((conversation.network, key))
                        .or_default()
                        .push(conversation.id);
                    ids.channel_names.insert(
                        (conversation.network, conversation.id),
                        conversation.name.clone(),
                    );
                }
                ConversationKind::Private { peer_key } => {
                    ids.peers
                        .entry((conversation.network, peer_key.clone()))
                        .or_default()
                        .push(conversation.id);
                    ids.peer_names.insert(
                        (conversation.network, conversation.id),
                        conversation.name.clone(),
                    );
                }
            }
        }
        ids
    }

    fn allocate(&mut self, state: &AppState) -> ConversationId {
        self.next = self.next.max(state.next_conversation_id_hint());
        let id = ConversationId(self.next);
        self.next = self.next.saturating_add(1);
        id
    }

    pub(crate) fn configured_id(
        &mut self,
        network: NetworkId,
        name: &str,
        rule: cayenchat_model::names::NameRule,
    ) -> ConversationId {
        if let Some(((_, id), _)) = self
            .channel_names
            .iter()
            .find(|((owner, _), held)| *owner == network && held.as_str() == name)
        {
            return *id;
        }
        let id = ConversationId(self.next);
        self.next = self.next.saturating_add(1);
        self.channel_names.insert((network, id), name.to_owned());
        self.channels
            .entry((network, rule.fold(name)))
            .or_default()
            .push(id);
        id
    }

    /// The name `id` is looked up with: where we are now, else where we last
    /// were, else how it was registered.
    fn match_name(&self, network: NetworkId, id: ConversationId) -> Option<&str> {
        let key = (network, id);
        self.joined_names
            .get(&key)
            .or_else(|| self.last_joined.get(&key))
            .or_else(|| self.channel_names.get(&key))
            .map(String::as_str)
    }

    /// Resolves `name` among the channels we are in (`joined`) or are not in.
    /// An exact spelling wins; otherwise only a single candidate is taken.
    fn pick(&self, rule: NameRule, network: NetworkId, name: &str, joined: bool) -> Pick {
        let Some(ids) = self.channels.get(&(network, rule.fold(name))) else {
            return Pick::Missing;
        };
        let (mut total, mut exact_count) = (0, 0);
        let (mut first, mut exact) = (None, None);
        for id in ids {
            if self.joined_names.contains_key(&(network, *id)) != joined {
                continue;
            }
            total += 1;
            first.get_or_insert(*id);
            if self.match_name(network, *id) == Some(name) {
                exact_count += 1;
                exact = Some(*id);
            }
        }
        match (exact_count, total, first, exact) {
            (1, _, _, Some(id)) | (0, 1, Some(id), _) => Pick::Found(id),
            (0, 0, _, _) => Pick::Missing,
            _ => Pick::Ambiguous,
        }
    }

    /// The channel we are in that the server's `name` means. Updates of
    /// members, topic, modes and our own departure use only this.
    pub(crate) fn joined_channel(
        &self,
        state: &AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        self.pick(state.name_rule(network), network, name, true)
            .id()
    }

    /// The server name currently attached to a joined channel ID.
    pub(crate) fn joined_name(&self, network: NetworkId, id: ConversationId) -> Option<&str> {
        self.joined_names.get(&(network, id)).map(String::as_str)
    }

    /// Resolves a user operation that targets an existing channel ID. A
    /// registered/display spelling is not a valid send target once a JOIN
    /// confirmed a different spelling.
    pub(crate) fn send_channel_name(&self, network: NetworkId, id: ConversationId) -> Option<&str> {
        self.joined_name(network, id)
    }

    /// The spelling used to resume a channel's history on this connection.
    pub(crate) fn resume_name(&self, network: NetworkId, id: ConversationId) -> Option<&str> {
        self.last_joined
            .get(&(network, id))
            .or_else(|| self.channel_names.get(&(network, id)))
            .map(String::as_str)
    }

    /// The channel a message or a send to `name` belongs to: one we are in
    /// first, and only when there is none, one we are not in.
    fn message_pick(&self, state: &AppState, network: NetworkId, name: &str) -> Pick {
        let rule = state.name_rule(network);
        match self.pick(rule, network, name, true) {
            Pick::Missing => self.pick(rule, network, name, false),
            pick => pick,
        }
    }

    fn message_channel(
        &self,
        state: &AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        self.message_pick(state, network, name).id()
    }

    /// Rebuilds the folded lookup of `network` from the spellings kept.
    fn rebuild_channels(&mut self, network: NetworkId, rule: NameRule) {
        let ids: Vec<_> = self
            .channel_names
            .keys()
            .filter(|(owner, _)| *owner == network)
            .map(|(_, id)| *id)
            .collect();
        self.channels.retain(|(owner, _), _| *owner != network);
        for id in ids {
            if let Some(name) = self.match_name(network, id) {
                let key = (network, rule.fold(name));
                self.channels.entry(key).or_default().push(id);
            }
        }
    }

    /// The ID for a channel the adapter does not know: the row the state
    /// already holds under exactly `name`, else a new ID.
    fn unregistered_or_new(
        &mut self,
        state: &AppState,
        network: NetworkId,
        name: &str,
    ) -> ConversationId {
        let held = state.conversations().iter().find(|conversation| {
            conversation.network == network
                && conversation.kind == ConversationKind::Channel
                && conversation.name == name
                && !self.channel_names.contains_key(&(network, conversation.id))
        });
        match held {
            Some(conversation) => conversation.id,
            None => self.allocate(state),
        }
    }

    /// The channel for our own JOIN of `name`: the one it resolves to, or a
    /// new one. `None` when the match is ambiguous or the network is full.
    fn join_channel(
        &mut self,
        state: &mut AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        let id = match self.message_pick(state, network, name) {
            Pick::Found(id) => id,
            Pick::Ambiguous => return None,
            Pick::Missing => self.unregistered_or_new(state, network, name),
        };
        let id = state.ensure_channel_with_id(network, name, id)?;
        self.channel_names
            .entry((network, id))
            .or_insert_with(|| name.to_owned());
        self.joined_names.insert((network, id), name.to_owned());
        self.last_joined.insert((network, id), name.to_owned());
        self.rebuild_channels(network, state.name_rule(network));
        Some(id)
    }

    /// The channel for a failed join we asked for: a row the user can see
    /// the refusal in, which is not a membership.
    fn registered_channel(
        &mut self,
        state: &mut AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        let id = match self.message_pick(state, network, name) {
            Pick::Found(id) => id,
            Pick::Ambiguous => return None,
            Pick::Missing => self.unregistered_or_new(state, network, name),
        };
        let id = state.ensure_channel_with_id(network, name, id)?;
        if let std::collections::hash_map::Entry::Vacant(entry) =
            self.channel_names.entry((network, id))
        {
            entry.insert(name.to_owned());
            self.rebuild_channels(network, state.name_rule(network));
        }
        Some(id)
    }

    /// Ends our membership of `id`; its last joined name stays.
    fn leave_channel(&mut self, state: &AppState, network: NetworkId, id: ConversationId) {
        if self.joined_names.remove(&(network, id)).is_some() {
            self.rebuild_channels(network, state.name_rule(network));
        }
    }

    /// The conversation a configured channel name means, among the names held
    /// now (joined, else last joined, else registered). An exact spelling
    /// wins. Before the server's comparison rule is known nothing else
    /// matches; after, a single candidate that compares equal does. Nothing is
    /// allocated: a name no conversation holds is `Missing`.
    fn configured_pick(&self, state: &AppState, network: NetworkId, name: &str) -> Pick {
        let rule = state.name_rule(network);
        let folded_name = self.known_rules.contains(&network).then(|| rule.fold(name));
        let (mut exact_count, mut folded_count) = (0, 0);
        let (mut exact, mut folded) = (None, None);
        for ((owner, id), registered) in &self.channel_names {
            if *owner != network {
                continue;
            }
            let held = self.match_name(network, *id).unwrap_or(registered);
            if held == name {
                exact_count += 1;
                exact = Some(*id);
            }
            if folded_name.as_deref() == Some(rule.fold(held).as_str()) {
                folded_count += 1;
                folded = Some(*id);
            }
        }
        match (exact_count, folded_count, exact, folded) {
            (1, _, Some(id), _) | (0, 1, _, Some(id)) => Pick::Found(id),
            (0, 0, _, _) => Pick::Missing,
            _ => Pick::Ambiguous,
        }
    }

    /// The conversation a configured channel name stands for now, without
    /// assigning one. Settings edits (an auto-join entry to remove) use it to
    /// tell which entries belong to which conversation.
    pub(crate) fn configured_match(
        &self,
        state: &AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        self.configured_pick(state, network, name).id()
    }

    pub(crate) fn configured_channels(
        &mut self,
        state: &AppState,
        network: NetworkId,
        channels: Vec<String>,
    ) -> Vec<(String, Option<ConversationId>)> {
        let mut result = Vec::with_capacity(channels.len());
        for name in channels {
            // An ambiguous name is given no ID and changes no conversation.
            let id = match self.configured_pick(state, network, &name) {
                Pick::Found(id) => Some(id),
                Pick::Ambiguous => None,
                Pick::Missing => {
                    let id = self.allocate(state);
                    self.channel_names.insert((network, id), name.clone());
                    Some(id)
                }
            };
            if let Some(id) = id
                && !self.channels.values().any(|ids| ids.contains(&id))
            {
                let key = state
                    .name_rule(network)
                    .fold(self.match_name(network, id).unwrap_or(&name));
                self.channels.entry((network, key)).or_default().push(id);
            }
            result.push((name, id));
        }
        result
    }

    fn peer_id(&self, state: &AppState, network: NetworkId, name: &str) -> Option<ConversationId> {
        let key = state.name_rule(network).fold(name);
        let candidates = self.peers.get(&(network, key))?;
        let exact: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|id| {
                self.peer_names
                    .get(&(network, *id))
                    .is_some_and(|peer| peer == name)
            })
            .collect();
        if exact.len() == 1 {
            return exact.first().copied();
        }
        (candidates.len() == 1).then(|| candidates[0])
    }

    pub(crate) fn peer_name(&self, network: NetworkId, id: ConversationId) -> Option<&str> {
        self.peer_names.get(&(network, id)).map(String::as_str)
    }

    fn renamed_events(
        &self,
        state: &AppState,
        network: NetworkId,
        id: ConversationId,
        from: &str,
        name: &str,
        line: &str,
    ) -> Option<[app::Event; 2]> {
        let conversation = state.conversation(id)?;
        if conversation.network != network || !conversation.is_private() {
            return None;
        }
        let peer_key = state.name_rule(network).fold(name);
        Some([
            app::Event::ConversationIdentified {
                id,
                name: name.to_owned(),
                kind: ConversationKind::Private { peer_key },
            },
            app::Event::ConversationNickChanged {
                conversation: id,
                from: from.to_owned(),
                to: name.to_owned(),
                line: line.to_owned(),
            },
        ])
    }

    fn private_message_event(
        &self,
        state: &AppState,
        network: NetworkId,
        message: Incoming,
    ) -> app::Event {
        app::Event::ConversationPrivateMessage {
            conversation: self.peer_id(state, network, &message.sender),
            message,
        }
    }

    fn outgoing_accepted_event(
        &self,
        state: &AppState,
        network: NetworkId,
        channel: Option<ConversationId>,
        event: app::Event,
    ) -> app::Event {
        let app::Event::OutgoingAccepted {
            local_id,
            target,
            place,
            text,
            notice,
            action,
        } = event
        else {
            unreachable!()
        };
        let conversation = match place {
            Place::Private => self.peer_id(state, network, &target),
            Place::Channel => channel,
            Place::Elsewhere { .. } => unreachable!(),
        };
        app::Event::ConversationOutgoingAccepted {
            conversation,
            place,
            local_id,
            target,
            text,
            notice,
            action,
        }
    }

    /// The channel an update names, which the adapter resolves once for it.
    fn update_channel(event: &app::Event) -> Option<&str> {
        match event {
            app::Event::Parted { channel, .. }
            | app::Event::OwnParted { channel, .. }
            | app::Event::ChannelModes { channel, .. }
            | app::Event::Members { channel, .. }
            | app::Event::MemberJoined { channel, .. }
            | app::Event::MemberLeft { channel, .. }
            | app::Event::MemberRenamed { channel, .. }
            | app::Event::MemberRole { channel, .. }
            | app::Event::Topic { channel, .. }
            | app::Event::ChannelActivity { channel, .. } => Some(channel),
            _ => None,
        }
    }

    /// `event` with the channel `conversation` that `prepare_event` resolved
    /// for it. The receiver applies it to that ID and never looks the name up.
    fn channel_event(conversation: Option<ConversationId>, event: app::Event) -> app::Event {
        match event {
            app::Event::Joined {
                channel,
                replayed,
                line,
            } => app::Event::ConversationJoined {
                conversation,
                channel,
                replayed,
                line,
            },
            app::Event::ChannelMessage { channel, message } => {
                app::Event::ConversationChannelMessage {
                    conversation,
                    channel,
                    message,
                }
            }
            event => {
                let Some(channel) = Self::update_channel(&event).map(str::to_owned) else {
                    return event;
                };
                app::Event::ConversationChannelUpdate {
                    conversation,
                    channel,
                    update: Box::new(event),
                }
            }
        }
    }

    pub(crate) fn peer(
        &mut self,
        state: &mut AppState,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        let key = state.name_rule(network).fold(name);
        if let Some(id) = self.peer_id(state, network, name) {
            return state.private_conversation_with_id(network, &key, name, id);
        }
        let id = self.allocate(state);
        let conversation = state.private_conversation_with_id(network, &key, name, id)?;
        self.peers
            .entry((network, key))
            .or_default()
            .push(conversation);
        self.peer_names
            .insert((network, conversation), name.to_owned());
        Some(conversation)
    }

    pub(crate) fn renamed_peer(
        &mut self,
        state: &AppState,
        network: NetworkId,
        from: &str,
        to: &str,
    ) {
        let rule = state.name_rule(network);
        let from_key = rule.fold(from);
        let to_key = rule.fold(to);
        if let Some(id) = self.peer_id(state, network, from) {
            self.remove_peer_route(network, from_key.as_str(), id);
            self.peer_names.insert((network, id), to.to_owned());
            let displaced: Vec<_> = self
                .peer_names
                .iter()
                .filter_map(|((owner, candidate), name)| {
                    (*owner == network && *candidate != id && rule.fold(name) == to_key)
                        .then_some(*candidate)
                })
                .collect();
            for displaced in displaced {
                if let Some(name) = self.peer_names.remove(&(network, displaced)) {
                    self.remove_peer_route(network, &rule.fold(&name), displaced);
                }
            }
            self.peers.entry((network, to_key)).or_default().push(id);
        }
    }

    fn remove_peer_route(&mut self, network: NetworkId, key: &str, id: ConversationId) {
        if let Some(ids) = self.peers.get_mut(&(network, key.to_owned())) {
            ids.retain(|candidate| *candidate != id);
            if ids.is_empty() {
                self.peers.remove(&(network, key.to_owned()));
            }
        }
    }

    pub(crate) fn forget(&mut self, removed: &[ConversationId]) {
        self.forget_except(removed, &[]);
    }

    pub(crate) fn forget_except(&mut self, removed: &[ConversationId], kept: &[ConversationId]) {
        let forget = |id: &ConversationId| removed.contains(id) && !kept.contains(id);
        self.channels.retain(|_, ids| {
            ids.retain(|id| !forget(id));
            !ids.is_empty()
        });
        self.channel_names.retain(|(_, id), _| !forget(id));
        self.joined_names.retain(|(_, id), _| !forget(id));
        self.last_joined.retain(|(_, id), _| !forget(id));
        self.departed_activity.retain(|_, id| !forget(id));
        self.peers.retain(|_, ids| {
            ids.retain(|id| !forget(id));
            !ids.is_empty()
        });
        self.peer_names.retain(|(_, id), _| !forget(id));
        self.pending_history.retain(|_, id| !forget(id));
        self.announced.retain(|id| !forget(id));
    }

    fn reindex(
        &mut self,
        state: &AppState,
        network: NetworkId,
        rule: cayenchat_model::names::NameRule,
    ) {
        self.rebuild_channels(network, rule);
        let peers: Vec<_> = self
            .peer_names
            .iter()
            .filter_map(|((owner, id), name)| {
                (*owner == network)
                    .then(|| state.conversation(*id))
                    .flatten()
                    .filter(|conversation| conversation.is_private())
                    .map(|_| ((network, rule.fold(name)), *id))
            })
            .collect();
        self.peers.retain(|(owner, _), _| *owner != network);
        for (key, id) in peers {
            self.peers.entry(key).or_default().push(id);
        }
    }

    fn reindex_for_event(&mut self, state: &AppState, network: NetworkId, event: &app::Event) {
        let rule = match event {
            app::Event::NameRule(rule)
            | app::Event::SigningIn {
                name_rule: rule, ..
            } => *rule,
            _ => return,
        };
        self.reindex(state, network, rule);
    }

    fn history_line_target(
        &self,
        state: &AppState,
        network: NetworkId,
        request: Option<u64>,
    ) -> Option<ConversationId> {
        request
            .and_then(|request| state.older_history_target(network, request))
            .or_else(|| {
                request
                    .is_none()
                    .then(|| self.pending_history.get(&network).copied())
                    .flatten()
            })
    }

    fn resolve_history_event(
        &self,
        state: &AppState,
        network: NetworkId,
        event: app::Event,
    ) -> Option<app::Event> {
        Some(match event {
            app::Event::HistoryRequested { resumed, .. } => {
                app::Event::ConversationHistoryRequested {
                    conversation: self.pending_history.get(&network).copied()?,
                    resumed,
                }
            }
            app::Event::HistoryLine { request, line, .. } => app::Event::ConversationHistoryLine {
                conversation: self.history_line_target(state, network, request)?,
                request,
                line,
            },
            app::Event::HistoryEnded { gap_note, .. } => app::Event::ConversationHistoryEnded {
                conversation: self.pending_history.get(&network).copied()?,
                gap_note,
            },
            event => event,
        })
    }

    /// Decides where `event` goes, once, and records what it changes in the
    /// adapter. `None` drops the event; otherwise the inner value is the
    /// channel it resolved to, for the events that concern a channel.
    fn route_event(
        &mut self,
        state: &mut AppState,
        network: NetworkId,
        event: &app::Event,
    ) -> Option<Option<ConversationId>> {
        let mut routed = None;
        match event {
            app::Event::NameRule(_) | app::Event::SigningIn { .. } => {
                self.known_rules.insert(network);
            }
            app::Event::SessionEnded => {
                self.known_rules.remove(&network);
                self.pending_history.remove(&network);
                self.departed_activity
                    .retain(|(owner, _), _| *owner != network);
                // The connection's memberships end with it; where we were
                // stays as the name to rejoin by.
                self.joined_names.retain(|(owner, _), _| *owner != network);
                self.rebuild_channels(network, state.name_rule(network));
            }
            app::Event::Joined { channel: name, .. } => {
                routed = self.join_channel(state, network, name);
            }
            app::Event::Parted { channel: name, .. }
            | app::Event::OwnParted { channel: name, .. } => {
                routed = self.joined_channel(state, network, name);
                if let Some(id) = routed {
                    self.leave_channel(state, network, id);
                    if matches!(event, app::Event::Parted { .. }) {
                        self.departed_activity.insert((network, name.clone()), id);
                    }
                }
            }
            app::Event::ChannelModes { channel: name, .. }
            | app::Event::Members { channel: name, .. }
            | app::Event::MemberJoined { channel: name, .. }
            | app::Event::MemberLeft { channel: name, .. }
            | app::Event::MemberRenamed { channel: name, .. }
            | app::Event::MemberRole { channel: name, .. }
            | app::Event::Topic { channel: name, .. } => {
                routed = self.joined_channel(state, network, name);
            }
            app::Event::ChannelMessage { channel: name, .. }
            | app::Event::ChannelActivity { channel: name, .. } => {
                if matches!(event, app::Event::ChannelActivity { .. }) {
                    routed = self.departed_activity.remove(&(network, name.clone()));
                }
                if routed.is_none() {
                    routed = match self.message_pick(state, network, name) {
                        Pick::Missing
                            if matches!(
                                event,
                                app::Event::ChannelActivity {
                                    level: ActivityLevel::JoinFailed,
                                    ..
                                }
                            ) && state.join_expected(network, name) =>
                        {
                            self.registered_channel(state, network, name)
                        }
                        pick => pick.id(),
                    };
                }
            }
            app::Event::PrivateMessage(message) if !message.kind.is_notice() => {
                self.peer(state, network, &message.sender);
            }
            app::Event::PrivateMessage(message) => {
                if self
                    .peers
                    .get(&(network, state.name_rule(network).fold(&message.sender)))
                    .is_some_and(|ids| !ids.is_empty())
                {
                    self.peer(state, network, &message.sender);
                }
            }
            app::Event::OwnPrivateMessage { target, .. } => {
                self.peer(state, network, target);
            }
            app::Event::HistoryRequested {
                name,
                channel: false,
                resumed: false,
            } => {
                if let Some(id) = self.peer(state, network, name) {
                    self.pending_history.insert(network, id);
                }
            }
            app::Event::HistoryRequested { name, channel, .. } => {
                let id = if *channel {
                    routed = self.message_channel(state, network, name);
                    routed
                } else {
                    self.peer(state, network, name)
                };
                let id = id?;
                self.pending_history.insert(network, id);
            }
            app::Event::UserNickChanged { from, to, .. } => {
                self.renamed_peer(state, network, from, to);
            }
            app::Event::OutgoingAccepted { target, place, .. } if *place == Place::Private => {
                self.peer(state, network, target);
            }
            app::Event::OutgoingAccepted {
                target,
                place: Place::Channel,
                ..
            } => {
                routed = self.message_channel(state, network, target);
            }
            app::Event::HistoryLine { request, .. } if request.is_some() => {}
            app::Event::HistoryLine { .. } | app::Event::HistoryEnded { .. } => {
                let id = self.pending_history.get(&network).copied()?;
                if state.conversation(id).is_none() {
                    self.pending_history.remove(&network);
                    return None;
                }
            }
            app::Event::OlderHistoryEnded { request, .. }
                if state.older_history_target(network, *request).is_none() =>
            {
                return None;
            }
            _ => {}
        }
        Some(routed)
    }

    fn identified_event(
        &mut self,
        state: &AppState,
        network: NetworkId,
        routed: Option<ConversationId>,
        event: &app::Event,
    ) -> Option<app::Event> {
        let (channel, name) = match event {
            app::Event::Joined { channel, .. } => (true, channel.as_str()),
            app::Event::HistoryRequested { name, channel, .. } => (*channel, name.as_str()),
            app::Event::PrivateMessage(message) => (false, message.sender.as_str()),
            app::Event::OwnPrivateMessage { target, .. } => (false, target.as_str()),
            app::Event::OutgoingAccepted { target, place, .. } if *place == Place::Private => {
                (false, target.as_str())
            }
            app::Event::OutgoingAccepted {
                target,
                place: Place::Channel,
                ..
            } => (true, target.as_str()),
            _ => return None,
        };
        let id = if channel {
            routed?
        } else {
            self.peer_id(state, network, name)?
        };
        if !self.announced.insert(id) {
            return None;
        }
        let conversation = state.conversation(id)?;
        let kind = match &conversation.kind {
            ConversationKind::Private { .. } => ConversationKind::Private {
                peer_key: state.name_rule(network).fold(name),
            },
            ConversationKind::Channel => ConversationKind::Channel,
        };
        Some(app::Event::ConversationIdentified {
            id,
            name: conversation.name.clone(),
            kind,
        })
    }
}

pub(crate) enum BatchConnectionEvent {
    Other,
    Disconnected,
    Refused(Option<connect_auth::Refusal>),
}

/// What a conversation log records for channel activity: joins, parts, nick
/// changes, kicks and operator or voice (`+o`, `-v`) changes. Other modes,
/// replayed ones and refused joins are not logged.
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
        ChannelActivityKind::ModeChanged {
            privileges,
            replayed,
            ..
        } => {
            if *replayed {
                return Vec::new();
            }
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
        self.conversation_ids
            .reindex_for_event(&self.state, network, &event);
        self.apply_prepared_event(network, event, cx);
    }

    fn apply_prepared_event(&mut self, network: NetworkId, event: app::Event, cx: &mut App) {
        let renamed = match &event {
            app::Event::UserNickChanged { from, to, .. } => self
                .conversation_ids
                .peer_id(&self.state, network, from)
                .map(|id| (id, from.clone(), to.clone())),
            _ => None,
        };
        let Some(routed) = self
            .conversation_ids
            .route_event(&mut self.state, network, &event)
        else {
            return;
        };
        let context = EventContext {
            notifications: &self.notification_rules,
            window_active: self.window_active,
        };
        if let Some(identified) =
            self.conversation_ids
                .identified_event(&self.state, network, routed, &event)
        {
            self.state.apply(network, identified, &context);
        }
        let rename_events = renamed.as_ref().and_then(|(id, from, name)| match &event {
            app::Event::UserNickChanged { line, .. } => {
                self.conversation_ids
                    .renamed_events(&self.state, network, *id, from, name, line)
            }
            _ => None,
        });
        if let Some([identity, _]) = &rename_events {
            self.state.apply(network, identity.clone(), &context);
        }
        let history_ended = matches!(&event, app::Event::HistoryEnded { .. });
        let event = match event {
            app::Event::PrivateMessage(message) => {
                self.conversation_ids
                    .private_message_event(&self.state, network, message)
            }
            app::Event::OwnPrivateMessage {
                target,
                text,
                kind,
                meta,
            } => app::Event::ConversationOwnPrivateMessage {
                conversation: self.conversation_ids.peer_id(&self.state, network, &target),
                target,
                text,
                kind,
                meta,
            },
            app::Event::UserQuit {
                nickname,
                reason,
                line,
            } => {
                let Some(conversation) =
                    self.conversation_ids
                        .peer_id(&self.state, network, &nickname)
                else {
                    return;
                };
                app::Event::ConversationUserQuit {
                    conversation,
                    nickname,
                    reason,
                    line,
                }
            }
            event @ app::Event::OutgoingAccepted {
                place: Place::Private | Place::Channel,
                ..
            } => self
                .conversation_ids
                .outgoing_accepted_event(&self.state, network, routed, event),
            app::Event::UserNickChanged { .. } => {
                let Some([_, event]) = rename_events else {
                    return;
                };
                event
            }
            event @ (app::Event::Joined { .. }
            | app::Event::ChannelMessage { .. }
            | app::Event::Parted { .. }
            | app::Event::OwnParted { .. }
            | app::Event::ChannelModes { .. }
            | app::Event::Members { .. }
            | app::Event::MemberJoined { .. }
            | app::Event::MemberLeft { .. }
            | app::Event::MemberRenamed { .. }
            | app::Event::MemberRole { .. }
            | app::Event::Topic { .. }
            | app::Event::ChannelActivity { .. }) => ConversationIds::channel_event(routed, event),
            event => event,
        };
        let Some(event) = self
            .conversation_ids
            .resolve_history_event(&self.state, network, event)
        else {
            return;
        };
        let effects = self.state.apply(network, event, &context);
        if history_ended {
            self.conversation_ids.pending_history.remove(&network);
        }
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
                let kind = ChannelActivityKind::Left { reason };
                let log = if self.conversation_logs.wants(Scope::Channel) {
                    activity_log(&actor, &kind)
                } else {
                    Vec::new()
                };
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
            } => {
                let log = if self.conversation_logs.wants(Scope::Channel) {
                    activity_log(&actor, &kind)
                } else {
                    Vec::new()
                };
                let level = if matches!(kind, ChannelActivityKind::JoinFailed { .. }) {
                    ActivityLevel::JoinFailed
                } else if kind.is_alert() {
                    ActivityLevel::Alert
                } else {
                    ActivityLevel::Note
                };
                app::Event::ChannelActivity {
                    channel,
                    text: channel_activity_text(&actor, kind),
                    level,
                    meta: MessageMeta::at(server_time),
                    log,
                }
            }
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

#[cfg(test)]
mod conversation_id_tests {
    use super::*;
    use cayenchat_app::NetworkConfig;
    use cayenchat_model::names::NameRule;

    /// What the window does with an event, short of applying it.
    impl ConversationIds {
        fn prepare_event(
            &mut self,
            state: &mut AppState,
            network: NetworkId,
            event: &app::Event,
        ) -> bool {
            self.route_event(state, network, event).is_some()
        }

        /// A channel row that exists without our being in it.
        fn channel(
            &mut self,
            state: &mut AppState,
            network: NetworkId,
            name: &str,
        ) -> Option<ConversationId> {
            self.registered_channel(state, network, name)
        }

        fn channel_id(
            &self,
            state: &AppState,
            network: NetworkId,
            name: &str,
        ) -> Option<ConversationId> {
            self.message_channel(state, network, name)
        }

        /// The identity announcement for an event already routed.
        fn identify(
            &mut self,
            state: &AppState,
            network: NetworkId,
            event: &app::Event,
        ) -> Option<app::Event> {
            let routed = match event {
                app::Event::Joined { channel, .. } => self.joined_channel(state, network, channel),
                app::Event::HistoryRequested {
                    name,
                    channel: true,
                    ..
                } => self.message_channel(state, network, name),
                app::Event::OutgoingAccepted {
                    target,
                    place: Place::Channel,
                    ..
                } => self.message_channel(state, network, target),
                _ => None,
            };
            self.identified_event(state, network, routed, event)
        }

        fn channel_message_event(
            &self,
            state: &AppState,
            network: NetworkId,
            channel: &str,
            message: Incoming,
        ) -> app::Event {
            Self::channel_event(
                self.message_channel(state, network, channel),
                app::Event::ChannelMessage {
                    channel: channel.to_owned(),
                    message,
                },
            )
        }

        fn joined_event(
            &self,
            state: &AppState,
            network: NetworkId,
            channel: String,
            replayed: bool,
            line: String,
        ) -> app::Event {
            Self::channel_event(
                self.joined_channel(state, network, &channel),
                app::Event::Joined {
                    channel,
                    replayed,
                    line,
                },
            )
        }

        fn channel_update_event(
            &self,
            state: &AppState,
            network: NetworkId,
            event: app::Event,
        ) -> app::Event {
            let routed = Self::update_channel(&event)
                .and_then(|name| self.joined_channel(state, network, name));
            Self::channel_event(routed, event)
        }
    }

    fn state() -> AppState {
        AppState::with_networks(vec![
            NetworkConfig {
                id: NetworkId(1),
                name: "one".into(),
                channels: vec!["#configured".into()],
                name_rule: NameRule::EXACT,
            },
            NetworkConfig {
                id: NetworkId(2),
                name: "two".into(),
                channels: Vec::new(),
                name_rule: NameRule::EXACT,
            },
        ])
    }

    #[::core::prelude::v1::test]
    fn configured_joined_and_history_channels_share_the_adapter_identity() {
        let networks = vec![
            NetworkConfig {
                id: NetworkId(1),
                name: "one".into(),
                channels: vec!["#configured".into()],
                name_rule: NameRule::EXACT,
            },
            NetworkConfig {
                id: NetworkId(2),
                name: "two".into(),
                channels: Vec::new(),
                name_rule: NameRule::EXACT,
            },
        ];
        let mut ids = ConversationIds::empty();
        let configured = ids.configured_id(NetworkId(1), "#configured", NameRule::EXACT);
        let mut state = AppState::with_networks_and_ids(
            networks,
            vec![(NetworkId(1), "#configured".into(), configured)],
        );
        let configured = state.channel_id(NetworkId(1), "#configured").unwrap();
        assert_eq!(
            ids.channel(&mut state, NetworkId(1), "#configured"),
            Some(configured)
        );

        let same_name_other_network = ids
            .channel(&mut state, NetworkId(2), "#configured")
            .unwrap();
        assert_ne!(configured, same_name_other_network);
        let joined = ids.channel(&mut state, NetworkId(2), "#room").unwrap();
        assert_eq!(ids.channel(&mut state, NetworkId(2), "#room"), Some(joined));
        state.set_name_rule(NetworkId(2), NameRule::ascii_caseless(&[]));
        assert_eq!(ids.channel(&mut state, NetworkId(2), "#ROOM"), Some(joined));
        ids.prepare_event(
            &mut state,
            NetworkId(1),
            &app::Event::HistoryRequested {
                name: "#configured".into(),
                channel: true,
                resumed: false,
            },
        );
        let past = state.channel_id(NetworkId(1), "#configured").unwrap();
        assert!(ids.prepare_event(
            &mut state,
            NetworkId(1),
            &app::Event::HistoryEnded {
                name: "#configured".into(),
                channel: true,
                gap_note: None,
            },
        ));
        state.remove_channel(past);
        ids.forget(&[past]);
        assert!(!ids.prepare_event(
            &mut state,
            NetworkId(1),
            &app::Event::HistoryEnded {
                name: "#configured".into(),
                channel: true,
                gap_note: None,
            },
        ));
        assert_eq!(state.channel_id(NetworkId(1), "#configured"), None);
    }

    #[::core::prelude::v1::test]
    fn changing_case_mapping_rebuilds_adapter_keys_from_original_names() {
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: NetworkId(4),
            name: "mapping.example".into(),
            channels: Vec::new(),
            name_rule: NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')]),
        }]);
        let mut ids = ConversationIds::empty();
        let square = ids.channel(&mut state, NetworkId(4), "#Room[").unwrap();
        assert!(ids.prepare_event(
            &mut state,
            NetworkId(4),
            &app::Event::HistoryRequested {
                name: "#Room[".into(),
                channel: true,
                resumed: false,
            },
        ));
        state.set_name_rule(NetworkId(4), NameRule::ascii_caseless(&[]));
        ids.reindex(&state, NetworkId(4), NameRule::ascii_caseless(&[]));
        let curly = ids.channel(&mut state, NetworkId(4), "#Room{").unwrap();
        assert_ne!(square, curly);
        assert_eq!(
            ids.channel(&mut state, NetworkId(4), "#room["),
            Some(square)
        );
        assert!(ids.prepare_event(
            &mut state,
            NetworkId(4),
            &app::Event::HistoryEnded {
                name: "#room[".into(),
                channel: true,
                gap_note: None,
            },
        ));
    }

    #[::core::prelude::v1::test]
    fn subscribers_discovering_channels_in_different_orders_adopt_the_same_ids() {
        let first = NetworkConfig {
            id: NetworkId(1),
            name: "one".into(),
            channels: vec!["#a".into(), "#b".into()],
            name_rule: NameRule::EXACT,
        };
        let mut ids = ConversationIds::empty();
        let a = ids.configured_id(first.id, "#a", first.name_rule);
        let b = ids.configured_id(first.id, "#b", first.name_rule);
        let forward = AppState::with_networks_and_ids(
            vec![first.clone()],
            vec![(first.id, "#a".into(), a), (first.id, "#b".into(), b)],
        );
        let reverse = AppState::with_networks_and_ids(
            vec![NetworkConfig {
                channels: vec!["#b".into(), "#a".into()],
                ..first.clone()
            }],
            vec![(first.id, "#b".into(), b), (first.id, "#a".into(), a)],
        );

        assert_eq!(
            forward.channel_id(first.id, "#a"),
            reverse.channel_id(first.id, "#a")
        );
        assert_eq!(
            forward.channel_id(first.id, "#b"),
            reverse.channel_id(first.id, "#b")
        );
        assert_ne!(a, b);
    }

    #[::core::prelude::v1::test]
    fn adapter_identity_event_applies_the_same_id_to_independent_subscribers() {
        let config = NetworkConfig {
            id: NetworkId(9),
            name: "shared.example".into(),
            channels: Vec::new(),
            name_rule: NameRule::EXACT,
        };
        let mut adapter_state = AppState::with_networks(vec![config.clone()]);
        let mut ids = ConversationIds::empty();
        let assigned = ids.channel(&mut adapter_state, config.id, "#room").unwrap();
        let event = app::Event::ConversationIdentified {
            id: assigned,
            name: "#room".into(),
            kind: ConversationKind::Channel,
        };
        let mut first = AppState::with_networks(vec![config.clone()]);
        let mut second = AppState::with_networks(vec![config]);
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = EventContext {
            notifications: &notifications,
            window_active: false,
        };
        first.apply(NetworkId(9), event.clone(), &context);
        second.apply(NetworkId(9), event, &context);
        assert_eq!(first.channel_id(NetworkId(9), "#room"), Some(assigned));
        assert_eq!(second.channel_id(NetworkId(9), "#room"), Some(assigned));
    }

    #[::core::prelude::v1::test]
    fn identified_channels_keep_both_ids_when_applied_in_either_order() {
        let config = NetworkConfig {
            id: NetworkId(10),
            name: "same-name-channels".into(),
            channels: Vec::new(),
            name_rule: NameRule::ascii_caseless(&[]),
        };
        let make_event = |id, name: &str| app::Event::ConversationIdentified {
            id: ConversationId(id),
            name: name.into(),
            kind: ConversationKind::Channel,
        };
        let events = [make_event(10, "#Room["), make_event(11, "#Room{")];
        let mut first = AppState::with_networks(vec![config.clone()]);
        let mut second = AppState::with_networks(vec![config]);
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = EventContext {
            notifications: &notifications,
            window_active: false,
        };
        for event in &events {
            first.apply(NetworkId(10), event.clone(), &context);
        }
        for event in events.iter().rev() {
            second.apply(NetworkId(10), event.clone(), &context);
        }
        for name in ["#Room[", "#Room{"] {
            assert_eq!(
                first.channel_id(NetworkId(10), name),
                second.channel_id(NetworkId(10), name)
            );
        }
        assert!(first.conversation(ConversationId(10)).is_some());
        assert!(first.conversation(ConversationId(11)).is_some());
        assert!(second.conversation(ConversationId(10)).is_some());
        assert!(second.conversation(ConversationId(11)).is_some());
    }

    #[::core::prelude::v1::test]
    fn configured_channel_reset_keeps_distinct_ids_until_case_mapping_is_known() {
        let network = NetworkId(12);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "configured".into(),
            channels: Vec::new(),
            name_rule: NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')]),
        }]);
        state.reset_network_with_ids(
            network,
            vec![
                ("#Room[".into(), Some(ConversationId(20))),
                ("#Room{".into(), Some(ConversationId(21))),
            ],
        );
        state.set_name_rule(network, NameRule::ascii_caseless(&[]));
        assert_eq!(
            state.channel_id(network, "#Room["),
            Some(ConversationId(20))
        );
        assert_eq!(
            state.channel_id(network, "#Room{"),
            Some(ConversationId(21))
        );
    }

    #[::core::prelude::v1::test]
    fn settings_reset_preserves_exact_channel_ids_before_ascii_mapping() {
        let network = NetworkId(13);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "configured-exact".into(),
            channels: Vec::new(),
            name_rule: NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')]),
        }]);
        let mut ids = ConversationIds::empty();
        let channels =
            ids.configured_channels(&state, network, vec!["#Room[".into(), "#Room{".into()]);
        let square = channels[0].1.unwrap();
        let curly = channels[1].1.unwrap();
        assert_ne!(square, curly);

        state.reset_network_with_ids(network, channels);
        state.set_name_rule(network, NameRule::ascii_caseless(&[]));

        assert_eq!(state.channel_id(network, "#Room["), Some(square));
        assert_eq!(state.channel_id(network, "#Room{"), Some(curly));
        assert!(state.conversation(square).is_some());
        assert!(state.conversation(curly).is_some());
    }

    #[::core::prelude::v1::test]
    fn settings_reload_matches_held_join_names_and_keeps_unmapped_ids() {
        let network = NetworkId(131);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "reload-mapping".into(),
            channels: Vec::new(),
            name_rule: rfc1459(),
        }]);
        let mut ids = ConversationIds::empty();
        let configured = ids.configured_channels(&state, network, vec!["#room[".into()]);
        let original = configured[0].1.unwrap();
        state.reset_network_with_ids(network, configured);
        dispatch(&mut ids, &mut state, network, join("#room{"));
        state.set_name_rule(network, NameRule::ascii_caseless(&[]));
        ids.reindex(&state, network, NameRule::ascii_caseless(&[]));
        ids.known_rules.insert(network);
        dispatch(&mut ids, &mut state, network, join("#room["));
        let square = ids.joined_channel(&state, network, "#room[").unwrap();
        assert_ne!(square, original);

        let reloaded =
            ids.configured_channels(&state, network, vec!["#room{".into(), "#room[".into()]);
        assert_eq!(reloaded[0].1, Some(original));
        assert_eq!(reloaded[1].1, Some(square));

        state.set_name_rule(network, rfc1459());
        ids.reindex(&state, network, rfc1459());
        let ambiguous = ids.configured_channels(&state, network, vec!["#ROOM{".into()]);
        assert_eq!(ambiguous[0].1, None);
        assert!(state.conversation(original).is_some());
        assert!(state.conversation(square).is_some());
    }

    #[::core::prelude::v1::test]
    fn selected_channel_send_name_comes_from_its_joined_id() {
        let network = NetworkId(132);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "send-name".into(),
            channels: Vec::new(),
            name_rule: rfc1459(),
        }]);
        let mut ids = ConversationIds::empty();
        let configured = ids.configured_channels(&state, network, vec!["#room[".into()]);
        let id = configured[0].1.unwrap();
        state.reset_network_with_ids(network, configured);
        dispatch(&mut ids, &mut state, network, join("#room{"));
        assert_eq!(ids.send_channel_name(network, id), Some("#room{"));
        assert_eq!(ids.resume_name(network, id), Some("#room{"));
    }

    #[::core::prelude::v1::test]
    fn adapter_renames_and_delivers_dm_to_the_same_id_on_both_subscribers() {
        let network = NetworkId(14);
        let config = NetworkConfig {
            id: network,
            name: "dm-identity".into(),
            channels: Vec::new(),
            name_rule: NameRule::EXACT,
        };
        let mut desktop = AppState::with_networks(vec![config.clone()]);
        let mut other = AppState::with_networks(vec![config]);
        let mut ids = ConversationIds::empty();
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = EventContext {
            notifications: &notifications,
            window_active: false,
        };

        let old_bob = ids.peer(&mut desktop, network, "bob").unwrap();
        let bob = ids
            .identify(
                &desktop,
                network,
                &app::Event::PrivateMessage(Incoming {
                    sender: "bob".into(),
                    text: String::new(),
                    kind: cayenchat_app::Kind::Message,
                    meta: cayenchat_app::MessageMeta::live(),
                    mentioned: false,
                    keyword: false,
                }),
            )
            .expect("adapter identity notification for bob");
        desktop.apply(network, bob.clone(), &context);
        other.apply(network, bob, &context);
        let prior_message = app::Event::ConversationPrivateMessage {
            conversation: Some(old_bob),
            message: Incoming {
                sender: "bob".into(),
                text: "old history".into(),
                kind: cayenchat_app::Kind::Message,
                meta: cayenchat_app::MessageMeta::live(),
                mentioned: false,
                keyword: false,
            },
        };
        desktop.apply(network, prior_message.clone(), &context);
        other.apply(network, prior_message, &context);

        let carol = ids.peer(&mut desktop, network, "carol").unwrap();
        let carol_identity = ids
            .identify(
                &desktop,
                network,
                &app::Event::PrivateMessage(Incoming {
                    sender: "carol".into(),
                    text: String::new(),
                    kind: cayenchat_app::Kind::Message,
                    meta: cayenchat_app::MessageMeta::live(),
                    mentioned: false,
                    keyword: false,
                }),
            )
            .expect("adapter identity notification for carol");
        desktop.apply(network, carol_identity, &context);
        let rename = app::Event::UserNickChanged {
            from: "carol".into(),
            to: "bob".into(),
            line: "carol is now known as bob".into(),
        };
        assert!(ids.prepare_event(&mut desktop, network, &rename));
        let rename_events = ids
            .renamed_events(
                &desktop,
                network,
                carol,
                "carol",
                "bob",
                "carol is now known as bob",
            )
            .unwrap();
        for event in rename_events {
            desktop.apply(network, event.clone(), &context);
            other.apply(network, event, &context);
        }

        let received = app::Event::PrivateMessage(Incoming {
            sender: "bob".into(),
            text: "new message".into(),
            kind: cayenchat_app::Kind::Message,
            meta: cayenchat_app::MessageMeta::live(),
            mentioned: false,
            keyword: false,
        });
        assert!(ids.prepare_event(&mut desktop, network, &received));
        let message = match received {
            app::Event::PrivateMessage(message) => {
                ids.private_message_event(&desktop, network, message)
            }
            _ => unreachable!(),
        };
        desktop.apply(network, message.clone(), &context);
        other.apply(network, message, &context);

        for subscriber in [&desktop, &other] {
            assert_eq!(subscriber.conversation(carol).unwrap().name, "bob");
            assert_eq!(
                subscriber
                    .conversation(carol)
                    .unwrap()
                    .messages
                    .last()
                    .unwrap()
                    .text,
                "new message"
            );
            let old_messages = &subscriber.conversation(old_bob).unwrap().messages;
            assert_eq!(old_messages.len(), 1);
            assert_eq!(old_messages[0].text, "old history");
        }

        for subscriber in [&mut desktop, &mut other] {
            let rule = subscriber.name_rule(network);
            subscriber.set_name_rule(network, rule);
            assert_eq!(subscriber.conversation(carol).unwrap().name, "bob");
        }
        assert_eq!(ids.peer_name(network, carol), Some("bob"));
        assert_eq!(ids.peer_name(network, old_bob), None);
    }

    #[::core::prelude::v1::test]
    fn adapter_channel_messages_keep_the_id_when_subscribers_hold_different_rows() {
        let network = NetworkId(30);
        let ascii = NameRule::ascii_caseless(&[]);
        let rfc1459 = NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')]);
        let config = NetworkConfig {
            id: network,
            name: "channel-subscriber-scope".into(),
            channels: Vec::new(),
            name_rule: ascii,
        };
        let mut desktop = AppState::with_networks(vec![config.clone()]);
        let mut ids = ConversationIds::empty();
        let square = ids.configured_id(network, "#room[", ascii);
        let curly = ids.configured_id(network, "#room{", ascii);
        desktop.reset_network_with_ids(
            network,
            vec![
                ("#room[".into(), Some(square)),
                ("#room{".into(), Some(curly)),
            ],
        );
        let mut second = AppState::with_networks(vec![config]);
        let mut absent = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "channel-subscriber-scope".into(),
            channels: Vec::new(),
            name_rule: ascii,
        }]);
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = EventContext {
            notifications: &notifications,
            window_active: false,
        };
        second.apply(
            network,
            app::Event::ConversationIdentified {
                id: curly,
                name: "#room{".into(),
                kind: ConversationKind::Channel,
            },
            &context,
        );

        ids.reindex(&desktop, network, rfc1459);
        desktop.set_name_rule(network, rfc1459);
        second.set_name_rule(network, rfc1459);
        let message = ids.channel_message_event(
            &desktop,
            network,
            "#room{",
            Incoming {
                sender: "alice".into(),
                text: "same message".into(),
                kind: cayenchat_app::Kind::Message,
                meta: cayenchat_app::MessageMeta::live(),
                mentioned: false,
                keyword: false,
            },
        );
        assert!(matches!(
            message,
            app::Event::ConversationChannelMessage { conversation: Some(conversation), .. } if conversation == curly
        ));
        desktop.apply(network, message.clone(), &context);
        second.apply(network, message.clone(), &context);
        absent.apply(network, message, &context);

        for subscriber in [&desktop, &second] {
            assert_eq!(
                subscriber.conversation(curly).unwrap().messages[0].text,
                "same message"
            );
        }
        assert!(desktop.conversation(square).unwrap().messages.is_empty());
        assert!(
            absent
                .server_messages(network)
                .iter()
                .any(|message| message.text.contains("same message"))
        );
    }

    #[::core::prelude::v1::test]
    fn adapter_join_and_channel_send_use_the_same_id_as_received_messages() {
        let network = NetworkId(32);
        let ascii = NameRule::ascii_caseless(&[]);
        let rfc1459 = NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')]);
        let config = NetworkConfig {
            id: network,
            name: "channel-join-routing".into(),
            channels: Vec::new(),
            name_rule: ascii,
        };
        let mut desktop = AppState::with_networks(vec![config.clone()]);
        let mut ids = ConversationIds::empty();
        let configured =
            ids.configured_channels(&desktop, network, vec!["#room[".into(), "#room{".into()]);
        let square = configured[0].1.unwrap();
        let curly = configured[1].1.unwrap();
        desktop.reset_network_with_ids(network, configured);
        let mut second = AppState::with_networks(vec![config]);
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = EventContext {
            notifications: &notifications,
            window_active: false,
        };
        second.apply(
            network,
            app::Event::ConversationIdentified {
                id: curly,
                name: "#room{".into(),
                kind: ConversationKind::Channel,
            },
            &context,
        );
        desktop.set_name_rule(network, rfc1459);
        second.set_name_rule(network, rfc1459);
        ids.reindex(&desktop, network, rfc1459);

        let join = app::Event::Joined {
            channel: "#room{".into(),
            replayed: false,
            line: "joined #room{".into(),
        };
        assert!(ids.prepare_event(&mut desktop, network, &join));
        let identity = ids.identify(&desktop, network, &join).unwrap();
        desktop.apply(network, identity.clone(), &context);
        second.apply(network, identity, &context);
        let joined = ids.joined_event(
            &desktop,
            network,
            "#room{".into(),
            false,
            "joined #room{".into(),
        );
        desktop.apply(network, joined.clone(), &context);
        second.apply(network, joined, &context);

        let accepted = app::Event::OutgoingAccepted {
            local_id: Some(9),
            target: "#room[".into(),
            place: Place::Channel,
            text: "sent on curly".into(),
            notice: false,
            action: None,
        };
        assert!(ids.prepare_event(&mut desktop, network, &accepted));
        let routed = ids.outgoing_accepted_event(
            &desktop,
            network,
            ids.message_channel(&desktop, network, "#room["),
            accepted.clone(),
        );
        desktop.apply(network, routed.clone(), &context);
        second.apply(network, routed, &context);
        let confirmed = app::Event::OutgoingConfirmed {
            local_id: 9,
            text: Some("sent on curly".into()),
            action: None,
            meta: cayenchat_app::MessageMeta {
                server_time: Some(std::time::SystemTime::UNIX_EPOCH),
                ..cayenchat_app::MessageMeta::live()
            },
        };
        desktop.apply(network, confirmed.clone(), &context);
        second.apply(network, confirmed, &context);

        for subscriber in [&desktop, &second] {
            assert!(subscriber.is_active_channel(curly));
            assert!(!subscriber.is_active_channel(square));
            assert_eq!(subscriber.conversation(curly).unwrap().name, "#room{");
            assert_eq!(
                subscriber.conversation(curly).unwrap().messages[0].text,
                "sent on curly"
            );
            assert!(
                subscriber.conversation(curly).unwrap().messages[0]
                    .timestamp
                    .is_some()
            );
            assert!(
                subscriber
                    .conversation(square)
                    .is_none_or(|channel| channel.messages.is_empty())
            );
        }

        for update in [
            app::Event::Members {
                channel: "#room{".into(),
                members: vec![cayenchat_model::Member::plain("alice")],
            },
            app::Event::Topic {
                channel: "#room{".into(),
                topic: "same row".into(),
                changed_by: None,
                server_time: None,
            },
            app::Event::ChannelModes {
                channel: "#room{".into(),
                label: "+nt".into(),
            },
        ] {
            let routed = ids.channel_update_event(&desktop, network, update);
            desktop.apply(network, routed.clone(), &context);
            second.apply(network, routed, &context);
        }
        for subscriber in [&desktop, &second] {
            let joined = subscriber.conversation(curly).unwrap();
            assert_eq!(joined.members[0].nickname, "alice");
            assert_eq!(joined.topic, "same row");
            assert_eq!(joined.mode_label.as_deref(), Some("+nt"));
            if let Some(old) = subscriber.conversation(square) {
                assert!(old.members.is_empty());
                assert!(old.topic.is_empty());
            }
        }
    }

    #[::core::prelude::v1::test]
    fn unrouteable_notice_stays_in_server_log_instead_of_reusing_old_dm_history() {
        let network = NetworkId(33);
        let config = NetworkConfig {
            id: network,
            name: "notice-routing".into(),
            channels: Vec::new(),
            name_rule: NameRule::EXACT,
        };
        let mut state = AppState::with_networks(vec![config]);
        let mut ids = ConversationIds::empty();
        let old_bob = ids.peer(&mut state, network, "bob").unwrap();
        ids.renamed_peer(&state, network, "bob", "carol");
        state.rename_private(network, "bob", "carol", "carol");
        ids.renamed_peer(&state, network, "carol", "dave");
        state.rename_private(network, "carol", "dave", "dave");
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = EventContext {
            notifications: &notifications,
            window_active: false,
        };
        let notice = Incoming {
            sender: "bob".into(),
            text: "notice for the new bob".into(),
            kind: cayenchat_app::Kind::Notice,
            meta: cayenchat_app::MessageMeta::live(),
            mentioned: false,
            keyword: false,
        };
        let event = ids.private_message_event(&state, network, notice);
        assert!(matches!(
            event,
            app::Event::ConversationPrivateMessage {
                conversation: None,
                ..
            }
        ));
        state.apply(network, event, &context);
        assert!(state.conversation(old_bob).unwrap().messages.is_empty());
        assert!(
            state
                .server_messages(network)
                .iter()
                .any(|message| message.text.contains("notice for the new bob"))
        );
    }

    #[::core::prelude::v1::test]
    fn unroutable_conversation_events_keep_their_server_log_fallback() {
        let network = NetworkId(34);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "conversation-limit".into(),
            channels: Vec::new(),
            name_rule: NameRule::EXACT,
        }]);
        let mut ids = ConversationIds::empty();
        loop {
            let name = format!("peer{}", ids.next);
            if ids.peer(&mut state, network, &name).is_none() {
                break;
            }
        }
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = EventContext {
            notifications: &notifications,
            window_active: false,
        };
        let accepted = app::Event::PrivateMessage(Incoming {
            sender: "overflow-peer".into(),
            text: "kept in server log".into(),
            kind: cayenchat_app::Kind::Message,
            meta: cayenchat_app::MessageMeta::live(),
            mentioned: false,
            keyword: false,
        });
        assert!(ids.prepare_event(&mut state, network, &accepted));
        let app::Event::PrivateMessage(message) = accepted else {
            unreachable!()
        };
        let routed = ids.private_message_event(&state, network, message);
        state.apply(network, routed, &context);
        assert!(
            state
                .server_messages(network)
                .iter()
                .any(|message| message.text.contains("kept in server log"))
        );

        let accepted = app::Event::OutgoingAccepted {
            local_id: Some(21),
            target: "outgoing-overflow-peer".into(),
            place: Place::Private,
            text: "accepted without a conversation".into(),
            notice: false,
            action: None,
        };
        assert!(ids.prepare_event(&mut state, network, &accepted));
        let routed = ids.outgoing_accepted_event(
            &state,
            network,
            ids.message_channel(&state, network, "#room"),
            accepted.clone(),
        );
        state.apply(network, routed, &context);
        assert!(
            state
                .server_messages(network)
                .iter()
                .any(|message| message.text.contains("accepted without a conversation"))
        );

        let own_echo = app::Event::OwnPrivateMessage {
            target: "echo-overflow-peer".into(),
            text: "echo without a conversation".into(),
            kind: cayenchat_app::Kind::Message,
            meta: cayenchat_app::MessageMeta::live(),
        };
        assert!(ids.prepare_event(&mut state, network, &own_echo));
        let app::Event::OwnPrivateMessage {
            target,
            text,
            kind,
            meta,
        } = own_echo
        else {
            unreachable!()
        };
        let routed = app::Event::ConversationOwnPrivateMessage {
            conversation: ids.peer_id(&state, network, &target),
            target,
            text,
            kind,
            meta,
        };
        state.apply(network, routed, &context);
        assert!(
            state
                .server_messages(network)
                .iter()
                .any(|message| message.text.contains("echo without a conversation"))
        );

        let unrouted = app::Event::ConversationChannelMessage {
            conversation: None,
            channel: "#unconfigured".into(),
            message: Incoming {
                sender: "alice".into(),
                text: "unregistered channel line".into(),
                kind: cayenchat_app::Kind::Message,
                meta: cayenchat_app::MessageMeta::live(),
                mentioned: false,
                keyword: false,
            },
        };
        state.apply(network, unrouted, &context);
        assert!(
            state
                .server_messages(network)
                .iter()
                .any(|message| message.text.contains("unregistered channel line"))
        );
    }

    #[::core::prelude::v1::test]
    fn adapter_renames_the_exact_source_when_case_mapping_merges_private_names() {
        let network = NetworkId(31);
        let ascii = NameRule::ascii_caseless(&[]);
        let rfc1459 = NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')]);
        let config = NetworkConfig {
            id: network,
            name: "private-source-collision".into(),
            channels: Vec::new(),
            name_rule: ascii,
        };
        let mut desktop = AppState::with_networks(vec![config.clone()]);
        let mut other = AppState::with_networks(vec![config]);
        let mut ids = ConversationIds::empty();
        let curly = ids.peer(&mut desktop, network, "Bob{").unwrap();
        let square = ids.peer(&mut desktop, network, "Bob[").unwrap();
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = EventContext {
            notifications: &notifications,
            window_active: false,
        };
        for (id, name) in [(curly, "Bob{"), (square, "Bob[")] {
            let identity = app::Event::ConversationIdentified {
                id,
                name: name.into(),
                kind: ConversationKind::Private {
                    peer_key: ascii.fold(name),
                },
            };
            desktop.apply(network, identity.clone(), &context);
            other.apply(network, identity, &context);
            let history = app::Event::ConversationPrivateMessage {
                conversation: Some(id),
                message: Incoming {
                    sender: name.into(),
                    text: format!("history for {name}"),
                    kind: cayenchat_app::Kind::Message,
                    meta: cayenchat_app::MessageMeta::live(),
                    mentioned: false,
                    keyword: false,
                },
            };
            desktop.apply(network, history.clone(), &context);
            other.apply(network, history, &context);
        }
        desktop.set_name_rule(network, rfc1459);
        other.set_name_rule(network, rfc1459);
        ids.reindex(&desktop, network, rfc1459);

        let source = ids.peer_id(&desktop, network, "Bob[").unwrap();
        assert_eq!(source, square);
        ids.renamed_peer(&desktop, network, "Bob[", "carol");
        let [identity, rename] = ids
            .renamed_events(
                &desktop,
                network,
                source,
                "Bob[",
                "carol",
                "Bob[ is now known as carol",
            )
            .unwrap();
        for subscriber in [&mut desktop, &mut other] {
            subscriber.apply(network, identity.clone(), &context);
            subscriber.apply(network, rename.clone(), &context);
        }
        let delivered = ids.private_message_event(
            &desktop,
            network,
            Incoming {
                sender: "carol".into(),
                text: "new message".into(),
                kind: cayenchat_app::Kind::Message,
                meta: cayenchat_app::MessageMeta::live(),
                mentioned: false,
                keyword: false,
            },
        );
        for subscriber in [&mut desktop, &mut other] {
            subscriber.apply(network, delivered.clone(), &context);
            let square_texts: Vec<_> = subscriber
                .conversation(square)
                .unwrap()
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect();
            assert!(square_texts.contains(&"new message"));
            assert_eq!(
                subscriber.conversation(curly).unwrap().messages[0].text,
                "history for Bob{"
            );
            assert_eq!(ids.peer_name(network, square), Some("carol"));
        }
    }

    #[::core::prelude::v1::test]
    fn a_second_cut_during_history_recovery_keeps_the_first_resume_position() {
        let network = NetworkId(32);
        let rule = NameRule::ascii_caseless(&[]);
        let config = NetworkConfig {
            id: network,
            name: "double-history-cut".into(),
            channels: vec!["#room".into()],
            name_rule: rule,
        };
        let mut state = AppState::with_networks(vec![config]);
        let mut ids = ConversationIds::new(&state);
        let id = ids.channel_id(&state, network, "#room").unwrap();
        state.joined_channel(network, "#room");
        state.set_status(network, ConnectionStatus::Online);
        state.set_history_paging(network, true);
        state.append_channel_message_at(
            network,
            "#room",
            "alice",
            "before cut",
            cayenchat_app::Kind::Message,
            cayenchat_app::MessageMeta {
                native_id: Some(cayenchat_model::NativeMessageId::new("a").unwrap()),
                ..cayenchat_app::MessageMeta::live()
            },
        );
        state.set_status(network, ConnectionStatus::Disconnected("first cut".into()));
        assert_eq!(
            state.history_resume(network)[0]
                .native_id
                .as_ref()
                .unwrap()
                .as_str(),
            "a"
        );

        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = EventContext {
            notifications: &notifications,
            window_active: false,
        };
        state.set_status(network, ConnectionStatus::Online);
        let request = app::Event::HistoryRequested {
            name: "#room".into(),
            channel: true,
            resumed: true,
        };
        assert!(ids.prepare_event(&mut state, network, &request));
        let requested = ids.resolve_history_event(&state, network, request).unwrap();
        assert!(matches!(
            requested,
            app::Event::ConversationHistoryRequested { conversation, resumed: true }
                if conversation == id
        ));
        state.apply(network, requested, &context);

        state.apply(
            network,
            app::Event::ConversationChannelMessage {
                conversation: Some(id),
                channel: "#room".into(),
                message: Incoming {
                    sender: "alice".into(),
                    text: "live C".into(),
                    kind: cayenchat_app::Kind::Message,
                    meta: cayenchat_app::MessageMeta {
                        native_id: Some(cayenchat_model::NativeMessageId::new("c").unwrap()),
                        ..cayenchat_app::MessageMeta::live()
                    },
                    mentioned: false,
                    keyword: false,
                },
            },
            &context,
        );
        state.set_status(network, ConnectionStatus::Disconnected("second cut".into()));
        ids.prepare_event(&mut state, network, &app::Event::SessionEnded);
        assert_eq!(
            state.history_resume(network)[0]
                .native_id
                .as_ref()
                .unwrap()
                .as_str(),
            "a"
        );

        state.set_status(network, ConnectionStatus::Online);
        let request = app::Event::HistoryRequested {
            name: "#room".into(),
            channel: true,
            resumed: true,
        };
        assert!(ids.prepare_event(&mut state, network, &request));
        let requested = ids.resolve_history_event(&state, network, request).unwrap();
        state.apply(network, requested, &context);
        assert_eq!(
            state.history_resume(network)[0]
                .native_id
                .as_ref()
                .unwrap()
                .as_str(),
            "a"
        );

        let history_line = app::Event::HistoryLine {
            name: "#room".into(),
            channel: true,
            request: None,
            line: Box::new(cayenchat_app::timeline::TimelineLine {
                sender: "alice".into(),
                text: "missed B".into(),
                notice: false,
                action: false,
                attention: false,
                meta: cayenchat_app::MessageMeta {
                    native_id: Some(cayenchat_model::NativeMessageId::new("b").unwrap()),
                    provenance: cayenchat_model::Provenance::Requested,
                    ..cayenchat_app::MessageMeta::live()
                },
            }),
        };
        let line = ids
            .resolve_history_event(&state, network, history_line)
            .unwrap();
        state.apply(network, line, &context);
        let ended = ids
            .resolve_history_event(
                &state,
                network,
                app::Event::HistoryEnded {
                    name: "#room".into(),
                    channel: true,
                    gap_note: None,
                },
            )
            .unwrap();
        state.apply(network, ended, &context);
        let texts: Vec<_> = state
            .conversation(id)
            .unwrap()
            .messages
            .iter()
            .map(|message| message.text.as_str())
            .collect();
        assert!(texts.contains(&"missed B"));
        assert!(texts.contains(&"live C"));
        assert!(state.history_resume(network).is_empty());
    }

    #[::core::prelude::v1::test]
    fn channel_history_request_does_not_recreate_a_deleted_conversation() {
        let mut state = state();
        let mut ids = ConversationIds::new(&state);
        let accepted = ids.prepare_event(
            &mut state,
            NetworkId(2),
            &app::Event::HistoryRequested {
                name: "#deleted".into(),
                channel: true,
                resumed: false,
            },
        );
        assert!(!accepted);
        assert_eq!(state.channel_id(NetworkId(2), "#deleted"), None);
    }

    #[::core::prelude::v1::test]
    fn newly_added_offline_networks_use_adapter_assigned_channel_ids() {
        let mut state = AppState::with_networks(Vec::new());
        let config = NetworkConfig {
            id: NetworkId(7),
            name: "offline".into(),
            channels: vec!["#later".into()],
            name_rule: NameRule::EXACT,
        };
        let mut ids = ConversationIds::empty();
        let id = ids.configured_id(config.id, "#later", config.name_rule);

        state.sync_networks_with_ids(
            std::slice::from_ref(&config),
            &[(config.id, "#later".into(), id)],
        );

        assert_eq!(state.channel_id(config.id, "#later"), Some(id));
    }

    #[::core::prelude::v1::test]
    fn reconnect_keeps_ids_and_removal_never_reuses_them() {
        let mut state = state();
        let mut ids = ConversationIds::new(&state);
        let channels = ids.configured_channels(&state, NetworkId(2), vec!["#room".into()]);
        let id = channels[0].1.unwrap();
        state.reset_network_with_ids(NetworkId(2), channels);
        assert_eq!(ids.channel(&mut state, NetworkId(2), "#room"), Some(id));

        state.remove_channel(id);
        ids.forget(&[id]);
        let recreated = ids.channel(&mut state, NetworkId(2), "#room").unwrap();
        assert_ne!(recreated, id);
        assert!(recreated.0 > id.0);
    }

    #[::core::prelude::v1::test]
    fn private_rename_collision_routes_the_new_nickname_to_the_renamed_id() {
        let mut state = state();
        let mut ids = ConversationIds::new(&state);
        let alice = ids.peer(&mut state, NetworkId(1), "alice").unwrap();
        let old_bob = ids.peer(&mut state, NetworkId(1), "bob").unwrap();
        ids.renamed_peer(&state, NetworkId(1), "alice", "bob");
        state.rename_private(NetworkId(1), "alice", "bob", "bob");
        assert_ne!(alice, old_bob);
        assert_eq!(state.private_id(NetworkId(1), "bob"), Some(alice));
        assert_eq!(state.conversation(old_bob).unwrap().name, "bob");
        assert_eq!(ids.peer_name(NetworkId(1), alice), Some("bob"));
        assert_eq!(ids.peer_name(NetworkId(1), old_bob), None);
    }

    #[::core::prelude::v1::test]
    fn private_ids_survive_case_mapping_round_trip() {
        let network = NetworkId(15);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "mapping-round-trip".into(),
            channels: Vec::new(),
            name_rule: NameRule::ascii_caseless(&[]),
        }]);
        let mut ids = ConversationIds::empty();
        let square = ids.peer(&mut state, network, "Bob[").unwrap();
        let curly = ids.peer(&mut state, network, "Bob{").unwrap();
        assert_ne!(square, curly);

        let rfc1459 = NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')]);
        state.set_name_rule(network, rfc1459);
        ids.reindex(&state, network, rfc1459);
        let ascii = NameRule::ascii_caseless(&[]);
        state.set_name_rule(network, ascii);
        ids.reindex(&state, network, ascii);

        assert_eq!(ids.peer(&mut state, network, "Bob["), Some(square));
        assert_eq!(ids.peer(&mut state, network, "Bob{"), Some(curly));
    }

    #[::core::prelude::v1::test]
    fn signing_in_reindexes_private_ids_for_the_new_connection_rule() {
        let network = NetworkId(16);
        let ascii = NameRule::ascii_caseless(&[]);
        let rfc1459 = NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')]);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "reconnect-mapping".into(),
            channels: Vec::new(),
            name_rule: ascii,
        }]);
        let mut ids = ConversationIds::empty();
        let square = ids.peer(&mut state, network, "Bob[").unwrap();
        let signing_in = app::Event::SigningIn {
            name_rule: rfc1459,
            line: String::new(),
        };

        ids.reindex_for_event(&state, network, &signing_in);
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        state.apply(
            network,
            signing_in,
            &EventContext {
                notifications: &notifications,
                window_active: false,
            },
        );

        assert_eq!(ids.peer(&mut state, network, "Bob["), Some(square));
    }

    #[::core::prelude::v1::test]
    fn renamed_peer_does_not_restore_folded_history_routes_after_mapping_changes() {
        let network = NetworkId(17);
        let ascii = NameRule::ascii_caseless(&[]);
        let rfc1459 = NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')]);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "renamed-mapping".into(),
            channels: Vec::new(),
            name_rule: ascii,
        }]);
        let mut ids = ConversationIds::empty();
        let old_square = ids.peer(&mut state, network, "Bob[").unwrap();
        let old_curly = ids.peer(&mut state, network, "Bob{").unwrap();
        let carol = ids.peer(&mut state, network, "carol").unwrap();

        state.set_name_rule(network, rfc1459);
        ids.reindex(&state, network, rfc1459);
        ids.renamed_peer(&state, network, "carol", "Bob[");
        assert!(state.rename_private_id(network, carol, "Bob["));
        state.set_name_rule(network, ascii);
        ids.reindex(&state, network, ascii);

        assert_eq!(ids.peer(&mut state, network, "Bob["), Some(carol));
        let new_curly = ids.peer(&mut state, network, "Bob{").unwrap();
        assert_ne!(new_curly, old_square);
        assert_ne!(new_curly, old_curly);
        assert_eq!(ids.peer_name(network, old_square), None);
        assert_eq!(ids.peer_name(network, old_curly), None);
    }

    #[::core::prelude::v1::test]
    fn older_history_line_uses_its_request_id_after_name_rule_changes() {
        let network = NetworkId(18);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "history-routing".into(),
            channels: vec!["#room[".into()],
            name_rule: NameRule::ascii_caseless(&[]),
        }]);
        let mut ids = ConversationIds::empty();
        let id = ids
            .channel(&mut state, network, "#room[")
            .expect("configured channel ID");
        state.set_history_paging(network, true);
        state.joined_channel(network, "#room[");
        state.append_channel_message_at(
            network,
            "#room[",
            "alice",
            "existing",
            cayenchat_app::Kind::Message,
            cayenchat_app::MessageMeta {
                native_id: Some(cayenchat_model::NativeMessageId::new("m1").unwrap()),
                ..cayenchat_app::MessageMeta::live()
            },
        );
        let page = state.request_older_history(id).expect("older page");
        state.set_name_rule(network, NameRule::ascii_caseless(&[('[', '{')]));
        ids.reindex(&state, network, state.name_rule(network));

        let resolved = ids
            .resolve_history_event(
                &state,
                network,
                app::Event::HistoryLine {
                    name: "#room{".into(),
                    channel: true,
                    request: Some(page.request),
                    line: Box::new(cayenchat_app::timeline::TimelineLine {
                        sender: "alice".into(),
                        text: "older row".into(),
                        notice: false,
                        action: false,
                        attention: false,
                        meta: cayenchat_app::MessageMeta::live(),
                    }),
                },
            )
            .expect("request ID resolves the old page");
        assert!(matches!(
            resolved,
            app::Event::ConversationHistoryLine { conversation, .. } if conversation == id
        ));
    }

    #[::core::prelude::v1::test]
    fn recent_history_events_keep_the_id_resolved_when_the_request_started() {
        let network = NetworkId(19);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "recent-history-routing".into(),
            channels: vec!["#room[".into()],
            name_rule: NameRule::ascii_caseless(&[]),
        }]);
        let mut ids = ConversationIds::empty();
        let id = ids
            .channel(&mut state, network, "#room[")
            .expect("configured channel ID");
        let requested = app::Event::HistoryRequested {
            name: "#room[".into(),
            channel: true,
            resumed: false,
        };
        assert!(ids.prepare_event(&mut state, network, &requested));
        assert!(matches!(
            ids.resolve_history_event(&state, network, requested),
            Some(app::Event::ConversationHistoryRequested { conversation, resumed: false }) if conversation == id
        ));

        state.set_name_rule(network, NameRule::ascii_caseless(&[('[', '{')]));
        ids.reindex(&state, network, state.name_rule(network));
        let line = ids.resolve_history_event(
            &state,
            network,
            app::Event::HistoryLine {
                name: "#room{".into(),
                channel: true,
                request: None,
                line: Box::new(cayenchat_app::timeline::TimelineLine {
                    sender: "alice".into(),
                    text: "recent row".into(),
                    notice: false,
                    action: false,
                    attention: false,
                    meta: cayenchat_app::MessageMeta::live(),
                }),
            },
        );
        assert!(matches!(
            line,
            Some(app::Event::ConversationHistoryLine { conversation, .. }) if conversation == id
        ));
        assert!(matches!(
            ids.resolve_history_event(
                &state,
                network,
                app::Event::HistoryEnded {
                    name: "#room{".into(),
                    channel: true,
                    gap_note: None,
                }
            ),
            Some(app::Event::ConversationHistoryEnded { conversation, .. }) if conversation == id
        ));
    }

    #[::core::prelude::v1::test]
    fn rename_collision_identity_uses_the_current_route_not_the_old_conversation_kind() {
        let mut state = state();
        let mut ids = ConversationIds::new(&state);
        let alice = ids.peer(&mut state, NetworkId(1), "alice").unwrap();
        let old_bob = ids.peer(&mut state, NetworkId(1), "bob").unwrap();
        ids.renamed_peer(&state, NetworkId(1), "alice", "bob");
        state.rename_private(NetworkId(1), "alice", "bob", "bob");

        let event = ids
            .identify(
                &state,
                NetworkId(1),
                &app::Event::OutgoingAccepted {
                    local_id: None,
                    target: "bob".into(),
                    place: Place::Private,
                    text: String::new(),
                    notice: false,
                    action: None,
                },
            )
            .unwrap();
        match event {
            app::Event::ConversationIdentified {
                id,
                kind: ConversationKind::Private { peer_key },
                ..
            } => {
                assert_eq!(id, alice);
                assert_eq!(peer_key, "bob");
            }
            _ => panic!("expected a private conversation identity"),
        }
        assert_eq!(ids.peer_name(NetworkId(1), alice), Some("bob"));
        assert_eq!(ids.peer_name(NetworkId(1), old_bob), None);
    }
    /// Routes `event` as the window does and applies it, returning what the
    /// host would then do.
    fn dispatch(
        ids: &mut ConversationIds,
        state: &mut AppState,
        network: NetworkId,
        event: app::Event,
    ) -> Vec<Effect> {
        let notifications = cayenchat_app::notifications::NotificationRules::default();
        let context = EventContext {
            notifications: &notifications,
            window_active: false,
        };
        let Some(routed) = ids.route_event(state, network, &event) else {
            return Vec::new();
        };
        if let Some(identified) = ids.identified_event(state, network, routed, &event) {
            state.apply(network, identified, &context);
        }
        state.apply(
            network,
            ConversationIds::channel_event(routed, event),
            &context,
        )
    }

    fn join(channel: &str) -> app::Event {
        app::Event::Joined {
            channel: channel.into(),
            replayed: false,
            line: format!("joined {channel}"),
        }
    }

    fn part(channel: &str) -> app::Event {
        app::Event::OwnParted {
            channel: channel.into(),
            line: format!("left {channel}"),
            activity: format!("left {channel}"),
            meta: cayenchat_app::MessageMeta::live(),
            log: Vec::new(),
        }
    }

    struct Pair {
        state: AppState,
        ids: ConversationIds,
        network: NetworkId,
        square: ConversationId,
        curly: ConversationId,
    }

    /// `#room[` and `#room{` configured under ASCII, which RFC1459 later
    /// compares equal.
    fn pair(network: NetworkId) -> Pair {
        let ascii = NameRule::ascii_caseless(&[]);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "pair".into(),
            channels: Vec::new(),
            name_rule: ascii,
        }]);
        let mut ids = ConversationIds::empty();
        let configured =
            ids.configured_channels(&state, network, vec!["#room[".into(), "#room{".into()]);
        let (square, curly) = (configured[0].1.unwrap(), configured[1].1.unwrap());
        state.reset_network_with_ids(network, configured);
        Pair {
            state,
            ids,
            network,
            square,
            curly,
        }
    }

    fn rfc1459() -> NameRule {
        NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')])
    }

    fn set_rule(pair: &mut Pair, rule: NameRule) {
        pair.state.set_name_rule(pair.network, rule);
        pair.ids.reindex(&pair.state, pair.network, rule);
        pair.ids.known_rules.insert(pair.network);
    }

    #[::core::prelude::v1::test]
    fn a_single_joined_channel_takes_every_spelling_that_compares_equal() {
        let mut p = pair(NetworkId(41));
        set_rule(&mut p, rfc1459());
        let network = p.network;
        dispatch(&mut p.ids, &mut p.state, network, join("#room{"));
        assert!(p.state.is_active_channel(p.curly));
        assert!(!p.state.is_active_channel(p.square));
        // Receiving, sending and updating by the other spelling all reach B.
        assert_eq!(
            p.ids.message_channel(&p.state, network, "#room["),
            Some(p.curly)
        );
        assert_eq!(
            p.ids.joined_channel(&p.state, network, "#room["),
            Some(p.curly)
        );
        dispatch(
            &mut p.ids,
            &mut p.state,
            network,
            app::Event::Members {
                channel: "#room[".into(),
                members: vec![cayenchat_model::Member::plain("alice")],
            },
        );
        dispatch(
            &mut p.ids,
            &mut p.state,
            network,
            app::Event::Topic {
                channel: "#room[".into(),
                topic: "t".into(),
                changed_by: None,
                server_time: None,
            },
        );
        dispatch(
            &mut p.ids,
            &mut p.state,
            network,
            app::Event::ChannelModes {
                channel: "#room[".into(),
                label: "+nt".into(),
            },
        );
        assert_eq!(p.state.conversation(p.curly).unwrap().members.len(), 1);
        assert_eq!(p.state.conversation(p.curly).unwrap().topic, "t");
        assert_eq!(
            p.state.conversation(p.curly).unwrap().mode_label.as_deref(),
            Some("+nt")
        );
        assert!(p.state.conversation(p.square).unwrap().members.is_empty());
        // Leaving by the other spelling ends B's membership and keeps both IDs.
        let effects = dispatch(&mut p.ids, &mut p.state, network, part("#room["));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::Parted(id) if *id == p.curly))
        );
        assert!(!p.state.is_active_channel(p.curly));
        assert!(p.state.conversation(p.square).is_some());
        assert!(p.state.conversation(p.curly).is_some());
    }

    #[::core::prelude::v1::test]
    fn a_configured_name_the_state_made_no_row_for_is_forgotten_before_a_join() {
        let mut p = pair(NetworkId(42));
        let network = p.network;
        // An edit of the auto-join list names `#late{`: no row is made for
        // an existing network, so the host forgets the ID again.
        let configured = p
            .ids
            .configured_channels(&p.state, network, vec!["#late{".to_owned()]);
        let late = configured[0].1.unwrap();
        assert!(p.state.conversation(late).is_none());
        p.ids.forget(&[late]);
        // A JOIN of that name makes its own row and not the forgotten ID.
        let joined = p.ids.joined_channel(&p.state, network, "#late{");
        assert_eq!(joined, None);
        dispatch(&mut p.ids, &mut p.state, network, join("#late{"));
        let joined = p.ids.joined_channel(&p.state, network, "#late{").unwrap();
        assert_ne!(joined, late);
        assert!(p.state.is_active_channel(joined));
    }

    #[::core::prelude::v1::test]
    fn two_joined_channels_that_now_compare_equal_are_never_picked_by_id_or_order() {
        let mut p = pair(NetworkId(42));
        let network = p.network;
        dispatch(&mut p.ids, &mut p.state, network, join("#room["));
        dispatch(&mut p.ids, &mut p.state, network, join("#room{"));
        set_rule(&mut p, rfc1459());
        assert_eq!(
            p.ids.message_channel(&p.state, network, "#room["),
            Some(p.square)
        );
        assert_eq!(
            p.ids.message_channel(&p.state, network, "#room{"),
            Some(p.curly)
        );
        // No exact spelling and two candidates: neither is left.
        let effects = dispatch(&mut p.ids, &mut p.state, network, part("#ROOM{"));
        assert!(effects.is_empty());
        assert!(p.state.is_active_channel(p.square));
        assert!(p.state.is_active_channel(p.curly));
        // After A is gone, the other spelling reaches the one left.
        dispatch(&mut p.ids, &mut p.state, network, part("#room["));
        assert!(!p.state.is_active_channel(p.square));
        assert_eq!(
            p.ids.message_channel(&p.state, network, "#ROOM{"),
            Some(p.curly)
        );
        assert_eq!(
            p.ids.joined_channel(&p.state, network, "#ROOM{"),
            Some(p.curly)
        );
    }

    #[::core::prelude::v1::test]
    fn leaving_one_of_two_channels_keeps_the_selection_clean_in_the_other() {
        use crate::member_selection::{Click, MemberSelection};

        let rule = rfc1459();
        for (leaves, stays, stay_id_is_square) in
            [("#room[", "#room{", false), ("#room{", "#room[", true)]
        {
            // The remaining channel's updates are delivered by whichever
            // spelling the server uses, here the other case.
            for update in ["left", "renamed", "names", "names-skipped"] {
                let mut p = pair(NetworkId(43));
                let network = p.network;
                dispatch(&mut p.ids, &mut p.state, network, join("#room["));
                dispatch(&mut p.ids, &mut p.state, network, join("#room{"));
                set_rule(&mut p, rule);
                let remaining = if stay_id_is_square { p.square } else { p.curly };
                for channel in ["#room[", "#room{"] {
                    dispatch(
                        &mut p.ids,
                        &mut p.state,
                        network,
                        app::Event::Members {
                            channel: channel.into(),
                            members: vec![
                                cayenchat_model::Member::plain("alice"),
                                cayenchat_model::Member::plain("bob"),
                            ],
                        },
                    );
                }
                dispatch(&mut p.ids, &mut p.state, network, part(leaves));
                assert!(p.state.is_active_channel(remaining));

                let mut selection = MemberSelection::default();
                let members = p.state.conversation(remaining).unwrap().members.clone();
                selection.click(rule, remaining, &members, 0, Click::Only);
                assert!(selection.contains(rule, remaining, &members[0]));
                let chosen = members[0].nickname.clone();

                let names = |nicks: &[&str]| app::Event::Members {
                    channel: stays.into(),
                    members: nicks
                        .iter()
                        .map(|nick| cayenchat_model::Member::plain(*nick))
                        .collect(),
                };
                let event = match update {
                    "left" => app::Event::MemberLeft {
                        channel: stays.into(),
                        nickname: chosen.clone(),
                    },
                    "renamed" => app::Event::MemberRenamed {
                        channel: stays.into(),
                        from: chosen.clone(),
                        to: "renamed".into(),
                    },
                    _ => names(&["bob"]),
                };
                let effects = if update == "names-skipped" {
                    // A roster skipped inside a batch: the adapter still
                    // resolves the channel and the selection follows it.
                    let id = p.ids.joined_channel(&p.state, network, stays);
                    assert_eq!(id, Some(remaining));
                    let users = vec![cayenchat_model::Member::plain("bob")];
                    assert!(selection.retain_present(rule, remaining, &users));
                    Vec::new()
                } else {
                    dispatch(&mut p.ids, &mut p.state, network, event)
                };
                for effect in effects {
                    if let Effect::MembersChanged(id) = effect {
                        let members = p.state.conversation(id).unwrap().members.clone();
                        selection.retain_present(rule, id, &members);
                    }
                }
                // Somebody else takes the nickname: nothing is chosen for them.
                dispatch(
                    &mut p.ids,
                    &mut p.state,
                    network,
                    app::Event::MemberJoined {
                        channel: stays.into(),
                        nickname: chosen.clone(),
                    },
                );
                let members = p.state.conversation(remaining).unwrap().members.clone();
                for member in &members {
                    assert!(
                        !selection.contains(rule, remaining, member),
                        "{leaves} left, {update}: {} stayed chosen",
                        member.nickname
                    );
                }
            }
        }
    }

    #[::core::prelude::v1::test]
    fn own_part_activity_and_join_failure_go_to_the_resolved_channel() {
        let mut p = pair(NetworkId(44));
        let network = p.network;
        dispatch(&mut p.ids, &mut p.state, network, join("#room{"));
        set_rule(&mut p, rfc1459());
        let effects = dispatch(
            &mut p.ids,
            &mut p.state,
            network,
            app::Event::ChannelActivity {
                channel: "#room[".into(),
                text: "alice joined".into(),
                level: ActivityLevel::Note,
                meta: cayenchat_app::MessageMeta::live(),
                log: Vec::new(),
            },
        );
        assert!(effects.is_empty());
        assert_eq!(p.state.conversation(p.curly).unwrap().messages.len(), 1);
        assert!(p.state.conversation(p.square).unwrap().messages.is_empty());

        let mut refused = pair(NetworkId(45));
        let network = refused.network;
        set_rule(&mut refused, rfc1459());
        refused.state.expect_join(network, "#room{");
        dispatch(
            &mut refused.ids,
            &mut refused.state,
            network,
            app::Event::ChannelActivity {
                channel: "#room{".into(),
                text: "join refused".into(),
                level: ActivityLevel::JoinFailed,
                meta: cayenchat_app::MessageMeta::live(),
                log: Vec::new(),
            },
        );
        assert_eq!(
            refused
                .state
                .conversation(refused.curly)
                .unwrap()
                .messages
                .len(),
            1
        );
        assert!(
            refused
                .state
                .conversation(refused.square)
                .unwrap()
                .messages
                .is_empty()
        );
    }

    #[::core::prelude::v1::test]
    fn self_kick_activity_uses_the_id_resolved_before_membership_ended() {
        let mut p = pair(NetworkId(441));
        let network = p.network;
        dispatch(&mut p.ids, &mut p.state, network, join("#room["));
        dispatch(&mut p.ids, &mut p.state, network, join("#room{"));
        set_rule(&mut p, rfc1459());
        dispatch(
            &mut p.ids,
            &mut p.state,
            network,
            app::Event::Parted {
                channel: "#room[".into(),
                line: "kicked from #room[".into(),
            },
        );
        dispatch(
            &mut p.ids,
            &mut p.state,
            network,
            app::Event::ChannelActivity {
                channel: "#room[".into(),
                text: "me was kicked".into(),
                level: ActivityLevel::Alert,
                meta: cayenchat_app::MessageMeta::live(),
                log: Vec::new(),
            },
        );
        assert!(!p.state.is_active_channel(p.square));
        assert!(p.state.is_active_channel(p.curly));
        assert_eq!(p.state.conversation(p.square).unwrap().messages.len(), 1);
        assert!(p.state.conversation(p.curly).unwrap().messages.is_empty());
    }
    #[::core::prelude::v1::test]
    fn the_last_joined_name_is_what_a_rejoin_matches() {
        let network = NetworkId(45);
        let ascii = NameRule::ascii_caseless(&[]);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "rejoin".into(),
            channels: Vec::new(),
            name_rule: rfc1459(),
        }]);
        let mut ids = ConversationIds::empty();
        let configured = ids.configured_channels(&state, network, vec!["#room[".into()]);
        let a = configured[0].1.unwrap();
        state.reset_network_with_ids(network, configured);

        // RFC1459: `#room{` joins A and becomes its last joined name.
        dispatch(&mut ids, &mut state, network, join("#room{"));
        assert!(state.is_active_channel(a));
        // ASCII: A is in as `#room{`, so `#room[` is a new channel.
        state.set_name_rule(network, ascii);
        ids.reindex(&state, network, ascii);
        dispatch(&mut ids, &mut state, network, join("#room["));
        let b = ids.joined_channel(&state, network, "#room[").unwrap();
        assert_ne!(a, b);
        assert_eq!(ids.joined_channel(&state, network, "#room{"), Some(a));

        // The connection drops; both rejoin by what they last were.
        dispatch(&mut ids, &mut state, network, app::Event::SessionEnded);
        for channel in ["#room{", "#room["] {
            assert_eq!(ids.joined_channel(&state, network, channel), None);
        }
        for order in [["#room[", "#room{"], ["#room{", "#room["]] {
            dispatch(&mut ids, &mut state, network, app::Event::SessionEnded);
            for channel in order {
                dispatch(&mut ids, &mut state, network, join(channel));
            }
            assert_eq!(ids.joined_channel(&state, network, "#room["), Some(b));
            assert_eq!(ids.joined_channel(&state, network, "#room{"), Some(a));
        }
    }

    /// D128's example: `#room[` is the only configured name, `#room{` was
    /// joined under RFC1459 (A, registered `#room[`) and `#room[` under ASCII
    /// (B).
    fn registered_name_shared_by_a_and_b() -> (Pair, ConversationId, ConversationId) {
        let network = NetworkId(140);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "d128".into(),
            channels: Vec::new(),
            name_rule: rfc1459(),
        }]);
        let mut ids = ConversationIds::empty();
        let configured = ids.configured_channels(&state, network, vec!["#room[".into()]);
        state.reset_network_with_ids(network, configured);
        dispatch(&mut ids, &mut state, network, join("#room{"));
        let a = ids.joined_channel(&state, network, "#room{").unwrap();
        let ascii = NameRule::ascii_caseless(&[]);
        state.set_name_rule(network, ascii);
        ids.reindex(&state, network, ascii);
        ids.known_rules.insert(network);
        dispatch(&mut ids, &mut state, network, join("#room["));
        let b = ids.joined_channel(&state, network, "#room[").unwrap();
        assert_ne!(a, b);
        let pair = Pair {
            state,
            ids,
            network,
            square: b,
            curly: a,
        };
        (pair, a, b)
    }

    /// The auto-join entries one conversation owns, by the Adapter's match:
    /// removing A's must not take B's setting, in either configuration.
    #[::core::prelude::v1::test]
    fn removing_a_conversation_takes_only_its_own_auto_join_entries() {
        use crate::channel_settings_dialog::{auto_join_listed, remove_auto_join};
        let (p, a, b) = registered_name_shared_by_a_and_b();
        let network = p.network;
        let next = p.ids.next;
        assert_eq!(p.ids.configured_match(&p.state, network, "#room["), Some(b));
        assert_eq!(p.ids.configured_match(&p.state, network, "#room{"), Some(a));
        assert_eq!(p.ids.configured_match(&p.state, network, "#room#"), None);
        assert_eq!(p.ids.next, next, "matching assigns no ID");
        let owns = |id| {
            let (state, ids) = (&p.state, &p.ids);
            move |name: &str| ids.configured_match(state, network, name) == Some(id)
        };
        // Only B's `#room[` is configured: removing A changes nothing.
        let mut profile = crate::settings_with_channels("#room[")
            .selected_profile()
            .unwrap()
            .clone();
        assert!(!auto_join_listed(&profile, owns(a)));
        assert!(!remove_auto_join(&mut profile, owns(a)));
        assert_eq!(profile.channels, "#room[");
        assert!(auto_join_listed(&profile, owns(b)));
        assert!(remove_auto_join(&mut profile, owns(b)));
        assert_eq!(profile.channels, "");
        // Both configured: removing A leaves B's.
        let mut profile = crate::settings_with_channels("#room[,-#room{")
            .selected_profile()
            .unwrap()
            .clone();
        assert!(remove_auto_join(&mut profile, owns(a)));
        assert_eq!(profile.channels, "#room[");
    }

    /// A configured name that now compares equal to two conversations is
    /// neither matched nor numbered, and no conversation changes.
    #[::core::prelude::v1::test]
    fn an_ambiguous_configured_name_matches_nothing_and_assigns_nothing() {
        let (mut p, a, b) = registered_name_shared_by_a_and_b();
        let network = p.network;
        set_rule(&mut p, rfc1459());
        let next = p.ids.next;
        assert_eq!(p.ids.configured_match(&p.state, network, "#ROOM{"), None);
        let result = p
            .ids
            .configured_channels(&p.state, network, vec!["#ROOM{".into()]);
        assert_eq!(result, vec![("#ROOM{".to_owned(), None)]);
        assert_eq!(p.ids.next, next);
        assert!(p.state.conversation(a).is_some());
        assert!(p.state.conversation(b).is_some());
    }

    /// A topic or mode prompt opened on A sends only while A is joined under
    /// the name it showed; after A is gone the Adapter names nothing for it,
    /// even though B now answers to that spelling.
    #[::core::prelude::v1::test]
    fn a_prompt_opened_on_a_is_refused_once_a_has_left() {
        let (mut p, a, b) = registered_name_shared_by_a_and_b();
        let network = p.network;
        let shown = p.ids.send_channel_name(network, a).map(str::to_owned);
        assert_eq!(shown.as_deref(), Some("#room{"));
        dispatch(&mut p.ids, &mut p.state, network, part("#room{"));
        set_rule(&mut p, rfc1459());
        assert_eq!(p.ids.send_channel_name(network, a), None);
        assert_eq!(p.ids.send_channel_name(network, b), Some("#room["));
        assert_ne!(p.ids.send_channel_name(network, a), shown.as_deref());
    }
}
