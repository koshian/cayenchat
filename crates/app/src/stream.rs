// SPDX-License-Identifier: MPL-2.0
//! The common event stream (D128): what a second subscriber of the
//! application state sees, and how it keeps its copy.
//!
//! [`AppState`](crate::AppState) owns every value; a subscription only
//! receives them. [`AppState::subscribe`](crate::AppState::subscribe) fixes
//! the current values and the changes after them at one point (the state is
//! updated through `&mut self`, so nothing can come in between): the
//! subscriber's queue starts with the current values, framed by
//! [`Item::SyncBegin`] and [`Item::SyncEnd`], and every later change follows
//! it, once and in the order it was applied. Applying a current value never
//! writes, notifies or marks anything: the stream carries values, and the
//! [`Effect`](crate::events::Effect)s of an event are still returned to the
//! host once, by `apply`.
//!
//! What the stream carries is the part of the state the frontends share:
//! connection status, networks, conversations with their joined state and
//! topic, members and the retained lines. Diagnostics, server logs, accounts
//! and avatars are the host's own and never enter it.
//!
//! A subscriber that does not keep up is cut off: its queue is freed at
//! once and [`AppState::poll_subscription`](crate::AppState::poll_subscription)
//! says the subscription is over (`None`), as it does for one that was
//! closed. The consumer then syncs again with a new subscription. A
//! [`ChatStateSync`] applies deliveries to the consumer’s [`ChatState`].
//!
//! The rules that change the shared values (the member list, the retained
//! lines) are single functions in [`crate`]; the state and every replica
//! call them, so the copies cannot drift.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque, hash_map::RandomState},
    hash::{BuildHasher, Hasher},
};

use cayenchat_model::{
    Conversation, ConversationId, ConversationKind, Member, MemberChange, Message, NetworkId,
};

use crate::{ChatState, ConnectionStatus};

#[cfg(feature = "stream-wire")]
pub mod wire;

/// Subscriptions open at once.
pub const MAX_SUBSCRIPTIONS: usize = 8;
/// Changes a subscriber may have waiting, and their estimated bytes. Past
/// either it is cut off.
pub const MAX_QUEUED_CHANGES: usize = 4_096;
pub const MAX_QUEUED_BYTES: usize = 4 << 20;
/// Conversations in one sync; further ones are reported as omitted.
pub const MAX_SYNC_CONVERSATIONS: usize = 2_000;
/// Conversations whose members and lines one subscription follows.
pub const MAX_DETAIL_CONVERSATIONS: usize = 16;
/// Lines per detail conversation in a sync (its newest ones).
pub const MAX_SYNC_LINES: usize = 500;
/// Estimated bytes of members and lines in one sync.
pub const MAX_SYNC_BYTES: usize = 8 << 20;

/// Names one subscription; never reused, so a late item of a cut-off
/// subscription cannot be taken for the current one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubscriptionId(pub(crate) u64);

/// Names the scope of the IDs one [`AppState`](crate::AppState) assigns
/// (networks, conversations, line sequences): every sync of that state says
/// the same value, and another state, such as after a host restart, says
/// another. A receiver holding IDs compares it before trusting them. It is
/// random, names nothing else and grants nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdSpace(u64);

impl IdSpace {
    pub(crate) fn new() -> Self {
        // The standard library's randomly keyed hasher, which also works in
        // the browser build, where `app` runs too.
        Self(RandomState::new().build_hasher().finish())
    }
}

impl std::fmt::Display for IdSpace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// What a subscription follows beyond the networks and conversations, which
/// it always gets in full (up to [`MAX_SYNC_CONVERSATIONS`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    /// Conversations whose members and lines are wanted, most important
    /// first. Others are known by their [`ConversationInfo`] only.
    pub detail: Vec<ConversationId>,
    /// Newest lines per detail conversation (at most [`MAX_SYNC_LINES`]).
    pub lines: usize,
    /// Where a previous replica's lines of each conversation ended: the later
    /// of its last held line and the last line it was told it left out, else 0
    /// (it held a conversation that had no lines). The host compares these cursors with
    /// its retained logs during resync ([`ChatState::resume_points`]).
    pub resume_after: HashMap<ConversationId, u64>,
}

/// A network as the stream shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkInfo {
    pub id: NetworkId,
    pub name: String,
    /// Place in the display order of networks.
    pub position: usize,
    pub status: ConnectionStatus,
}

/// A conversation as the stream shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationInfo {
    pub id: ConversationId,
    pub network: NetworkId,
    pub kind: ConversationKind,
    pub name: String,
    /// We are in the channel now (a private conversation: the network is
    /// online).
    pub joined: bool,
    pub topic: String,
    pub mode_label: Option<String>,
}

/// A current value. Setting the same value again changes nothing.
#[derive(Clone, Debug)]
pub enum Value {
    Network(NetworkInfo),
    Conversation(ConversationInfo),
    /// All members of a conversation that is in the detail scope.
    Members {
        conversation: ConversationId,
        members: Vec<Member>,
    },
    /// The newest retained lines of a conversation that is in the detail
    /// scope. `omitted_before` is the sequence of the newest older retained
    /// line that is not included, if there is one.
    Lines {
        conversation: ConversationId,
        lines: Vec<Message>,
        omitted_before: Option<u64>,
        history_gap: bool,
    },
    /// The order of a network's conversations on the host. A sync already
    /// lists them in that order; this follows a later change of it. IDs the
    /// receiver does not hold are ignored.
    Order {
        network: NetworkId,
        conversations: Vec<ConversationId>,
    },
}

/// Something that happened after the subscription's values were fixed.
#[derive(Clone, Debug)]
pub enum Change {
    Set(Value),
    /// A network created after this subscription's sync boundary.
    NetworkAdded(NetworkInfo),
    /// A conversation created after this subscription's sync boundary.
    ConversationAdded(ConversationInfo),
    NetworkRemoved(NetworkId),
    ConversationRemoved(ConversationId),
    /// One member joined, left, changed name or role.
    Member {
        conversation: ConversationId,
        change: MemberChange,
    },
    /// The retained lines with sequence in `from..to` are now `lines`.
    Lines {
        conversation: ConversationId,
        from: u64,
        to: u64,
        lines: Vec<Message>,
    },
    /// The conversation no longer retains lines before sequence `before`.
    Trimmed {
        conversation: ConversationId,
        before: u64,
    },
}

/// What a sync left out because of a limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Omitted {
    /// Networks whose current values did not fit.
    pub networks: usize,
    /// Conversations beyond [`MAX_SYNC_CONVERSATIONS`], and with them
    /// everything in them.
    pub conversations: usize,
    /// Detail conversations whose members and lines did not fit.
    pub detail: usize,
}

/// One delivery to a subscriber.
#[derive(Clone, Debug)]
pub enum Item {
    /// The current values follow, up to [`Item::SyncEnd`].
    SyncBegin(SubscriptionId),
    Value(Value),
    SyncEnd(Omitted, IdSpace),
    Change(Change),
}

impl Value {
    /// The detail conversation this value belongs to.
    fn detail(&self) -> Option<ConversationId> {
        match self {
            Self::Members { conversation, .. } | Self::Lines { conversation, .. } => {
                Some(*conversation)
            }
            Self::Network(_) | Self::Conversation(_) | Self::Order { .. } => None,
        }
    }

    fn cost(&self) -> usize {
        match self {
            Self::Network(info) => {
                64 + info.name.len()
                    + match &info.status {
                        ConnectionStatus::Disconnected(reason) => reason.len(),
                        _ => 0,
                    }
            }
            Self::Conversation(info) => {
                96 + info.name.len()
                    + info.topic.len()
                    + info.mode_label.as_ref().map_or(0, String::len)
                    + match &info.kind {
                        ConversationKind::Private { peer_key } => peer_key.len(),
                        ConversationKind::Channel => 0,
                    }
            }
            Self::Members { members, .. } => members_cost(members),
            Self::Lines { lines, .. } => lines_cost(lines),
            Self::Order { conversations, .. } => std::mem::size_of_val(conversations.as_slice()),
        }
    }
}

impl Change {
    fn detail(&self) -> Option<ConversationId> {
        match self {
            Self::Set(value) => value.detail(),
            Self::Member { conversation, .. }
            | Self::Lines { conversation, .. }
            | Self::Trimmed { conversation, .. } => Some(*conversation),
            Self::NetworkRemoved(_)
            | Self::ConversationRemoved(_)
            | Self::NetworkAdded(_)
            | Self::ConversationAdded(_) => None,
        }
    }

    fn cost(&self) -> usize {
        64 + match self {
            Self::Set(value) => value.cost(),
            Self::NetworkAdded(info) => Value::Network(info.clone()).cost(),
            Self::ConversationAdded(info) => Value::Conversation(info.clone()).cost(),
            Self::Lines { lines, .. } => lines_cost(lines),
            Self::Member { change, .. } => member_change_cost(change),
            Self::NetworkRemoved(_) | Self::ConversationRemoved(_) | Self::Trimmed { .. } => 64,
        }
    }
}

fn members_cost(members: &[Member]) -> usize {
    members
        .iter()
        .map(|member| std::mem::size_of::<Member>() + member.nickname.len())
        .sum()
}

fn lines_cost(lines: &[Message]) -> usize {
    lines
        .iter()
        .map(|line| {
            std::mem::size_of::<Message>()
                + line.sender.len()
                + line.text.len()
                + line.native_id.as_ref().map_or(0, |id| id.as_str().len())
                + line
                    .highlights
                    .as_slice()
                    .len()
                    .saturating_mul(std::mem::size_of::<std::ops::Range<usize>>())
                + line
                    .links
                    .as_slice()
                    .iter()
                    .map(|(_, url)| {
                        std::mem::size_of::<(std::ops::Range<usize>, String)>() + url.len()
                    })
                    .sum::<usize>()
        })
        .sum()
}

fn member_change_cost(change: &MemberChange) -> usize {
    std::mem::size_of::<MemberChange>()
        + match change {
            MemberChange::Joined { nickname } | MemberChange::Left { nickname } => nickname.len(),
            MemberChange::Renamed { from, to } => from.len() + to.len(),
            MemberChange::Role(member) => std::mem::size_of::<Member>() + member.nickname.len(),
        }
}

/// A line as subscribers see it: what the host knows about the sender's
/// services account stays with the host.
pub(crate) fn public_line(line: &Message) -> Message {
    Message {
        account: None,
        ..line.clone()
    }
}

struct Subscriber {
    networks: HashSet<NetworkId>,
    conversations: HashSet<ConversationId>,
    detail: HashSet<ConversationId>,
    queue: VecDeque<Queued>,
    /// Counted changes and followed values (not the sync) in `queue`.
    queued_items: usize,
    bytes: usize,
    /// Its sync left conversations out, so it already knows its list is
    /// not complete.
    incomplete: bool,
    /// Called when something is queued for it or it is cut off, so a
    /// consumer can wait for news instead of polling on a timer.
    wake: Option<Wake>,
}

/// Wakes a subscription's consumer. It runs inside the state update, so it
/// must only signal (it must not touch the state).
pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;

