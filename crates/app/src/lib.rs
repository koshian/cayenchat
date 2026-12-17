// SPDX-License-Identifier: MPL-2.0
//! Application state and commands, independent of any rendering framework.
pub mod amazon;
pub mod attachments;
pub mod avatars;
pub mod commands;
pub mod events;
pub mod groups;
pub mod lifecycle;
pub mod links;
pub mod notifications;
pub mod own_avatar;
pub mod search;
pub mod timeline;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::SystemTime,
};

use cayenchat_model::{
    Conversation, ConversationId, ConversationKind, Highlights, Links, Member, Message,
    NativeMessageId, Network, NetworkId, Provenance, TimeOfDay, Timestamp, display,
    names::NameRule,
};
pub use commands::Command;
pub use groups::{
    ChannelGroup, DisplayTree, GroupId, GroupMember, GroupSpec, HeadingMarks, Parent,
};
use timeline::DuplicateFilter;
pub use timeline::{Kind, MessageMeta};

/// Whether adding a message marks its conversation unread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    Mark,
    Leave,
}

/// What [`AppState::private_conversation`] does when the peer has no
/// conversation yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    Create,
    Ignore,
}

/// What a timeline item is, for [`new_message`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    Text,
    /// A nick change, a quit, a note.
    Activity,
    /// An activity the user should not miss: a kick, a refused join.
    Alert,
}

/// Upper bound on conversations per network, so a hostile server or bouncer
/// cannot grow memory without limit by announcing endless channel joins.
const MAX_CONVERSATIONS_PER_NETWORK: usize = 1_000;
/// Channel names remembered per network for the chosen tree order.
const MAX_ORDER_NAMES: usize = 2_000;
/// Upper bound on private conversations per network (within the limit
/// above), so a flood of messages from new nicknames cannot fill the channel
/// tree; further ones go to the server log.
pub const MAX_PRIVATE_CONVERSATIONS_PER_NETWORK: usize = 100;
/// Sequences set aside for one older page (the most lines it can add), below
/// everything the conversation holds. Recent history and recovered lines
/// take ordinary sequences when they are processed.
pub const HISTORY_RESERVE: usize = 256;
/// Lines kept per conversation; the oldest 1,000 go when it is exceeded.
const MAX_RETAINED: usize = 2_000;
/// System lines kept for the combined log across all networks.
const MAX_SYSTEM_MESSAGES: usize = 200;
/// Notified lines waiting to be visited; the oldest are forgotten beyond it.
const MAX_ATTENTION: usize = 200;
/// Lines asked for per older page. The backend lowers it to what its
/// server allows.
pub const OLDER_PAGE_LIMIT: usize = 50;
/// Oldest lines of a conversation that an older page is checked against
/// (and among which its reference is chosen): a page ends where the log
/// begins, so only overlap with the top of the log is possible.
const OLDER_PAGE_OVERLAP_WINDOW: usize = HISTORY_RESERVE;
/// Newest lines of a channel searched for the point to recover from when a
/// disconnect cuts it off.
const RESUME_SCAN_WINDOW: usize = 256;
/// Where message sequences start. Ordinary messages count up from here;
/// older pages, which go before everything a conversation holds, count
/// down from it, so every log stays in ascending sequence order without
/// renumbering what is already shown.
const SEQUENCE_ORIGIN: u64 = 1 << 62;

/// The sender of a connection diagnostic line in a server log
/// ([`AppState::append_diagnostic_message`]), which tells it from a notice
/// of the server.
pub const DIAGNOSTIC_SENDER: &str = "diagnostic";

/// What a log line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LineKind {
    Message,
}

/// The order of a log line: its kind, then its sequence. A sequence alone
/// names a line only within one kind.
pub type LineKey = (LineKind, u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Selection {
    Server(NetworkId),
    Channel(ConversationId),
    /// No server is configured.
    None,
}

/// Where a network's connection stands, in terms any backend has. Each
/// backend's adapter maps its own stages onto these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connecting,
    /// The link is up and the session is being established (IRC:
    /// registration).
    SigningIn,
    /// The session is established; messages can be sent and received.
    Online,
    /// Why there is no connection, as text to show. It may come from the
    /// server.
    Disconnected(String),
}

#[derive(Clone, Copy)]
enum ChannelFilter {
    All,
    Active,
    Unread,
}

pub struct AppState {
    networks: Vec<Network>,
    conversations: Vec<Conversation>,
    /// Channel conversations by network and folded name (`NameRule::fold`), so
    /// an incoming line finds its channel under the network's name rule without
    /// comparing it with every conversation.
    channel_ids: HashMap<(NetworkId, String), ConversationId>,
    /// The current protocol peer name to private conversation, including a
    /// rename that collides with a retained history-only conversation.
    private_routes: HashMap<NetworkId, HashMap<String, ConversationId>>,
    // The current, un-folded nickname for each routable private conversation.
    // Keeping it lets a server change CASEMAPPING without trying to fold an
    // already folded key a second time.
    private_route_names: HashMap<ConversationId, String>,
    name_rules: HashMap<NetworkId, NameRule>,
    selected: Selection,
    previous_channel: Option<ConversationId>,
    unread: HashSet<ConversationId>,
    /// Unread channels where someone mentioned us or a keyword appeared.
    highlighted: HashSet<ConversationId>,
    /// Notified lines not yet visited, oldest first, as the conversation
    /// and the message's sequence. Bounded by `MAX_ATTENTION`; a line the
    /// log trimmed leaves it too.
    attention: VecDeque<(ConversationId, u64)>,
    active_channels: HashSet<ConversationId>,
    active_servers: HashSet<NetworkId>,
    statuses: HashMap<NetworkId, ConnectionStatus>,
    server_messages: HashMap<NetworkId, Vec<Message>>,
    /// Server lines that are also shown in the combined log (CTCP requests
    /// and replies), oldest first; the same lines stay in `server_messages`.
    system_messages: VecDeque<(NetworkId, Message)>,
    next_message_sequence: u64,
    /// The newest [`Conversation::revision`] handed out.
    log_revision: u64,
    /// Conversation IDs are never reused, so UI state keyed by a removed
    /// conversation cannot attach to a new one.
    next_conversation_id: u32,
    /// User avatars per network, tied to message sequences.
    avatars: avatars::AvatarDirectory,
    /// Recently seen message keys per conversation, created only for
    /// conversations that receive identifiable messages.
    duplicates: HashMap<ConversationId, DuplicateFilter>,
    /// Conversations waiting for requested history, with the lines of the
    /// reply received so far. They are appended, in server-time order, when
    /// the reply ends. A reply without an entry is stale and ignored.
    pending_history: HashMap<ConversationId, Vec<(Message, bool)>>,
    /// Older pages being answered line by line: where the next line of each
    /// goes (see [`HistoryBlock`]). One that no longer matches its request
    /// is stale and replaced by the next line.
    history_blocks: HashMap<ConversationId, HistoryBlock>,
    /// Networks whose backend can page back through history now.
    history_paging: HashSet<NetworkId>,
    /// Older-page state of conversations that asked for one this session.
    older_history: HashMap<ConversationId, OlderHistory>,
    /// Routes each in-flight older-page reply to the conversation that
    /// started it, independent of the network's current name mapping.
    older_history_targets: HashMap<(NetworkId, u64), ConversationId>,
    /// Identifies older-page requests; never reused.
    next_history_request: u64,
    /// The lowest sequence given to an older page so far.
    older_sequence_floor: u64,
    /// Channels whose log a disconnect cut off, until the missed lines
    /// arrive or recovery is given up.
    resume_points: HashMap<ConversationId, ResumePoint>,
    /// The channel order the user chose per network (lowercased names, parted
    /// channels included so a rejoined one returns to its place).
    channel_orders: HashMap<NetworkId, Vec<String>>,
    /// Each name of `channel_orders` to its position there.
    channel_ranks: HashMap<NetworkId, HashMap<String, usize>>,
    /// Display-only channel groups (D075), shown above the servers.
    groups: Vec<ChannelGroup>,
    next_group_id: u32,
    /// What applying a network's events depends on besides its
    /// conversations (see [`events`]).
    sessions: HashMap<NetworkId, events::NetworkSession>,
}

/// Where a channel or private conversation moves within its group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveTo {
    Up,
    Down,
    First,
    Last,
    /// Into the place of another conversation of the same group.
    Place(ConversationId),
}

/// Where a disconnect cut a channel's log off: the newest message its
/// source identified, which the missed lines follow on the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ResumePoint {
    native_id: Option<NativeMessageId>,
    timestamp: Option<Timestamp>,
}

/// A conversation to resume on the next connection of its network: its
/// name for the backend (IRC: the channel) and the newest message received
/// before the disconnect, which the missed lines follow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryResume {
    pub conversation: ConversationId,
    pub name: String,
    pub native_id: Option<NativeMessageId>,
    pub timestamp: Option<Timestamp>,
}

/// The sequences an older page fills as its lines arrive:
/// `start..start + HISTORY_RESERVE`, set aside when its first line arrived.
/// When the page ends, the lines inside are put in server-time order and
/// nothing outside moves.
#[derive(Debug)]
struct HistoryBlock {
    start: u64,
    /// The sequence of the next line.
    next: u64,
    /// The older-page request it answers.
    request: u64,
    /// Most lines the block takes.
    room: usize,
    /// The top of the log when the page started, for overlap.
    near_top: DuplicateFilter,
}

/// The order, as indexes, in which lines with these timestamps go in
/// server-time order, keeping lines of equal time in arrival order. A line
/// without a time counts as having its predecessor's time (one at the start
/// has none and stays before every timed line), so it stays where it
/// arrived relative to it.
fn server_time_order(timestamps: impl Iterator<Item = Option<Timestamp>>) -> Vec<usize> {
    let mut time = None;
    let times: Vec<Option<Timestamp>> = timestamps
        .map(|own| {
            time = own.or(time);
            time
        })
        .collect();
    let mut order: Vec<usize> = (0..times.len()).collect();
    order.sort_by_key(|&index| times[index]);
    order
}

/// A line of requested history as a log message.
fn requested_message(line: timeline::TimelineLine) -> Message {
    let mut message = new_message(
        line.sender,
        line.text,
        Line::Text,
        MessageMeta {
            provenance: Provenance::Requested,
            ..line.meta
        },
    );
    message.notice = line.notice;
    message.action = line.action;
    message
}

/// Paging back through one conversation's history.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct OlderHistory {
    /// The request being answered.
    in_flight: Option<u64>,
    /// Nothing older can be had this session: the source said so, a page
    /// added nothing new, or a request failed.
    finished: bool,
}

/// One page of a conversation's older history, for its backend to ask for.
/// Backends refer to the page by `request` when they answer
/// ([`AppState::insert_older_history`], [`AppState::older_history_failed`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OlderHistoryRequest {
    pub request: u64,
    /// The conversation's oldest message that its source identified: its
    /// native identifier and source time, whichever it has. A backend with
    /// its own pagination state may ignore them.
    pub native_id: Option<NativeMessageId>,
    pub timestamp: Option<Timestamp>,
    /// Lines wanted: [`OLDER_PAGE_LIMIT`], or less when the log is close to
    /// its bound.
    pub limit: usize,
}

/// A server as configured: its display name and auto-join channels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkConfig {
    pub id: NetworkId,
    pub name: String,
    pub channels: Vec<String>,
    /// How names compare until the backend says otherwise
    /// ([`AppState::set_name_rule`]).
    pub name_rule: NameRule,
}

impl AppState {
    /// Every configured server in display order, none connected yet. The
    /// first configured channel (or the first server, or nothing when there
    /// are no servers) is selected.
    pub fn with_networks(networks: Vec<NetworkConfig>) -> Self {
        Self::with_networks_and_ids(networks, Vec::new())
    }

