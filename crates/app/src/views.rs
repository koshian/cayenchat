// SPDX-License-Identifier: MPL-2.0
//! What each user interface keeps for itself while it shows the shared
//! conversations (D128): its selection, unread and highlight marks, notified
//! lines to visit and the selection a typed join is waiting to move.
//!
//! Conversations, their logs, members, connection state and pending sends
//! stay in [`AppState`] and are the same for every view. An event or command
//! changes a view only when it names it: a join moves the selection of the
//! view that asked for it, and a message marks its conversation unread in
//! each view that is not showing it.

use std::collections::{HashMap, HashSet, VecDeque};

use cayenchat_model::{ConversationId, NetworkId};

use crate::{AppState, Selection, events::JoinSwitch};

/// One user interface's view of the shared state. [`ViewId::PRIMARY`] is the
/// desktop window and exists from the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ViewId(u32);

impl ViewId {
    pub const PRIMARY: ViewId = ViewId(0);
}

/// The state of one [`ViewId`]. Nothing here is saved, notified or sent: the
/// host does that once, whatever the number of views.
#[derive(Clone, Debug)]
pub(crate) struct ViewState {
    pub(crate) selected: Selection,
    pub(crate) previous_channel: Option<ConversationId>,
    pub(crate) unread: HashSet<ConversationId>,
    /// Unread channels where someone mentioned us or a keyword appeared.
    pub(crate) highlighted: HashSet<ConversationId>,
    /// Notified lines not yet visited, oldest first, as the conversation
    /// and the message's sequence. Bounded by `MAX_ATTENTION`; a line the
    /// log trimmed leaves it too.
    pub(crate) attention: VecDeque<(ConversationId, u64)>,
    /// The typed joins of each network that wait to select a channel.
    pub(crate) join_switches: HashMap<NetworkId, JoinSwitch>,
    /// IDs are scoped to a network so a delayed join can cancel only its own
    /// selection reservation.
    pub(crate) join_request_ids: HashMap<NetworkId, u64>,
    /// The user is looking at this view. The primary view takes it from
    /// [`crate::events::EventContext::window_active`] instead.
    pub(crate) in_front: bool,
}

impl ViewState {
    pub(crate) fn new(selected: Selection) -> Self {
        Self {
            selected,
            previous_channel: None,
            unread: HashSet::new(),
            highlighted: HashSet::new(),
            attention: VecDeque::new(),
            join_switches: HashMap::new(),
            join_request_ids: HashMap::new(),
            in_front: false,
        }
    }
}

impl AppState {
    /// Adds a view that starts on the first server, as the desktop does.
    pub fn open_view(&mut self) -> ViewId {
        let id = ViewId(self.next_view);
        self.next_view += 1;
        let selected = self
            .chat
            .networks
            .first()
            .map_or(Selection::None, |network| Selection::Server(network.id));
        self.views.insert(id, ViewState::new(selected));
        id
    }

    /// Drops a view and everything it kept. The primary view stays.
    pub fn close_view(&mut self, view: ViewId) {
        if view != ViewId::PRIMARY {
            self.views.remove(&view);
        }
    }

    /// Whether the user is looking at a view other than the primary one.
    pub fn set_view_in_front(&mut self, view: ViewId, in_front: bool) {
        if let Some(state) = self.views.get_mut(&view) {
            state.in_front = in_front;
        }
    }

    fn view(&self, view: ViewId) -> Option<&ViewState> {
        self.views.get(&view)
    }

    pub(crate) fn primary_mut(&mut self) -> &mut ViewState {
        self.views
            .get_mut(&ViewId::PRIMARY)
            .expect("the primary view exists")
    }

    /// The ids of the views, primary first.
    pub(crate) fn view_ids(&self) -> Vec<ViewId> {
        self.views.keys().copied().collect()
    }

    /// Takes conversation `id` of `network` out of every view: its marks and
    /// notified lines go, and a view that showed it falls back to the server.
    pub(crate) fn forget_in_views(&mut self, id: ConversationId, network: NetworkId) {
        for state in self.views.values_mut() {
            state.unread.remove(&id);
            state.highlighted.remove(&id);
            state
                .attention
                .retain(|(conversation, _)| *conversation != id);
            if state.previous_channel == Some(id) {
                state.previous_channel = None;
            }
            if state.selected == Selection::Channel(id) {
                state.selected = Selection::Server(network);
            }
        }
    }

    pub fn selection_in(&self, view: ViewId) -> Selection {
        self.view(view)
            .map_or(Selection::None, |state| state.selected)
    }

    pub fn selected_channel_in(&self, view: ViewId) -> Option<&cayenchat_model::Conversation> {
        let Selection::Channel(id) = self.selection_in(view) else {
            return None;
        };
        self.conversation(id)
    }

    pub fn is_unread_in(&self, view: ViewId, id: ConversationId) -> bool {
        self.view(view)
            .is_some_and(|state| state.unread.contains(&id))
    }

    pub fn is_highlighted_in(&self, view: ViewId, id: ConversationId) -> bool {
        self.view(view)
            .is_some_and(|state| state.highlighted.contains(&id))
    }

    pub fn has_attention_in(&self, view: ViewId) -> bool {
        self.view(view)
            .is_some_and(|state| !state.attention.is_empty())
    }

    pub fn join_switch_in(&self, view: ViewId, network: NetworkId) -> Option<&JoinSwitch> {
        self.view(view)?.join_switches.get(&network)
    }

    /// Sets or clears what the typed join of `view` waits for.
    pub fn set_join_switch_in(
        &mut self,
        view: ViewId,
        network: NetworkId,
        switch: Option<JoinSwitch>,
    ) {
        let Some(state) = self.views.get_mut(&view) else {
            return;
        };
        match switch {
            Some(switch) => state.join_switches.insert(network, switch),
            None => state.join_switches.remove(&network),
        };
    }

    /// Clears a typed-join reservation only if it is still the request that
    /// was captured by the delayed operation.
    pub fn cancel_join_switch(&mut self, network: NetworkId, request_id: u64) {
        self.cancel_join_switch_in(ViewId::PRIMARY, network, request_id);
    }

    pub fn cancel_join_switch_in(&mut self, view: ViewId, network: NetworkId, request_id: u64) {
        let Some(state) = self.views.get_mut(&view) else {
            return;
        };
        if state
            .join_switches
            .get(&network)
            .is_some_and(|switch| switch.request_id == request_id)
        {
            state.join_switches.remove(&network);
        }
    }

    /// Removes one channel from a delayed typed-join reservation, if it is
    /// still the request that sent it.
    pub fn cancel_join_channel(&mut self, network: NetworkId, request_id: u64, channel: &str) {
        self.cancel_join_channel_in(ViewId::PRIMARY, network, request_id, channel);
    }

    pub fn cancel_join_channel_in(
        &mut self,
        view: ViewId,
        network: NetworkId,
        request_id: u64,
        channel: &str,
    ) {
        let folded = self.name_rule(network).fold(channel);
        let Some(state) = self.views.get_mut(&view) else {
            return;
        };
        let Some(switch) = state.join_switches.get_mut(&network) else {
            return;
        };
        if switch.request_id != request_id {
            return;
        }
        switch.channels.remove(&folded);
        if switch.channels.is_empty() {
            state.join_switches.remove(&network);
        }
    }
}

#[cfg(test)]
#[path = "views_tests.rs"]
mod tests;