impl Subscriber {
    fn wake_up(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

struct Queued {
    item: Item,
    bytes: usize,
    counted: bool,
}

/// The open subscriptions and what each has waiting.
#[derive(Default)]
pub(crate) struct Hub {
    next: u64,
    subscribers: BTreeMap<SubscriptionId, Subscriber>,
}

impl Hub {
    /// No subscription is open, so nothing needs to be built for them.
    pub(crate) fn is_idle(&self) -> bool {
        self.subscribers.is_empty()
    }

    pub(crate) fn is_full(&self) -> bool {
        self.subscribers.len() >= MAX_SUBSCRIPTIONS
    }

    pub(crate) fn has_detail(&self, conversation: ConversationId) -> bool {
        self.subscribers
            .values()
            .any(|subscriber| subscriber.detail.contains(&conversation))
    }

    /// The ID the next subscription will have.
    pub(crate) fn next_id(&self) -> SubscriptionId {
        SubscriptionId(self.next)
    }

    /// Opens subscription [`Hub::next_id`] with its sync already queued.
    pub(crate) fn open(
        &mut self,
        networks: HashSet<NetworkId>,
        conversations: HashSet<ConversationId>,
        detail: HashSet<ConversationId>,
        sync: Vec<Item>,
    ) {
        let incomplete = sync
            .iter()
            .any(|item| matches!(item, Item::SyncEnd(omitted, _) if omitted.conversations > 0));
        self.subscribers.insert(
            SubscriptionId(self.next),
            Subscriber {
                networks,
                conversations,
                detail,
                queue: sync
                    .into_iter()
                    .map(|item| Queued {
                        item,
                        bytes: 0,
                        counted: false,
                    })
                    .collect(),
                queued_items: 0,
                bytes: 0,
                incomplete,
                wake: None,
            },
        );
        self.next += 1;
    }

    pub(crate) fn publish(&mut self, change: Change) {
        let cost = change.cost();
        let detail = change.detail();
        let conversation = match &change {
            Change::Set(Value::Conversation(info)) => Some(info.id),
            Change::ConversationAdded(info) => Some(info.id),
            Change::ConversationRemoved(id) => Some(*id),
            _ => detail,
        };
        let network = match &change {
            Change::Set(Value::Network(info)) => Some(info.id),
            Change::NetworkAdded(info) => Some(info.id),
            Change::NetworkRemoved(id) => Some(*id),
            Change::ConversationAdded(info) => Some(info.network),
            Change::Set(Value::Order { network, .. }) => Some(*network),
            _ => None,
        };
        // A subscriber that cannot be given the change is dropped, queue and
        // all: its next poll says it ended and it syncs again.
        self.subscribers.retain(|_, subscriber| {
            if detail.is_some_and(|id| !subscriber.detail.contains(&id)) {
                return true;
            }
            if let Some(id) = conversation {
                let added = matches!(&change, Change::ConversationAdded(_));
                if added && subscriber.conversations.len() >= MAX_SYNC_CONVERSATIONS {
                    // A list that was complete no longer can be: it syncs
                    // again and learns what was left out.
                    if !subscriber.incomplete {
                        subscriber.wake_up();
                    }
                    return subscriber.incomplete;
                }
                if !added && !subscriber.conversations.contains(&id) {
                    return true;
                }
            }
            if let Some(id) = network {
                let known = subscriber.networks.contains(&id);
                if matches!(&change, Change::NetworkAdded(_)) && known
                    || matches!(&change, Change::Set(Value::Network(_))) && !known
                    || matches!(&change, Change::Set(Value::Order { .. })) && !known
                    || matches!(&change, Change::NetworkRemoved(_)) && !known
                    || matches!(&change, Change::ConversationAdded(_)) && !known
                {
                    return true;
                }
            }
            if subscriber.queued_items >= MAX_QUEUED_CHANGES
                || subscriber.bytes.saturating_add(cost) > MAX_QUEUED_BYTES
            {
                subscriber.wake_up();
                return false;
            }
            subscriber.queued_items += 1;
            subscriber.bytes += cost;
            subscriber.queue.push_back(Queued {
                item: Item::Change(change.clone()),
                bytes: cost,
                counted: true,
            });
            subscriber.wake_up();
            if let Change::ConversationAdded(info) = &change {
                subscriber.conversations.insert(info.id);
            }
            if let Change::ConversationRemoved(id) = &change {
                subscriber.conversations.remove(id);
                subscriber.detail.remove(id);
            }
            if let Change::Set(Value::Network(info)) = &change {
                subscriber.networks.insert(info.id);
            }
            if let Change::NetworkAdded(info) = &change {
                subscriber.networks.insert(info.id);
            }
            if let Change::NetworkRemoved(id) = &change {
                subscriber.networks.remove(id);
            }
            true
        });
    }

    /// Takes up to `limit` waiting items. `None` when the subscription is
    /// over (cut off for being slow, closed, or never opened): IDs are never
    /// reused, so no record of it is needed. `Some` of nothing is a live
    /// subscription with no news.
    pub(crate) fn take(&mut self, id: SubscriptionId, limit: usize) -> Option<Vec<Item>> {
        let subscriber = self.subscribers.get_mut(&id)?;
        let count = limit.min(subscriber.queue.len());
        let items: Vec<Queued> = subscriber.queue.drain(..count).collect();
        for queued in &items {
            if queued.counted {
                subscriber.queued_items = subscriber.queued_items.saturating_sub(1);
            }
            subscriber.bytes = subscriber.bytes.saturating_sub(queued.bytes);
        }
        Some(items.into_iter().map(|queued| queued.item).collect())
    }

    pub(crate) fn close(&mut self, id: SubscriptionId) {
        self.subscribers.remove(&id);
    }

    /// Has `id` call `wake` whenever it gets news or is cut off. Whether `id`
    /// is open.
    pub(crate) fn watch(&mut self, id: SubscriptionId, wake: Wake) -> bool {
        let Some(subscriber) = self.subscribers.get_mut(&id) else {
            return false;
        };
        subscriber.wake = Some(wake);
        true
    }

    /// Adds `conversation` to what `id` follows and queues its current
    /// `values`: after what is waiting, before any later change. Whether it
    /// was added (`id` open, room for another conversation). One that no
    /// longer fits its queue is dropped like any slow subscriber.
    pub(crate) fn follow(
        &mut self,
        id: SubscriptionId,
        conversation: ConversationId,
        values: Vec<Value>,
    ) -> bool {
        let Some(subscriber) = self.subscribers.get_mut(&id) else {
            return false;
        };
        if subscriber.detail.len() >= MAX_DETAIL_CONVERSATIONS
            && !subscriber.detail.contains(&conversation)
        {
            return false;
        }
        if subscriber.detail.contains(&conversation) {
            return true;
        }
        let add_conversation = !subscriber.conversations.contains(&conversation);
        let info = values.iter().find_map(|value| match value {
            Value::Conversation(info) if info.id == conversation => Some(info),
            _ => None,
        });
        if add_conversation && info.is_none() {
            return false;
        }
        let network = info.map(|info| info.network);
        if add_conversation && subscriber.conversations.len() >= MAX_SYNC_CONVERSATIONS {
            return false;
        }
        let add_network = network.is_some_and(|network| !subscriber.networks.contains(&network));
        if add_network
            && !values
                .iter()
                .any(|value| matches!(value, Value::Network(info) if Some(info.id) == network))
        {
            return false;
        }
        let values: Vec<_> = values
            .into_iter()
            .filter(|value| match value {
                Value::Network(info) => add_network && Some(info.id) == network,
                Value::Conversation(info) => info.id == conversation,
                Value::Order { .. } => add_conversation,
                _ => true,
            })
            .collect();
        let cost: usize = values.iter().map(Value::cost).sum();
        if subscriber.queued_items.saturating_add(values.len()) > MAX_QUEUED_CHANGES
            || subscriber.bytes.saturating_add(cost) > MAX_QUEUED_BYTES
        {
            subscriber.wake_up();
            self.subscribers.remove(&id);
            return false;
        }
        if add_conversation {
            subscriber.conversations.insert(conversation);
        }
        if let Some(network) = network.filter(|_| add_network) {
            subscriber.networks.insert(network);
        }
        subscriber.detail.insert(conversation);
        subscriber.queued_items += values.len();
        subscriber.bytes += cost;
        subscriber
            .queue
            .extend(values.into_iter().map(|value| Queued {
                bytes: value.cost(),
                item: Item::Value(value),
                counted: true,
            }));
        subscriber.wake_up();
        true
    }

    pub(crate) fn forget_conversation(&mut self, conversation: ConversationId) {
        for subscriber in self.subscribers.values_mut() {
            subscriber.detail.remove(&conversation);
        }
    }
}

/// Builds the sync of a subscription: its items and what was left out.
pub(crate) struct SyncBuilder {
    pub(crate) items: Vec<Item>,
    bytes: usize,
    omitted: Omitted,
}

impl SyncBuilder {
    pub(crate) fn new(id: SubscriptionId) -> Self {
        Self {
            items: vec![Item::SyncBegin(id)],
            bytes: 0,
            omitted: Omitted::default(),
        }
    }

    pub(crate) fn push(&mut self, value: Value) {
        self.bytes += value.cost();
        self.items.push(Item::Value(value));
    }

    /// Adds a top-level value if the whole sync still fits its byte budget.
    pub(crate) fn push_bounded(&mut self, value: Value) -> bool {
        let cost = value.cost();
        if self.bytes.saturating_add(cost) > MAX_SYNC_BYTES {
            return false;
        }
        self.push(value);
        true
    }

    pub(crate) fn skip_conversations(&mut self, count: usize) {
        self.omitted.conversations += count;
    }

    /// Adds a detail value if the sync still has room for it; otherwise the
    /// conversation is counted as omitted (once).
    pub(crate) fn push_detail(&mut self, values: Vec<Value>) -> bool {
        let cost: usize = values.iter().map(Value::cost).sum();
        if self.bytes.saturating_add(cost) > MAX_SYNC_BYTES {
            self.omitted.detail += 1;
            return false;
        }
        self.bytes += cost;
        self.items.extend(values.into_iter().map(Item::Value));
        true
    }

    pub(crate) fn finish(mut self, id_space: IdSpace) -> Vec<Item> {
        self.items.push(Item::SyncEnd(self.omitted, id_space));
        self.items
    }
}

/// The receiving side of one subscription. Pass the same ChatState on
/// each delivery. Only the unfinished sync is stored here.
#[derive(Debug, Default)]
pub struct ChatStateSync {
    subscription: Option<SubscriptionId>,
    latest_subscription: Option<SubscriptionId>,
    staging: Option<Box<ChatState>>,
    omitted: Omitted,
    id_space: IdSpace,
    lagged: bool,
}

impl ChatStateSync {
    /// Applies an item of subscription `from`. Items of any subscription
    /// but the one being followed (the one whose sync began last) are
    /// ignored. A change before the sync ended cannot come from a correct
    /// subscription (its queue holds the sync first); it ends this one.
    pub fn feed(&mut self, chat: &mut ChatState, from: SubscriptionId, item: Item) {
        match item {
            Item::SyncBegin(id)
                if id == from && self.latest_subscription.is_none_or(|latest| id > latest) =>
            {
                // A new sync supersedes one that never ended.
                self.subscription = Some(id);
                self.latest_subscription = Some(id);
                self.staging = Some(Box::new(chat.staging()));
                self.lagged = false;
            }
            Item::SyncBegin(_) => {}
            _ if self.subscription != Some(from) => {}
            Item::Value(value) => match self.staging.as_mut() {
                Some(staging) => staging.set(value),
                None => chat.set(value),
            },
            Item::SyncEnd(omitted, id_space) => {
                if let Some(staging) = self.staging.take() {
                    *chat = *staging;
                    self.omitted = omitted;
                    self.id_space = id_space;
                }
            }
            Item::Change(change) => {
                if self.staging.is_some() {
                    self.cut_off();
                } else {
                    chat.change(change);
                }
            }
        }
    }

    /// [`AppState::poll_subscription`](crate::AppState::poll_subscription)
    /// said subscription `from` is over (it was cut off for being slow):
    /// nothing more of it is applied and the replica needs a new sync. This
    /// holds before the sync began too, and for a subscription that an
    /// already newer one superseded it does nothing.
    pub fn ended(&mut self, from: SubscriptionId) {
        if self.latest_subscription.is_none_or(|latest| from >= latest) {
            self.latest_subscription = Some(from);
            self.cut_off();
        }
    }

    /// The subscription is over for this replica: nothing more of it is
    /// applied, and a sync that had not ended is dropped.
    fn cut_off(&mut self) {
        self.subscription = None;
        self.staging = None;
        self.lagged = true;
    }

    /// The connection to the subscription broke. A sync that had not ended
    /// is dropped; what was held before stays until the next sync replaces
    /// it.
    pub fn disconnected(&mut self) {
        self.staging = None;
        self.subscription = None;
    }

    /// The current subscription has completed its initial sync.
    pub fn is_ready(&self) -> bool {
        self.subscription.is_some() && self.staging.is_none()
    }

    /// A sync has begun and not ended.
    pub fn is_syncing(&self) -> bool {
        self.staging.is_some()
    }

    /// The subscription was cut off for being too slow.
    pub fn needs_resync(&self) -> bool {
        self.lagged
    }

    /// What the last finished sync left out because of a limit. A replica
    /// whose sync omitted something is not complete.
    pub fn omitted(&self) -> Omitted {
        self.omitted
    }

    /// The scope of the IDs in the values of the last finished sync.
    pub fn id_space(&self) -> IdSpace {
        self.id_space
    }
}

impl crate::AppState {
    /// Opens a subscription to the shared values. Its queue starts with the
    /// current values, in the order a receiver needs them (networks before
    /// the conversations in them), and every change made afterwards follows.
    /// `None` when [`MAX_SUBSCRIPTIONS`] are open.
    pub fn subscribe(&mut self, scope: &Scope) -> Option<SubscriptionId> {
        if self.stream.is_full() {
            return None;
        }
        let id = self.stream.next_id();
        let mut sync = SyncBuilder::new(id);
        let mut networks: Vec<NetworkInfo> = (0..self.networks().len())
            .map(|position| self.network_info(position))
            .collect();
        networks.sort_by_key(|network| network.position);
        let mut included_networks = HashSet::new();
        for network in networks {
            if sync.push_bounded(Value::Network(network.clone())) {
                included_networks.insert(network.id);
            } else {
                sync.omitted.networks += 1;
            }
        }
        let mut ordered: Vec<_> = self.conversations().iter().collect();
        let preferred: HashSet<_> = scope
            .detail
            .iter()
            .take(MAX_DETAIL_CONVERSATIONS)
            .copied()
            .collect();
        ordered.sort_by_key(|conversation| !preferred.contains(&conversation.id));
        let shown = ordered.len().min(MAX_SYNC_CONVERSATIONS);
        sync.skip_conversations(ordered.len() - shown);
        let mut included_conversations = HashSet::new();
        let first_conversation = sync.items.len();
        for conversation in ordered.into_iter().take(shown) {
            if !included_networks.contains(&conversation.network)
                || !sync.push_bounded(Value::Conversation(self.conversation_info(conversation)))
            {
                sync.skip_conversations(1);
            } else {
                included_conversations.insert(conversation.id);
            }
        }
        // Preferred ones were chosen first; all are listed in the host's order.
        if !preferred.is_empty() {
            let places: HashMap<_, _> = self
                .conversations()
                .iter()
                .enumerate()
                .map(|(place, conversation)| (conversation.id, place))
                .collect();
            sync.items[first_conversation..].sort_by_key(|item| match item {
                Item::Value(Value::Conversation(info)) => places.get(&info.id).copied(),
                // Only conversations were pushed since `first_conversation`.
                _ => None,
            });
        }
        let mut detail = HashSet::new();
        let mut requested = HashSet::new();
        for &conversation in &scope.detail {
            if self.conversation(conversation).is_none() || !requested.insert(conversation) {
                continue;
            }
            if requested.len() > MAX_DETAIL_CONVERSATIONS {
                sync.omitted.detail += 1;
                continue;
            }
            let included = included_conversations.contains(&conversation);
            if included
                && !detail.contains(&conversation)
                && sync.push_detail(self.detail_values(
                    conversation,
                    scope.lines,
                    scope.resume_after.get(&conversation).copied(),
                ))
            {
                detail.insert(conversation);
            }
        }
        let items = sync.finish(self.id_space);
        self.stream
            .open(included_networks, included_conversations, detail, items);
        Some(id)
    }

    /// Takes up to `limit` items waiting for `subscription`, oldest first.
    /// `Some` of nothing: the subscription is live and has no news. `None`:
    /// it is over (cut off for falling behind, closed, or not open): feed
    /// that to [`ChatStateSync::ended`] or sync again.
    pub fn poll_subscription(
        &mut self,
        subscription: SubscriptionId,
        limit: usize,
    ) -> Option<Vec<Item>> {
        self.stream.take(subscription, limit)
    }

    /// Has `subscription` call `wake` when something is queued for it or it
    /// is cut off, so the consumer waits for that signal instead of polling
    /// on a timer. `wake` runs inside the state update and must only signal.
    /// Whether the subscription is open.
    pub fn watch_subscription(&mut self, subscription: SubscriptionId, wake: Wake) -> bool {
        self.stream.watch(subscription, wake)
    }

    /// Ends a subscription and frees what it had waiting.
    pub fn unsubscribe(&mut self, subscription: SubscriptionId) {
        self.stream.close(subscription);
    }

    /// Widens `subscription` to the members and the newest `lines` lines of
    /// `conversation`: their current values are queued first, the changes
    /// after them. Whether it was added (not when the subscription is gone,
    /// the conversation unknown or too many are followed).
    pub fn follow(
        &mut self,
        subscription: SubscriptionId,
        conversation: ConversationId,
        lines: usize,
    ) -> bool {
        if self.conversation(conversation).is_none() {
            return false;
        }
        let Some(info) = self
            .conversation(conversation)
            .map(|c| self.conversation_info(c))
        else {
            return false;
        };
        let Some(position) = self
            .networks()
            .iter()
            .position(|network| network.id == info.network)
        else {
            return false;
        };
        let mut values = vec![
            Value::Network(self.network_info(position)),
            Value::Conversation(info),
        ];
        values.extend(self.detail_values(conversation, lines, None));
        values.push(self.order_value(self.networks()[position].id));
        if values.iter().map(Value::cost).sum::<usize>() > MAX_SYNC_BYTES {
            return false;
        }
        self.stream.follow(subscription, conversation, values)
    }

    fn network_info(&self, position: usize) -> NetworkInfo {
        let network = &self.networks()[position];
        NetworkInfo {
            id: network.id,
            name: network.name.clone(),
            position,
            status: self
                .status(network.id)
                .cloned()
                .unwrap_or(ConnectionStatus::Connecting),
        }
    }

    fn conversation_info(&self, conversation: &Conversation) -> ConversationInfo {
        ConversationInfo {
            id: conversation.id,
            network: conversation.network,
            kind: conversation.kind.clone(),
            name: conversation.name.clone(),
            joined: self.is_active_channel(conversation.id),
            topic: conversation.topic.clone(),
            mode_label: conversation.mode_label.clone(),
        }
    }

    /// The members and newest lines of `conversation` as values.
    fn detail_values(
        &self,
        conversation: ConversationId,
        lines: usize,
        resume_after: Option<u64>,
    ) -> Vec<Value> {
        let Some(held) = self.conversation(conversation) else {
            return Vec::new();
        };
        let shown = lines.min(MAX_SYNC_LINES).min(held.messages.len());
        let first = held.messages.len() - shown;
        vec![
            Value::Members {
                conversation,
                members: held.members.clone(),
            },
            Value::Lines {
                conversation,
                lines: held.messages[first..].iter().map(public_line).collect(),
                omitted_before: first
                    .checked_sub(1)
                    .map(|last| held.messages[last].sequence),
                history_gap: resume_after.is_some_and(|sequence| {
                    if shown == 0 {
                        return false;
                    }
                    if sequence == 0 {
                        // The replica held no line at all: lines left out
                        // are lost ones.
                        return first > 0;
                    }
                    match held
                        .messages
                        .iter()
                        .position(|line| line.sequence == sequence)
                    {
                        Some(cursor) => cursor.saturating_add(1) < first,
                        None => held
                            .messages
                            .first()
                            .is_none_or(|line| line.sequence > sequence),
                    }
                }),
            },
        ]
    }

    pub(crate) fn publish_network(&mut self, id: NetworkId) {
        if self.stream.is_idle() {
            return;
        }
        if let Some(position) = self.networks().iter().position(|network| network.id == id) {
            let info = self.network_info(position);
            self.stream.publish(Change::Set(Value::Network(info)));
        }
    }

    /// Publishes the first value of a network created after a sync boundary.
    pub(crate) fn publish_network_added(&mut self, id: NetworkId) {
        if self.stream.is_idle() {
            return;
        }
        if let Some(position) = self.networks().iter().position(|network| network.id == id) {
            self.stream
                .publish(Change::NetworkAdded(self.network_info(position)));
        }
    }

    /// Publishes every network again, after the list or its order changed.
    pub(crate) fn publish_networks(&mut self) {
        for position in 0..self.networks().len() {
            let id = self.networks()[position].id;
            self.publish_network(id);
        }
    }

    pub(crate) fn publish_conversation(&mut self, id: ConversationId) {
        if self.stream.is_idle() {
            return;
        }
        if let Some(conversation) = self.conversation(id) {
            let info = self.conversation_info(conversation);
            self.stream.publish(Change::Set(Value::Conversation(info)));
        }
    }

    fn order_value(&self, network: NetworkId) -> Value {
        Value::Order {
            network,
            conversations: self
                .conversations()
                .iter()
                .filter(|conversation| conversation.network == network)
                .map(|conversation| conversation.id)
                .collect(),
        }
    }

    /// Publishes the order of `network`'s conversations, after it changed.
    pub(crate) fn publish_order(&mut self, network: NetworkId) {
        if self.stream.is_idle() {
            return;
        }
        let order = self.order_value(network);
        self.stream.publish(Change::Set(order));
    }

    /// Publishes the first value of a conversation created after a sync
    /// boundary. Existing conversations use `publish_conversation` instead.
    /// A receiver appends it, so one the host placed earlier is followed by
    /// the order.
    pub(crate) fn publish_conversation_added(&mut self, id: ConversationId) {
        if self.stream.is_idle() {
            return;
        }
        if let Some(conversation) = self.conversation(id) {
            let info = self.conversation_info(conversation);
            let network = info.network;
            let last = self.conversations().iter().rfind(|c| c.network == network);
            let appended = last.is_some_and(|last| last.id == id);
            self.stream.publish(Change::ConversationAdded(info));
            if !appended {
                self.publish_order(network);
            }
        }
    }

    pub(crate) fn publish_removed(&mut self, id: ConversationId) {
        self.stream.publish(Change::ConversationRemoved(id));
        self.stream.forget_conversation(id);
    }

    pub(crate) fn publish_network_removed(&mut self, id: NetworkId) {
        self.stream.publish(Change::NetworkRemoved(id));
    }

    /// Publishes the whole member list of `id` (its roster was replaced).
    pub(crate) fn publish_members(&mut self, id: ConversationId) {
        if !self.stream.has_detail(id) {
            return;
        }
        if let Some(conversation) = self.conversation(id) {
            let members = conversation.members.clone();
            self.stream.publish(Change::Set(Value::Members {
                conversation: id,
                members,
            }));
        }
    }

    /// Replaces followed detail with an empty conversation log after the
    /// host resets a still-existing conversation's connection state.
    pub(crate) fn publish_empty_lines(&mut self, id: ConversationId) {
        if !self.stream.has_detail(id) {
            return;
        }
        if self.conversation(id).is_some() {
            self.stream.publish(Change::Set(Value::Lines {
                conversation: id,
                lines: Vec::new(),
                omitted_before: None,
                history_gap: false,
            }));
        }
    }

    /// Publishes the retained lines of `id` with sequence in `from..to` as
    /// they are now, and `trimmed` when the log dropped its oldest lines.
    pub(crate) fn publish_lines(&mut self, id: ConversationId, from: u64, to: u64, trimmed: bool) {
        if !self.stream.has_detail(id) {
            return;
        }
        let Some(conversation) = self.conversation(id) else {
            return;
        };
        let messages = &conversation.messages;
        let low = messages.partition_point(|line| line.sequence < from);
        let high = messages.partition_point(|line| line.sequence < to);
        let lines = messages[low..high].iter().map(public_line).collect();
        let before = messages.first().map(|line| line.sequence);
        self.stream.publish(Change::Lines {
            conversation: id,
            from,
            to,
            lines,
        });
        if let (true, Some(before)) = (trimmed, before) {
            self.stream.publish(Change::Trimmed {
                conversation: id,
                before,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use cayenchat_model::{ConversationId, Member, NetworkId};

    use super::*;
    use crate::{
        ConnectionStatus, Kind, MessageMeta, NetworkConfig,
        events::{Event, EventContext, Incoming, RoutedEvent},
        notifications::NotificationRules,
        test_rules,
    };

    const NETWORK: NetworkId = NetworkId(1);
    const CHANNEL: ConversationId = ConversationId(1);

    fn state() -> crate::AppState {
        crate::AppState::with_networks(vec![NetworkConfig {
            id: NETWORK,
            name: "network".into(),
            channels: vec!["#room".into()],
            name_rule: test_rules::ASCII,
        }])
    }

    fn apply(state: &mut crate::AppState, event: Event) {
        state.apply(
            NETWORK,
            RoutedEvent {
                conversation: Some(CHANNEL),
                event,
            },
            &EventContext {
                notifications: &NotificationRules::default(),
                window_active: false,
            },
        );
    }

    #[derive(Default)]
    struct Receiver {
        chat: ChatState,
        sync: ChatStateSync,
    }

    impl Receiver {
        fn feed(&mut self, id: SubscriptionId, item: Item) {
            self.sync.feed(&mut self.chat, id, item);
        }
    }

    fn drain(state: &mut crate::AppState, id: SubscriptionId, replica: &mut Receiver) {
        match state.poll_subscription(id, usize::MAX) {
            Some(items) => items.into_iter().for_each(|item| replica.feed(id, item)),
            None => replica.sync.ended(id),
        }
    }

    #[test]
    fn desktop_events_reach_two_replicas_once_after_their_sync_boundary() {
        let mut state = state();
        let first = state
            .subscribe(&Scope {
                detail: vec![CHANNEL],
                lines: MAX_SYNC_LINES,
                ..Scope::default()
            })
            .unwrap();
        let mut first_replica = Receiver::default();
        // Leave the initial snapshot queued while the desktop event path runs.
        let second = state
            .subscribe(&Scope {
                detail: vec![CHANNEL],
                lines: MAX_SYNC_LINES,
                ..Scope::default()
            })
            .unwrap();
        let mut second_replica = Receiver::default();

        apply(
            &mut state,
            Event::Online {
                nickname: "me".into(),
                line: "connected".into(),
            },
        );
        apply(
            &mut state,
            Event::Joined {
                channel: "#room".into(),
                replayed: false,
            },
        );
        apply(
            &mut state,
            Event::ChannelMessage {
                channel: "#room".into(),
                message: Incoming {
                    sender: "alice".into(),
                    text: "hello".into(),
                    kind: Kind::Message,
                    meta: MessageMeta::live(),
                    mentioned: false,
                    keyword: false,
                },
            },
        );
        apply(
            &mut state,
            Event::Members {
                channel: "#room".into(),
                members: vec![Member::plain("alice")],
            },
        );
        apply(
            &mut state,
            Event::Topic {
                channel: "#room".into(),
                topic: "current topic".into(),
                changed_by: None,
                server_time: None,
            },
        );
        apply(
            &mut state,
            Event::ChannelModes {
                channel: "#room".into(),
                label: "+nt".into(),
            },
        );
        apply(
            &mut state,
            Event::Joined {
                channel: "#room".into(),
                replayed: false,
            },
        );

        drain(&mut state, first, &mut first_replica);
        drain(&mut state, second, &mut second_replica);
        for replica in [&first_replica, &second_replica] {
            assert!(replica.chat.is_active_channel(CHANNEL));
            assert_eq!(
                replica.chat.conversation(CHANNEL).unwrap().topic,
                "current topic"
            );
            assert_eq!(
                replica
                    .chat
                    .conversation(CHANNEL)
                    .unwrap()
                    .mode_label
                    .as_deref(),
                Some("+nt")
            );
            assert_eq!(replica.chat.members(CHANNEL).unwrap()[0].nickname, "alice");
            assert_eq!(replica.chat.lines(CHANNEL).unwrap().len(), 1);
            assert_eq!(replica.chat.lines(CHANNEL).unwrap()[0].text, "hello");
        }
        let host_lines = &state.conversation(CHANNEL).unwrap().messages;
        assert_eq!(host_lines.len(), 1);
        let keys = |lines: &[Message]| {
            lines
                .iter()
                .map(|line| (line.sequence, line.sender.clone(), line.text.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(first_replica.chat.lines(CHANNEL).unwrap()),
            keys(host_lines)
        );
        assert_eq!(
            keys(second_replica.chat.lines(CHANNEL).unwrap()),
            keys(host_lines)
        );
    }

    #[test]
    fn a_followed_roster_tracks_roles_and_renames_until_removal() {
        let mut state = state();
        let sub = state.subscribe(&Scope::default()).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, sub, &mut replica);
        assert!(replica.chat.conversation(CHANNEL).is_some());
        assert!(replica.chat.members(CHANNEL).is_none());
        assert!(replica.chat.lines(CHANNEL).is_none());
        assert!(state.follow(sub, CHANNEL, MAX_SYNC_LINES));
        drain(&mut state, sub, &mut replica);
        assert!(replica.chat.members(CHANNEL).unwrap().is_empty());
        assert!(replica.chat.lines(CHANNEL).unwrap().is_empty());

        state.set_members_for(
            NETWORK,
            CHANNEL,
            vec![Member::plain("alice"), Member::plain("bob")],
        );
        state.member_role_for(
            NETWORK,
            CHANNEL,
            Member {
                nickname: "bob".into(),
                symbol: Some('@'),
                operator: true,
            },
        );
        drain(&mut state, sub, &mut replica);
        assert_eq!(
            replica.chat.members(CHANNEL).unwrap(),
            state.conversation(CHANNEL).unwrap().members
        );
        assert!(replica.chat.members(CHANNEL).unwrap()[0].operator);
        state.member_renamed_for(NETWORK, CHANNEL, "bob", "carol");
        drain(&mut state, sub, &mut replica);
        assert_eq!(
            replica.chat.members(CHANNEL).unwrap(),
            state.conversation(CHANNEL).unwrap().members
        );
        assert_eq!(replica.chat.members(CHANNEL).unwrap()[0].nickname, "carol");

        assert_eq!(state.remove_channel(CHANNEL), Some(NETWORK));
        drain(&mut state, sub, &mut replica);
        assert!(replica.chat.conversation(CHANNEL).is_none());
        assert!(replica.chat.members(CHANNEL).is_none());
        assert!(replica.chat.lines(CHANNEL).is_none());
    }

    #[test]
    fn a_replica_follows_renames_and_topics_with_the_states_rules() {
        let mut state = state();
        state.set_status(NETWORK, ConnectionStatus::Online);
        state.joined_channel(NETWORK, "#room");
        let private = ConversationId(77);
        state
            .private_conversation_with_id(NETWORK, "bob", "Bob", private)
            .unwrap();
        let subscription = state.subscribe(&Scope::default()).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);

        state.rename_private_id(NETWORK, private, "Robert");
        state.set_topic(NETWORK, "#room", "a\u{202e}topic");
        drain(&mut state, subscription, &mut replica);

        for info in [CHANNEL, private] {
            let host = state.conversation(info).unwrap();
            let held = replica.chat.conversation(info).unwrap();
            assert_eq!(
                (&held.kind, &held.name, &held.topic),
                (&host.kind, &host.name, &host.topic)
            );
        }
        assert_eq!(replica.chat.conversation(private).unwrap().name, "Robert");
    }

    #[test]
    fn initial_sync_copies_current_values_without_replaying_or_logging_them() {
        let mut state = state();
        state.set_status(NETWORK, ConnectionStatus::Online);
        state.joined_channel(NETWORK, "#room");
        state.set_topic(NETWORK, "#room", "already set");
        state.set_members(NETWORK, "#room", vec![Member::plain("alice")]);
        state.append_conversation_activity(CHANNEL, "already retained".into());
        let before = state.conversation(CHANNEL).unwrap().messages.len();

        let subscription = state
            .subscribe(&Scope {
                detail: vec![CHANNEL],
                lines: MAX_SYNC_LINES,
                ..Scope::default()
            })
            .unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);

        assert_eq!(state.conversation(CHANNEL).unwrap().messages.len(), before);
        assert!(
            state
                .poll_subscription(subscription, usize::MAX)
                .is_some_and(|items| items.is_empty())
        );
        assert!(replica.chat.is_active_channel(CHANNEL));
        assert_eq!(
            replica.chat.conversation(CHANNEL).unwrap().topic,
            "already set"
        );
        assert_eq!(replica.chat.members(CHANNEL).unwrap()[0].nickname, "alice");
        assert_eq!(
            replica.chat.lines(CHANNEL).unwrap()[0].text,
            "already retained"
        );
        assert_eq!(replica.chat.omitted_before(CHANNEL), None);
    }

    #[test]
    fn resync_can_select_an_omitted_conversation_before_filling_the_limit() {
        let networks = (1..=3)
            .map(|id| NetworkConfig {
                id: NetworkId(id),
                name: format!("network {id}"),
                channels: Vec::new(),
                name_rule: test_rules::ASCII,
            })
            .collect();
        let mut state = crate::AppState::with_networks(networks);
        for raw in 1..=2_001 {
            let id = ConversationId(raw);
            let network = NetworkId((raw - 1) % 3 + 1);
            assert_eq!(
                state.ensure_channel_with_id(network, &format!("#room{raw}"), id),
                Some(id)
            );
        }
        let omitted = ConversationId(2_001);
        let subscription = state.subscribe(&Scope::default()).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);
        assert!(replica.chat.conversation(omitted).is_none());

        state.set_topic(NetworkId(3), "#room2001", "after follow");
        state.unsubscribe(subscription);
        replica.sync.disconnected();
        let selected = state
            .subscribe(&Scope {
                detail: vec![omitted],
                lines: MAX_SYNC_LINES,
                ..Scope::default()
            })
            .unwrap();
        drain(&mut state, selected, &mut replica);
        assert_eq!(
            replica.chat.conversation(omitted).unwrap().name,
            "#room2001"
        );
        assert_eq!(
            replica.chat.conversation(omitted).unwrap().topic,
            "after follow"
        );
        assert!(replica.chat.lines(omitted).unwrap().is_empty());
        state.set_topic(NetworkId(3), "#room2001", "live after sync");
        drain(&mut state, selected, &mut replica);
        assert_eq!(
            replica.chat.conversation(omitted).unwrap().topic,
            "live after sync"
        );
    }

    #[test]
    fn reset_keeps_detail_scope_for_conversations_that_keep_their_ids() {
        let mut state = state();
        state.joined_channel(NETWORK, "#room");
        state.set_topic(NETWORK, "#room", "before reset");
        state.append_conversation_activity(CHANNEL, "old line".into());
        let subscription = state
            .subscribe(&Scope {
                detail: vec![CHANNEL],
                lines: MAX_SYNC_LINES,
                ..Scope::default()
            })
            .unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);

        assert!(
            state
                .reset_network_with_ids(NETWORK, vec![("#room".into(), CHANNEL)])
                .is_empty()
        );
        state.append_conversation_activity(CHANNEL, "new line".into());
        drain(&mut state, subscription, &mut replica);
        assert_eq!(replica.chat.lines(CHANNEL).unwrap().len(), 1);
        assert_eq!(replica.chat.lines(CHANNEL).unwrap()[0].text, "new line");
        assert!(!replica.chat.is_active_channel(CHANNEL));
        assert!(replica.chat.conversation(CHANNEL).unwrap().topic.is_empty());
    }

    #[test]
    fn removing_a_network_preserves_the_remaining_detail_and_revisions() {
        let config = |id| NetworkConfig {
            id,
            name: format!("network{}", id.0),
            channels: vec!["#room".into()],
            name_rule: test_rules::ASCII,
        };
        let other = NetworkId(2);
        let mut state = crate::AppState::with_networks(vec![config(NETWORK), config(other)]);
        let kept = state.channel_id(other, "#room").unwrap();
        state.joined_channel(NETWORK, "#room");
        let scope = Scope {
            detail: vec![CHANNEL, kept],
            lines: MAX_SYNC_LINES,
            ..Scope::default()
        };
        let sub = state.subscribe(&scope).unwrap();
        let mut receiver = Receiver::default();
        drain(&mut state, sub, &mut receiver);
        let revisions = |r: &Receiver| {
            let c = r.chat.conversation(kept).unwrap();
            (c.revision, c.members_revision)
        };
        let (log, roster) = revisions(&receiver);
        assert!(receiver.chat.is_active_channel(CHANNEL));
        state.sync_networks(&[config(other)]);
        state.set_members_for(other, kept, vec![Member::plain("alice")]);
        drain(&mut state, sub, &mut receiver);
        assert!(receiver.chat.status(NETWORK).is_none());
        assert!(!receiver.chat.is_active_channel(CHANNEL));
        assert!(receiver.chat.conversation(CHANNEL).is_none());
        assert_eq!(receiver.chat.networks()[0].id, other);
        assert_eq!(receiver.chat.members(kept), state.chat().members(kept));
        let (same_log, new_roster) = revisions(&receiver);
        assert_eq!(same_log, log);
        assert!(new_roster > roster);
        state.append_conversation_activity(kept, "kept".into());
        drain(&mut state, sub, &mut receiver);
        assert_eq!(receiver.chat.lines(kept).unwrap()[0].text, "kept");
        let (new_log, same_roster) = revisions(&receiver);
        assert!(new_log > log);
        assert_eq!(same_roster, new_roster);

        // Even a full set of new values is invisible until SyncEnd.
        state.append_conversation_activity(kept, "resynced".into());
        let newer = state.subscribe(&scope).unwrap();
        let mut items = state.poll_subscription(newer, usize::MAX).unwrap();
        let end = items.pop().unwrap();
        for item in items {
            receiver.feed(newer, item);
        }
        assert!(!receiver.sync.is_ready());
        assert_eq!(revisions(&receiver), (new_log, new_roster));
        assert_eq!(receiver.chat.lines(kept).unwrap().len(), 1);
        receiver.feed(newer, end);
        assert!(receiver.sync.is_ready());
        assert_eq!(receiver.chat.lines(kept).unwrap()[1].text, "resynced");
        assert!(revisions(&receiver).0 > new_log);
        assert!(revisions(&receiver).1 > new_roster);
    }

    #[test]
    fn a_replica_lists_conversations_in_the_source_order() {
        let mut state = crate::AppState::with_networks(vec![NetworkConfig {
            id: NETWORK,
            name: "network".into(),
            channels: (0..12).map(|n| format!("#room{n}")).collect(),
            name_rule: test_rules::ASCII,
        }]);
        let subscription = state.subscribe(&Scope::default()).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);
        let order = |replica: &Receiver| {
            replica
                .chat
                .conversations()
                .iter()
                .map(|conversation| conversation.id)
                .collect::<Vec<_>>()
        };
        let mut expected: Vec<_> = state.conversations().iter().map(|c| c.id).collect();
        assert_eq!(order(&replica), expected);

        let added = ConversationId(100);
        state.ensure_channel_with_id(NETWORK, "#later", added);
        drain(&mut state, subscription, &mut replica);
        expected.push(added);
        assert_eq!(order(&replica), expected);
    }

    /// The host, the subscription open from the start and a new one list the
    /// conversations alike.
    fn assert_one_order(
        state: &mut crate::AppState,
        live: SubscriptionId,
        replica: &mut Receiver,
        detail: &[ConversationId],
    ) -> Vec<ConversationId> {
        drain(state, live, replica);
        let fresh = state
            .subscribe(&Scope {
                detail: detail.to_vec(),
                ..Scope::default()
            })
            .unwrap();
        let mut again = Receiver::default();
        drain(state, fresh, &mut again);
        state.unsubscribe(fresh);
        let host = state.chat().server_channels();
        assert_eq!(replica.chat.server_channels(), host, "live");
        assert_eq!(again.chat.server_channels(), host, "fresh");
        // The index follows the rows.
        for conversation in replica.chat.conversations() {
            let held = replica.chat.conversation(conversation.id).unwrap();
            assert_eq!(held.id, conversation.id);
        }
        host.into_iter().flat_map(|(_, ids)| ids).collect()
    }

    #[test]
    fn additions_moves_and_saved_orders_reach_replicas_in_the_host_order() {
        let [a, b, c, d] = [1, 3, 4, 5].map(ConversationId);
        let other = NetworkId(2);
        let bob = ConversationId(10);
        let config = |id, channels: &[&str]| NetworkConfig {
            id,
            name: format!("network {}", id.0),
            channels: channels.iter().map(|&name| name.into()).collect(),
            name_rule: test_rules::ASCII,
        };
        let mut state =
            crate::AppState::with_networks(vec![config(NETWORK, &["#a"]), config(other, &["#x"])]);
        let x = state.channel_id(other, "#x").unwrap();
        state.ensure_channel_with_id(NETWORK, "#b", b);
        state.private_conversation_with_id(NETWORK, "bob", "bob", bob);
        let live = state.subscribe(&Scope::default()).unwrap();
        let mut replica = Receiver::default();
        let order = assert_one_order(&mut state, live, &mut replica, &[]);
        assert_eq!(order, [a, b, bob, x]);

        // Before the private conversation, not after it.
        state.ensure_channel_with_id(NETWORK, "#c", c);
        let order = assert_one_order(&mut state, live, &mut replica, &[]);
        assert_eq!(order, [a, b, c, bob, x]);

        assert!(state.move_conversation(b, crate::MoveTo::First).is_some());
        let order = assert_one_order(&mut state, live, &mut replica, &[]);
        assert_eq!(order, [b, a, c, bob, x]);

        state.set_channel_order(NETWORK, vec!["#c".into(), "#d".into(), "#a".into()]);
        let order = assert_one_order(&mut state, live, &mut replica, &[]);
        assert_eq!(order, [c, a, b, bob, x]);

        // A channel that joins takes its saved place.
        state.ensure_channel_with_id(NETWORK, "#d", d);
        let order = assert_one_order(&mut state, live, &mut replica, &[]);
        assert_eq!(order, [c, d, a, b, bob, x]);

        // Back from a group to a chosen place.
        let group = state.create_group("work").unwrap();
        assert!(state.move_to_group(b, group, None));
        assert!(
            state
                .move_conversation(b, crate::MoveTo::Place(c))
                .is_some()
        );
        let order = assert_one_order(&mut state, live, &mut replica, &[]);
        assert_eq!(order, [b, c, d, a, bob, x]);

        // A detail target is preferred, not moved.
        assert_one_order(&mut state, live, &mut replica, &[bob, a]);
    }

    #[test]
    fn a_detail_target_past_the_limit_is_included_in_its_host_place() {
        let networks = (1..=3)
            .map(|id| NetworkConfig {
                id: NetworkId(id),
                name: format!("network {id}"),
                channels: Vec::new(),
                name_rule: test_rules::ASCII,
            })
            .collect();
        let mut state = crate::AppState::with_networks(networks);
        for raw in 1..=MAX_SYNC_CONVERSATIONS as u32 + 1 {
            let network = NetworkId((raw - 1) % 3 + 1);
            state.ensure_channel_with_id(network, &format!("#room{raw}"), ConversationId(raw));
        }
        let host: Vec<_> = state.conversations().iter().map(|c| c.id).collect();
        let order = |replica: &Receiver| -> Vec<_> {
            replica.chat.conversations().iter().map(|c| c.id).collect()
        };
        // The last one of the first network, past the limit, takes its place.
        let omitted = *host.last().unwrap();
        let target = host[host.len() / 3];
        for detail in [vec![], vec![omitted], vec![target]] {
            let subscription = state
                .subscribe(&Scope {
                    detail: detail.clone(),
                    ..Scope::default()
                })
                .unwrap();
            let mut replica = Receiver::default();
            drain(&mut state, subscription, &mut replica);
            state.unsubscribe(subscription);
            let held = order(&replica);
            let mut expected = host.clone();
            expected.retain(|id| held.contains(id));
            assert_eq!(held, expected, "{detail:?}");
            assert!(detail.iter().all(|id| held.contains(id)));
        }

        // Followed later, once there is room, it takes its place too.
        let subscription = state.subscribe(&Scope::default()).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);
        let missing = *host
            .iter()
            .find(|id| replica.chat.conversation(**id).is_none())
            .unwrap();
        // Put it first on its network, so appending it would be wrong.
        let network = state.conversation(missing).unwrap().network;
        assert!(
            state
                .move_conversation(missing, crate::MoveTo::First)
                .is_some()
        );
        drain(&mut state, subscription, &mut replica);
        let gone = *order(&replica).last().unwrap();
        state.remove_channel(gone).unwrap();
        assert!(state.follow(subscription, missing, 0));
        drain(&mut state, subscription, &mut replica);
        assert_eq!(
            replica.chat.server_channels(),
            state.chat().server_channels()
        );
        assert_eq!(
            replica
                .chat
                .conversations()
                .iter()
                .find(|c| c.network == network)
                .unwrap()
                .id,
            missing
        );
    }

    #[test]
    fn a_conversation_created_after_sync_is_added_as_a_live_value() {
        let mut state = state();
        let subscription = state.subscribe(&Scope::default()).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);

        let added = ConversationId(2);
        assert_eq!(
            state.ensure_channel_with_id(NETWORK, "#later", added),
            Some(added)
        );
        drain(&mut state, subscription, &mut replica);
        assert_eq!(replica.chat.conversation(added).unwrap().name, "#later");
        assert!(state.follow(subscription, added, MAX_SYNC_LINES));
        drain(&mut state, subscription, &mut replica);
        assert!(replica.chat.members(added).is_some());
        assert!(replica.chat.lines(added).is_some());
    }