    /// Like [`Self::with_networks`], adopting IDs already assigned by the
    /// backend for configured channels.
    pub fn with_networks_and_ids(
        networks: Vec<NetworkConfig>,
        channel_ids: Vec<(NetworkId, String, ConversationId)>,
    ) -> Self {
        let mut state = Self {
            networks: Vec::new(),
            conversations: Vec::new(),
            channel_ids: HashMap::new(),
            private_routes: HashMap::new(),
            private_route_names: HashMap::new(),
            name_rules: HashMap::new(),
            selected: networks
                .first()
                .map_or(Selection::None, |network| Selection::Server(network.id)),
            previous_channel: None,
            unread: HashSet::new(),
            highlighted: HashSet::new(),
            attention: VecDeque::new(),
            active_channels: HashSet::new(),
            active_servers: HashSet::new(),
            statuses: HashMap::new(),
            server_messages: HashMap::new(),
            system_messages: VecDeque::new(),
            next_message_sequence: SEQUENCE_ORIGIN,
            log_revision: 0,
            next_conversation_id: 1,
            avatars: avatars::AvatarDirectory::default(),
            duplicates: HashMap::new(),
            pending_history: HashMap::new(),
            history_blocks: HashMap::new(),
            history_paging: HashSet::new(),
            older_history: HashMap::new(),
            older_history_targets: HashMap::new(),
            next_history_request: 0,
            older_sequence_floor: SEQUENCE_ORIGIN,
            resume_points: HashMap::new(),
            channel_orders: HashMap::new(),
            channel_ranks: HashMap::new(),
            groups: Vec::new(),
            next_group_id: 0,
            sessions: HashMap::new(),
        };
        for config in networks {
            state.networks.push(Network {
                id: config.id,
                name: config.name,
            });
            state.statuses.insert(
                config.id,
                ConnectionStatus::Disconnected("Not connected.".into()),
            );
            state.name_rules.insert(config.id, config.name_rule);
            for channel in config.channels {
                if let Some((_, _, id)) = channel_ids
                    .iter()
                    .find(|(network, name, _)| *network == config.id && *name == channel)
                {
                    state.add_conversation_with_id(
                        config.id,
                        ConversationKind::Channel,
                        &channel,
                        *id,
                    );
                } else {
                    state.ensure_configured_channel(config.id, &channel);
                }
            }
        }
        if let Some(first) = state.conversations.first() {
            state.selected = Selection::Channel(first.id);
        }
        state
    }

    /// Makes the networks match `networks` (display order and names): new
    /// ones are added disconnected with their configured channels, missing
    /// ones are removed with their conversations and logs. Existing networks
    /// keep their conversations. Returns the removed conversation IDs so the
    /// caller can drop state kept for them.
    pub fn sync_networks(&mut self, networks: &[NetworkConfig]) -> Vec<ConversationId> {
        self.sync_networks_with_ids(networks, &[])
    }

    /// Like [`Self::sync_networks`], adopting backend-assigned IDs for
    /// configured channels on newly added networks.
    pub fn sync_networks_with_ids(
        &mut self,
        networks: &[NetworkConfig],
        channel_ids: &[(NetworkId, String, ConversationId)],
    ) -> Vec<ConversationId> {
        let removed_networks: Vec<NetworkId> = self
            .networks
            .iter()
            .map(|network| network.id)
            .filter(|id| !networks.iter().any(|kept| kept.id == *id))
            .collect();
        let added: Vec<&NetworkConfig> = networks
            .iter()
            .filter(|config| !self.networks.iter().any(|network| network.id == config.id))
            .collect();
        let mut removed = Vec::new();
        for id in removed_networks {
            removed.extend(self.remove_conversations(id));
            self.statuses.remove(&id);
            self.server_messages.remove(&id);
            self.system_messages.retain(|(network, _)| *network != id);
            self.active_servers.remove(&id);
            self.avatars.remove_network(id);
            self.channel_orders.remove(&id);
            self.channel_ranks.remove(&id);
            self.name_rules.remove(&id);
            self.sessions.remove(&id);
            for group in &mut self.groups {
                group.members.retain(|member| member.network != id);
            }
        }
        self.networks = networks
            .iter()
            .map(|config| Network {
                id: config.id,
                name: config.name.clone(),
            })
            .collect();
        for config in networks {
            self.statuses
                .entry(config.id)
                .or_insert_with(|| ConnectionStatus::Disconnected("Not connected.".into()));
        }
        self.sort_conversations();
        for config in added {
            self.name_rules.insert(config.id, config.name_rule);
            for channel in &config.channels {
                if let Some((_, _, id)) = channel_ids
                    .iter()
                    .find(|(network, name, _)| *network == config.id && name == channel)
                {
                    self.add_conversation_with_id(
                        config.id,
                        ConversationKind::Channel,
                        channel,
                        *id,
                    );
                } else {
                    self.ensure_configured_channel(config.id, channel);
                }
            }
        }
        self.repair_selection();
        removed
    }

    /// Starts a fresh session on `network`: its conversations are replaced
    /// by the configured `channels` with empty logs, its server log is
    /// cleared and its status becomes connecting. Other networks are kept.
    /// Returns the removed conversation IDs.
    pub fn reset_network(
        &mut self,
        network: NetworkId,
        channels: Vec<String>,
    ) -> Vec<ConversationId> {
        self.reset_network_with_ids(
            network,
            channels.into_iter().map(|name| (name, None)).collect(),
        )
    }

    /// Like [`Self::reset_network`], keeping the backend's identities for
    /// configured conversations that survive a connection reset.
    pub fn reset_network_with_ids(
        &mut self,
        network: NetworkId,
        channels: Vec<(String, Option<ConversationId>)>,
    ) -> Vec<ConversationId> {
        if !self.networks.iter().any(|server| server.id == network) {
            return Vec::new();
        }
        let selected_here = self.selected_network().map(|selected| selected.id) == Some(network);
        let removed = self.remove_conversations(network);
        self.server_messages.remove(&network);
        self.system_messages.retain(|(owner, _)| *owner != network);
        self.active_servers.remove(&network);
        // The logs that could show old avatars are gone.
        self.avatars.remove_network(network);
        self.statuses.insert(network, ConnectionStatus::Connecting);
        let mut first = None;
        for (channel, id) in channels {
            let id = match id {
                Some(id) => self.ensure_channel_with_id(network, &channel, id),
                None => self.ensure_configured_channel(network, &channel),
            };
            first = first.or(id);
        }
        match (selected_here, first) {
            (true, Some(id)) => self.selected = Selection::Channel(id),
            (true, None) => self.selected = Selection::Server(network),
            _ => {}
        }
        self.repair_selection();
        removed
    }

    fn remove_conversations(&mut self, network: NetworkId) -> Vec<ConversationId> {
        let removed: Vec<ConversationId> = self
            .conversations
            .iter()
            .filter(|channel| channel.network == network)
            .map(|channel| channel.id)
            .collect();
        self.conversations
            .retain(|channel| channel.network != network);
        self.channel_ids.retain(|(owner, _), _| *owner != network);
        self.private_routes.remove(&network);
        self.private_route_names
            .retain(|id, _| !removed.contains(id));
        self.attention.retain(|(id, _)| !removed.contains(id));
        for id in &removed {
            self.duplicates.remove(id);
            self.pending_history.remove(id);
            self.history_blocks.remove(id);
            self.remove_older_history(network, *id);
            self.resume_points.remove(id);
            self.unread.remove(id);
            self.highlighted.remove(id);
            self.active_channels.remove(id);
            if self.previous_channel == Some(*id) {
                self.previous_channel = None;
            }
            if self.selected == Selection::Channel(*id) {
                self.selected = Selection::Server(network);
            }
        }
        removed
    }

    /// Keeps each network's conversations together, in network order, so
    /// channel navigation and numbered shortcuts follow the tree.
    fn sort_conversations(&mut self) {
        let position = |network: NetworkId, networks: &[Network]| {
            networks
                .iter()
                .position(|server| server.id == network)
                .unwrap_or(usize::MAX)
        };
        let networks = &self.networks;
        self.conversations
            .sort_by_key(|channel| position(channel.network, networks));
    }

    /// The conversations of `network` that share `id`'s group (channels, or
    /// private conversations), as the range they occupy. Each group is
    /// contiguous in `conversations`.
    fn group_range(&self, id: ConversationId) -> Option<std::ops::Range<usize>> {
        let at = self.conversations.iter().position(|c| c.id == id)?;
        let (network, private) = (
            self.conversations[at].network,
            self.conversations[at].is_private(),
        );
        let same = |c: &Conversation| c.network == network && c.is_private() == private;
        let start = self.conversations[..at]
            .iter()
            .rposition(|c| !same(c))
            .map_or(0, |i| i + 1);
        let end = self.conversations[at..]
            .iter()
            .position(|c| !same(c))
            .map_or(self.conversations.len(), |i| at + i);
        Some(start..end)
    }

    /// Moves a conversation within where it is shown: its server's channels
    /// (or private conversations) or its group. Channels never cross servers
    /// or pass private conversations, except into a group or back from one
    /// to their own server. Returns the network when the order changed, after
    /// recording it as that network's chosen order.
    pub fn move_conversation(&mut self, id: ConversationId, to: MoveTo) -> Option<NetworkId> {
        let network = self.conversation(id)?.network;
        // Built once: the moves below only read it before changing anything.
        let tree = self.display_tree();
        if !self.groups.is_empty() {
            if let MoveTo::Place(other) = to
                && tree.parent_of(id)? != tree.parent_of(other)?
            {
                return self.relocate(&tree, id, other).then_some(network);
            }
            if self.is_grouped(id) {
                return self.move_in_group(&tree, id, to)?.then_some(network);
            }
        }
        let range = self.group_range(id)?;
        // Channels shown in a group are not in the server's part of the tree.
        let shown: Vec<usize> = range
            .clone()
            .filter(|&i| tree.parent_of(self.conversations[i].id) == Some(Parent::Server(network)))
            .collect();
        let from_shown = shown.iter().position(|&i| self.conversations[i].id == id)?;
        let last = shown.len() - 1;
        let target = match to {
            MoveTo::Up => shown[from_shown.saturating_sub(1)],
            MoveTo::Down => shown[(from_shown + 1).min(last)],
            MoveTo::First => shown[0],
            MoveTo::Last => shown[last],
            MoveTo::Place(other) => *shown.iter().find(|&&i| self.conversations[i].id == other)?,
        };
        let from = shown[from_shown];
        if target == from {
            return None;
        }
        if from < target {
            self.conversations[from..=target].rotate_left(1);
        } else {
            self.conversations[target..=from].rotate_right(1);
        }
        if !self.conversation(id)?.is_private() {
            let order = self.merged_channel_order(network);
            self.store_channel_order(network, order);
        }
        Some(network)
    }

    /// The order to remember for `network`: its channels as shown, with
    /// remembered channels that are not present kept after the shown channel
    /// that preceded them.
    fn merged_channel_order(&self, network: NetworkId) -> Vec<String> {
        let mut order: Vec<String> = self
            .conversations
            .iter()
            .filter(|c| c.network == network && !c.is_private())
            .map(|c| c.name.to_ascii_lowercase())
            .collect();
        let mut previous: Option<String> = None;
        for name in self.channel_orders.get(&network).into_iter().flatten() {
            if let Some(position) = order.iter().position(|n| n == name) {
                previous = Some(order[position].clone());
                continue;
            }
            let at = previous
                .as_ref()
                .and_then(|p| order.iter().position(|n| n == p))
                .map_or(0, |i| i + 1);
            order.insert(at, name.clone());
            previous = Some(name.clone());
        }
        order
    }

