// SPDX-License-Identifier: MPL-2.0
//! What the user asks for, applied to [`AppState`].
//!
//! [`AppState::dispatch`] changes the state and returns the [`Effect`]s only
//! the host can carry out: it sends nothing, writes no file and moves no
//! window itself. What a backend reports comes in through
//! [`events`](crate::events) instead.

use std::collections::HashSet;

use cayenchat_model::{ConversationId, NetworkId};

use crate::{AppState, ChannelFilter, GroupId, MoveTo, Selection, ViewId, events::JoinSwitch};

/// Something the user asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command<'a> {
    SelectChannel(ConversationId),
    SelectServer(NetworkId),
    NextUnreadChannel,
    PreviousUnreadChannel,
    /// Jumps to the oldest notified line not yet visited.
    NextNotifiedMessage,
    PreviousSelectedChannel,
    NextActiveChannel,
    PreviousActiveChannel,
    NextChannel,
    PreviousChannel,
    NextActiveServer,
    PreviousActiveServer,
    NextServer,
    PreviousServer,
    SelectChannelAt(usize),
    SelectServerAt(usize),
    /// Moves a conversation within its parent of the tree.
    MoveConversation {
        id: ConversationId,
        to: MoveTo,
    },
    /// Moves a conversation of another parent right after `other`.
    MoveAfter {
        id: ConversationId,
        other: ConversationId,
    },
    /// Shows a channel at the end of a group.
    MoveToGroup {
        id: ConversationId,
        group: GroupId,
    },
    /// Shows a grouped channel under its own server again.
    ReturnToServer(ConversationId),
    /// Makes a group (or finds the one of that name) holding `first`.
    CreateGroup {
        name: &'a str,
        first: ConversationId,
    },
    RenameGroup {
        id: GroupId,
        name: &'a str,
    },
    DeleteGroup(GroupId),
    SetGroupCollapsed {
        id: GroupId,
        collapsed: bool,
    },
    /// Opens the private conversation with a user; nothing is sent.
    OpenPrivate {
        id: ConversationId,
        network: NetworkId,
        /// The nickname as the backend folds it.
        peer_key: &'a str,
        name: &'a str,
    },
    ClosePrivate(ConversationId),
    /// Takes a channel out of the tree. Leaving it on the server is the
    /// host's to do first.
    RemoveChannel(ConversationId),
    /// Text typed to the selected channel or private conversation: not a
    /// command of the backend.
    SendText {
        text: &'a str,
        notice: bool,
    },
    /// A join the user typed was sent for `channels`: the one it names is
    /// selected once it is joined. Each target is the typed name and the
    /// channel the adapter resolved it to among those joined, if any.
    ExpectJoins {
        network: NetworkId,
        channels: &'a [(&'a str, Option<ConversationId>)],
    },
}

/// What the host has to do after a command, in the order given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Show this line of the selected conversation's log.
    Reveal {
        conversation: ConversationId,
        sequence: u64,
    },
    /// The selection moved to this channel, which was unread.
    OpenedUnread(ConversationId),
    /// Select this conversation ([`Command::SelectChannel`]), after making
    /// what the host draws for a new one.
    Select(ConversationId),
    /// The tree's order, groups or folding changed: save it. The network is
    /// the one whose conversation moved, when one did.
    SaveLayout(Option<NetworkId>),
    /// The conversation is gone: drop what the host keeps for it.
    Forget(ConversationId),
    SendMessage {
        network: NetworkId,
        /// Only the adapter can turn this ID into a current destination.
        conversation: ConversationId,
        text: String,
        notice: bool,
    },
    /// The command was not carried out.
    Refused(Refusal),
}

/// Why a command was not carried out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A server, not a conversation, is selected.
    NoChannel,
    /// The selected channel is not joined.
    NotJoined,
    /// No further private conversation can be opened on the network.
    PrivateLimit,
}

impl AppState {
    /// Applies a command of the primary view.
    pub fn dispatch(&mut self, command: Command<'_>) -> Vec<Effect> {
        self.dispatch_in(ViewId::PRIMARY, command)
    }

