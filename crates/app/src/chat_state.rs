// SPDX-License-Identifier: MPL-2.0
//! Current chat data. The host owns it in AppState. Views keep their own
//! selection and read marks, and the host handles effects and subscriptions.
use std::collections::{HashMap, HashSet};

use crate::{
    ConnectionStatus, apply_member_change, set_private_identity, set_shown_topic,
    stream::{Change, NetworkInfo, Value},
};
use cayenchat_model::{
    Conversation, ConversationId, ConversationKind, Member, Message, Network, NetworkId,
};

/// Networks and conversations in display order, with their status and logs.
/// This is an in-process model. Only explicitly public fields may be sent
/// to a remote client.
#[derive(Clone, Debug, Default)]
pub struct ChatState {
    pub(super) networks: Vec<Network>,
    pub(super) conversations: Vec<Conversation>,
    pub(super) active_channels: HashSet<ConversationId>,
    pub(super) statuses: HashMap<NetworkId, ConnectionStatus>,
    /// Monotonic across resyncs for both log and roster caches.
    revision_clock: u64,
    received: Option<Box<Received>>,
}

impl ChatState {
    pub fn networks(&self) -> &[Network] {
        &self.networks
    }

    pub fn conversations(&self) -> &[Conversation] {
        &self.conversations
    }

    /// For partial subscriptions use `members` and `lines` to check availability.
    pub fn conversation(&self, id: ConversationId) -> Option<&Conversation> {
        self.conversation_position(id)
            .map(|pos| &self.conversations[pos])
    }

    pub fn status(&self, id: NetworkId) -> Option<&ConnectionStatus> {
        self.statuses.get(&id)
    }

    pub fn is_active_channel(&self, id: ConversationId) -> bool {
        self.active_channels.contains(&id)
    }

    pub(super) fn conversation_position(&self, id: ConversationId) -> Option<usize> {
        if let Some(received) = &self.received {
            return received.conversations.get(&id).map(|d| d.index);
        }
        self.conversations
            .iter()
            .position(|conversation| conversation.id == id)
    }

    /// Where the line `sequence` of conversation `id` is: the conversation's
    /// and the message's index.
    pub(super) fn line_position(
        &self,
        id: ConversationId,
        sequence: u64,
    ) -> Option<(usize, usize)> {
        let position = self.conversation_position(id)?;
        let index = self.conversations[position]
            .messages
            .binary_search_by_key(&sequence, |message| message.sequence)
            .ok()?;
        Some((position, index))
    }

    /// The conversation at `position`, marked as changed in its name or lines
    /// ([`Conversation::revision`]). Every such change goes through here.
    pub(super) fn changed_conversation(&mut self, position: usize) -> &mut Conversation {
        self.revision_clock += 1;
        let conversation = &mut self.conversations[position];
        conversation.revision = self.revision_clock;
        conversation
    }
}

/// Only a subscriber needs to distinguish unavailable details from empty
/// lists. Keep the index with the values it describes, including during sync.
#[derive(Clone, Debug, Default)]
struct Received {
    positions: HashMap<NetworkId, usize>,
    conversations: HashMap<ConversationId, Detail>,
}

#[derive(Clone, Debug, Default)]
struct Detail {
    index: usize,
    members: bool,
    lines: bool,
    omitted_before: Option<u64>,
    history_gap: bool,
}

impl ChatState {
    /// Start with a fresh index. Keep revision numbers moving when replacing
    /// a previous sync so cached panes cannot mistake new rows for old ones.
    pub(super) fn staging(&self) -> Self {
        Self {
            received: Some(Box::default()),
            revision_clock: self.revision_clock,
            ..Self::default()
        }
    }

    /// The state that one complete set of values (a snapshot body, D133)
    /// replaces this one with, applied as the sync of a subscription is.
    /// Values come in sync order: a network before its conversations, a
    /// conversation before its members and lines.
    pub fn replaced_by(&self, values: impl IntoIterator<Item = Value>) -> Self {
        let mut next = self.staging();
        for value in values {
            next.set(value);
        }
        next
    }

    fn detail(&self, id: ConversationId) -> Option<&Detail> {
        self.received.as_ref()?.conversations.get(&id)
    }

    /// None if unknown or outside the detail scope. Some(&[]) is a known empty roster.
    pub fn members(&self, id: ConversationId) -> Option<&[Member]> {
        self.conversation(id)
            .filter(|_| self.detail(id).is_none_or(|d| d.members))
            .map(|c| c.members.as_slice())
    }

