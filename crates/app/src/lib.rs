// SPDX-License-Identifier: MPL-2.0
//! Chat state, commands, events, the connection lifecycle and the common
//! stream (D128), independent of any rendering framework, IRC transport and
//! storage.
pub mod activity;
pub mod amazon;
pub mod attachments;
pub mod avatars;
mod chat_state;
pub mod combined;
pub mod commands;
pub mod compact_urls;
pub mod events;
pub mod groups;
pub mod lifecycle;
pub mod links;
pub mod notifications;
pub mod own_avatar;
pub mod search;
pub mod stream;
pub mod timeline;
pub mod views;

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    time::SystemTime,
};

pub use activity::{ActivityChange, RoleChange};
use cayenchat_model::{
    Conversation, ConversationId, ConversationKind, Highlights, Links, Member, MemberChange,
    Message, NativeMessageId, Network, NetworkId, Provenance, TimeOfDay, Timestamp, display,
    names::NameRule,
};
pub use chat_state::ChatState;
pub use commands::Command;
pub use groups::{
    ChannelGroup, DisplayTree, GroupId, GroupMember, GroupSpec, HeadingMarks, Parent,
};
use timeline::DuplicateFilter;
pub use timeline::{Kind, MessageMeta};
pub use views::ViewId;
use views::ViewState;

/// Whether adding a message marks its conversation unread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    Mark,
    Leave,
}

/// What [`AppState::private_conversation`] does when the peer has no
/// conversation yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(test, feature = "test-support"))]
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
    chat: ChatState,
    name_rules: HashMap<NetworkId, NameRule>,
    /// What each user interface keeps for itself: selection, unread marks,
    /// notified lines and the join it waits to select (see [`views`]).
    views: BTreeMap<ViewId, ViewState>,
    next_view: u32,
    active_servers: HashSet<NetworkId>,
    server_messages: HashMap<NetworkId, Vec<Message>>,
    /// Server lines that are also shown in the combined log (CTCP requests
    /// and replies), oldest first; the same lines stay in `server_messages`.
    system_messages: VecDeque<(NetworkId, Message)>,
    next_message_sequence: u64,
    #[cfg(any(test, feature = "test-support"))]
    fixture_next_id: u32,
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
    /// Subscriptions to the shared values (see [`stream`]).
    stream: stream::Hub,
    /// Lives as long as the counters behind the IDs this state holds.
    id_space: stream::IdSpace,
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
/// When the page ends, the lines inside are put in server-time order (under
/// new sequences if that moves any, see `AppState::settle_block`) and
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
/// ([`events::Event::OlderHistoryEnded`], [`AppState::older_history_failed`]).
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
    /// ([`events::Event::NameRule`]).
    pub name_rule: NameRule,
}