    /// Applies a command of `view`. Selection, unread marks and the join
    /// waiting to select a channel are `view`'s own; the other views and the
    /// shared conversations only change where the command is about them
    /// (a move, a group, a closed conversation).
    pub fn dispatch_in(&mut self, view: ViewId, command: Command<'_>) -> Vec<Effect> {
        // A view that was closed has no say over the shared state.
        if !self.views.contains_key(&view) {
            return Vec::new();
        }
        let selected_before = self.selection_in(view);
        // Selecting clears the unread mark, so note it first.
        let unread_before = self.views.get(&view).map(|state| state.unread.clone());
        let mut effects = Vec::new();
        match command {
            Command::SelectChannel(id) => self.select_channel(view, id),
            Command::SelectServer(id) => self.select_server(view, id),
            Command::NextUnreadChannel => self.cycle_channel(view, true, ChannelFilter::Unread),
            Command::PreviousUnreadChannel => {
                self.cycle_channel(view, false, ChannelFilter::Unread)
            }
            Command::NextNotifiedMessage => {
                if let Some((conversation, sequence)) = self.visit_attention(view) {
                    return vec![Effect::Reveal {
                        conversation,
                        sequence,
                    }];
                }
            }
            Command::PreviousSelectedChannel => {
                if let Some(id) = self
                    .views
                    .get(&view)
                    .and_then(|state| state.previous_channel)
                {
                    self.select_channel(view, id);
                }
            }
            Command::NextActiveChannel => self.cycle_channel(view, true, ChannelFilter::Active),
            Command::PreviousActiveChannel => {
                self.cycle_channel(view, false, ChannelFilter::Active)
            }
            Command::NextChannel => self.cycle_channel(view, true, ChannelFilter::All),
            Command::PreviousChannel => self.cycle_channel(view, false, ChannelFilter::All),
            Command::NextActiveServer => self.cycle_server(view, true, true),
            Command::PreviousActiveServer => self.cycle_server(view, false, true),
            Command::NextServer => self.cycle_server(view, true, false),
            Command::PreviousServer => self.cycle_server(view, false, false),
            Command::SelectChannelAt(index) => {
                // Numbers count within what the selection is shown under:
                // its group or its server (D009, D075).
                if let Some(id) = self.numbered_targets(view).get(index).copied() {
                    self.select_channel(view, id);
                }
            }
            Command::SelectServerAt(index) => {
                if let Some(id) = self.chat.networks.get(index).map(|server| server.id) {
                    self.select_server(view, id);
                }
            }
            Command::MoveConversation { id, to } => {
                if let Some(network) = self.move_conversation(id, to) {
                    effects.push(Effect::SaveLayout(Some(network)));
                }
            }
            Command::MoveAfter { id, other } => {
                if let Some(network) = self.move_after(id, other) {
                    effects.push(Effect::SaveLayout(Some(network)));
                }
            }
            Command::MoveToGroup { id, group } => {
                if self.move_to_group(id, group, None) {
                    effects.push(Effect::SaveLayout(self.network_of(id)));
                }
            }
            Command::ReturnToServer(id) => {
                if self.return_to_server(id) {
                    effects.push(Effect::SaveLayout(self.network_of(id)));
                }
            }
            Command::CreateGroup { name, first } => {
                if let Some(group) = self.create_group(name) {
                    self.move_to_group(first, group, None);
                    effects.push(Effect::SaveLayout(self.network_of(first)));
                }
            }
            Command::RenameGroup { id, name } => {
                if self.rename_group(id, name) {
                    effects.push(Effect::SaveLayout(None));
                }
            }
            Command::DeleteGroup(id) => {
                if self.delete_group(id) {
                    effects.push(Effect::SaveLayout(None));
                }
            }
            Command::SetGroupCollapsed { id, collapsed } => {
                if self.set_group_collapsed(id, collapsed) {
                    effects.push(Effect::SaveLayout(None));
                }
            }
            Command::OpenPrivate {
                id,
                network,
                peer_key,
                name,
            } => {
                let opened = self.private_conversation_with_id(network, peer_key, name, id);
                effects.push(opened.map_or(Effect::Refused(Refusal::PrivateLimit), Effect::Select));
            }
            Command::ClosePrivate(id) => {
                if self.close_private(id) {
                    effects.push(Effect::Forget(id));
                }
            }
            Command::RemoveChannel(id) => {
                if let Some(network) = self.remove_channel(id) {
                    effects.push(Effect::Forget(id));
                    effects.push(Effect::SaveLayout(Some(network)));
                }
            }
            Command::SendText { text, notice } => {
                effects.push(self.send_text(view, text, notice));
            }
            Command::ExpectJoins { network, channels } => {
                effects.extend(self.expect_joins(view, network, channels));
            }
        }
        if let Selection::Channel(id) = self.selection_in(view)
            && self.selection_in(view) != selected_before
            && unread_before.is_some_and(|unread| unread.contains(&id))
        {
            effects.push(Effect::OpenedUnread(id));
        }
        effects
    }

    fn network_of(&self, id: ConversationId) -> Option<NetworkId> {
        self.conversation(id)
            .map(|conversation| conversation.network)
    }

    /// The destination is the conversation `view` has selected now, named by
    /// its ID in the effect: a later selection of any view does not change it.
    fn send_text(&self, view: ViewId, text: &str, notice: bool) -> Effect {
        let Some(conversation) = self.selected_channel_in(view) else {
            return Effect::Refused(Refusal::NoChannel);
        };
        if !self.is_active_channel(conversation.id) {
            return Effect::Refused(Refusal::NotJoined);
        }
        Effect::SendMessage {
            network: conversation.network,
            conversation: conversation.id,
            text: text.to_owned(),
            notice,
        }
    }

    /// Waits for the joins of a typed command. A channel already joined gets
    /// no answer from the server, so it is selected now, unless a later
    /// target of the command is still to be joined.
    fn expect_joins(
        &mut self,
        view: ViewId,
        network: NetworkId,
        channels: &[(&str, Option<ConversationId>)],
    ) -> Option<Effect> {
        if channels.is_empty() {
            return None;
        }
        let rule = self.name_rule(network);
        let mut joined = None;
        let mut waiting = HashSet::new();
        for (channel, resolved) in channels {
            match resolved.filter(|id| self.is_active_channel(*id)) {
                Some(id) => {
                    joined = Some(id);
                    waiting.clear();
                }
                None => {
                    waiting.insert(rule.fold(channel));
                }
            }
        }
        // The selection the join may move on from, once `joined` is selected.
        let expected = joined.map_or(self.selection_in(view), Selection::Channel);
        let request_id = (!waiting.is_empty()).then(|| {
            self.views
                .get_mut(&view)
                .map(|state| {
                    let next = state.join_request_ids.entry(network).or_default();
                    *next = next.wrapping_add(1);
                    *next
                })
                .unwrap_or_default()
        });
        self.set_join_switch_in(
            view,
            network,
            request_id.map(|request_id| JoinSwitch {
                request_id,
                channels: waiting,
                expected,
            }),
        );
        joined.map(Effect::Select)
    }
}

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