    #[test]
    fn lagging_before_first_poll_releases_the_slot_and_rejects_late_values() {
        let mut state = state();
        let old = state.subscribe(&Scope::default()).unwrap();
        for index in 0..=MAX_QUEUED_CHANGES {
            let status = if index % 2 == 0 {
                ConnectionStatus::SigningIn
            } else {
                ConnectionStatus::Online
            };
            state.set_status(NETWORK, status);
        }
        let mut replica = Receiver::default();
        drain(&mut state, old, &mut replica);
        assert!(replica.sync.needs_resync());
        assert!(!replica.sync.is_syncing());

        let current = state.subscribe(&Scope::default()).unwrap();
        assert!(current > old);
        replica.feed(old, Item::SyncBegin(old));
        replica.feed(
            old,
            Item::Value(Value::Network(NetworkInfo {
                id: NETWORK,
                name: "stale".into(),
                position: 0,
                status: ConnectionStatus::Online,
            })),
        );
        assert!(replica.sync.needs_resync());
        assert!(!replica.sync.is_syncing());
        assert!(replica.chat.networks().is_empty());
    }

    #[test]
    fn resync_distinguishes_an_ordinary_history_limit_from_a_lost_interval() {
        let mut state = state();
        for index in 0..=MAX_SYNC_LINES {
            state.append_conversation_activity(CHANNEL, format!("line {index}"));
        }
        let mut scope = Scope {
            detail: vec![CHANNEL],
            lines: MAX_SYNC_LINES,
            ..Scope::default()
        };
        let first = state.subscribe(&scope).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, first, &mut replica);
        assert!(replica.chat.omitted_before(CHANNEL).is_some());