impl AppState {
    /// Every configured server in display order, none connected yet. The
    /// first configured channel (or the first server, or nothing when there
    /// are no servers) is selected.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_networks(networks: Vec<NetworkConfig>) -> Self {
        let ids = Self::fixture_ids(&networks, 1);
        Self::with_networks_and_ids(networks, ids)
    }

    /// Use the identities supplied by the adapter, including offline channels.
    pub fn with_networks_and_ids(
        networks: Vec<NetworkConfig>,
        channel_ids: Vec<(NetworkId, String, ConversationId)>,
    ) -> Self {
        let mut state = Self {
            chat: ChatState::default(),
            name_rules: HashMap::new(),
            views: BTreeMap::from([(
                ViewId::PRIMARY,
                ViewState::new(
                    networks
                        .first()
                        .map_or(Selection::None, |network| Selection::Server(network.id)),
                ),
            )]),
            next_view: 1,
            active_servers: HashSet::new(),
            server_messages: HashMap::new(),
            system_messages: VecDeque::new(),
            next_message_sequence: SEQUENCE_ORIGIN,
            #[cfg(any(test, feature = "test-support"))]
            fixture_next_id: 1,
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
            stream: stream::Hub::default(),
            id_space: stream::IdSpace::new(),
        };
        state.sync_networks_with_ids(&networks, &channel_ids);
        if let Some(first) = state.chat.conversations.first() {
            state.primary_mut().selected = Selection::Channel(first.id);
        }
        state
    }

    /// Makes the networks match `networks` (display order and names): new
    /// ones are added disconnected with their configured channels, missing
    /// ones are removed with their conversations and logs. Existing networks
    /// keep their conversations. Returns the removed conversation IDs so the
    /// caller can drop state kept for them.
    #[cfg(any(test, feature = "test-support"))]
    pub fn sync_networks(&mut self, networks: &[NetworkConfig]) -> Vec<ConversationId> {
        let ids = Self::fixture_ids(networks, self.fixture_next_id);
        self.sync_networks_with_ids(networks, &ids)
    }
    /// Adopt configured conversations when adding networks.
    pub fn sync_networks_with_ids(
        &mut self,
        networks: &[NetworkConfig],
        channel_ids: &[(NetworkId, String, ConversationId)],
    ) -> Vec<ConversationId> {
        let removed_networks: Vec<NetworkId> = self
            .chat
            .networks
            .iter()
            .map(|network| network.id)
            .filter(|id| !networks.iter().any(|kept| kept.id == *id))
            .collect();
        let added: Vec<&NetworkConfig> = networks
            .iter()
            .filter(|config| {
                !self
                    .chat
                    .networks
                    .iter()
                    .any(|network| network.id == config.id)
            })
            .collect();
        let mut removed = Vec::new();
        for id in removed_networks.iter().copied() {
            removed.extend(self.remove_conversations(id));
            self.chat.statuses.remove(&id);
            self.server_messages.remove(&id);
            self.system_messages.retain(|(network, _)| *network != id);
            self.active_servers.remove(&id);
            self.avatars.remove_network(id);
            self.channel_orders.remove(&id);
            self.channel_ranks.remove(&id);
            self.name_rules.remove(&id);
            self.sessions.remove(&id);
            for view in self.views.values_mut() {
                view.join_switches.remove(&id);
                view.join_request_ids.remove(&id);
            }
            for group in &mut self.groups {
                group.members.retain(|member| member.network != id);
            }
        }
        self.chat.networks = networks
            .iter()
            .map(|config| Network {
                id: config.id,
                name: config.name.clone(),
            })
            .collect();
        for id in removed_networks {
            self.publish_network_removed(id);
        }
        for config in networks {
            self.chat
                .statuses
                .entry(config.id)
                .or_insert_with(|| ConnectionStatus::Disconnected("Not connected.".into()));
        }
        self.publish_networks();
        self.sort_conversations();
        for config in added {
            self.name_rules.insert(config.id, config.name_rule);
            self.publish_network_added(config.id);
        }
        // Every configured name the host numbered gets its row, on an existing
        // network too, so it keeps that ID until a JOIN. Rows that cannot be
        // made (the limit) are forgotten by the host.
        for (network, name, id) in channel_ids {
            if self.chat.networks.iter().any(|known| known.id == *network) {
                self.ensure_channel_with_id(*network, name, *id);
            }
        }
        self.repair_selection();
        removed
    }

    /// Starts a fresh session on `network`: its conversations are replaced
    /// by the configured `channels` with empty logs, its server log is
    /// cleared and its status becomes connecting. Other networks are kept.
    /// Returns the removed conversation IDs.
    #[cfg(any(test, feature = "test-support"))]
    pub fn reset_network(
        &mut self,
        network: NetworkId,
        channels: Vec<String>,
    ) -> Vec<ConversationId> {
        self.reset_network_with_ids(
            network,
            channels
                .into_iter()
                .enumerate()
                .map(|(i, name)| (name, ConversationId(self.fixture_next_id + i as u32)))
                .collect(),
        )
    }

    /// [`Self::reset_network`] keeping the backend identities of the
    /// conversations that survive, for fixtures. Hosts restart a network
    /// through [`Self::connection_starting`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn reset_network_with_ids(
        &mut self,
        network: NetworkId,
        channels: Vec<(String, ConversationId)>,
    ) -> Vec<ConversationId> {
        self.restart_network(network, channels)
    }

    pub(crate) fn restart_network(
        &mut self,
        network: NetworkId,
        channels: Vec<(String, ConversationId)>,
    ) -> Vec<ConversationId> {
        if !self.chat.networks.iter().any(|server| server.id == network) {
            return Vec::new();
        }
        let selected_here: Vec<ViewId> = self
            .view_ids()
            .into_iter()
            .filter(|view| self.selected_network_in(*view).map(|n| n.id) == Some(network))
            .collect();
        let requested: HashSet<_> = channels.iter().map(|(_, id)| *id).collect();
        let previous_names: HashMap<_, _> = self
            .chat
            .conversations
            .iter()
            .filter(|conversation| conversation.network == network)
            .map(|conversation| (conversation.id, conversation.name.clone()))
            .collect();
        let removed: Vec<_> = self
            .chat
            .conversations
            .iter()
            .filter(|conversation| {
                conversation.network == network && !requested.contains(&conversation.id)
            })
            .map(|conversation| conversation.id)
            .collect();
        for id in removed.iter().copied() {
            self.drop_conversation(id);
        }
        self.chat
            .statuses
            .insert(network, ConnectionStatus::Connecting);
        self.clear_network_logs(network);
        let mut first = None;
        for (channel, id) in channels {
            let id = self.ensure_channel_with_id(
                network,
                previous_names.get(&id).map_or(&channel, String::as_str),
                id,
            );
            first = first.or(id);
        }
        for view in selected_here {
            if let Some(state) = self.views.get_mut(&view) {
                state.selected = first.map_or(Selection::Server(network), Selection::Channel);
            }
        }
        self.repair_selection();
        removed
    }

    /// Empties the logs of `network` and everything taken from them (history
    /// references too, so that none reaches a later server). The
    /// conversations stay; returns their IDs.
    pub fn clear_network_logs(&mut self, network: NetworkId) -> Vec<ConversationId> {
        let cleared: Vec<_> = self
            .chat
            .conversations
            .iter()
            .filter(|conversation| conversation.network == network)
            .map(|conversation| conversation.id)
            .collect();
        // Dropping the marks of a log moves its views off the conversation,
        // which stays here.
        let selected: Vec<_> = self
            .views
            .iter()
            .map(|(view, state)| (*view, state.selected))
            .collect();
        for &id in &cleared {
            self.duplicates.remove(&id);
            self.pending_history.remove(&id);
            self.history_blocks.remove(&id);
            self.remove_older_history(network, id);
            self.resume_points.remove(&id);
            self.chat.active_channels.remove(&id);
            // Its log is gone, so are the marks about that log.
            self.forget_in_views(id, network);
            if let Some(position) = self.chat.conversation_position(id) {
                let conversation = self.chat.changed_conversation(position);
                conversation.messages.clear();
                conversation.members.clear();
                conversation.topic.clear();
                conversation.mode_label = None;
                conversation.members_revision = conversation.members_revision.wrapping_add(1);
            }
            self.publish_conversation(id);
            self.publish_members(id);
            self.publish_empty_lines(id);
        }
        for (view, selection) in selected {
            if let Some(state) = self.views.get_mut(&view) {
                state.selected = selection;
            }
        }
        self.server_messages.remove(&network);
        self.system_messages.retain(|(owner, _)| *owner != network);
        self.active_servers.remove(&network);
        // The logs that could show old avatars are gone.
        self.avatars.remove_network(network);
        self.publish_network(network);
        cleared
    }

    fn remove_conversations(&mut self, network: NetworkId) -> Vec<ConversationId> {
        let removed: Vec<ConversationId> = self
            .chat
            .conversations
            .iter()
            .filter(|channel| channel.network == network)
            .map(|channel| channel.id)
            .collect();
        for id in &removed {
            self.publish_removed(*id);
        }
        self.chat
            .conversations
            .retain(|channel| channel.network != network);
        for id in &removed {
            self.duplicates.remove(id);
            self.pending_history.remove(id);
            self.history_blocks.remove(id);
            self.remove_older_history(network, *id);
            self.resume_points.remove(id);
            self.chat.active_channels.remove(id);
            self.forget_in_views(*id, network);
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
        let networks = &self.chat.networks;
        self.chat
            .conversations
            .sort_by_key(|channel| position(channel.network, networks));
    }

    /// The conversations of `network` that share `id`'s group (channels, or
    /// private conversations), as the range they occupy. Each group is
    /// contiguous in `conversations`.
    fn group_range(&self, id: ConversationId) -> Option<std::ops::Range<usize>> {
        let at = self.chat.conversations.iter().position(|c| c.id == id)?;
        let (network, private) = (
            self.chat.conversations[at].network,
            self.chat.conversations[at].is_private(),
        );
        let same = |c: &Conversation| c.network == network && c.is_private() == private;
        let start = self.chat.conversations[..at]
            .iter()
            .rposition(|c| !same(c))
            .map_or(0, |i| i + 1);
        let end = self.chat.conversations[at..]
            .iter()
            .position(|c| !same(c))
            .map_or(self.chat.conversations.len(), |i| at + i);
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
            .filter(|&i| {
                tree.parent_of(self.chat.conversations[i].id) == Some(Parent::Server(network))
            })
            .collect();
        let from_shown = shown
            .iter()
            .position(|&i| self.chat.conversations[i].id == id)?;
        let last = shown.len() - 1;
        let target = match to {
            MoveTo::Up => shown[from_shown.saturating_sub(1)],
            MoveTo::Down => shown[(from_shown + 1).min(last)],
            MoveTo::First => shown[0],
            MoveTo::Last => shown[last],
            MoveTo::Place(other) => *shown
                .iter()
                .find(|&&i| self.chat.conversations[i].id == other)?,
        };
        let from = shown[from_shown];
        if target == from {
            return None;
        }
        if from < target {
            self.chat.conversations[from..=target].rotate_left(1);
        } else {
            self.chat.conversations[target..=from].rotate_right(1);
        }
        if !self.conversation(id)?.is_private() {
            let order = self.merged_channel_order(network);
            self.store_channel_order(network, order);
        }
        self.publish_order(network);
        Some(network)
    }

    /// The order to remember for `network`: its channels as shown, with
    /// remembered channels that are not present kept after the shown channel
    /// that preceded them.
    fn merged_channel_order(&self, network: NetworkId) -> Vec<String> {
        let mut order: Vec<String> = self
            .chat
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
        self.publish_order(network);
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
        start + self.chat.conversations[start..end].partition_point(|c| rank(&c.name) <= new)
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
            .chat
            .conversations
            .iter()
            .position(|c| c.network == network && !c.is_private())
        else {
            return;
        };
        let end = self.chat.conversations[start..]
            .iter()
            .position(|c| c.network != network || c.is_private())
            .map_or(self.chat.conversations.len(), |i| start + i);
        self.chat.conversations[start..end].sort_by_cached_key(|c| rank(&c.name));
    }

    fn repair_selection(&mut self) {
        let first = self
            .chat
            .networks
            .first()
            .map_or(Selection::None, |network| Selection::Server(network.id));
        for state in self.views.values_mut() {
            let valid = match state.selected {
                Selection::Server(id) => self.chat.networks.iter().any(|server| server.id == id),
                Selection::Channel(id) => self
                    .chat
                    .conversations
                    .iter()
                    .any(|channel| channel.id == id),
                Selection::None => self.chat.networks.is_empty(),
            };
            if !valid {
                state.selected = first;
            }
        }
    }

    pub fn status(&self, id: NetworkId) -> Option<&ConnectionStatus> {
        self.chat.status(id)
    }

    pub fn server_messages(&self, id: NetworkId) -> &[Message] {
        self.server_messages
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Puts `id` in `status` without the event that leads there, for fixtures.
    /// Hosts report it through [`Self::apply`] or the `connection_*`
    /// operations.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_status(&mut self, id: NetworkId, status: ConnectionStatus) {
        self.change_status(id, status);
    }

    pub(crate) fn change_status(&mut self, id: NetworkId, status: ConnectionStatus) {
        if self.chat.networks.iter().any(|network| network.id == id) {
            if self.chat.statuses.get(&id) == Some(&status) {
                return;
            }
            let mut changed = Vec::new();
            let mut members_cleared = Vec::new();
            if status == ConnectionStatus::Online {
                self.active_servers.insert(id);
                // Private conversations need no join: usable once registered.
                for conversation in &self.chat.conversations {
                    if conversation.network == id && conversation.is_private() {
                        self.chat.active_channels.insert(conversation.id);
                        changed.push(conversation.id);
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
                    .chat
                    .conversations
                    .iter_mut()
                    .filter(|channel| channel.network == id)
                {
                    self.chat.active_channels.remove(&channel.id);
                    changed.push(channel.id);
                    // A reply can only come from the connection that ended.
                    self.pending_history.remove(&channel.id);
                    self.older_history.remove(&channel.id);
                    if !channel.members.is_empty() {
                        channel.members.clear();
                        channel.members_revision = channel.members_revision.wrapping_add(1);
                        members_cleared.push(channel.id);
                    }
                    channel.mode_label = None;
                }
            }
            self.chat.statuses.insert(id, status);
            self.publish_network(id);
            for conversation in changed {
                self.publish_conversation(conversation);
            }
            for conversation in members_cleared {
                self.publish_members(conversation);
            }
        }
    }

    /// Whether `id` had an established session that has not ended yet.
    pub fn is_online(&self, id: NetworkId) -> bool {
        self.active_servers.contains(&id)
    }

    /// Adds an activity line to every channel and conversation of `id`, so
    /// each log shows where the connection was lost.
    pub(crate) fn append_network_activity(&mut self, id: NetworkId, text: &str) {
        let ids: Vec<_> = self
            .chat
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
    pub(crate) fn append_server_message_at(
        &mut self,
        id: NetworkId,
        text: String,
        meta: MessageMeta,
    ) {
        if !self.chat.networks.iter().any(|network| network.id == id) {
            return;
        }
        let mut message = new_message("server".into(), text, Line::Text, meta);
        message.sequence = self.next_sequence();
        let messages = self.server_messages.entry(id).or_default();
        push_bounded(messages, message);
    }

    /// Adds a system line to `id`'s server log and to the combined log. It
    /// never marks anything unread or notifies.
    #[cfg(any(test, feature = "test-support"))]
    pub fn append_system_message(&mut self, id: NetworkId, text: String) {
        self.push_system_message(id, text);
    }

    pub(crate) fn push_system_message(&mut self, id: NetworkId, text: String) {
        if !self.chat.networks.iter().any(|network| network.id == id) {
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
        if !self.chat.networks.iter().any(|network| network.id == id) {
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
    /// ([`NetworkConfig::name_rule`], [`events::Event::NameRule`]).
    pub fn name_rule(&self, network: NetworkId) -> NameRule {
        self.name_rules.get(&network).copied().unwrap_or_default()
    }

    /// Name comparison for display and membership. Routing belongs to the adapter.
    pub(crate) fn set_name_rule(&mut self, network: NetworkId, rule: NameRule) {
        if self.name_rule(network) != rule {
            self.avatars.remove_network(network);
        }
        self.name_rules.insert(network, rule);
    }

    #[cfg(any(test, feature = "test-support"))]
    fn fixture_ids(
        networks: &[NetworkConfig],
        mut next: u32,
    ) -> Vec<(NetworkId, String, ConversationId)> {
        let mut result = Vec::new();
        for net in networks {
            for name in &net.channels {
                result.push((net.id, name.clone(), ConversationId(next)));
                next += 1;
            }
        }
        result
    }
    /// Convenience lookup for setting up assertions on fixture data only.
    #[cfg(any(test, feature = "test-support"))]
    pub fn channel_id(&self, network: NetworkId, name: &str) -> Option<ConversationId> {
        self.chat
            .conversations
            .iter()
            .find(|row| {
                row.network == network
                    && !row.is_private()
                    && self.name_rule(network).same(&row.name, name)
            })
            .map(|row| row.id)
    }
    fn channel_is(&self, network: NetworkId, id: ConversationId) -> bool {
        self.conversation(id).is_some_and(|conversation| {
            conversation.network == network && conversation.kind == ConversationKind::Channel
        })
    }

    /// The private conversation with `peer_key` on `network`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn private_id(&self, network: NetworkId, peer_key: &str) -> Option<ConversationId> {
        self.chat
            .conversations
            .iter()
            .find(|conversation| {
                conversation.network == network
                    && conversation.is_private()
                    && self.name_rule(network).fold(&conversation.name) == peer_key
            })
            .map(|conversation| conversation.id)
    }

    /// The private conversation with `peer_key` on `network`, named `name`
    /// (the peer's current display name). It is created when `missing` is
    /// [`Missing::Create`] and the network has room; `None` means the caller keeps the
    /// message in the server log. An existing conversation takes `name`,
    /// so it follows the spelling the peer uses now.
    #[cfg(any(test, feature = "test-support"))]
    pub fn private_conversation(
        &mut self,
        network: NetworkId,
        peer_key: &str,
        name: &str,
        missing: Missing,
    ) -> Option<ConversationId> {
        let id = match self.private_id(network, peer_key) {
            Some(id) => id,
            None if missing == Missing::Create => ConversationId(self.fixture_next_id),
            None => return None,
        };
        self.private_conversation_with_id(network, peer_key, name, id)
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
        let id = self.add_conversation_with_id(network, ConversationKind::Channel, name, id)?;
        self.publish_conversation_added(id);
        Some(id)
    }

    /// Ensures a private conversation identified by the backend exists.
    /// An existing private row may update its spelling but keeps its ID.
    pub fn private_conversation_with_id(
        &mut self,
        network: NetworkId,
        peer_key: &str,
        name: &str,
        id: ConversationId,
    ) -> Option<ConversationId> {
        if let Some(conversation) = self.conversation(id) {
            if conversation.network != network || !conversation.is_private() {
                return None;
            }
            if let Some(position) = self.chat.conversation_position(id) {
                let conversation = &mut self.chat.conversations[position];
                if set_private_identity(
                    &mut conversation.kind,
                    &mut conversation.name,
                    peer_key,
                    name,
                ) {
                    self.chat.changed_conversation(position);
                    self.publish_conversation(id);
                }
            }
            return Some(id);
        }
        if self
            .chat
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
        if self.status(network) == Some(&ConnectionStatus::Online) {
            self.chat.active_channels.insert(id);
        }
        self.publish_conversation_added(id);
        Some(id)
    }

    /// A private conversation's peer changed name. The conversation follows
    /// them; if one with the new name already exists, both histories and IDs
    /// stay separate while this row follows the peer's new display name.
    #[cfg(any(test, feature = "test-support"))]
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
            if let Some(position) = self.chat.conversation_position(id) {
                self.chat.changed_conversation(position).name = to_name.to_owned();
                self.publish_conversation(id);
            }
            return None;
        }
        let position = self.chat.conversation_position(id)?;
        let conversation = self.chat.changed_conversation(position);
        set_private_identity(
            &mut conversation.kind,
            &mut conversation.name,
            to_key,
            to_name,
        );
        self.publish_conversation(id);
        Some(id)
    }

    /// Renames the private conversation selected by the backend adapter.
    /// The adapter has already resolved nickname collisions, so subscribers
    /// update this ID directly instead of choosing a route by name.
    pub(crate) fn rename_private_id(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        to_name: &str,
    ) -> bool {
        let Some(position) = self.chat.conversation_position(id) else {
            return false;
        };
        if self.chat.conversations[position].network != network
            || !self.chat.conversations[position].is_private()
        {
            return false;
        }
        let to_key = self.name_rule(network).fold(to_name);
        let conversation = self.chat.changed_conversation(position);
        set_private_identity(
            &mut conversation.kind,
            &mut conversation.name,
            &to_key,
            to_name,
        );
        self.publish_conversation(id);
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
        Some(network)
    }

    /// Takes conversation `id` and the state kept for it away; selects its
    /// server when it was selected. Whether it existed.
    fn drop_conversation(&mut self, id: ConversationId) -> bool {
        let Some(index) = self.chat.conversations.iter().position(|c| c.id == id) else {
            return false;
        };
        let network = self.chat.conversations.remove(index).network;
        self.publish_removed(id);
        self.duplicates.remove(&id);
        self.pending_history.remove(&id);
        self.history_blocks.remove(&id);
        self.remove_older_history(network, id);
        self.resume_points.remove(&id);
        self.chat.active_channels.remove(&id);
        self.forget_in_views(id, network);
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
    #[cfg(any(test, feature = "test-support"))]
    pub fn append_conversation_message(
        &mut self,
        id: ConversationId,
        sender: &str,
        text: &str,
        kind: Kind,
        meta: MessageMeta,
        unread: Unread,
    ) -> bool {
        self.push_conversation_message(id, sender, text, kind, meta, unread)
    }

    pub(crate) fn push_conversation_message(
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
    /// Every view that is not showing it marks it.
    pub fn highlight(&mut self, id: ConversationId) {
        if self.chat.conversations.iter().any(|c| c.id == id) {
            for state in self.views.values_mut() {
                if state.selected != Selection::Channel(id) {
                    state.highlighted.insert(id);
                }
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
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
    #[cfg(any(test, feature = "test-support"))]
    fn add_conversation(
        &mut self,
        network: NetworkId,
        kind: ConversationKind,
        name: &str,
    ) -> Option<ConversationId> {
        let id = ConversationId(self.fixture_next_id);
        let id = self.add_conversation_with_id(network, kind, name, id)?;
        self.publish_conversation_added(id);
        Some(id)
    }

    fn add_conversation_with_id(
        &mut self,
        network: NetworkId,
        kind: ConversationKind,
        name: &str,
        id: ConversationId,
    ) -> Option<ConversationId> {
        if !self.chat.networks.iter().any(|server| server.id == network)
            || self
                .chat
                .conversations
                .iter()
                .filter(|channel| channel.network == network)
                .count()
                >= MAX_CONVERSATIONS_PER_NETWORK
            || self
                .chat
                .conversations
                .iter()
                .any(|conversation| conversation.id == id)
        {
            return None;
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            self.fixture_next_id = self.fixture_next_id.max(id.0.saturating_add(1));
        }
        let private = kind != ConversationKind::Channel;
        let index = self
            .chat
            .conversations
            .iter()
            .rposition(|c| c.network == network && (private || !c.is_private()))
            .map(|index| index + 1)
            .or_else(|| {
                // A network's first channel goes before its private ones.
                self.chat
                    .conversations
                    .iter()
                    .position(|c| c.network == network)
            })
            .unwrap_or_else(|| {
                let order = self
                    .chat
                    .networks
                    .iter()
                    .position(|server| server.id == network)
                    .unwrap_or(usize::MAX);
                self.chat
                    .conversations
                    .iter()
                    .position(|channel| {
                        self.chat
                            .networks
                            .iter()
                            .position(|server| server.id == channel.network)
                            .unwrap_or(usize::MAX)
                            > order
                    })
                    .unwrap_or(self.chat.conversations.len())
            });
        let index = match self
            .chat
            .conversations
            .iter()
            .position(|c| c.network == network && !c.is_private())
        {
            Some(start) if !private => self.channel_slot(network, name, start, index),
            _ => index,
        };
        self.chat.conversations.insert(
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn joined_channel(&mut self, network: NetworkId, name: &str) {
        if let Some(id) = self.ensure_channel(network, name) {
            self.joined_channel_with_id(network, id);
        }
    }

    /// Marks the adapter-resolved channel as joined without looking it up by
    /// name again.
    pub(crate) fn joined_channel_with_id(
        &mut self,
        network: NetworkId,
        id: ConversationId,
    ) -> bool {
        if !self.conversation(id).is_some_and(|channel| {
            channel.network == network && channel.kind == ConversationKind::Channel
        }) {
            return false;
        }
        if self.chat.active_channels.insert(id) {
            if let Some(channel) = self.conversation_mut(id) {
                channel.mode_label = None;
            }
            self.publish_conversation(id);
        }
        true
    }

    /// Sets the mode label of a joined channel (see
    /// [`Conversation::mode_label`]). Ignored for channels that are not
    /// joined, so a late reply cannot revive a left channel's modes.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_channel_mode_label(&mut self, network: NetworkId, name: &str, label: &str) {
        if let Some(id) = self.channel_id(network, name) {
            self.set_channel_mode_label_for(network, id, label);
        }
    }

    pub(crate) fn set_channel_mode_label_for(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        label: &str,
    ) {
        if self.channel_is(network, id)
            && self.chat.active_channels.contains(&id)
            && let Some(channel) = self.conversation_mut(id)
        {
            channel.mode_label = Some(label.to_owned());
            self.publish_conversation(id);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn parted_channel(&mut self, network: NetworkId, name: &str) -> Option<ConversationId> {
        let rule = self.name_rule(network);
        // A CASEMAPPING change can make multiple rows share an index key.
        // Resolve only among joined rows so an exact but unjoined row cannot
        // shadow the channel the server actually removed us from.
        let joined = self.chat.conversations.iter().filter(|conversation| {
            conversation.network == network
                && conversation.kind == ConversationKind::Channel
                && self.chat.active_channels.contains(&conversation.id)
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
            self.parted_channel_for(network, id);
        }
        id
    }

    pub(crate) fn parted_channel_for(&mut self, network: NetworkId, id: ConversationId) -> bool {
        if !self.channel_is(network, id) || !self.chat.active_channels.contains(&id) {
            return false;
        }
        self.chat.active_channels.remove(&id);
        // A page asked for while joined is not accepted after leaving,
        // and a channel left on purpose has nothing to recover.
        self.remove_older_history(network, id);
        self.resume_points.remove(&id);
        let mut members_cleared = false;
        if let Some(channel) = self.conversation_mut(id) {
            if !channel.members.is_empty() {
                channel.members.clear();
                channel.members_revision = channel.members_revision.wrapping_add(1);
                members_cleared = true;
            }
            channel.mode_label = None;
        }
        self.publish_conversation(id);
        if members_cleared {
            self.publish_members(id);
        }
        true
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_members(&mut self, network: NetworkId, name: &str, members: Vec<Member>) {
        if let Some(id) = self.channel_id(network, name) {
            self.set_members_for(network, id, members);
        }
    }

    pub(crate) fn set_members_for(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        members: Vec<Member>,
    ) {
        if self.channel_is(network, id)
            && let Some(channel) = self.conversation_mut(id)
        {
            let members = sorted_members(members);
            if channel.members != members {
                channel.members = members;
                channel.members_revision = channel.members_revision.wrapping_add(1);
                self.publish_members(id);
            }
        }
    }

    pub(crate) fn member_joined_for(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        nickname: &str,
    ) {
        self.change_members_for(
            network,
            id,
            MemberChange::Joined {
                nickname: nickname.to_owned(),
            },
        );
    }

    pub(crate) fn member_left_for(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        nickname: &str,
    ) {
        self.change_members_for(
            network,
            id,
            MemberChange::Left {
                nickname: nickname.to_owned(),
            },
        );
    }

    pub(crate) fn member_renamed_for(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        from: &str,
        to: &str,
    ) {
        self.change_members_for(
            network,
            id,
            MemberChange::Renamed {
                from: from.to_owned(),
                to: to.to_owned(),
            },
        );
    }

    pub(crate) fn member_role_for(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        member: Member,
    ) {
        self.change_members_for(network, id, MemberChange::Role(member));
    }

    /// Applies `change` to the members of channel `id` and tells the
    /// subscribers of the change that was made.
    fn change_members_for(&mut self, network: NetworkId, id: ConversationId, change: MemberChange) {
        if self.channel_is(network, id)
            && let Some(channel) = self.conversation_mut(id)
            && apply_member_change(&mut channel.members, &change)
        {
            channel.members_revision = channel.members_revision.wrapping_add(1);
            self.stream.publish(stream::Change::Member {
                conversation: id,
                change,
            });
        }
    }

    /// Another user joined the channel with no role. A member already listed
    /// stays as it is.
    #[cfg(any(test, feature = "test-support"))]
    pub fn member_joined(&mut self, network: NetworkId, name: &str, nickname: &str) {
        if let Some(id) = self.channel_id(network, name) {
            self.member_joined_for(network, id, nickname);
        }
    }

    /// A member left the channel (PART, KICK or QUIT).
    #[cfg(any(test, feature = "test-support"))]
    pub fn member_left(&mut self, network: NetworkId, name: &str, nickname: &str) {
        if let Some(id) = self.channel_id(network, name) {
            self.member_left_for(network, id, nickname);
        }
    }

    /// A member changed nickname; the role is kept.
    #[cfg(any(test, feature = "test-support"))]
    pub fn member_renamed(&mut self, network: NetworkId, name: &str, from: &str, to: &str) {
        if let Some(id) = self.channel_id(network, name) {
            self.member_renamed_for(network, id, from, to);
        }
    }

    /// A listed member's role is now that of `member`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn member_role(&mut self, network: NetworkId, name: &str, member: Member) {
        if let Some(id) = self.channel_id(network, name) {
            self.member_role_for(network, id, member);
        }
    }

    /// Sets the topic of a joined channel (empty clears it). Topics of
    /// channels not in the tree are ignored.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_topic(&mut self, network: NetworkId, name: &str, topic: &str) {
        if let Some(id) = self.channel_id(network, name)
            && let Some(channel) = self.conversation_mut(id)
        {
            set_shown_topic(&mut channel.topic, topic);
            self.publish_conversation(id);
        }
    }

    pub(crate) fn set_topic_for(&mut self, network: NetworkId, id: ConversationId, topic: &str) {
        if self.channel_is(network, id)
            && let Some(channel) = self.conversation_mut(id)
        {
            set_shown_topic(&mut channel.topic, topic);
            self.publish_conversation(id);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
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
    #[cfg(any(test, feature = "test-support"))]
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn append_channel_activity(&mut self, network: NetworkId, name: &str, text: String) {
        self.append_channel_activity_at(network, name, text, MessageMeta::live());
    }

    #[cfg(any(test, feature = "test-support"))]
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
    #[cfg(any(test, feature = "test-support"))]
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
    #[cfg(any(test, feature = "test-support"))]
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

    /// Appends a refused-join alert to the channel ID resolved by the IRC
    /// adapter, creating no row and performing no name lookup.
    pub(crate) fn append_requested_join_alert_for(
        &mut self,
        network: NetworkId,
        id: ConversationId,
        text: String,
        meta: MessageMeta,
    ) {
        if self.channel_is(network, id) {
            self.append_to_conversation(id, new_message(String::new(), text, Line::Alert, meta));
        }
    }

    /// The sequence of the newest message added anywhere, so a caller that
    /// just appended one can find it again when it is confirmed.
    pub fn latest_sequence(&self) -> u64 {
        self.next_message_sequence
    }

    /// The source confirmed our message `sequence` of conversation `id`:
    /// its final text (when the source changed it), identifier and time
    /// replace the local ones. The confirmed message is remembered by the
    /// duplicate filter, so history that repeats it is dropped. Returns
    /// `false` when the message is gone.
    #[cfg(any(test, feature = "test-support"))]
    pub fn confirm_message(
        &mut self,
        id: ConversationId,
        sequence: u64,
        text: Option<String>,
        kind: Kind,
        meta: MessageMeta,
    ) -> bool {
        self.confirm_line(id, sequence, text, kind, meta)
    }

    pub(crate) fn confirm_line(
        &mut self,
        id: ConversationId,
        sequence: u64,
        text: Option<String>,
        kind: Kind,
        meta: MessageMeta,
    ) -> bool {
        let Some((position, index)) = self.chat.line_position(id, sequence) else {
            return false;
        };
        let message = &mut self.chat.changed_conversation(position).messages[index];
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
            message.ordered_at = ordering_time(message.timestamp, jiff::Timestamp::now());
            message.time = display_time(Some(time));
        }
        let confirmed = message.clone();
        if confirmed.native_id.is_some() || confirmed.timestamp.is_some() {
            self.duplicates.entry(id).or_default().admit(&confirmed);
        }
        self.publish_lines(id, sequence, sequence.saturating_add(1), false);
        true
    }

    /// Marks our message `sequence` of conversation `id` as not delivered.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_message(&mut self, id: ConversationId, sequence: u64) {
        self.fail_line(id, sequence);
    }

    pub(crate) fn fail_line(&mut self, id: ConversationId, sequence: u64) {
        if let Some((position, index)) = self.chat.line_position(id, sequence)
            && !self.chat.conversations[position].messages[index].delivery_failed
        {
            self.chat.changed_conversation(position).messages[index].delivery_failed = true;
            self.publish_lines(id, sequence, sequence.saturating_add(1), false);
        }
    }

    /// Appends to a conversation's bounded log unless its duplicate filter
    /// recognizes the message. Only a message that is added takes a
    /// sequence.
    fn append_to_conversation(&mut self, id: ConversationId, mut message: Message) -> bool {
        let Some(position) = self
            .chat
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
        let sequence = message.sequence;
        let trimmed = push_bounded(
            &mut self.chat.changed_conversation(position).messages,
            message,
        );
        self.publish_lines(id, sequence, sequence.saturating_add(1), trimmed);
        if trimmed {
            self.prune_attention(id);
        }
        true
    }

    /// Remembers the newest line of conversation `id` as one the user was
    /// notified about (see `NotificationRules::attention`), to be visited by
    /// [`Command::NextNotifiedMessage`]. Call it right after the line was
    /// added; a line the user is looking at needs no call. Every view keeps
    /// its own list.
    pub fn note_attention(&mut self, id: ConversationId) {
        if let Some(sequence) = self.newest_sequence(id) {
            self.note_attention_at(id, sequence);
        }
    }

    pub(crate) fn newest_sequence(&self, id: ConversationId) -> Option<u64> {
        self.conversation(id)
            .and_then(|conversation| conversation.messages.last())
            .map(|message| message.sequence)
    }

    /// Remembers the line with `sequence` of conversation `id` as notified
    /// about in every view.
    fn note_attention_at(&mut self, id: ConversationId, sequence: u64) {
        for view in self.view_ids() {
            self.note_attention_in(view, id, sequence);
        }
    }

    /// Remembers the line with `sequence` of conversation `id` as notified
    /// about in `view`. A line inserted into the log later than newer ones
    /// (history) goes before the conversation's newer entries, so each
    /// conversation is still visited oldest first.
    pub(crate) fn note_attention_in(&mut self, view: ViewId, id: ConversationId, sequence: u64) {
        let Some(state) = self.views.get_mut(&view) else {
            return;
        };
        let mut attention = std::mem::take(&mut state.attention);
        if !attention.contains(&(id, sequence)) {
            let mut keep = true;
            if attention.len() >= MAX_ATTENTION {
                // Full: the oldest history line goes first, so a page of
                // history cannot push out a live line not yet visited. With
                // no history queued, a history line is not kept; otherwise
                // the oldest line goes.
                let victim = attention
                    .iter()
                    .position(|&(other, seen)| self.is_history_line(other, seen));
                match victim {
                    Some(at) => {
                        attention.remove(at);
                    }
                    None if self.is_history_line(id, sequence) => keep = false,
                    None => {
                        attention.pop_front();
                    }
                }
            }
            if keep {
                let at = attention
                    .iter()
                    .position(|&(other, newer)| other == id && newer > sequence)
                    .unwrap_or(attention.len());
                attention.insert(at, (id, sequence));
            }
        }
        if let Some(state) = self.views.get_mut(&view) {
            state.attention = attention;
        }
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

    /// Whether a notified line is waiting to be visited in the primary view.
    pub fn has_attention(&self) -> bool {
        self.has_attention_in(ViewId::PRIMARY)
    }

    /// Forgets the notified lines of `id` that its log no longer holds.
    fn prune_attention(&mut self, id: ConversationId) {
        let first = self
            .conversation(id)
            .and_then(|conversation| conversation.messages.first())
            .map(|message| message.sequence);
        for state in self.views.values_mut() {
            state
                .attention
                .retain(|(conversation, sequence)| *conversation != id || Some(*sequence) >= first);
        }
    }

    /// Selects, in `view`, the conversation of its oldest notified line not
    /// yet visited, counts that line as visited and returns it.
    fn visit_attention(&mut self, view: ViewId) -> Option<(ConversationId, u64)> {
        while let Some((id, sequence)) = self
            .views
            .get_mut(&view)
            .and_then(|state| state.attention.pop_front())
        {
            let held = self.conversation(id).is_some_and(|conversation| {
                conversation
                    .messages
                    .binary_search_by_key(&sequence, |message| message.sequence)
                    .is_ok()
            });
            if held {
                self.select_channel(view, id);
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
        for position in 0..self.chat.conversations.len() {
            let conversation = &self.chat.conversations[position];
            let id = conversation.id;
            if conversation.network != network
                || conversation.is_private()
                || !self.chat.active_channels.contains(&id)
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
        self.chat
            .conversations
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
    /// reply ends. Like [`AppState::history_requested_for`], the reply is
    /// appended when it is processed.
    #[cfg(any(test, feature = "test-support"))]
    pub fn history_resumed(&mut self, network: NetworkId, name: &str) {
        let Some(id) = self.channel_id(network, name) else {
            return;
        };
        self.history_resumed_for(id);
    }

    /// Starts reconnect recovery for a resolved channel. Unlike a regular
    /// history request, this preserves the original resume point.
    pub(crate) fn history_resumed_for(&mut self, id: ConversationId) {
        self.pending_history.entry(id).or_default();
    }

    /// History was requested for a channel: its reply is expected, and is
    /// appended at the end of the log when it ends. A channel cut off by a
    /// disconnect that asks for its latest lines instead of what it missed
    /// gives up recovering.
    #[cfg(any(test, feature = "test-support"))]
    pub fn history_requested(&mut self, network: NetworkId, name: &str) {
        let Some(id) = self.channel_id(network, name) else {
            return;
        };
        self.history_requested_for(id);
    }

    /// Starts a history request for the conversation chosen by the adapter.
    pub(crate) fn history_requested_for(&mut self, id: ConversationId) {
        self.resume_points.remove(&id);
        self.pending_history.insert(id, Vec::new());
    }

    /// Adds the reply to [`AppState::history_requested_for`] at the end of the
    /// log, oldest first, when it is processed. Lines the conversation
    /// already has (playback, or live lines that the reply repeats) are
    /// skipped by the duplicate filter, and nothing is marked unread or
    /// highlighted. A reply without a pending request (a reset, a
    /// disconnect, another connection) changes nothing. Returns how many
    /// lines were added.
    #[cfg(any(test, feature = "test-support"))]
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
    #[cfg(any(test, feature = "test-support"))]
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

    /// Applies a complete history reply to the given ID, equivalent to
    /// [`AppState::push_history_line`] followed by [`AppState::finish_history_for`].
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn insert_history_for(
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

    /// One line of the reply to [`AppState::history_requested_for`] arrived: it
    /// is held until the reply ends (see [`AppState::finish_history_for`]).
    /// A line without a pending request (a reset, a disconnect, another
    /// connection) changes nothing. Returns whether the line was taken.
    pub(crate) fn push_history_line(
        &mut self,
        id: ConversationId,
        line: timeline::TimelineLine,
    ) -> bool {
        let Some(lines) = self.pending_history.get_mut(&id) else {
            return false;
        };
        let attention = line.attention;
        lines.push((requested_message(line), attention));
        true
    }

    /// The reply to [`AppState::history_requested_for`] ended (also when it
    /// failed or timed out): `gap_note` (an activity line) is appended where
    /// the reply says lines may be missing, then the lines it brought, in
    /// server-time order among themselves, each through the conversation's
    /// duplicate filter, at the end of the log with ordinary sequences.
    /// Nothing is marked unread or highlighted. Returns how many lines were
    /// added, the note included.
    pub(crate) fn finish_history_for(
        &mut self,
        id: ConversationId,
        gap_note: Option<String>,
    ) -> usize {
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
        let messages = &mut self.chat.changed_conversation(position).messages;
        replace_lines(messages, sequence, sequence, [message]);
        let trimmed = trim_retained(messages);
        if attention {
            self.note_attention_at(id, sequence);
        }
        if trimmed {
            self.prune_attention(id);
        }
        self.publish_lines(id, sequence, sequence.saturating_add(1), trimmed);
    }

    /// Puts the lines of a reply block (the sequences `first..end`) in
    /// server-time order, keeping lines of equal time in arrival order. A
    /// line without a time counts as having its predecessor's time (one at
    /// the start has none and stays before every timed line), so it stays
    /// where it arrived relative to it. A sequence never names another
    /// line, so when the order changes the whole block takes new sequences
    /// below every one given out; nothing outside the block moves.
    /// Publishes the block and returns how many lines it holds.
    fn settle_block(&mut self, id: ConversationId, position: usize, first: u64, end: u64) -> usize {
        let messages = &mut self.chat.conversations[position].messages;
        let arrived = replace_lines(messages, first, end, []);
        let order = server_time_order(arrived.iter().map(|message| message.timestamp));
        let reordered = order.iter().enumerate().any(|(at, &from)| at != from);
        let old: Vec<u64> = arrived.iter().map(|message| message.sequence).collect();
        let mut slots: Vec<Option<Message>> = arrived.into_iter().map(Some).collect();
        let mut block: Vec<Message> = order
            .iter()
            .map(|&index| slots[index].take().expect("each line once"))
            .collect();
        let added = block.len();
        let mut start = first;
        if reordered {
            start = self.reserve_older_block();
            for (message, sequence) in block.iter_mut().zip(start..) {
                message.sequence = sequence;
            }
            let moved: HashMap<u64, u64> = order
                .iter()
                .zip(&block)
                .map(|(&from, message)| (old[from], message.sequence))
                .collect();
            for state in self.views.values_mut() {
                for (conversation, sequence) in &mut state.attention {
                    if *conversation == id
                        && let Some(&to) = moved.get(sequence)
                    {
                        *sequence = to;
                    }
                }
                // The conversation keeps its places in the list and fills
                // them oldest first again; other conversations do not move.
                let mut sequences: Vec<u64> = state
                    .attention
                    .iter()
                    .filter(|(conversation, _)| *conversation == id)
                    .map(|&(_, sequence)| sequence)
                    .collect();
                sequences.sort_unstable();
                let places = state
                    .attention
                    .iter_mut()
                    .filter(|(conversation, _)| *conversation == id);
                for ((_, place), sequence) in places.zip(sequences) {
                    *place = sequence;
                }
            }
            self.chat.changed_conversation(position);
        }
        replace_lines(
            &mut self.chat.conversations[position].messages,
            first,
            first,
            block,
        );
        // From `start` to `end`: the old sequences go from every copy.
        self.publish_lines(id, start, end, false);
        added
    }

    /// Sets aside the sequences of one older page, below all given out.
    fn reserve_older_block(&mut self) -> u64 {
        self.older_sequence_floor -= HISTORY_RESERVE as u64;
        self.older_sequence_floor
    }

    /// Whether `network`'s backend can page back through history now (IRC:
    /// registered with `draft/chathistory`). Disconnecting turns it off.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_history_paging(&mut self, network: NetworkId, available: bool) {
        self.change_history_paging(network, available);
    }

    pub(crate) fn change_history_paging(&mut self, network: NetworkId, available: bool) {
        if available && self.chat.networks.iter().any(|server| server.id == network) {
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
    /// [`events::Event::OlderHistoryEnded`] after their lines, or
    /// [`AppState::older_history_failed`].
    pub fn request_older_history(&mut self, id: ConversationId) -> Option<OlderHistoryRequest> {
        let conversation = self.conversation(id)?;
        let network = conversation.network;
        let state = self.older_history.get(&id).copied().unwrap_or_default();
        if !self.history_paging.contains(&network)
            || conversation.is_private()
            || !self.chat.active_channels.contains(&id)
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
    #[cfg(any(test, feature = "test-support"))]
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
    pub(crate) fn push_older_history_line(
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
        let Some(position) = self.chat.conversations.iter().position(|c| c.id == id) else {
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
            let messages = &self.chat.conversations[position].messages;
            let mut near_top = DuplicateFilter::default();
            for message in messages[..messages.len().min(OLDER_PAGE_OVERLAP_WINDOW)]
                .iter()
                .rev()
            {
                near_top.admit(message);
            }
            let room = MAX_RETAINED.saturating_sub(messages.len());
            let start = self.reserve_older_block();
            self.history_blocks.insert(
                id,
                HistoryBlock {
                    start,
                    next: start,
                    request,
                    room: room.min(HISTORY_RESERVE),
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
    /// A line that arrived out of that order gets a new sequence, so a
    /// reader holding one finds its own line or none. Returns how many lines
    /// the page added. `beginning` says the source has nothing older; a page
    /// that adds nothing new ends paging as well,
    /// so the same request is not repeated. An answer to another request
    /// changes nothing.
    pub(crate) fn finish_older_history(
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
            && let Some(position) = self.chat.conversations.iter().position(|c| c.id == id)
        {
            let end = block.start + HISTORY_RESERVE as u64;
            added = self.settle_block(id, position, block.start, end);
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
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_avatar(&mut self, network: NetworkId, key: &str, avatar: Option<&str>) {
        self.change_avatar(network, key, avatar);
    }

    pub(crate) fn change_avatar(&mut self, network: NetworkId, key: &str, avatar: Option<&str>) {
        let next = self.next_message_sequence + 1;
        self.avatars.set(network, key, avatar, next);
    }

    /// Records a name's CTCP AVATAR picture (`None`: it has none). Unlike
    /// [`Self::set_avatar`] it is not tied to an occupancy of the name; see
    /// [`avatars`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_peer_avatar(&mut self, network: NetworkId, key: &str, avatar: Option<&str>) {
        self.change_peer_avatar(network, key, avatar);
    }

    pub(crate) fn change_peer_avatar(
        &mut self,
        network: NetworkId,
        key: &str,
        avatar: Option<&str>,
    ) {
        self.avatars.set_peer(network, key, avatar);
    }

    /// A user changed name; their avatar follows them.
    pub(crate) fn rename_avatar(&mut self, network: NetworkId, from: &str, to: &str) {
        let next = self.next_message_sequence + 1;
        self.avatars.rename(network, from, to, next);
    }

    /// Every avatar of `network` becomes unknown (disconnect, reconnect or
    /// lost capability); messages already shown keep theirs.
    pub(crate) fn end_avatars(&mut self, network: NetworkId) {
        let next = self.next_message_sequence + 1;
        self.avatars.end_all(network, next);
    }

    pub fn avatars(&self) -> &avatars::AvatarDirectory {
        &self.avatars
    }

    /// The scope of the IDs this state holds, as every sync of it names it.
    pub fn id_space(&self) -> stream::IdSpace {
        self.id_space
    }

    /// The host's current values. Borrowing them opens no subscription.
    pub fn chat(&self) -> &ChatState {
        &self.chat
    }

    pub fn networks(&self) -> &[Network] {
        self.chat.networks()
    }

    pub fn conversations(&self) -> &[Conversation] {
        self.chat.conversations()
    }

    pub fn conversation(&self, id: ConversationId) -> Option<&Conversation> {
        self.chat.conversation(id)
    }

    /// For what no log shows (members, topic, modes); a change of the name or
    /// lines goes through `ChatState::changed_conversation`.
    fn conversation_mut(&mut self, id: ConversationId) -> Option<&mut Conversation> {
        self.chat.conversations.iter_mut().find(|c| c.id == id)
    }

    /// The selection of the primary view.
    pub fn selection(&self) -> Selection {
        self.selection_in(ViewId::PRIMARY)
    }

    pub fn selected_channel(&self) -> Option<&Conversation> {
        self.selected_channel_in(ViewId::PRIMARY)
    }

    /// The selected server, or the server of the selected channel; `None`
    /// only when no server is configured.
    pub fn selected_network(&self) -> Option<&Network> {
        self.selected_network_in(ViewId::PRIMARY)
    }

    pub fn selected_network_in(&self, view: ViewId) -> Option<&Network> {
        let id = match self.selection_in(view) {
            Selection::Server(id) => id,
            Selection::Channel(id) => {
                self.conversation(id)
                    .expect("selected channel exists")
                    .network
            }
            Selection::None => return None,
        };
        Some(
            self.chat
                .networks
                .iter()
                .find(|network| network.id == id)
                .expect("selected network exists"),
        )
    }

    pub fn is_unread(&self, id: ConversationId) -> bool {
        self.is_unread_in(ViewId::PRIMARY, id)
    }

    pub fn is_highlighted(&self, id: ConversationId) -> bool {
        self.is_highlighted_in(ViewId::PRIMARY, id)
    }

    /// Marks a channel that is not selected until the user opens it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn mark_highlighted(&mut self, network: NetworkId, name: &str) {
        if let Some(id) = self.channel_id(network, name) {
            self.highlight(id);
        }
    }

    pub fn is_active_channel(&self, id: ConversationId) -> bool {
        self.chat.is_active_channel(id)
    }

    /// Marks conversation `id` unread in every view that is not showing it.
    pub fn mark_unread(&mut self, id: ConversationId) {
        if self
            .chat
            .conversations
            .iter()
            .any(|channel| channel.id == id)
        {
            for state in self.views.values_mut() {
                if state.selected != Selection::Channel(id) {
                    state.unread.insert(id);
                }
            }
        }
    }

    pub(crate) fn select_channel(&mut self, view: ViewId, id: ConversationId) {
        if !self
            .chat
            .conversations
            .iter()
            .any(|channel| channel.id == id)
        {
            return;
        }
        let Some(state) = self.views.get_mut(&view) else {
            return;
        };
        if let Selection::Channel(current) = state.selected
            && current != id
        {
            state.previous_channel = Some(current);
        }
        state.selected = Selection::Channel(id);
        state.unread.remove(&id);
        state.highlighted.remove(&id);
    }

    pub(crate) fn select_server(&mut self, view: ViewId, id: NetworkId) {
        if !self.chat.networks.iter().any(|server| server.id == id) {
            return;
        }
        let Some(state) = self.views.get_mut(&view) else {
            return;
        };
        if let Selection::Channel(current) = state.selected {
            state.previous_channel = Some(current);
        }
        state.selected = Selection::Server(id);
    }

    pub(crate) fn cycle_channel(&mut self, view: ViewId, forward: bool, filter: ChannelFilter) {
        // The order the tree shows, groups first (D075).
        let tree = self.display_tree();
        let order: Vec<ConversationId> = tree.conversations().collect();
        let len = order.len();
        if len == 0 {
            return;
        }
        let current = match self.selection_in(view) {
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
                ChannelFilter::Active => self.chat.active_channels.contains(&id),
                ChannelFilter::Unread => self.is_unread_in(view, id),
            };
            if matches {
                self.select_channel(view, id);
                return;
            }
        }
    }

    pub(crate) fn cycle_server(&mut self, view: ViewId, forward: bool, active_only: bool) {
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
        let current_parent = match self.selection_in(view) {
            Selection::Server(id) => Some(Parent::Server(id)),
            Selection::Channel(id) => tree.parent_of(id),
            Selection::None => None,
        };
        let Some(current) = current_parent.and_then(|p| headings.iter().position(|h| *h == p))
        else {
            if let Some(first) = self.chat.networks.first().map(|network| network.id) {
                self.select_server(view, first);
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
                        self.select_server(view, id);
                        return;
                    }
                }
                // A group has no log of its own: go to its first channel
                // (its first active one when only active ones count).
                Parent::Group(id) => {
                    let target = tree
                        .children(Parent::Group(id))
                        .iter()
                        .find(|c| !active_only || self.chat.active_channels.contains(c))
                        .copied();
                    if let Some(target) = target {
                        self.select_channel(view, target);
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

/// Applies one change to a sorted member list. Whether the list changed.
/// The state and every subscriber's copy use this one rule.
pub(crate) fn apply_member_change(members: &mut Vec<Member>, change: &MemberChange) -> bool {
    match change {
        MemberChange::Joined { nickname } => {
            if member_position(members, nickname).is_some() {
                return false;
            }
            insert_member(members, Member::plain(nickname.as_str()));
        }
        MemberChange::Left { nickname } => {
            let Some(position) = member_position(members, nickname) else {
                return false;
            };
            members.remove(position);
        }
        MemberChange::Renamed { from, to } => {
            let Some(position) = member_position(members, from) else {
                return false;
            };
            let mut member = members.remove(position);
            if let Some(stale) = member_position(members, to) {
                members.remove(stale);
            }
            to.clone_into(&mut member.nickname);
            insert_member(members, member);
        }
        MemberChange::Role(member) => {
            let Some(position) = member_position(members, &member.nickname) else {
                return false;
            };
            if members[position] == *member {
                return false;
            }
            members.remove(position);
            insert_member(members, member.clone());
        }
    }
    true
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

/// [`Message::ordered_at`] of a line received now with the source time `source`.
/// The caller reads `received` through Jiff: `SystemTime::now` panics in a
/// browser (wasm32).
fn ordering_time(source: Option<Timestamp>, received: jiff::Timestamp) -> Timestamp {
    let received = Timestamp::from_millis(u64::try_from(received.as_millisecond()).unwrap_or(0));
    source.map_or(received, |source| source.min(received))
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
    let received = jiff::Timestamp::now();
    let timestamp = meta.server_time.and_then(Timestamp::from_system_time);
    Message {
        time: display_time(meta.server_time.or_else(|| Some(received.into()))),
        sequence: 0,
        timestamp,
        ordered_at: ordering_time(timestamp, received),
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
    let sequence = message.sequence;
    replace_lines(messages, sequence, sequence, [message]);
    trim_retained(messages)
}

/// Whether lines were dropped.
fn trim_retained(messages: &mut Vec<Message>) -> bool {
    let Some(excess) = messages.len().checked_sub(MAX_RETAINED).filter(|n| *n > 0) else {
        return false;
    };
    // The oldest lines go in blocks of 1,000, so a full log trims rarely.
    let dropped = excess.div_ceil(1_000) * 1_000;
    let before = messages[dropped.min(messages.len() - 1)].sequence;
    drop_lines_before(messages, before);
    true
}

/// Replaces the retained lines with sequence in `from..to` (none, for an
/// insertion) by `lines`, which must be in sequence order, and returns the
/// replaced ones. The state and every subscriber's copy of the log use this
/// one rule (as [`apply_member_change`] is for members).
pub(crate) fn replace_lines(
    messages: &mut Vec<Message>,
    from: u64,
    to: u64,
    lines: impl IntoIterator<Item = Message>,
) -> Vec<Message> {
    // Live lines normally follow the entire log, both here and on subscribers.
    if messages.last().is_none_or(|last| last.sequence < from) {
        messages.extend(lines);
        return Vec::new();
    }
    let low = messages.partition_point(|line| line.sequence < from);
    let high = messages.partition_point(|line| line.sequence < to);
    messages.splice(low..high, lines).collect()
}

/// Drops the retained lines with a sequence below `before`: the log's one
/// way of forgetting its oldest lines, for the state and subscribers alike.
pub(crate) fn drop_lines_before(messages: &mut Vec<Message>, before: u64) {
    let cut = messages.partition_point(|line| line.sequence < before);
    messages.drain(..cut);
}

/// Sets the displayed identity of a private conversation: the folded peer key
/// and the name as shown. Whether it changed. Resolving collisions and
/// choosing the key stay with the caller; the state and every subscriber's
/// copy apply the decided values with this one rule.
pub(crate) fn set_private_identity(
    kind: &mut ConversationKind,
    name: &mut String,
    peer_key: &str,
    shown: &str,
) -> bool {
    let wanted = ConversationKind::Private {
        peer_key: peer_key.to_owned(),
    };
    if *kind == wanted && name == shown {
        return false;
    }
    *kind = wanted;
    shown.clone_into(name);
    true
}

/// Sets a conversation's topic as shown (bidirectional controls neutralized;
/// empty clears it), for the state and subscribers alike.
pub(crate) fn set_shown_topic(topic: &mut String, new: &str) {
    *topic = display::neutralize_bidi(new).into_owned();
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