    /// The chosen channel order of `network` to save.
    pub fn channel_order(&self, network: NetworkId) -> Vec<String> {
        self.channel_orders
            .get(&network)
            .cloned()
            .unwrap_or_default()
    }

    /// Adopts a saved channel order for `network` and arranges its channels
    /// by it. Channels it does not list stay at the end in their current order.
    pub fn set_channel_order(&mut self, network: NetworkId, order: Vec<String>) {
        self.store_channel_order(network, order);
        self.apply_channel_order(network);
    }

    /// Remembers `order` for `network` (bounded) with a rank table, so a
    /// channel's place is found without searching the list.
    fn store_channel_order(&mut self, network: NetworkId, mut order: Vec<String>) {
        order.truncate(MAX_ORDER_NAMES);
        if order.is_empty() {
            self.channel_orders.remove(&network);
            self.channel_ranks.remove(&network);
            return;
        }
        let mut ranks = HashMap::with_capacity(order.len());
        for (rank, name) in order.iter().enumerate() {
            ranks.entry(name.clone()).or_insert(rank);
        }
        self.channel_orders.insert(network, order);
        self.channel_ranks.insert(network, ranks);
    }

    /// Where a new channel named `name` goes among `network`'s channels
    /// (`start..end` in `conversations`): after those ranked before it, and
    /// at the end when the order does not list it.
    fn channel_slot(&self, network: NetworkId, name: &str, start: usize, end: usize) -> usize {
        let Some(ranks) = self.channel_ranks.get(&network) else {
            return end;
        };
        let rank = |name: &str| {
            ranks
                .get(&name.to_ascii_lowercase())
                .copied()
                .unwrap_or(usize::MAX)
        };
        let new = rank(name);
        start + self.conversations[start..end].partition_point(|c| rank(&c.name) <= new)
    }

    fn apply_channel_order(&mut self, network: NetworkId) {
        let Some(ranks) = self.channel_ranks.get(&network) else {
            return;
        };
        let rank = |name: &str| {
            ranks
                .get(&name.to_ascii_lowercase())
                .copied()
                .unwrap_or(usize::MAX)
        };
        let Some(start) = self
            .conversations
            .iter()
            .position(|c| c.network == network && !c.is_private())
        else {
            return;
        };
        let end = self.conversations[start..]
            .iter()
            .position(|c| c.network != network || c.is_private())
            .map_or(self.conversations.len(), |i| start + i);
        self.conversations[start..end].sort_by_cached_key(|c| rank(&c.name));
    }

    fn repair_selection(&mut self) {
        let valid = match self.selected {
            Selection::Server(id) => self.networks.iter().any(|server| server.id == id),
            Selection::Channel(id) => self.conversations.iter().any(|channel| channel.id == id),
            Selection::None => self.networks.is_empty(),
        };
        if !valid {
            self.selected = self
                .networks
                .first()
                .map_or(Selection::None, |network| Selection::Server(network.id));
        }
    }

    pub fn status(&self, id: NetworkId) -> Option<&ConnectionStatus> {
        self.statuses.get(&id)
    }