        state.append_conversation_activity(CHANNEL, "one more".into());
        state.unsubscribe(first);
        replica.sync.disconnected();
        scope.resume_after = replica.chat.resume_points();
        let second = state.subscribe(&scope).unwrap();
        drain(&mut state, second, &mut replica);
        assert!(replica.chat.omitted_before(CHANNEL).is_some());
        assert!(!replica.chat.history_gap(CHANNEL));

        scope.lines = 1;
        state.append_conversation_activity(CHANNEL, "single row window".into());
        state.unsubscribe(second);
        replica.sync.disconnected();
        scope.resume_after = replica.chat.resume_points();
        let narrow = state.subscribe(&scope).unwrap();
        drain(&mut state, narrow, &mut replica);
        assert!(!replica.chat.history_gap(CHANNEL));

        for index in 0..600 {
            state.append_conversation_activity(CHANNEL, format!("window {index}"));
        }
        state.unsubscribe(narrow);
        replica.sync.disconnected();
        scope.lines = MAX_SYNC_LINES;
        scope.resume_after = replica.chat.resume_points();
        let limited = state.subscribe(&scope).unwrap();
        drain(&mut state, limited, &mut replica);
        assert!(replica.chat.omitted_before(CHANNEL).is_some());
        assert!(replica.chat.history_gap(CHANNEL));