    /// None if unknown or outside the detail scope. Some(&[]) is a known empty log.
    pub fn lines(&self, id: ConversationId) -> Option<&[Message]> {
        self.conversation(id)
            .filter(|_| self.detail(id).is_none_or(|d| d.lines))
            .map(|c| c.messages.as_slice())
    }

    /// Whether a sync received over a transport may carry `value` next:
    /// each network, conversation and detail once, and after what it
    /// belongs to.
    #[cfg(feature = "stream-wire")]
    pub(super) fn admits_in_sync(&self, value: &Value) -> bool {
        let Some(received) = &self.received else {
            return false;
        };
        match value {
            Value::Network(network) => !received.positions.contains_key(&network.id),
            Value::Conversation(info) => {
                received.positions.contains_key(&info.network)
                    && !received.conversations.contains_key(&info.id)
            }
            Value::Members { conversation, .. } => {
                self.detail(*conversation).is_some_and(|d| !d.members)
            }
            Value::Lines { conversation, .. } => {
                self.detail(*conversation).is_some_and(|d| !d.lines)
            }
            // A sync lists conversations in their order.
            Value::Order { .. } => false,
        }
    }

    /// A host sends the members and lines of a conversation together.
    #[cfg(feature = "stream-wire")]
    pub(super) fn details_are_paired(&self) -> bool {
        self.received
            .as_ref()
            .is_some_and(|r| r.conversations.values().all(|d| d.members == d.lines))
    }

    pub(super) fn set(&mut self, value: Value) {
        let Some(received) = self.received.as_mut() else {
            return;
        };
        match value {
            Value::Network(NetworkInfo {
                id,
                name,
                position,
                status,
            }) => {
                self.statuses.insert(id, status);
                let old = received.positions.insert(id, position);
                if old.is_none() {
                    // The initial sync normally arrives in display order.
                    let ordered = self
                        .networks
                        .last()
                        .is_none_or(|n| received.positions[&n.id] <= position);
                    self.networks.push(Network { id, name });
                    if ordered {
                        return;
                    }
                } else if let Some(network) = self.networks.iter_mut().find(|n| n.id == id) {
                    network.name = name;
                }
                if old != Some(position) {
                    self.networks.sort_by_key(|n| received.positions[&n.id]);
                }
            }
            Value::Conversation(info) => {
                if !self.statuses.contains_key(&info.network) {
                    return;
                }
                if info.joined {
                    self.active_channels.insert(info.id);
                } else {
                    self.active_channels.remove(&info.id);
                }
                if let Some(detail) = received.conversations.get(&info.id) {
                    let index = detail.index;
                    let held = &mut self.conversations[index];
                    let renamed = match info.kind {
                        ConversationKind::Private { peer_key } => set_private_identity(
                            &mut held.kind,
                            &mut held.name,
                            &peer_key,
                            &info.name,
                        ),
                        kind => {
                            let changed = held.name != info.name || held.kind != kind;
                            held.kind = kind;
                            held.name = info.name;
                            changed
                        }
                    };
                    set_shown_topic(&mut held.topic, &info.topic);
                    held.mode_label = info.mode_label;
                    if renamed {
                        self.changed_conversation(index);
                    }
                } else {
                    let index = self.conversations.len();
                    received.conversations.insert(
                        info.id,
                        Detail {
                            index,
                            ..Default::default()
                        },
                    );
                    self.conversations.push(Conversation {
                        id: info.id,
                        network: info.network,
                        kind: info.kind,
                        name: info.name,
                        topic: info.topic,
                        mode_label: info.mode_label,
                        messages: Vec::new(),
                        members: Vec::new(),
                        revision: 0,
                        members_revision: 0,
                    });
                    self.changed_conversation(index);
                }
            }
            Value::Members {
                conversation,
                members,
            } => {
                if let Some(d) = received.conversations.get_mut(&conversation) {
                    let c = &mut self.conversations[d.index];
                    if !d.members || c.members != members {
                        d.members = true;
                        c.members = members;
                        self.revision_clock += 1;
                        c.members_revision = self.revision_clock;
                    }
                }
            }
            Value::Lines {
                conversation,
                lines,
                omitted_before,
                history_gap,
            } => {
                if let Some(d) = received.conversations.get_mut(&conversation) {
                    d.lines = true;
                    d.omitted_before = omitted_before;
                    d.history_gap = history_gap;
                    let index = d.index;
                    self.changed_conversation(index).messages = lines;
                }
            }
            Value::Order {
                network,
                conversations,
            } => {
                let ranks: HashMap<_, _> = conversations.into_iter().zip(0..).collect();
                // Stable: other networks keep the order they have.
                self.conversations.sort_by_cached_key(|c| {
                    let rank = if c.network == network {
                        ranks.get(&c.id).copied().unwrap_or(usize::MAX)
                    } else {
                        0
                    };
                    (received.positions.get(&c.network).copied(), rank)
                });
                for (index, c) in self.conversations.iter().enumerate() {
                    if let Some(detail) = received.conversations.get_mut(&c.id) {
                        detail.index = index;
                    }
                }
            }
        }
    }