    pub fn server_messages(&self, id: NetworkId) -> &[Message] {
        self.server_messages
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn set_status(&mut self, id: NetworkId, status: ConnectionStatus) {
        if self.networks.iter().any(|network| network.id == id) {
            if status == ConnectionStatus::Online {
                self.active_servers.insert(id);
                // Private conversations need no join: usable once registered.
                for conversation in &self.conversations {
                    if conversation.network == id && conversation.is_private() {
                        self.active_channels.insert(conversation.id);
                    }
                }
            } else if matches!(status, ConnectionStatus::Disconnected(_)) {
                self.active_servers.remove(&id);
                // Paging state belongs to the session that ended; a page
                // still on its way can no longer be accepted.
                let could_page = self.history_paging.remove(&id);
                self.cut_off_channels(id, could_page);
                self.older_history_targets
                    .retain(|(owner, _), _| *owner != id);
                for channel in self
                    .conversations
                    .iter_mut()
                    .filter(|channel| channel.network == id)
                {
                    self.active_channels.remove(&channel.id);
                    // A reply can only come from the connection that ended.
                    self.pending_history.remove(&channel.id);
                    self.older_history.remove(&channel.id);
                    if !channel.members.is_empty() {
                        channel.members.clear();
                        channel.members_revision = channel.members_revision.wrapping_add(1);
                    }
                    channel.mode_label = None;
                }
            }
            self.statuses.insert(id, status);
        }
    }

    /// Whether `id` had an established session that has not ended yet.
    pub fn is_online(&self, id: NetworkId) -> bool {
        self.active_servers.contains(&id)
    }

    /// Adds an activity line to every channel and conversation of `id`, so
    /// each log shows where the connection was lost.
    pub fn append_network_activity(&mut self, id: NetworkId, text: &str) {
        let ids: Vec<_> = self
            .conversations
            .iter()
            .filter(|conversation| conversation.network == id)
            .map(|conversation| conversation.id)
            .collect();
        for conversation in ids {
            self.append_conversation_activity(conversation, text.into());
        }
    }

    pub fn append_server_message(&mut self, id: NetworkId, text: String) {
        self.append_server_message_at(id, text, MessageMeta::live());
    }

    /// Like [`AppState::append_server_message`], keeping the source's time,
    /// identifier and provenance from `meta`.
    pub fn append_server_message_at(&mut self, id: NetworkId, text: String, meta: MessageMeta) {
        if !self.networks.iter().any(|network| network.id == id) {
            return;
        }
        let mut message = new_message("server".into(), text, Line::Text, meta);
        message.sequence = self.next_sequence();
        let messages = self.server_messages.entry(id).or_default();
        push_bounded(messages, message);
    }

    /// Adds a system line to `id`'s server log and to the combined log. It
    /// never marks anything unread or notifies.
    pub fn append_system_message(&mut self, id: NetworkId, text: String) {
        if !self.networks.iter().any(|network| network.id == id) {
            return;
        }
        let mut message = new_message("server".into(), text, Line::Activity, MessageMeta::live());
        message.sequence = self.next_sequence();
        self.system_messages.push_back((id, message.clone()));
        if self.system_messages.len() > MAX_SYSTEM_MESSAGES {
            self.system_messages.pop_front();
        }
        push_bounded(self.server_messages.entry(id).or_default(), message);
    }

    /// Adds a connection diagnostic line (a stage note or an IRC line) to
    /// `id`'s server log, stamped now. Whether an IRC line is sent at all is
    /// decided by the connection's transcript gate (registration, or the
    /// user's request); a stage note is always kept, as it explains why a
    /// connection did not come up or was lost. It is drawn apart from the server's notices (`DIAGNOSTIC_SENDER`) and,
    /// like every server line, marks nothing unread, highlights nothing,
    /// notifies no one and is not in the combined log. It shares the server
    /// log's retention limit.
    pub fn append_diagnostic_message(&mut self, id: NetworkId, text: String) {
        if !self.networks.iter().any(|network| network.id == id) {
            return;
        }
        let mut message = new_message(
            DIAGNOSTIC_SENDER.into(),
            text,
            Line::Activity,
            MessageMeta::live(),
        );
        message.sequence = self.next_sequence();
        push_bounded(self.server_messages.entry(id).or_default(), message);
    }

    /// System lines for the combined log, oldest first.
    pub fn system_messages(&self) -> &VecDeque<(NetworkId, Message)> {
        &self.system_messages
    }

    fn next_sequence(&mut self) -> u64 {
        self.next_message_sequence += 1;
        self.next_message_sequence
    }

    /// How `network` compares names: as its backend last said
    /// ([`NetworkConfig::name_rule`], [`Self::set_name_rule`]).
    pub fn name_rule(&self, network: NetworkId) -> NameRule {
        self.name_rules.get(&network).copied().unwrap_or_default()
    }

    /// Records how the network compares names and re-keys its channels under
    /// that rule, also when it is unchanged: configured channels were added
    /// without merging. Channels that differ under the new rule stay separate
    /// conversations; where they fold alike, the first one is reached. Only
    /// names and IDs are read, never the logs.
    ///
    /// Nicknames follow the same rule: a change re-keys the network's private
    /// conversations by their peer's name and drops its avatar keys (a backend
    /// states its rule before anyone is seen, so little is lost; two peers the
    /// new rule folds alike keep separate rows).
    pub fn set_name_rule(&mut self, network: NetworkId, rule: NameRule) {
        if self.name_rule(network) != rule {
            for conversation in &mut self.conversations {
                if conversation.network == network
                    && let ConversationKind::Private { peer_key } = &mut conversation.kind
                {
                    *peer_key = rule.fold(&conversation.name);
                }
            }
            self.avatars.remove_network(network);
        }
        self.name_rules.insert(network, rule);
        let route_names: Vec<_> = self
            .private_route_names
            .iter()
            .filter_map(|(id, name)| {
                self.conversation(*id)
                    .filter(|conversation| conversation.network == network)
                    .map(|conversation| (*id, conversation.network, name.clone()))
            })
            .collect();
        let routes = self.private_routes.entry(network).or_default();
        routes.clear();
        for (id, _, name) in route_names {
            let route = routes.entry(rule.fold(&name)).or_insert(id);
            if id.0 < route.0 {
                *route = id;
            }
        }
        self.channel_ids.retain(|(owner, _), _| *owner != network);
        for conversation in &self.conversations {
            if conversation.network == network && conversation.kind == ConversationKind::Channel {
                self.channel_ids
                    .entry((network, rule.fold(&conversation.name)))
                    .and_modify(|id| {
                        if conversation.id.0 < id.0 {
                            *id = conversation.id;
                        }
                    })
                    .or_insert(conversation.id);
            }
        }
    }

    /// The channel conversation `name` of `network`.
    /// Names compare under the network's rule ([`Self::name_rule`]).
    pub fn channel_id(&self, network: NetworkId, name: &str) -> Option<ConversationId> {
        let key = (network, self.name_rule(network).fold(name));
        self.channel_ids.get(&key).copied()
    }

    /// The private conversation with `peer_key` on `network`.
    pub fn private_id(&self, network: NetworkId, peer_key: &str) -> Option<ConversationId> {
        self.private_routes.get(&network)?.get(peer_key).copied()
    }

    /// Whether this private conversation still resolves to a current IRC
    /// peer. A history-only row can share its display name with another peer.
    pub fn private_is_routable(&self, id: ConversationId) -> bool {
        self.private_routes
            .values()
            .any(|routes| routes.values().any(|route| *route == id))
    }

    /// The current display name used to route this private conversation.
    pub fn private_route_name(&self, id: ConversationId) -> Option<&str> {
        self.private_route_names.get(&id).map(String::as_str)
    }

    /// The private conversation with `peer_key` on `network`, named `name`
    /// (the peer's current display name). It is created when `missing` is
    /// [`Missing::Create`] and the network has room; `None` means the caller keeps the
    /// message in the server log. An existing conversation takes `name`,
    /// so it follows the spelling the peer uses now.
    pub fn private_conversation(
        &mut self,
        network: NetworkId,
        peer_key: &str,
        name: &str,
        missing: Missing,
    ) -> Option<ConversationId> {
        if let Some(id) = self.private_id(network, peer_key) {
            if let Some(position) = self.conversation_position(id)
                && self.conversations[position].name != name
            {
                self.changed_conversation(position).name = name.to_owned();
            }
            self.private_route_names.insert(id, name.to_owned());
            return Some(id);
        }
        if missing == Missing::Ignore
            || self
                .conversations
                .iter()
                .filter(|c| c.network == network && c.is_private())
                .count()
                >= MAX_PRIVATE_CONVERSATIONS_PER_NETWORK
        {
            return None;
        }
        let id = self.add_conversation(
            network,
            ConversationKind::Private {
                peer_key: peer_key.to_owned(),
            },
            name,
        )?;
        self.private_route_names.insert(id, name.to_owned());
        self.private_routes
            .entry(network)
            .or_default()
            .insert(peer_key.to_owned(), id);
        if self.status(network) == Some(&ConnectionStatus::Online) {
            self.active_channels.insert(id);
        }
        Some(id)
    }

    /// Ensures the channel identified by the backend with `id` exists.
    /// The backend owns protocol name comparison and allocation; the state
    /// adopts that ID so every presentation subscriber sees the same value.
    pub fn ensure_channel_with_id(
        &mut self,
        network: NetworkId,
        name: &str,
        id: ConversationId,
    ) -> Option<ConversationId> {
        if let Some(existing) = self.conversation(id) {
            return (existing.network == network && existing.kind == ConversationKind::Channel)
                .then_some(id);
        }
        self.add_conversation_with_id(network, ConversationKind::Channel, name, id)
    }

    /// Ensures a private conversation identified by the backend exists.
    /// Existing identities keep their original ID and display spelling.
    pub fn private_conversation_with_id(
        &mut self,
        network: NetworkId,
        peer_key: &str,
        name: &str,
        id: ConversationId,
    ) -> Option<ConversationId> {
        if let Some(conversation) = self.conversation(id) {
            return (conversation.network == network && conversation.is_private()).then_some(id);
        }
        if self
            .conversations
            .iter()
            .filter(|conversation| conversation.network == network && conversation.is_private())
            .count()
            >= MAX_PRIVATE_CONVERSATIONS_PER_NETWORK
        {
            return None;
        }
        let id = self.add_conversation_with_id(
            network,
            ConversationKind::Private {
                peer_key: peer_key.to_owned(),
            },
            name,
            id,
        )?;
        self.private_route_names.insert(id, name.to_owned());
        if self.status(network) == Some(&ConnectionStatus::Online) {
            self.active_channels.insert(id);
        }
        Some(id)
    }

    fn adopt_private_with_id(
        &mut self,
        network: NetworkId,
        peer_key: &str,
        name: &str,
        id: ConversationId,
        routable: bool,
    ) -> Option<ConversationId> {
        if let Some(conversation) = self.conversation(id) {
            if conversation.network != network || !conversation.is_private() {
                return None;
            }
            if routable {
                self.set_private_route_for_id(network, id, peer_key, name);
                if let Some(position) = self.conversation_position(id) {
                    let conversation = self.changed_conversation(position);
                    conversation.kind = ConversationKind::Private {
                        peer_key: peer_key.to_owned(),
                    };
                    conversation.name = name.to_owned();
                }
            } else {
                self.remove_private_route_for_id(network, id);
            }
            return Some(id);
        }
        let id = self.add_conversation_with_id_and_route(
            network,
            ConversationKind::Private {
                peer_key: peer_key.to_owned(),
            },
            name,
            id,
            routable,
        )?;
        if routable {
            self.set_private_route_for_id(network, id, peer_key, name);
            if self.status(network) == Some(&ConnectionStatus::Online) {
                self.active_channels.insert(id);
            }
        }
        Some(id)
    }

    /// Applies the adapter's current route decision for `id` to this
    /// subscriber's send index. The adapter has already chosen the ID; this
    /// only materializes that choice for UI commands that start from a row.
    fn set_private_route_for_id(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        peer_key: &str,
        name: &str,
    ) {
        let displaced = {
            let routes = self.private_routes.entry(network).or_default();
            routes.retain(|key, route| *route != id && key != peer_key);
            routes.insert(peer_key.to_owned(), id)
        };
        if let Some(displaced) = displaced.filter(|displaced| *displaced != id) {
            self.private_route_names.remove(&displaced);
        }
        let rule = self.name_rule(network);
        let stale: Vec<_> = self
            .private_route_names
            .iter()
            .filter_map(|(other, old_name)| {
                (*other != id
                    && self.conversation(*other).is_some_and(|conversation| {
                        conversation.network == network && rule.fold(old_name) == peer_key
                    }))
                .then_some(*other)
            })
            .collect();
        for stale in stale {
            self.private_route_names.remove(&stale);
        }
        self.private_route_names.insert(id, name.to_owned());
    }

    fn remove_private_route_for_id(&mut self, network: NetworkId, id: ConversationId) {
        if let Some(routes) = self.private_routes.get_mut(&network) {
            routes.retain(|_, route| *route != id);
            if routes.is_empty() {
                self.private_routes.remove(&network);
            }
        }
        self.private_route_names.remove(&id);
    }

    /// A private conversation's peer changed name. The conversation follows
    /// them; if one with the new name already exists, both histories and IDs
    /// stay separate while this row follows the peer's new display name.
    pub fn rename_private(
        &mut self,
        network: NetworkId,
        from_key: &str,
        to_key: &str,
        to_name: &str,
    ) -> Option<ConversationId> {
        let id = self.private_id(network, from_key)?;
        if from_key != to_key
            && let Some(other) = self.private_id(network, to_key)
            && other != id
        {
            let routes = self.private_routes.entry(network).or_default();
            routes.remove(from_key);
            routes.insert(to_key.to_owned(), id);
            self.private_route_names.remove(&other);
            self.private_route_names.insert(id, to_name.to_owned());
            if let Some(position) = self.conversation_position(id) {
                self.changed_conversation(position).name = to_name.to_owned();
            }
            return None;
        }
        let position = self.conversation_position(id)?;
        let routes = self.private_routes.entry(network).or_default();
        routes.remove(from_key);
        routes.insert(to_key.to_owned(), id);
        self.private_route_names.insert(id, to_name.to_owned());
        let conversation = self.changed_conversation(position);
        conversation.kind = ConversationKind::Private {
            peer_key: to_key.to_owned(),
        };
        conversation.name = to_name.to_owned();
        Some(id)
    }

    /// Renames the private conversation selected by the backend adapter.
    /// The adapter has already resolved nickname collisions, so subscribers
    /// update this ID directly instead of choosing a route by name.
    pub fn rename_private_id(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        to_name: &str,
    ) -> bool {
        let Some(position) = self.conversation_position(id) else {
            return false;
        };
        if self.conversations[position].network != network
            || !self.conversations[position].is_private()
        {
            return false;
        }
        let to_key = self.name_rule(network).fold(to_name);
        self.set_private_route_for_id(network, id, &to_key, to_name);
        let conversation = self.changed_conversation(position);
        conversation.kind = ConversationKind::Private { peer_key: to_key };
        conversation.name = to_name.to_owned();
        true
    }

    /// Closes a private conversation (channels are removed with
    /// [`Self::remove_channel`]). Returns whether it was removed; the caller
    /// drops its UI state.
    pub fn close_private(&mut self, id: ConversationId) -> bool {
        self.conversation(id).is_some_and(Conversation::is_private) && self.drop_conversation(id)
    }

    /// Removes a channel from the tree (#1375): its conversation, its name
    /// in the remembered channel order and its place in a group, so a later
    /// join puts it at the end of its server. Nothing is sent and no log
    /// file is touched. Returns its network, whose layout the caller saves,
    /// and drops the channel's UI state.
    pub fn remove_channel(&mut self, id: ConversationId) -> Option<NetworkId> {
        let conversation = self.conversation(id).filter(|c| !c.is_private())?.clone();
        let network = conversation.network;
        self.leave_group(&conversation);
        let key = conversation.name.to_ascii_lowercase();
        if let Some(order) = self.channel_orders.get(&network) {
            let order = order.iter().filter(|name| **name != key).cloned().collect();
            self.store_channel_order(network, order);
        }
        self.drop_conversation(id);
        // Another channel of the same folded name (configured before the
        // server's case mapping was known) takes the index over.
        self.channel_ids.retain(|_, channel| *channel != id);
        let mapping = self.name_rule(network);
        for channel in &self.conversations {
            if channel.network == network && channel.kind == ConversationKind::Channel {
                self.channel_ids
                    .entry((network, mapping.fold(&channel.name)))
                    .and_modify(|id| {
                        if channel.id.0 < id.0 {
                            *id = channel.id;
                        }
                    })
                    .or_insert(channel.id);
            }
        }
        Some(network)
    }

    /// Takes conversation `id` and the state kept for it away; selects its
    /// server when it was selected. Whether it existed.
    fn drop_conversation(&mut self, id: ConversationId) -> bool {
        let Some(index) = self.conversations.iter().position(|c| c.id == id) else {
            return false;
        };
        let network = self.conversations.remove(index).network;
        if let Some(routes) = self.private_routes.get_mut(&network) {
            routes.retain(|_, route| *route != id);
            if routes.is_empty() {
                self.private_routes.remove(&network);
            }
        }
        self.private_route_names.remove(&id);
        self.duplicates.remove(&id);
        self.pending_history.remove(&id);
        self.history_blocks.remove(&id);
        self.remove_older_history(network, id);
        self.resume_points.remove(&id);
        self.unread.remove(&id);
        self.highlighted.remove(&id);
        self.attention
            .retain(|(conversation, _)| *conversation != id);
        self.active_channels.remove(&id);
        if self.previous_channel == Some(id) {
            self.previous_channel = None;
        }
        if self.selected == Selection::Channel(id) {
            self.selected = Selection::Server(network);
        }
        true
    }

    fn remove_older_history(&mut self, network: NetworkId, id: ConversationId) {
        if let Some(request) = self
            .older_history
            .remove(&id)
            .and_then(|state| state.in_flight)
        {
            self.older_history_targets.remove(&(network, request));
        }
    }

    /// Adds a message to conversation `id` (any kind). [`Unread::Mark`]
    /// marks it unread when it is not selected. Returns `false` for a
    /// duplicate.
    pub fn append_conversation_message(
        &mut self,
        id: ConversationId,
        sender: &str,
        text: &str,
        kind: Kind,
        meta: MessageMeta,
        unread: Unread,
    ) -> bool {
        let (text, meta) = notice_marked(text, kind, meta);
        let mut message = new_message(sender.into(), text, Line::Text, meta);
        message.notice = kind.is_notice();
        message.action = kind.is_action();
        if !self.append_to_conversation(id, message) {
            return false;
        }
        if unread == Unread::Mark {
            self.mark_unread(id);
        }
        true
    }

    /// Adds an activity line (a nick change, a quit) to conversation `id`.
    pub fn append_conversation_activity(&mut self, id: ConversationId, text: String) {
        self.append_to_conversation(
            id,
            new_message(String::new(), text, Line::Activity, MessageMeta::live()),
        );
    }

    /// Marks conversation `id` highlighted until it is selected.
    pub fn highlight(&mut self, id: ConversationId) {
        if self.selected != Selection::Channel(id) && self.conversations.iter().any(|c| c.id == id)
        {
            self.highlighted.insert(id);
        }
    }

    /// A configured channel, added before the server has said how it
    /// compares names. Only an identical name is the same conversation, so
    /// names the server may keep apart are not merged; [`Self::set_name_rule`]
    /// then decides which of them the index reaches.
    fn ensure_configured_channel(
        &mut self,
        network: NetworkId,
        name: &str,
    ) -> Option<ConversationId> {
        let exact = self.conversations.iter().find(|conversation| {
            conversation.network == network
                && conversation.kind == ConversationKind::Channel
                && conversation.name == name
        });
        if let Some(conversation) = exact {
            return Some(conversation.id);
        }
        self.add_conversation(network, ConversationKind::Channel, name)
    }

    fn ensure_channel(&mut self, network: NetworkId, name: &str) -> Option<ConversationId> {
        if let Some(id) = self.channel_id(network, name) {
            return Some(id);
        }
        self.add_conversation(network, ConversationKind::Channel, name)
    }

    /// Adds a conversation to `network`, within its limit. Each network's
    /// conversations stay together in network order, channels before
    /// private conversations, so navigation and numbered shortcuts follow
    /// the tree.
    fn add_conversation(
        &mut self,
        network: NetworkId,
        kind: ConversationKind,
        name: &str,
    ) -> Option<ConversationId> {
        let id = ConversationId(self.next_conversation_id);
        self.add_conversation_with_id(network, kind, name, id)
    }

    fn add_conversation_with_id(
        &mut self,
        network: NetworkId,
        kind: ConversationKind,
        name: &str,
        id: ConversationId,
    ) -> Option<ConversationId> {
        self.add_conversation_with_id_and_route(network, kind, name, id, true)
    }

    fn add_conversation_with_id_and_route(
        &mut self,
        network: NetworkId,
        kind: ConversationKind,
        name: &str,
        id: ConversationId,
        private_route: bool,
    ) -> Option<ConversationId> {
        if !self.networks.iter().any(|server| server.id == network)
            || self
                .conversations
                .iter()
                .filter(|channel| channel.network == network)
                .count()
                >= MAX_CONVERSATIONS_PER_NETWORK
            || self
                .conversations
                .iter()
                .any(|conversation| conversation.id == id)
        {
            return None;
        }
        self.next_conversation_id = self.next_conversation_id.max(id.0.saturating_add(1));
        let private = kind != ConversationKind::Channel;
        if !private {
            let key = (network, self.name_rule(network).fold(name));
            let channel = self.channel_ids.entry(key).or_insert(id);
            if id.0 < channel.0 {
                *channel = id;
            }
        } else if private_route
            && let ConversationKind::Private { peer_key } = &kind
            && let Some(replaced) = self
                .private_routes
                .entry(network)
                .or_default()
                .insert(peer_key.clone(), id)
            && replaced != id
        {
            self.private_route_names.remove(&replaced);
        }
        let index = self
            .conversations
            .iter()
            .rposition(|c| c.network == network && (private || !c.is_private()))
            .map(|index| index + 1)
            .or_else(|| {
                // A network's first channel goes before its private ones.
                self.conversations.iter().position(|c| c.network == network)
            })
            .unwrap_or_else(|| {
                let order = self
                    .networks
                    .iter()
                    .position(|server| server.id == network)
                    .unwrap_or(usize::MAX);
                self.conversations
                    .iter()
                    .position(|channel| {
                        self.networks
                            .iter()
                            .position(|server| server.id == channel.network)
                            .unwrap_or(usize::MAX)
                            > order
                    })
                    .unwrap_or(self.conversations.len())
            });
        let index = match self
            .conversations
            .iter()
            .position(|c| c.network == network && !c.is_private())
        {
            Some(start) if !private => self.channel_slot(network, name, start, index),
            _ => index,
        };
        self.conversations.insert(
            index,
            Conversation {
                id,
                network,
                kind,
                name: name.to_owned(),
                topic: String::new(),
                messages: Vec::new(),
                members: Vec::new(),
                mode_label: None,
                revision: 0,
                members_revision: 0,
            },
        );
        Some(id)
    }

    pub fn joined_channel(&mut self, network: NetworkId, name: &str) {
        if let Some(id) = self.ensure_channel(network, name) {
            self.active_channels.insert(id);
            // A new join starts without modes until the server states them.
            if let Some(channel) = self.conversation_mut(id) {
                channel.mode_label = None;
            }
        }
    }

    /// Sets the mode label of a joined channel (see
    /// [`Conversation::mode_label`]). Ignored for channels that are not
    /// joined, so a late reply cannot revive a left channel's modes.
    pub fn set_channel_mode_label(&mut self, network: NetworkId, name: &str, label: &str) {
        if let Some(id) = self.channel_id(network, name)
            && self.active_channels.contains(&id)
            && let Some(channel) = self.conversation_mut(id)
        {
            channel.mode_label = Some(label.to_owned());
        }
    }

    pub fn parted_channel(&mut self, network: NetworkId, name: &str) -> Option<ConversationId> {
        let rule = self.name_rule(network);
        // A CASEMAPPING change can make multiple rows share an index key.
        // Resolve only among joined rows so an exact but unjoined row cannot
        // shadow the channel the server actually removed us from.
        let joined = self.conversations.iter().filter(|conversation| {
            conversation.network == network
                && conversation.kind == ConversationKind::Channel
                && self.active_channels.contains(&conversation.id)
                && rule.same(&conversation.name, name)
        });
        let exact = joined
            .clone()
            .find(|conversation| conversation.name == name);
        let id = exact.map(|conversation| conversation.id).or_else(|| {
            let mut joined = joined;
            let first = joined.next()?;
            joined.next().is_none().then_some(first.id)
        });
        if let Some(id) = id {
            self.active_channels.remove(&id);
            // A page asked for while joined is not accepted after leaving,
            // and a channel left on purpose has nothing to recover.
            self.remove_older_history(network, id);
            self.resume_points.remove(&id);
            if let Some(channel) = self.conversation_mut(id) {
                if !channel.members.is_empty() {
                    channel.members.clear();
                    channel.members_revision = channel.members_revision.wrapping_add(1);
                }
                channel.mode_label = None;
            }
        }
        id
    }

    pub fn set_members(&mut self, network: NetworkId, name: &str, members: Vec<Member>) {
        if let Some(id) = self.channel_id(network, name)
            && let Some(channel) = self.conversation_mut(id)
        {
            let members = sorted_members(members);
            if channel.members != members {
                channel.members = members;
                channel.members_revision = channel.members_revision.wrapping_add(1);
            }
        }
    }

    /// Another user joined the channel with no role. A member already listed
    /// stays as it is.
    pub fn member_joined(&mut self, network: NetworkId, name: &str, nickname: &str) {
        self.change_members(network, name, |members| {
            if member_position(members, nickname).is_none() {
                insert_member(members, Member::plain(nickname));
                true
            } else {
                false
            }
        });
    }

    /// A member left the channel (PART, KICK or QUIT).
    pub fn member_left(&mut self, network: NetworkId, name: &str, nickname: &str) {
        self.change_members(network, name, |members| {
            if let Some(position) = member_position(members, nickname) {
                members.remove(position);
                true
            } else {
                false
            }
        });
    }

    /// A member changed nickname; the role is kept.
    pub fn member_renamed(&mut self, network: NetworkId, name: &str, from: &str, to: &str) {
        self.change_members(network, name, |members| {
            if let Some(position) = member_position(members, from) {
                let mut member = members.remove(position);
                // A stale entry already called `to` is replaced.
                if let Some(stale) = member_position(members, to) {
                    members.remove(stale);
                }
                to.clone_into(&mut member.nickname);
                insert_member(members, member);
                true
            } else {
                false
            }
        });
    }

    /// A listed member's role is now that of `member`.
    pub fn member_role(&mut self, network: NetworkId, name: &str, member: Member) {
        self.change_members(network, name, |members| {
            if let Some(position) = member_position(members, &member.nickname) {
                if members[position] == member {
                    return false;
                }
                members.remove(position);
                insert_member(members, member);
                true
            } else {
                false
            }
        });
    }

    fn change_members(
        &mut self,
        network: NetworkId,
        name: &str,
        change: impl FnOnce(&mut Vec<Member>) -> bool,
    ) {
        if let Some(id) = self.channel_id(network, name)
            && let Some(channel) = self.conversation_mut(id)
            && change(&mut channel.members)
        {
            channel.members_revision = channel.members_revision.wrapping_add(1);
        }
    }

    /// Sets the topic of a joined channel (empty clears it). Topics of
    /// channels not in the tree are ignored.
    pub fn set_topic(&mut self, network: NetworkId, name: &str, topic: &str) {
        if let Some(id) = self.channel_id(network, name)
            && let Some(channel) = self.conversation_mut(id)
        {
            channel.topic = display::neutralize_bidi(topic).into_owned();
        }
    }

    pub fn append_channel_message(
        &mut self,
        network: NetworkId,
        name: &str,
        sender: &str,
        text: &str,
        kind: Kind,
        provenance: Provenance,
    ) {
        self.append_channel_message_at(
            network,
            name,
            sender,
            text,
            kind,
            MessageMeta::with_provenance(provenance),
        );
    }

    /// Like [`AppState::append_channel_message`], keeping the source's time,
    /// identifier and provenance from `meta`. Ordering still follows
    /// arrival. Returns `false` when nothing was added because the
    /// conversation already has the message (see
    /// [`timeline::DuplicateFilter`]).
    pub fn append_channel_message_at(
        &mut self,
        network: NetworkId,
        name: &str,
        sender: &str,
        text: &str,
        kind: Kind,
        meta: MessageMeta,
    ) -> bool {
        // Only joined or configured channels get a conversation; anything else
        // a server sends lands in the bounded server log instead.
        let (text, meta) = notice_marked(text, kind, meta);
        let Some(id) = self.channel_id(network, name) else {
            let prefix = if kind.is_action() {
                format!("{name} * {sender} ")
            } else {
                format!("{name} <{sender}> ")
            };
            let meta = meta.after_prefix(prefix.len());
            self.append_server_message_at(network, prefix + &text, meta);
            return true;
        };
        let mut message = new_message(sender.into(), text, Line::Text, meta);
        message.notice = kind.is_notice();
        message.action = kind.is_action();
        if !self.append_to_conversation(id, message) {
            return false;
        }
        // NOTICE is informational, not a new chat message demanding attention.
        if !kind.is_notice() {
            self.mark_unread(id);
        }
        true
    }

    pub fn append_channel_activity(&mut self, network: NetworkId, name: &str, text: String) {
        self.append_channel_activity_at(network, name, text, MessageMeta::live());
    }

    pub fn append_channel_activity_at(
        &mut self,
        network: NetworkId,
        name: &str,
        text: String,
        meta: MessageMeta,
    ) {
        if let Some(id) = self.channel_id(network, name) {
            self.append_to_conversation(id, new_message(String::new(), text, Line::Activity, meta));
        }
    }

    /// Like [`AppState::append_channel_activity_at`], but the line is
    /// emphasized (a kick, a refused join).
    pub fn append_channel_alert_at(
        &mut self,
        network: NetworkId,
        name: &str,
        text: String,
        meta: MessageMeta,
    ) {
        if let Some(id) = self.channel_id(network, name) {
            self.append_to_conversation(id, new_message(String::new(), text, Line::Alert, meta));
        }
    }

    /// Like [`AppState::append_channel_alert_at`], but opens the channel's
    /// conversation first when it is missing, for a refusal of a join this
    /// client asked for (within the conversation limit).
    pub fn append_requested_join_alert_at(
        &mut self,
        network: NetworkId,
        name: &str,
        text: String,
        meta: MessageMeta,
    ) {
        if self.ensure_channel(network, name).is_some() {
            self.append_channel_alert_at(network, name, text, meta);
        }
    }

    /// The sequence of the newest message added anywhere, so a caller that
    /// just appended one can find it again ([`AppState::confirm_message`]).
    pub fn latest_sequence(&self) -> u64 {
        self.next_message_sequence
    }

    /// The source confirmed our message `sequence` of conversation `id`:
    /// its final text (when the source changed it), identifier and time
    /// replace the local ones. The confirmed message is remembered by the
    /// duplicate filter, so history that repeats it is dropped. Returns
    /// `false` when the message is gone.
    pub fn confirm_message(
        &mut self,
        id: ConversationId,
        sequence: u64,
        text: Option<String>,
        kind: Kind,
        meta: MessageMeta,
    ) -> bool {
        let Some((position, index)) = self.line_position(id, sequence) else {
            return false;
        };
        let message = &mut self.changed_conversation(position).messages[index];
        if let Some(text) = text {
            let text = display::neutralize_bidi_owned(text);
            message.text = if kind.is_notice() {
                format!("[NOTICE] {text}")
            } else {
                text
            };
            message.links = Links::new(links::find(&message.text));
        }
        message.notice = kind.is_notice();
        message.action = kind.is_action();
        message.delivery_failed = false;
        if meta.native_id.is_some() {
            message.native_id = meta.native_id;
        }
        if let Some(time) = meta.server_time {
            message.timestamp = Timestamp::from_system_time(time);
            message.time = display_time(Some(time));
        }
        let confirmed = message.clone();
        if confirmed.native_id.is_some() || confirmed.timestamp.is_some() {
            self.duplicates.entry(id).or_default().admit(&confirmed);
        }
        true
    }

    /// Marks our message `sequence` of conversation `id` as not delivered.
    pub fn fail_message(&mut self, id: ConversationId, sequence: u64) {
        if let Some((position, index)) = self.line_position(id, sequence) {
            self.changed_conversation(position).messages[index].delivery_failed = true;
        }
    }

    fn conversation_position(&self, id: ConversationId) -> Option<usize> {
        self.conversations
            .iter()
            .position(|conversation| conversation.id == id)
    }

    /// Where the line `sequence` of conversation `id` is: the conversation's
    /// and the message's index.
    fn line_position(&self, id: ConversationId, sequence: u64) -> Option<(usize, usize)> {
        let position = self.conversation_position(id)?;
        let index = self.conversations[position]
            .messages
            .binary_search_by_key(&sequence, |message| message.sequence)
            .ok()?;
        Some((position, index))
    }

    /// The conversation at `position`, marked as changed in its name or lines
    /// ([`Conversation::revision`]). Every such change goes through here.
    fn changed_conversation(&mut self, position: usize) -> &mut Conversation {
        self.log_revision += 1;
        let conversation = &mut self.conversations[position];
        conversation.revision = self.log_revision;
        conversation
    }

    /// Appends to a conversation's bounded log unless its duplicate filter
    /// recognizes the message. Only a message that is added takes a
    /// sequence.
    fn append_to_conversation(&mut self, id: ConversationId, mut message: Message) -> bool {
        let Some(position) = self
            .conversations
            .iter()
            .position(|conversation| conversation.id == id)
        else {
            return false;
        };
        if (message.native_id.is_some() || message.timestamp.is_some())
            && !self.duplicates.entry(id).or_default().admit(&message)
        {
            return false;
        }
        message.sequence = self.next_sequence();
        if push_bounded(&mut self.changed_conversation(position).messages, message) {
            self.prune_attention(id);
        }
        true
    }

    /// Remembers the newest line of conversation `id` as one the user was
    /// notified about (see `NotificationRules::attention`), to be visited by
    /// [`Command::NextNotifiedMessage`]. Call it right after the line was
    /// added; a line the user is looking at needs no call.
    pub fn note_attention(&mut self, id: ConversationId) {
        let Some(sequence) = self
            .conversation(id)
            .and_then(|conversation| conversation.messages.last())
            .map(|message| message.sequence)
        else {
            return;
        };
        self.note_attention_at(id, sequence);
    }

    /// Remembers the line with `sequence` of conversation `id` as notified
    /// about. A line inserted into the log later than newer ones (history)
    /// goes before the conversation's newer entries, so each conversation
    /// is still visited oldest first.
    fn note_attention_at(&mut self, id: ConversationId, sequence: u64) {
        if self.attention.contains(&(id, sequence)) {
            return;
        }
        if self.attention.len() >= MAX_ATTENTION {
            // Full: the oldest history line goes first, so a page of
            // history cannot push out a live line not yet visited. With no
            // history queued, a history line is not kept; otherwise the
            // oldest line goes.
            let victim = self
                .attention
                .iter()
                .position(|&(other, seen)| self.is_history_line(other, seen));
            match victim {
                Some(at) => {
                    self.attention.remove(at);
                }
                None if self.is_history_line(id, sequence) => return,
                None => {
                    self.attention.pop_front();
                }
            }
        }
        let at = self
            .attention
            .iter()
            .position(|&(other, newer)| other == id && newer > sequence)
            .unwrap_or(self.attention.len());
        self.attention.insert(at, (id, sequence));
    }

    /// Whether the line with `sequence` of conversation `id` is held and is
    /// history (replayed or requested).
    fn is_history_line(&self, id: ConversationId, sequence: u64) -> bool {
        self.conversation(id).is_some_and(|conversation| {
            conversation
                .messages
                .binary_search_by_key(&sequence, |message| message.sequence)
                .is_ok_and(|at| conversation.messages[at].is_history())
        })
    }

    /// Whether a notified line is waiting to be visited.
    pub fn has_attention(&self) -> bool {
        !self.attention.is_empty()
    }

    /// Forgets the notified lines of `id` that its log no longer holds.
    fn prune_attention(&mut self, id: ConversationId) {
        let first = self
            .conversation(id)
            .and_then(|conversation| conversation.messages.first())
            .map(|message| message.sequence);
        self.attention
            .retain(|(conversation, sequence)| *conversation != id || Some(*sequence) >= first);
    }

    /// Selects the conversation of the oldest notified line not yet visited,
    /// counts that line as visited and returns it.
    fn visit_attention(&mut self) -> Option<(ConversationId, u64)> {
        while let Some((id, sequence)) = self.attention.pop_front() {
            let held = self.conversation(id).is_some_and(|conversation| {
                conversation
                    .messages
                    .binary_search_by_key(&sequence, |message| message.sequence)
                    .is_ok()
            });
            if held {
                self.select_channel(id);
                return Some((id, sequence));
            }
        }
        None
    }

    /// The joined channels of `network` a disconnect just cut off. With
    /// history available on the session that ended, each gets a resume
    /// point from its newest identified line, unless it still has one that
    /// was not answered (an earlier cut, possibly asked for on an attempt
    /// that failed too: the earliest cut is the one to recover from).
    /// Without it, the server cannot recover them, so earlier points of
    /// channels this session joined are dropped. Channels not joined are
    /// left alone (the session ended before rejoining them).
    fn cut_off_channels(&mut self, network: NetworkId, could_page: bool) {
        for position in 0..self.conversations.len() {
            let conversation = &self.conversations[position];
            let id = conversation.id;
            if conversation.network != network
                || conversation.is_private()
                || !self.active_channels.contains(&id)
            {
                continue;
            }
            if !could_page {
                self.resume_points.remove(&id);
                continue;
            }
            if self.resume_points.contains_key(&id) {
                continue;
            }
            let messages = &conversation.messages;
            let tail = &messages[messages.len().saturating_sub(RESUME_SCAN_WINDOW)..];
            let Some(newest) = tail
                .iter()
                .filter(|message| message.timestamp.is_some())
                .max_by_key(|message| message.timestamp)
                .or_else(|| tail.iter().rev().find(|m| m.native_id.is_some()))
            else {
                continue;
            };
            let point = ResumePoint {
                native_id: newest.native_id.clone(),
                timestamp: newest.timestamp,
            };
            self.resume_points.insert(id, point);
        }
    }

    /// Conversations of `network` to resume on its next connection (see
    /// [`HistoryResume`]).
    pub fn history_resume(&self, network: NetworkId) -> Vec<HistoryResume> {
        self.conversations
            .iter()
            .filter(|conversation| conversation.network == network)
            .filter_map(|conversation| {
                let point = self.resume_points.get(&conversation.id)?;
                Some(HistoryResume {
                    conversation: conversation.id,
                    name: conversation.name.clone(),
                    native_id: point.native_id.clone(),
                    timestamp: point.timestamp,
                })
            })
            .collect()
    }

    /// The missed lines of a channel cut off by a disconnect were asked for
    /// ([`AppState::history_resume`]). The resume point stays until the
    /// reply ends. Like [`AppState::history_requested`], the reply is
    /// appended when it is processed.
    pub fn history_resumed(&mut self, network: NetworkId, name: &str) {
        let Some(id) = self.channel_id(network, name) else {
            return;
        };
        self.pending_history.insert(id, Vec::new());
    }

    /// History was requested for a channel: its reply is expected, and is
    /// appended at the end of the log when it ends. A channel cut off by a
    /// disconnect that asks for its latest lines instead of what it missed
    /// gives up recovering.
    pub fn history_requested(&mut self, network: NetworkId, name: &str) {
        let Some(id) = self.channel_id(network, name) else {
            return;
        };
        self.history_requested_for(id);
    }

    /// [`AppState::history_requested`] for any conversation, such as a
    /// private one found by the source's target discovery.
    pub fn history_requested_for(&mut self, id: ConversationId) {
        self.resume_points.remove(&id);
        self.pending_history.insert(id, Vec::new());
    }

    /// Adds the reply to [`AppState::history_requested`] at the end of the
    /// log, oldest first, when it is processed. Lines the conversation
    /// already has (playback, or live lines that the reply repeats) are
    /// skipped by the duplicate filter, and nothing is marked unread or
    /// highlighted. A reply without a pending request (a reset, a
    /// disconnect, another connection) changes nothing. Returns how many
    /// lines were added.
    pub fn insert_channel_history(
        &mut self,
        network: NetworkId,
        name: &str,
        lines: Vec<timeline::TimelineLine>,
    ) -> usize {
        self.insert_resumed_history(network, name, lines, None)
    }

    /// Like [`AppState::insert_channel_history`]; also ends recovery of a
    /// channel cut off by a disconnect when the reply is for its cut.
    /// `gap_note` (an activity line) goes first, where the reply says lines
    /// may be missing: a recovery that reached its limit.
    pub fn insert_resumed_history(
        &mut self,
        network: NetworkId,
        name: &str,
        lines: Vec<timeline::TimelineLine>,
        gap_note: Option<String>,
    ) -> usize {
        let Some(id) = self.channel_id(network, name) else {
            return 0;
        };
        self.insert_history_for(id, lines, gap_note)
    }

    /// [`AppState::insert_resumed_history`] for any conversation: the whole
    /// reply at once, as [`AppState::push_history_line`] for each line and
    /// [`AppState::finish_history_for`].
    pub fn insert_history_for(
        &mut self,
        id: ConversationId,
        lines: Vec<timeline::TimelineLine>,
        gap_note: Option<String>,
    ) -> usize {
        if !self.pending_history.contains_key(&id) {
            return 0;
        }
        for line in lines {
            self.push_history_line(id, line);
        }
        self.finish_history_for(id, gap_note)
    }

    /// One line of the reply to [`AppState::history_requested`] arrived: it
    /// is held until the reply ends (see [`AppState::finish_history_for`]).
    /// A line without a pending request (a reset, a disconnect, another
    /// connection) changes nothing. Returns whether the line was taken.
    pub fn push_history_line(&mut self, id: ConversationId, line: timeline::TimelineLine) -> bool {
        let Some(lines) = self.pending_history.get_mut(&id) else {
            return false;
        };
        let attention = line.attention;
        lines.push((requested_message(line), attention));
        true
    }

    /// The reply to [`AppState::history_requested`] ended (also when it
    /// failed or timed out): `gap_note` (an activity line) is appended where
    /// the reply says lines may be missing, then the lines it brought, in
    /// server-time order among themselves, each through the conversation's
    /// duplicate filter, at the end of the log with ordinary sequences.
    /// Nothing is marked unread or highlighted. Returns how many lines were
    /// added, the note included.
    pub fn finish_history_for(&mut self, id: ConversationId, gap_note: Option<String>) -> usize {
        let Some(lines) = self.pending_history.remove(&id) else {
            return 0;
        };
        // Whatever this reply recovers, the cut is answered.
        self.resume_points.remove(&id);
        if self.conversation(id).is_none() {
            return 0;
        }
        let mut added = 0;
        if let Some(note) = gap_note {
            let note = new_message(
                String::new(),
                note,
                Line::Activity,
                MessageMeta {
                    provenance: Provenance::Requested,
                    ..MessageMeta::live()
                },
            );
            added += usize::from(self.append_to_conversation(id, note));
        }
        let order = server_time_order(lines.iter().map(|(message, _)| message.timestamp));
        let mut slots: Vec<Option<(Message, bool)>> = lines.into_iter().map(Some).collect();
        for index in order {
            let (message, attention) = slots[index].take().expect("each line once");
            if self.append_to_conversation(id, message) {
                added += 1;
                if attention {
                    self.note_attention(id);
                }
            }
        }
        added
    }

    /// Inserts a streamed line at its place in the block it belongs to.
    fn place_streamed(
        &mut self,
        id: ConversationId,
        position: usize,
        message: Message,
        attention: bool,
    ) {
        let sequence = message.sequence;
        let messages = &mut self.changed_conversation(position).messages;
        let at = messages.partition_point(|other| other.sequence < sequence);
        messages.insert(at, message);
        let trimmed = trim_retained(messages);
        if attention {
            self.note_attention_at(id, sequence);
        }
        if trimmed {
            self.prune_attention(id);
        }
    }

    /// Puts the lines of a reply block (the sequences `first..end`) in
    /// server-time order, keeping lines of equal time in arrival order. A
    /// line without a time counts as having its predecessor's time (one at
    /// the start has none and stays before every timed line), so it stays
    /// where it arrived relative to it. The sequences of the block are
    /// handed out again in the new order; nothing outside the block moves.
    /// `note` goes first. Returns how many lines the block holds.
    fn settle_block(
        &mut self,
        id: ConversationId,
        position: usize,
        first: u64,
        end: u64,
        note: Option<Message>,
    ) -> usize {
        let messages = &mut self.conversations[position].messages;
        let low = messages.partition_point(|message| message.sequence < first);
        let high = messages.partition_point(|message| message.sequence < end);
        let arrived: Vec<Message> = messages.drain(low..high).collect();
        let order = server_time_order(arrived.iter().map(|message| message.timestamp));
        let shift = usize::from(note.is_some());
        let reordered = shift == 1 || order.iter().enumerate().any(|(at, &from)| at != from);
        let old: Vec<u64> = arrived.iter().map(|message| message.sequence).collect();
        let mut slots: Vec<Option<Message>> = arrived.into_iter().map(Some).collect();
        let mut block: Vec<Message> = note.into_iter().collect();
        block.extend(
            order
                .iter()
                .map(|&index| slots[index].take().expect("each line once")),
        );
        block.truncate((end - first) as usize);
        for (offset, message) in block.iter_mut().enumerate() {
            message.sequence = first + offset as u64;
        }
        let added = block.len();
        if reordered {
            // Where each arrived line went; lines cut off the end are gone.
            let mut moved = HashMap::new();
            for (at, &from) in order.iter().enumerate() {
                let to = at + shift;
                moved.insert(old[from], (to < added).then(|| first + to as u64));
            }
            self.attention.retain_mut(|(conversation, sequence)| {
                if *conversation != id || !(first..end).contains(sequence) {
                    return true;
                }
                match moved.get(sequence) {
                    Some(Some(to)) => {
                        *sequence = *to;
                        true
                    }
                    Some(None) => false,
                    None => true,
                }
            });
            self.changed_conversation(position);
        }
        self.conversations[position]
            .messages
            .splice(low..low, block);
        added
    }

    /// Whether `network`'s backend can page back through history now (IRC:
    /// registered with `draft/chathistory`). Disconnecting turns it off.
    pub fn set_history_paging(&mut self, network: NetworkId, available: bool) {
        if available && self.networks.iter().any(|server| server.id == network) {
            self.history_paging.insert(network);
        } else {
            self.history_paging.remove(&network);
        }
    }

    /// Starts one older-history page for conversation `id` and returns
    /// what the backend should ask for, or `None` when no page may be asked
    /// for now: the network cannot page, the conversation is not a joined
    /// channel, its recent history or another page is on its way, it
    /// reached the beginning of what can be had, its log is full, or it
    /// holds no message its source identified. Call it only when the user
    /// scrolls to the top; answers come back through
    /// [`AppState::insert_older_history`] or
    /// [`AppState::older_history_failed`].
    pub fn request_older_history(&mut self, id: ConversationId) -> Option<OlderHistoryRequest> {
        let conversation = self.conversation(id)?;
        let network = conversation.network;
        let state = self.older_history.get(&id).copied().unwrap_or_default();
        if !self.history_paging.contains(&network)
            || conversation.is_private()
            || !self.active_channels.contains(&id)
            || self.pending_history.contains_key(&id)
            || state.in_flight.is_some()
            || state.finished
            || conversation.messages.len() >= MAX_RETAINED
        {
            return None;
        }
        // The oldest line by source time near the top: recent history is
        // appended after the lines processed before it, so the first line is
        // not necessarily the oldest.
        let head =
            &conversation.messages[..conversation.messages.len().min(OLDER_PAGE_OVERLAP_WINDOW)];
        let oldest = head
            .iter()
            .filter(|message| message.timestamp.is_some())
            .min_by_key(|message| message.timestamp)
            .or_else(|| head.iter().find(|message| message.native_id.is_some()))?;
        let limit = OLDER_PAGE_LIMIT.min(MAX_RETAINED - conversation.messages.len());
        let native_id = oldest.native_id.clone();
        let timestamp = oldest.timestamp;
        self.next_history_request += 1;
        let request = self.next_history_request;
        self.older_history.insert(
            id,
            OlderHistory {
                in_flight: Some(request),
                finished: false,
            },
        );
        self.older_history_targets.insert((network, request), id);
        Some(OlderHistoryRequest {
            request,
            native_id,
            timestamp,
            limit,
        })
    }

    /// The older-history request of conversation `id` that is on its way.
    pub fn older_history_in_flight(&self, id: ConversationId) -> Option<u64> {
        self.older_history
            .get(&id)
            .and_then(|state| state.in_flight)
    }

    /// The conversation that started older-history request `request` on
    /// `network`, regardless of the current name mapping.
    pub fn older_history_target(&self, network: NetworkId, request: u64) -> Option<ConversationId> {
        self.older_history_targets.get(&(network, request)).copied()
    }

    /// Puts the answer to older-history request `request` for conversation
    /// `id` before everything it holds, oldest first, and returns how many
    /// lines were added: the whole page at once, as
    /// [`AppState::push_older_history_line`] for each line and
    /// [`AppState::finish_older_history`].
    pub fn insert_older_history(
        &mut self,
        id: ConversationId,
        request: u64,
        lines: Vec<timeline::TimelineLine>,
        beginning: bool,
    ) -> usize {
        for line in lines {
            self.push_older_history_line(id, request, line);
        }
        self.finish_older_history(id, request, beginning)
    }

    /// One line of the answer to older-history request `request` arrived:
    /// it is shown at once, above everything the conversation holds and
    /// below the lines of the page that came before it. Lines the
    /// conversation already has near its top (a repeated or overlapping
    /// page, recent history, playback) or recently received are skipped, and
    /// the page stops filling the log at its bound. Nothing is marked unread
    /// or highlighted (lines flagged `attention` can be jumped to, though)
    /// and nothing outside the page moves or is renumbered. A line of
    /// another request (a stale one: the session ended, the channel was
    /// left, the conversation was removed) changes nothing. Returns whether
    /// the line was added.
    pub fn push_older_history_line(
        &mut self,
        id: ConversationId,
        request: u64,
        line: timeline::TimelineLine,
    ) -> bool {
        if self
            .older_history
            .get(&id)
            .is_none_or(|state| state.in_flight != Some(request))
        {
            return false;
        }
        let Some(position) = self.conversations.iter().position(|c| c.id == id) else {
            return false;
        };
        if !self
            .history_blocks
            .get(&id)
            .is_some_and(|block| block.request == request)
        {
            // The first line of the page: set its sequences aside, below
            // everything given out so far. A temporary window over the top
            // of the log (topmost last, so it is the last to be forgotten)
            // catches overlap; the conversation's own filter catches lines
            // received recently. Neither grows: older lines are not
            // recorded in the conversation's filter, which is kept for
            // what arrives live.
            let messages = &self.conversations[position].messages;
            let mut near_top = DuplicateFilter::default();
            for message in messages[..messages.len().min(OLDER_PAGE_OVERLAP_WINDOW)]
                .iter()
                .rev()
            {
                near_top.admit(message);
            }
            let start = self.older_sequence_floor - HISTORY_RESERVE as u64;
            self.older_sequence_floor = start;
            self.history_blocks.insert(
                id,
                HistoryBlock {
                    start,
                    next: start,
                    request,
                    room: MAX_RETAINED
                        .saturating_sub(messages.len())
                        .min(HISTORY_RESERVE),
                    near_top,
                },
            );
        }
        let recent = self.duplicates.get(&id);
        let Some(block) = self.history_blocks.get_mut(&id) else {
            return false;
        };
        if (block.next - block.start) as usize >= block.room {
            return false;
        }
        let attention = line.attention;
        let mut message = requested_message(line);
        let admitted = !recent.is_some_and(|filter| filter.contains(&message))
            && block.near_top.admit(&message);
        if !admitted {
            return false;
        }
        message.sequence = block.next;
        block.next += 1;
        self.place_streamed(id, position, message, attention);
        true
    }

    /// The answer to older-history request `request` for conversation `id`
    /// ended: the page's lines are put in server-time order among
    /// themselves (see [`AppState::settle_block`]) and the request is over.
    /// Returns how many lines the page added. `beginning` says the source
    /// has nothing older; a page that adds nothing new ends paging as well,
    /// so the same request is not repeated. An answer to another request
    /// changes nothing.
    pub fn finish_older_history(
        &mut self,
        id: ConversationId,
        request: u64,
        beginning: bool,
    ) -> usize {
        let network = self
            .conversation(id)
            .map(|conversation| conversation.network);
        let Some(state) = self.older_history.get_mut(&id) else {
            return 0;
        };
        if state.in_flight != Some(request) {
            return 0;
        }
        state.in_flight = None;
        if let Some(network) = network {
            self.older_history_targets.remove(&(network, request));
        }
        let mut added = 0;
        if let Some(block) = self.history_blocks.remove(&id)
            && block.request == request
            && let Some(position) = self.conversations.iter().position(|c| c.id == id)
        {
            let end = block.start + HISTORY_RESERVE as u64;
            added = self.settle_block(id, position, block.start, end, None);
        }
        if beginning || added == 0 {
            self.older_history.insert(
                id,
                OlderHistory {
                    in_flight: None,
                    finished: true,
                },
            );
        }
        added
    }

    /// Older-history request `request` for conversation `id` failed, timed
    /// out, or could not be sent. Lines it already brought stay (in
    /// server-time order). Paging stops for this session, so a failing
    /// request is not repeated on every scroll.
    pub fn older_history_failed(&mut self, id: ConversationId, request: u64) {
        self.finish_older_history(id, request, true);
    }

    /// Sequence of the newest message in any log. It changes whenever a
    /// message is added (and with it, when a bounded log drops old lines),
    /// except for older pages, which go before everything else.
    pub fn last_message_sequence(&self) -> u64 {
        self.next_message_sequence
    }

    /// Records a user's avatar (`None` removes it or ends the user's
    /// occupancy of the name). `key` is the protocol-folded user name. See
    /// [`avatars`] for the identity policy.
    pub fn set_avatar(&mut self, network: NetworkId, key: &str, avatar: Option<&str>) {
        let next = self.next_message_sequence + 1;
        self.avatars.set(network, key, avatar, next);
    }

    /// Records a name's CTCP AVATAR picture (`None`: it has none). Unlike
    /// [`State::set_avatar`] it is not tied to an occupancy of the name; see
    /// [`avatars`].
    pub fn set_peer_avatar(&mut self, network: NetworkId, key: &str, avatar: Option<&str>) {
        self.avatars.set_peer(network, key, avatar);
    }

    /// A user changed name; their avatar follows them.
    pub fn rename_avatar(&mut self, network: NetworkId, from: &str, to: &str) {
        let next = self.next_message_sequence + 1;
        self.avatars.rename(network, from, to, next);
    }

    /// Every avatar of `network` becomes unknown (disconnect, reconnect or
    /// lost capability); messages already shown keep theirs.
    pub fn end_avatars(&mut self, network: NetworkId) {
        let next = self.next_message_sequence + 1;
        self.avatars.end_all(network, next);
    }

    pub fn avatars(&self) -> &avatars::AvatarDirectory {
        &self.avatars
    }

    pub fn networks(&self) -> &[Network] {
        &self.networks
    }

    pub fn conversations(&self) -> &[Conversation] {
        &self.conversations
    }

    /// The next ID the local fallback allocator would use. Backends that
    /// supply IDs use this to keep their allocator above IDs already adopted
    /// by this state.
    pub fn next_conversation_id_hint(&self) -> u32 {
        self.next_conversation_id
    }

    pub fn conversation(&self, id: ConversationId) -> Option<&Conversation> {
        self.conversations.iter().find(|c| c.id == id)
    }

    /// For what no log shows (members, topic, modes); a change of the name or
    /// lines goes through [`Self::changed_conversation`].
    fn conversation_mut(&mut self, id: ConversationId) -> Option<&mut Conversation> {
        self.conversations.iter_mut().find(|c| c.id == id)
    }

    pub fn selection(&self) -> Selection {
        self.selected
    }

    pub fn selected_channel(&self) -> Option<&Conversation> {
        let Selection::Channel(id) = self.selected else {
            return None;
        };
        self.conversation(id)
    }

    /// The selected server, or the server of the selected channel; `None`
    /// only when no server is configured.
    pub fn selected_network(&self) -> Option<&Network> {
        let id = match self.selected {
            Selection::Server(id) => id,
            Selection::Channel(id) => {
                self.conversation(id)
                    .expect("selected channel exists")
                    .network
            }
            Selection::None => return None,
        };
        Some(
            self.networks
                .iter()
                .find(|network| network.id == id)
                .expect("selected network exists"),
        )
    }

    pub fn is_unread(&self, id: ConversationId) -> bool {
        self.unread.contains(&id)
    }

    pub fn is_highlighted(&self, id: ConversationId) -> bool {
        self.highlighted.contains(&id)
    }

    /// Marks a channel that is not selected until the user opens it.
    pub fn mark_highlighted(&mut self, network: NetworkId, name: &str) {
        if let Some(id) = self.channel_id(network, name)
            && self.selected != Selection::Channel(id)
        {
            self.highlighted.insert(id);
        }
    }

    pub fn is_active_channel(&self, id: ConversationId) -> bool {
        self.active_channels.contains(&id)
    }

    pub fn mark_unread(&mut self, id: ConversationId) {
        if self.conversations.iter().any(|channel| channel.id == id)
            && self.selected != Selection::Channel(id)
        {
            self.unread.insert(id);
        }
    }

    fn select_channel(&mut self, id: ConversationId) {
        if !self.conversations.iter().any(|channel| channel.id == id) {
            return;
        }
        if let Selection::Channel(current) = self.selected
            && current != id
        {
            self.previous_channel = Some(current);
        }
        self.selected = Selection::Channel(id);
        self.unread.remove(&id);
        self.highlighted.remove(&id);
    }

    fn select_server(&mut self, id: NetworkId) {
        if self.networks.iter().any(|server| server.id == id) {
            if let Selection::Channel(current) = self.selected {
                self.previous_channel = Some(current);
            }
            self.selected = Selection::Server(id);
        }
    }

    fn cycle_channel(&mut self, forward: bool, filter: ChannelFilter) {
        // The order the tree shows, groups first (D075).
        let tree = self.display_tree();
        let order: Vec<ConversationId> = tree.conversations().collect();
        let len = order.len();
        if len == 0 {
            return;
        }
        let current = match self.selected {
            Selection::Channel(id) => order
                .iter()
                .position(|channel| *channel == id)
                .expect("selected channel exists"),
            Selection::Server(network_id) => {
                let own = tree.children(Parent::Server(network_id));
                let first = order.iter().position(|c| own.first() == Some(c));
                let last = order.iter().rposition(|c| own.last() == Some(c));
                if forward {
                    first
                        .map(|index| (index + len - 1) % len)
                        .unwrap_or(len - 1)
                } else {
                    last.map(|index| (index + 1) % len).unwrap_or(0)
                }
            }
            // Unreachable with conversations present; start from the ends.
            Selection::None => {
                if forward {
                    len - 1
                } else {
                    0
                }
            }
        };
        for step in 1..=len {
            let index = if forward {
                (current + step) % len
            } else {
                (current + len - step) % len
            };
            let id = order[index];
            let matches = match filter {
                ChannelFilter::All => true,
                ChannelFilter::Active => self.active_channels.contains(&id),
                ChannelFilter::Unread => self.unread.contains(&id),
            };
            if matches {
                self.select_channel(id);
                return;
            }
        }
    }

    fn cycle_server(&mut self, forward: bool, active_only: bool) {
        // Parent headings in the order the tree shows them: groups with
        // channels, then real servers (D075). A selected channel counts as
        // its group's, not as its connection's server.
        let tree = self.display_tree();
        let headings: Vec<Parent> = tree
            .groups
            .iter()
            .filter(|(_, children)| !children.is_empty())
            .map(|(id, _)| Parent::Group(*id))
            .chain(tree.servers.iter().map(|(id, _)| Parent::Server(*id)))
            .collect();
        let len = headings.len();
        if len == 0 {
            return;
        }
        let current_parent = match self.selected {
            Selection::Server(id) => Some(Parent::Server(id)),
            Selection::Channel(id) => tree.parent_of(id),
            Selection::None => None,
        };
        let Some(current) = current_parent.and_then(|p| headings.iter().position(|h| *h == p))
        else {
            if let Some(first) = self.networks.first().map(|network| network.id) {
                self.select_server(first);
            }
            return;
        };
        for step in 1..=len {
            let index = if forward {
                (current + step) % len
            } else {
                (current + len - step) % len
            };
            match headings[index] {
                Parent::Server(id) => {
                    if !active_only || self.active_servers.contains(&id) {
                        self.select_server(id);
                        return;
                    }
                }
                // A group has no log of its own: go to its first channel
                // (its first active one when only active ones count).
                Parent::Group(id) => {
                    let target = tree
                        .children(Parent::Group(id))
                        .iter()
                        .find(|c| !active_only || self.active_channels.contains(c))
                        .copied();
                    if let Some(target) = target {
                        self.select_channel(target);
                        return;
                    }
                }
            }
        }
    }
}

/// The order of the member list: operators first, then case-insensitively by
/// nickname.
fn member_key(member: &Member) -> (bool, String, &str) {
    (
        !member.operator,
        member.nickname.to_lowercase(),
        &member.nickname,
    )
}

/// Where the sorted `members` list `nickname`, whatever its role.
fn member_position(members: &[Member], nickname: &str) -> Option<usize> {
    let lower = nickname.to_lowercase();
    let search = |plain: bool| {
        members.binary_search_by(|member| {
            let (member_plain, member_lower, member_nick) = member_key(member);
            (member_plain, member_lower.as_str(), member_nick).cmp(&(
                plain,
                lower.as_str(),
                nickname,
            ))
        })
    };
    search(false).or_else(|_| search(true)).ok()
}

fn insert_member(members: &mut Vec<Member>, entry: Member) {
    let (plain, lower, nickname) = member_key(&entry);
    let position = members.partition_point(|member| {
        let (member_plain, member_lower, member_nick) = member_key(member);
        (member_plain, member_lower.as_str(), member_nick) < (plain, lower.as_str(), nickname)
    });
    members.insert(position, entry);
}

fn sorted_members(mut members: Vec<Member>) -> Vec<Member> {
    // An entry without a nickname is not a member and must not become a row.
    members.retain(|member| !member.nickname.is_empty());
    // Operators first, then case-insensitively by nickname. Keys are computed
    // once per member; large channels republish their roster on every change.
    members.sort_by_cached_key(|member| {
        (
            !member.operator,
            member.nickname.to_lowercase(),
            member.nickname.clone(),
        )
    });
    members
}

/// Local time of day for a message: the server-provided instant when there
/// is one, otherwise now (receipt time).
fn display_time(received: Option<SystemTime>) -> TimeOfDay {
    let local = received
        .and_then(|time| jiff::Timestamp::try_from(time).ok())
        .map_or_else(jiff::Zoned::now, |time| {
            time.to_zoned(jiff::tz::TimeZone::system())
        });
    TimeOfDay::new(local.hour() as u8, local.minute() as u8)
}

/// A timeline item from `meta`, without its sequence yet.
/// Every retained line is built here, so its text never carries
/// bidirectional controls (`display::neutralize_bidi`).
/// The text a NOTICE is shown with (behind a `[NOTICE]` marker) and its
/// metadata.
fn notice_marked(text: &str, kind: Kind, meta: MessageMeta) -> (String, MessageMeta) {
    const MARKER: &str = "[NOTICE] ";
    if kind.is_notice() {
        (format!("{MARKER}{text}"), meta.after_prefix(MARKER.len()))
    } else {
        (text.into(), meta)
    }
}

fn new_message(sender: String, text: String, line: Line, meta: MessageMeta) -> Message {
    let text = display::neutralize_bidi_owned(text);
    Message {
        time: display_time(meta.server_time),
        sequence: 0,
        timestamp: meta.server_time.and_then(Timestamp::from_system_time),
        native_id: meta.native_id,
        account: meta.account,
        // The sender stays as sent: it keys self checks and avatars. It is
        // neutralized where it is drawn.
        sender,
        links: Links::new(links::find(&text)),
        text,
        highlights: Highlights::new(meta.highlights),
        activity: line != Line::Text,
        alert: line == Line::Alert,
        notice: false,
        action: false,
        provenance: meta.provenance,
        delivery_failed: false,
    }
}

/// Whether the log dropped old lines.
fn push_bounded(messages: &mut Vec<Message>, message: Message) -> bool {
    messages.push(message);
    trim_retained(messages)
}

/// Whether lines were dropped.
fn trim_retained(messages: &mut Vec<Message>) -> bool {
    let trimmed = messages.len() > MAX_RETAINED;
    while messages.len() > MAX_RETAINED {
        messages.drain(..1_000);
    }
    trimmed
}

/// Name rules for tests, shaped like the ones the IRC adapter passes.
#[cfg(test)]
pub(crate) mod test_rules {
    use cayenchat_model::names::NameRule;

    /// ASCII letters only.
    pub const ASCII: NameRule = NameRule::ascii_caseless(&[]);
    /// And `[]\` as `{}|`.
    pub const BRACKETS: NameRule = NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|')]);
    /// And `~` as `^`.
    pub const TILDE: NameRule =
        NameRule::ascii_caseless(&[('[', '{'), (']', '}'), ('\\', '|'), ('~', '^')]);
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