        for index in 0..2_500 {
            state.append_conversation_activity(CHANNEL, format!("later {index}"));
        }
        state.unsubscribe(limited);
        replica.sync.disconnected();
        scope.resume_after = replica.chat.resume_points();
        let third = state.subscribe(&scope).unwrap();
        drain(&mut state, third, &mut replica);
        assert!(replica.chat.omitted_before(CHANNEL).is_some());
        assert!(replica.chat.history_gap(CHANNEL));
    }

    #[test]
    fn asking_for_no_lines_is_not_a_gap_until_the_log_moves_past_the_window() {
        let mut state = state();
        for index in 0..=MAX_SYNC_LINES {
            state.append_conversation_activity(CHANNEL, format!("line {index}"));
        }
        let mut scope = Scope {
            detail: vec![CHANNEL],
            lines: 0,
            ..Scope::default()
        };
        let first = state.subscribe(&scope).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, first, &mut replica);
        assert!(replica.chat.lines(CHANNEL).unwrap().is_empty());
        let newest = state
            .conversation(CHANNEL)
            .unwrap()
            .messages
            .last()
            .unwrap()
            .sequence;
        assert_eq!(replica.chat.omitted_before(CHANNEL), Some(newest));

        // Nothing new: asking for the newest 500 lines loses nothing.
        state.unsubscribe(first);
        replica.sync.disconnected();
        scope.lines = MAX_SYNC_LINES;
        scope.resume_after = replica.chat.resume_points();
        let same = state.subscribe(&scope).unwrap();
        drain(&mut state, same, &mut replica);
        assert_eq!(replica.chat.lines(CHANNEL).unwrap().len(), MAX_SYNC_LINES);
        assert!(!replica.chat.history_gap(CHANNEL));

        // The same from a replica that asked for no lines, but now with more
        // new lines than the window holds: a real gap.
        let mut scope = Scope { lines: 0, ..scope };
        let zero = state.subscribe(&scope).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, zero, &mut replica);
        for index in 0..=MAX_SYNC_LINES {
            state.append_conversation_activity(CHANNEL, format!("more {index}"));
        }
        state.unsubscribe(zero);
        replica.sync.disconnected();
        scope.lines = MAX_SYNC_LINES;
        scope.resume_after = replica.chat.resume_points();
        let again = state.subscribe(&scope).unwrap();
        drain(&mut state, again, &mut replica);
        assert!(replica.chat.history_gap(CHANNEL));
    }
    #[test]
    fn confirming_an_omitted_send_does_not_move_the_resume_point_back() {
        let mut state = state();
        apply(
            &mut state,
            Event::OutgoingAccepted {
                local_id: Some(1),
                conversation: Some(CHANNEL),
                target: "#room".into(),
                place: crate::events::Place::Channel,
                text: "sent".into(),
                notice: false,
                action: None,
            },
        );
        state.append_conversation_activity(CHANNEL, "one".into());
        state.append_conversation_activity(CHANNEL, "two".into());
        let mut scope = Scope {
            detail: vec![CHANNEL],
            lines: 0,
            ..Scope::default()
        };
        let first = state.subscribe(&scope).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, first, &mut replica);
        let before = replica.chat.resume_points()[&CHANNEL];
        apply(
            &mut state,
            Event::OutgoingConfirmed {
                local_id: 1,
                text: None,
                action: None,
                meta: MessageMeta::live(),
            },
        );
        drain(&mut state, first, &mut replica);
        assert!(replica.chat.resume_points()[&CHANNEL] >= before);

        // Nothing else happened: asking for the newest line loses nothing.
        state.unsubscribe(first);
        replica.sync.disconnected();
        scope.lines = 1;
        scope.resume_after = replica.chat.resume_points();
        let again = state.subscribe(&scope).unwrap();
        drain(&mut state, again, &mut replica);
        assert!(!replica.chat.history_gap(CHANNEL));
    }

    #[test]
    fn a_conversation_past_the_limit_of_a_complete_list_asks_for_a_resync() {
        let networks = (1..=3)
            .map(|id| NetworkConfig {
                id: NetworkId(id),
                name: format!("network {id}"),
                channels: Vec::new(),
                name_rule: test_rules::ASCII,
            })
            .collect();
        let mut state = crate::AppState::with_networks(networks);
        for raw in 1..=MAX_SYNC_CONVERSATIONS as u32 {
            let network = NetworkId((raw - 1) % 3 + 1);
            state.ensure_channel_with_id(network, &format!("#room{raw}"), ConversationId(raw));
        }
        let subscription = state.subscribe(&Scope::default()).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);
        assert_eq!(replica.sync.omitted().conversations, 0);

        let extra = ConversationId(MAX_SYNC_CONVERSATIONS as u32 + 1);
        state.ensure_channel_with_id(NetworkId(3), "#extra", extra);
        drain(&mut state, subscription, &mut replica);
        assert!(replica.sync.needs_resync());

        let again = state.subscribe(&Scope::default()).unwrap();
        drain(&mut state, again, &mut replica);
        assert!(!replica.sync.needs_resync());
        assert_eq!(replica.sync.omitted().conversations, 1);
        // It knows it is incomplete: more omitted ones do not cut it again.
        state.ensure_channel_with_id(NetworkId(3), "#more", ConversationId(extra.0 + 1));
        assert!(state.poll_subscription(again, usize::MAX).is_some());
    }

    #[test]
    fn an_empty_history_that_lost_lines_is_a_gap_and_a_reset_clears_it() {
        let mut state = state();
        let mut scope = Scope {
            detail: vec![CHANNEL],
            lines: MAX_SYNC_LINES,
            ..Scope::default()
        };
        let first = state.subscribe(&scope).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, first, &mut replica);
        assert!(replica.chat.lines(CHANNEL).unwrap().is_empty());

        for index in 0..2_500 {
            state.append_conversation_activity(CHANNEL, format!("line {index}"));
        }
        state.unsubscribe(first);
        replica.sync.disconnected();
        scope.resume_after = replica.chat.resume_points();
        let second = state.subscribe(&scope).unwrap();
        drain(&mut state, second, &mut replica);
        assert!(replica.chat.history_gap(CHANNEL));

        state.reset_network_with_ids(NETWORK, vec![("#room".into(), CHANNEL)]);
        drain(&mut state, second, &mut replica);
        assert!(!replica.chat.history_gap(CHANNEL));
    }

    #[test]
    fn a_cut_off_subscription_reports_it_once_and_later_values_are_refused() {
        let mut state = state();
        let id = state.subscribe(&Scope::default()).unwrap();
        for index in 0..=MAX_QUEUED_CHANGES {
            let status = if index % 2 == 0 {
                ConnectionStatus::SigningIn
            } else {
                ConnectionStatus::Online
            };
            state.set_status(NETWORK, status);
        }
        // Over for good, however often it is asked and for however much;
        // a live one with nothing waiting says so differently.
        assert!(state.poll_subscription(id, 0).is_none());
        assert!(state.poll_subscription(id, usize::MAX).is_none());
        assert!(state.poll_subscription(id, usize::MAX).is_none());
        let gone = state.subscribe(&Scope::default()).unwrap();
        assert!(
            state
                .poll_subscription(gone, usize::MAX)
                .is_some_and(|items| !items.is_empty())
        );
        assert!(
            state
                .poll_subscription(gone, usize::MAX)
                .is_some_and(|items| items.is_empty())
        );
        state.unsubscribe(gone);
        assert!(state.poll_subscription(gone, usize::MAX).is_none());

        // A replica that falls too far behind its own sync ends it as well.
        let mut replica = Receiver::default();
        let current = state.subscribe(&Scope::default()).unwrap();
        replica.feed(current, Item::SyncBegin(current));
        for _ in 0..=MAX_QUEUED_CHANGES {
            replica.feed(
                current,
                Item::Change(Change::Set(Value::Network(NetworkInfo {
                    id: NETWORK,
                    name: "network".into(),
                    position: 0,
                    status: ConnectionStatus::Online,
                }))),
            );
        }
        assert!(replica.sync.needs_resync());
        replica.feed(
            current,
            Item::Value(Value::Network(NetworkInfo {
                id: NETWORK,
                name: "late".into(),
                position: 0,
                status: ConnectionStatus::Online,
            })),
        );
        replica.feed(
            current,
            Item::SyncEnd(Omitted::default(), IdSpace::default()),
        );
        assert!(replica.chat.networks().is_empty());
    }

    #[test]
    fn every_sync_of_a_state_names_one_id_space_and_another_state_a_new_one() {
        fn sync(state: &mut crate::AppState) -> IdSpace {
            let id = state.subscribe(&Scope::default()).unwrap();
            let mut replica = Receiver::default();
            drain(state, id, &mut replica);
            state.unsubscribe(id);
            replica.sync.id_space()
        }

        let mut first = state();
        let id_space = sync(&mut first);
        first.set_status(NETWORK, ConnectionStatus::Online);
        assert_eq!(sync(&mut first), id_space);
        // The same configuration, and so the same IDs, for other things.
        assert_ne!(sync(&mut state()), id_space);
    }

    #[test]
    fn a_cut_off_subscriber_learns_it_even_after_more_were_cut_off_unread() {
        let mut state = state();
        let flood = |state: &mut crate::AppState| {
            for index in 0..=MAX_QUEUED_CHANGES {
                let status = if index % 2 == 0 {
                    ConnectionStatus::SigningIn
                } else {
                    ConnectionStatus::Online
                };
                state.set_status(NETWORK, status);
            }
        };
        let ids: Vec<_> = (0..MAX_SUBSCRIPTIONS)
            .map(|_| state.subscribe(&Scope::default()).unwrap())
            .collect();
        assert!(state.subscribe(&Scope::default()).is_none());
        let mut first = Receiver::default();
        drain(&mut state, ids[0], &mut first);
        assert!(!first.chat.networks().is_empty());
        flood(&mut state);
        state.set_status(NETWORK, ConnectionStatus::Online);

        // Their queues are gone with them, so a ninth is accepted and can
        // be cut off unread as well.
        let ninth = state.subscribe(&Scope::default()).unwrap();
        flood(&mut state);
        state.set_status(NETWORK, ConnectionStatus::Online);
        assert!(state.poll_subscription(ninth, usize::MAX).is_none());

        // The first still learns that it ended and that it is stale.
        drain(&mut state, ids[0], &mut first);
        assert!(first.sync.needs_resync());
        let again = state.subscribe(&Scope::default()).unwrap();
        drain(&mut state, again, &mut first);
        assert!(!first.sync.needs_resync());
        assert_eq!(first.chat.status(NETWORK), Some(&ConnectionStatus::Online));
    }

    #[test]
    fn a_reset_forgets_the_marks_of_a_kept_conversation_log() {
        let mut state = state();
        state.append_conversation_message(
            CHANNEL,
            "alice",
            "hello",
            Kind::Message,
            MessageMeta::live(),
            crate::Unread::Mark,
        );
        let marked = state.is_unread(CHANNEL);
        state.reset_network_with_ids(NETWORK, vec![("#room".into(), CHANNEL)]);
        assert!(!state.is_unread(CHANNEL));
        assert!(!state.is_highlighted(CHANNEL));
        assert!(marked || state.selected_channel().is_some_and(|c| c.id == CHANNEL));
    }

    #[test]
    fn connecting_is_a_subscribable_current_network_status() {
        let mut state = state();
        state.set_status(NETWORK, ConnectionStatus::Connecting);
        let subscription = state.subscribe(&Scope::default()).unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);
        assert_eq!(
            replica.chat.status(NETWORK),
            Some(&ConnectionStatus::Connecting)
        );
    }

    #[test]
    fn following_detail_queues_its_current_values_before_later_line_changes() {
        let mut state = state();
        state.append_conversation_activity(CHANNEL, "older".into());
        let subscription = state.subscribe(&Scope::default()).unwrap();
        state.set_topic(NETWORK, "#room", "changed while syncing");
        state.append_conversation_activity(CHANNEL, "before follow".into());
        assert!(state.follow(subscription, CHANNEL, 1));
        assert!(state.follow(subscription, CHANNEL, 1));
        state.append_conversation_activity(CHANNEL, "after follow".into());

        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);
        let lines = replica.chat.lines(CHANNEL).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "before follow");
        assert_eq!(lines[1].text, "after follow");
        assert_eq!(
            replica.chat.conversation(CHANNEL).unwrap().topic,
            "changed while syncing"
        );
    }

    #[test]
    fn disconnect_during_sync_discards_partial_values_and_resync_replaces_deleted_state() {
        let mut state = state();
        let old = state.subscribe(&Scope::default()).unwrap();
        let mut replica = Receiver::default();
        let first = state.poll_subscription(old, 1).unwrap().pop().unwrap();
        replica.feed(old, first);
        assert!(replica.sync.is_syncing());
        replica.sync.disconnected();

        state.set_status(NETWORK, ConnectionStatus::Online);
        state.remove_channel(CHANNEL).unwrap();
        let new = state.subscribe(&Scope::default()).unwrap();
        drain(&mut state, old, &mut replica);
        drain(&mut state, new, &mut replica);
        replica.feed(old, Item::SyncBegin(old));
        assert!(!replica.sync.is_syncing());
        assert!(replica.chat.conversation(CHANNEL).is_none());
        assert!(replica.chat.lines(CHANNEL).is_none());
    }

    #[test]
    fn slow_subscriber_is_released_without_stopping_a_current_subscriber() {
        let mut state = state();
        let scope = Scope {
            detail: vec![CHANNEL],
            lines: 0,
            ..Scope::default()
        };
        let slow = state.subscribe(&scope).unwrap();
        let fast = state.subscribe(&scope).unwrap();
        let mut slow_replica = Receiver::default();
        let mut fast_replica = Receiver::default();
        drain(&mut state, slow, &mut slow_replica);
        drain(&mut state, fast, &mut fast_replica);

        for index in 0..=MAX_QUEUED_CHANGES {
            state.append_conversation_activity(CHANNEL, format!("line {index}"));
            drain(&mut state, fast, &mut fast_replica);
        }

        assert!(state.poll_subscription(slow, usize::MAX).is_none());
        drain(&mut state, slow, &mut slow_replica);
        assert!(slow_replica.sync.needs_resync());
        assert!(!state.is_online(NETWORK));
        let replica_lines = fast_replica.chat.lines(CHANNEL).unwrap();
        let host_lines = &state.conversation(CHANNEL).unwrap().messages;
        assert_eq!(replica_lines.len(), host_lines.len());
        assert!(replica_lines.iter().zip(host_lines).all(|(replica, host)| {
            replica.sequence == host.sequence
                && replica.sender == host.sender
                && replica.text == host.text
        }));
    }

    #[test]
    fn changes_follow_the_sync_end_even_when_read_one_item_at_a_time() {
        let mut state = state();
        let scope = Scope {
            detail: vec![CHANNEL],
            lines: MAX_SYNC_LINES,
            ..Scope::default()
        };
        let id = state.subscribe(&scope).unwrap();
        let mut replica = Receiver::default();
        let mut ended = false;
        for round in 0..64 {
            state.append_conversation_activity(CHANNEL, format!("line {round}"));
            for item in state.poll_subscription(id, 1).unwrap() {
                ended |= matches!(item, Item::SyncEnd(..));
                // No change comes before the sync end.
                assert!(ended || !matches!(item, Item::Change(_)));
                replica.feed(id, item);
            }
        }
        drain(&mut state, id, &mut replica);
        assert!(!replica.sync.needs_resync());
        assert_eq!(replica.chat.lines(CHANNEL).unwrap().len(), 64);
    }

    #[test]
    fn a_replica_drops_a_sync_that_is_interrupted_by_a_change() {
        // A correct subscription cannot do this; if one does, the replica
        // resyncs instead of holding the change back.
        let mut replica = Receiver::default();
        let old = SubscriptionId(0);
        replica.feed(old, Item::SyncBegin(old));
        replica.feed(
            old,
            Item::Change(Change::Set(Value::Network(NetworkInfo {
                id: NETWORK,
                name: "network".into(),
                position: 0,
                status: ConnectionStatus::Connecting,
            }))),
        );
        assert!(replica.sync.needs_resync());
        assert!(!replica.sync.is_syncing());
        replica.feed(old, Item::SyncEnd(Omitted::default(), IdSpace::default()));
        assert!(replica.chat.networks().is_empty());

        let current = SubscriptionId(1);
        replica.feed(current, Item::SyncBegin(current));
        replica.feed(
            current,
            Item::Value(Value::Network(NetworkInfo {
                id: NETWORK,
                name: "network".into(),
                position: 0,
                status: ConnectionStatus::Connecting,
            })),
        );
        replica.feed(
            current,
            Item::SyncEnd(Omitted::default(), IdSpace::default()),
        );
        assert!(!replica.sync.needs_resync());
        assert_eq!(replica.chat.networks()[0].name, "network");
    }

    #[test]
    fn a_watched_subscription_is_woken_by_news_and_by_being_cut_off() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut state = state();
        let id = state
            .subscribe(&Scope {
                detail: vec![CHANNEL],
                lines: MAX_SYNC_LINES,
                ..Scope::default()
            })
            .unwrap();
        let woken = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = woken.clone();
        assert!(state.watch_subscription(
            id,
            std::sync::Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        ));
        // The sync that is already queued is not news.
        assert_eq!(woken.load(Ordering::SeqCst), 0);
        // Widening to a conversation queues its values: news.
        let narrow = state.subscribe(&Scope::default()).unwrap();
        let counter = woken.clone();
        state.watch_subscription(
            narrow,
            std::sync::Arc::new(move || {
                counter.fetch_add(10, Ordering::SeqCst);
            }),
        );
        assert!(state.follow(narrow, CHANNEL, 1));
        assert_eq!(woken.load(Ordering::SeqCst), 10);
        state.unsubscribe(narrow);
        woken.store(0, Ordering::SeqCst);
        state.set_topic_for(NETWORK, CHANNEL, "topic");
        assert!(woken.load(Ordering::SeqCst) > 0);
        // Never polled, the queue overflows: it is cut off, and told so.
        let before = woken.load(Ordering::SeqCst);
        for index in 0..MAX_QUEUED_CHANGES + 1 {
            state.set_topic_for(NETWORK, CHANNEL, &format!("topic {index}"));
        }
        assert!(woken.load(Ordering::SeqCst) > before);
        assert!(state.poll_subscription(id, usize::MAX).is_none());
        // Closed subscriptions cannot be watched.
        assert!(!state.watch_subscription(id, std::sync::Arc::new(|| {})));
    }

    #[test]
    fn draining_initial_values_does_not_free_followed_value_budget() {
        let mut hub = Hub::default();
        let subscription = hub.next_id();
        hub.open(
            HashSet::from([NETWORK]),
            HashSet::from([ConversationId(2), ConversationId(3)]),
            HashSet::new(),
            vec![Item::Value(Value::Network(NetworkInfo {
                id: NETWORK,
                name: "x".repeat(MAX_QUEUED_BYTES),
                position: 0,
                status: ConnectionStatus::Connecting,
            }))],
        );
        let members = || vec![Member::plain("x".repeat(60)); 30_000];
        assert!(hub.follow(
            subscription,
            ConversationId(2),
            vec![Value::Members {
                conversation: ConversationId(2),
                members: members(),
            }],
        ));
        hub.take(subscription, 1);
        assert!(!hub.follow(
            subscription,
            ConversationId(3),
            vec![Value::Members {
                conversation: ConversationId(3),
                members: members(),
            }],
        ));
        assert!(hub.take(subscription, usize::MAX).is_none());
    }

    #[test]
    fn followed_values_share_the_queue_item_limit_with_changes() {
        let mut hub = Hub::default();
        let id = hub.next_id();
        hub.open(
            HashSet::from([NETWORK]),
            HashSet::from([CHANNEL]),
            HashSet::new(),
            Vec::new(),
        );
        for _ in 0..MAX_QUEUED_CHANGES - 1 {
            hub.publish(Change::Set(Value::Network(NetworkInfo {
                id: NETWORK,
                name: "network".into(),
                position: 0,
                status: ConnectionStatus::Connecting,
            })));
        }

        assert!(!hub.follow(
            id,
            CHANNEL,
            vec![
                Value::Members {
                    conversation: CHANNEL,
                    members: Vec::new(),
                },
                Value::Lines {
                    conversation: CHANNEL,
                    lines: Vec::new(),
                    omitted_before: None,
                    history_gap: false,
                },
            ],
        ));
        assert!(hub.take(id, usize::MAX).is_none());
    }

    #[test]
    fn a_new_conversation_waits_until_its_network_is_in_scope() {
        let mut hub = Hub::default();
        let id = hub.next_id();
        hub.open(HashSet::new(), HashSet::new(), HashSet::new(), Vec::new());
        let info = ConversationInfo {
            id: CHANNEL,
            network: NETWORK,
            kind: ConversationKind::Channel,
            name: "#room".into(),
            joined: false,
            topic: String::new(),
            mode_label: None,
        };
        hub.publish(Change::ConversationAdded(info.clone()));
        assert!(hub.take(id, usize::MAX).unwrap().is_empty());

        hub.publish(Change::Set(Value::Network(NetworkInfo {
            id: NETWORK,
            name: "network update".into(),
            position: 0,
            status: ConnectionStatus::Connecting,
        })));
        assert!(hub.take(id, usize::MAX).unwrap().is_empty());

        hub.publish(Change::NetworkAdded(NetworkInfo {
            id: NETWORK,
            name: "network".into(),
            position: 0,
            status: ConnectionStatus::Connecting,
        }));
        hub.publish(Change::ConversationAdded(info));
        assert!(matches!(
            hub.take(id, usize::MAX).unwrap().as_slice(),
            [
                Item::Change(Change::NetworkAdded(_)),
                Item::Change(Change::ConversationAdded(_))
            ]
        ));
    }

    #[test]
    fn following_a_conversation_adds_its_missing_parent_network_first() {
        let mut hub = Hub::default();
        let id = hub.next_id();
        hub.open(HashSet::new(), HashSet::new(), HashSet::new(), Vec::new());
        assert!(hub.follow(
            id,
            CHANNEL,
            vec![
                Value::Network(NetworkInfo {
                    id: NETWORK,
                    name: "network".into(),
                    position: 0,
                    status: ConnectionStatus::Online,
                }),
                Value::Conversation(ConversationInfo {
                    id: CHANNEL,
                    network: NETWORK,
                    kind: ConversationKind::Channel,
                    name: "#room".into(),
                    joined: false,
                    topic: String::new(),
                    mode_label: None,
                }),
                Value::Members {
                    conversation: CHANNEL,
                    members: Vec::new(),
                },
                Value::Lines {
                    conversation: CHANNEL,
                    lines: Vec::new(),
                    omitted_before: None,
                    history_gap: false,
                },
            ],
        ));
        assert!(matches!(
            hub.take(id, usize::MAX).unwrap().as_slice(),
            [
                Item::Value(Value::Network(_)),
                Item::Value(Value::Conversation(_)),
                Item::Value(Value::Members { .. }),
                Item::Value(Value::Lines { .. })
            ]
        ));
        hub.publish(Change::Set(Value::Network(NetworkInfo {
            id: NETWORK,
            name: "network".into(),
            position: 0,
            status: ConnectionStatus::Connecting,
        })));
        assert!(matches!(
            hub.take(id, usize::MAX).unwrap().as_slice(),
            [Item::Change(Change::Set(Value::Network(_)))]
        ));
    }

    #[test]
    fn detail_sync_is_limited_to_the_newest_lines_of_each_conversation() {
        let mut state = state();
        for index in 0..(MAX_SYNC_LINES + 1) {
            state.append_conversation_activity(CHANNEL, format!("line {index}"));
        }
        let subscription = state
            .subscribe(&Scope {
                detail: vec![CHANNEL],
                lines: MAX_SYNC_LINES + 1,
                ..Scope::default()
            })
            .unwrap();
        let mut replica = Receiver::default();
        drain(&mut state, subscription, &mut replica);
        let lines = replica.chat.lines(CHANNEL).unwrap();
        assert_eq!(lines.len(), MAX_SYNC_LINES);
        assert!(replica.chat.omitted_before(CHANNEL).is_some());
        assert_eq!(lines.last().unwrap().text, format!("line {MAX_SYNC_LINES}"));
    }

    #[test]
    fn ordering_an_older_page_never_hands_a_sequence_to_another_line() {
        let line = |millis: u64| crate::timeline::TimelineLine {
            sender: "bob".into(),
            text: millis.to_string(),
            notice: false,
            action: false,
            attention: millis == 300,
            meta: MessageMeta {
                server_time: Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(millis)),
                native_id: cayenchat_model::NativeMessageId::new(&format!("m{millis}")),
                ..MessageMeta::live()
            },
        };
        let shown = |replica: &Receiver| -> Vec<(u64, String)> {
            replica
                .chat
                .lines(CHANNEL)
                .unwrap()
                .iter()
                .map(|line| (line.sequence, line.text.clone()))
                .collect()
        };
        // Out of server-time order, then in it.
        for (arrivals, reordered) in [([300, 100, 200], true), ([100, 200, 300], false)] {
            let mut state = state();
            state.set_history_paging(NETWORK, true);
            state.joined_channel(NETWORK, "#room");
            state.history_requested(NETWORK, "#room");
            state.insert_channel_history(NETWORK, "#room", vec![line(500)]);
            let subscription = state
                .subscribe(&Scope {
                    detail: vec![CHANNEL],
                    lines: MAX_SYNC_LINES,
                    ..Scope::default()
                })
                .unwrap();
            let mut replica = Receiver::default();
            drain(&mut state, subscription, &mut replica);
            let request = state.request_older_history(CHANNEL).unwrap().request;
            for millis in arrivals {
                assert!(state.push_older_history_line(CHANNEL, request, line(millis)));
            }
            drain(&mut state, subscription, &mut replica);
            let during = shown(&replica);

            state.finish_older_history(CHANNEL, request, false);
            drain(&mut state, subscription, &mut replica);
            let after = shown(&replica);

            let texts: Vec<&str> = after.iter().map(|(_, text)| text.as_str()).collect();
            assert_eq!(texts, ["100", "200", "300", "500"]);
            assert!(after.windows(2).all(|pair| pair[0].0 < pair[1].0));
            for (sequence, text) in &during {
                assert!(
                    after.iter().all(|(s, t)| s != sequence || t == text),
                    "{sequence} named {text}, then another line"
                );
            }
            assert_eq!(during == after, !reordered);
            let host: Vec<(u64, String)> = state.conversations()[0]
                .messages
                .iter()
                .map(|line| (line.sequence, line.text.clone()))
                .collect();
            assert_eq!(after, host);
            let noted: Vec<u64> = state
                .primary_mut()
                .attention
                .iter()
                .map(|&(_, sequence)| sequence)
                .collect();
            assert_eq!(noted, [after[2].0], "the notified line is still 300");
        }
    }

    #[test]
    fn detail_scope_reports_conversations_beyond_its_limit() {
        let mut state = crate::AppState::with_networks(vec![NetworkConfig {
            id: NETWORK,
            name: "network".into(),
            channels: (0..MAX_DETAIL_CONVERSATIONS + 1)
                .map(|index| format!("#room{index}"))
                .collect(),
            name_rule: test_rules::ASCII,
        }]);
        let scope = Scope {
            detail: (1..=MAX_DETAIL_CONVERSATIONS as u32 + 1)
                .map(ConversationId)
                .collect(),
            lines: 0,
            ..Scope::default()
        };
        let subscription = state.subscribe(&scope).unwrap();
        let items = state.poll_subscription(subscription, usize::MAX).unwrap();
        let Some(Item::SyncEnd(omitted, _)) = items.last() else {
            panic!("subscription sync must end");
        };
        assert_eq!(omitted.detail, 1);
        assert!(items.iter().any(|item| matches!(
            item,
            Item::Value(Value::Members {
                conversation: ConversationId(16),
                ..
            })
        )));
        assert!(!items.iter().any(|item| matches!(
            item,
            Item::Value(Value::Members {
                conversation: ConversationId(17),
                ..
            })
        )));
    }

    #[test]
    #[ignore = "performance comparison; run in release mode with --ignored --nocapture"]
    fn subscription_event_cost() {
        use std::time::Instant;

        fn batch(lines: usize, subscriber_count: usize) -> u128 {
            let mut state = state();
            let scope = Scope {
                detail: vec![CHANNEL],
                lines: 0,
                ..Scope::default()
            };
            let mut subscribers = Vec::new();
            for _ in 0..subscriber_count {
                let id = state.subscribe(&scope).unwrap();
                let mut replica = Receiver::default();
                drain(&mut state, id, &mut replica);
                subscribers.push((id, replica));
            }

            let start = Instant::now();
            for index in 0..lines {
                state.append_conversation_activity(CHANNEL, format!("burst {index}"));
                for (id, replica) in &mut subscribers {
                    drain(&mut state, *id, replica);
                }
            }
            let elapsed = start.elapsed().as_micros();
            assert_eq!(
                state.conversation(CHANNEL).unwrap().messages.len(),
                crate::MAX_RETAINED
            );
            assert!(subscribers.iter().all(|(_, replica)| {
                replica.chat.lines(CHANNEL).unwrap().last().unwrap().text
                    == format!("burst {}", lines - 1)
            }));
            elapsed
        }

        let mut samples = [Vec::new(), Vec::new(), Vec::new()];
        for _ in 0..3 {
            for (index, subscribers) in [0, 1, 2].into_iter().enumerate() {
                samples[index].push(batch(10_000, subscribers));
            }
        }
        for sample in &mut samples {
            sample.sort_unstable();
        }
        eprintln!(
            "subscription_event_cost lines=10000 median_us no_sub={} one_sub={} two_sub={}",
            samples[0][1], samples[1][1], samples[2][1]
        );
    }
}
