// SPDX-License-Identifier: MPL-2.0
//! Current chat data. The host owns it in AppState. Views keep their own
//! selection and read marks, and the host handles effects and subscriptions.
use std::collections::{HashMap, HashSet};

use crate::ConnectionStatus;
use cayenchat_model::{Conversation, ConversationId, Network, NetworkId};

/// Networks and conversations in display order, with their status and logs.
/// This is an in-process model. Only explicitly public fields may be sent
/// to a remote client.
#[derive(Default)]
pub struct ChatState {
    pub(super) networks: Vec<Network>,
    pub(super) conversations: Vec<Conversation>,
    pub(super) active_channels: HashSet<ConversationId>,
    pub(super) statuses: HashMap<NetworkId, ConnectionStatus>,
    /// The newest [`Conversation::revision`] handed out.
    log_revision: u64,
}

impl ChatState {
    pub fn networks(&self) -> &[Network] {
        &self.networks
    }

    pub fn conversations(&self) -> &[Conversation] {
        &self.conversations
    }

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
        self.log_revision += 1;
        let conversation = &mut self.conversations[position];
        conversation.revision = self.log_revision;
        conversation
    }
}