    pub(super) fn change(&mut self, change: Change) {
        match change {
            Change::Set(value) => self.set(value),
            Change::NetworkAdded(info) => self.set(Value::Network(info)),
            Change::ConversationAdded(info) => self.set(Value::Conversation(info)),
            Change::NetworkRemoved(id) => {
                self.networks.retain(|n| n.id != id);
                self.statuses.remove(&id);
                if let Some(r) = self.received.as_mut() {
                    r.positions.remove(&id);
                }
                self.forget_received(|c| c.network == id);
            }
            Change::ConversationRemoved(id) => self.forget_received(|c| c.id == id),
            Change::Member {
                conversation,
                change,
            } => {
                if let Some(index) = self
                    .detail(conversation)
                    .filter(|d| d.members)
                    .map(|d| d.index)
                {
                    let c = &mut self.conversations[index];
                    if apply_member_change(&mut c.members, &change) {
                        self.revision_clock += 1;
                        c.members_revision = self.revision_clock;
                    }
                }
            }
            Change::Lines {
                conversation,
                from,
                to,
                lines,
            } => {
                if let Some(d) = self.detail(conversation).filter(|d| d.lines) {
                    crate::replace_lines(
                        &mut self.changed_conversation(d.index).messages,
                        from,
                        to,
                        lines,
                    );
                }
            }
            Change::Trimmed {
                conversation,
                before,
            } => {
                if let Some(d) = self.detail(conversation).filter(|d| d.lines) {
                    crate::drop_lines_before(
                        &mut self.changed_conversation(d.index).messages,
                        before,
                    );
                }
            }
        }
    }

    fn forget_received(&mut self, remove: impl Fn(&Conversation) -> bool) {
        let Some(r) = self.received.as_mut() else {
            return;
        };
        let mut index = 0;
        self.conversations.retain(|c| {
            if remove(c) {
                self.active_channels.remove(&c.id);
                r.conversations.remove(&c.id);
                return false;
            }
            if let Some(d) = r.conversations.get_mut(&c.id) {
                d.index = index;
            }
            index += 1;
            true
        });
    }
}

impl ChatState {
    /// Where this replica's lines of each detail conversation end, for the
    /// next [`AppState::subscribe`](crate::AppState::subscribe) call's [`Scope::resume_after`](crate::stream::Scope::resume_after): the newer
    /// of its last line and the last line it was told was left out (a
    /// conversation it asked no lines of); 0 for one that had none at all.
    pub fn resume_points(&self) -> HashMap<ConversationId, u64> {
        self.conversations
            .iter()
            .filter_map(|c| {
                let detail = self.detail(c.id).filter(|d| d.lines)?;
                let lines = &c.messages;
                // An older line confirmed later (a send that was left out)
                // may sit below what was left out: never step back.
                let end = lines
                    .last()
                    .map(|line| line.sequence)
                    .into_iter()
                    .chain(detail.omitted_before)
                    .max()
                    .unwrap_or(0);
                Some((c.id, end))
            })
            .collect()
    }

    /// The sequence of the newest older retained line the host has that this
    /// replica was not given, if any.
    pub fn omitted_before(&self, id: ConversationId) -> Option<u64> {
        self.detail(id)?.omitted_before
    }

    /// Whether a resync's retained lines had no overlap with the lines held
    /// before it. This distinguishes a lost interval from an ordinary sync
    /// that omitted older retained lines due to its count limit.
    pub fn history_gap(&self, id: ConversationId) -> bool {
        self.detail(id).is_some_and(|held| held.history_gap)
    }
}
