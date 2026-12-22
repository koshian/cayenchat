// SPDX-License-Identifier: MPL-2.0
//! Merge conversation and system logs without copying message bodies.

use crate::AppState;
use cayenchat_model::{ConversationId, NetworkId};
use std::collections::HashMap;

/// Most lines the combined log keeps on screen.
pub const COMBINED_LOG_LIMIT: usize = 1_000;

/// What a row of the combined log shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CombinedRow {
    /// A conversation line: conversation and message index.
    Line(ConversationId, usize),
    /// A system line: index into `AppState::system_messages`.
    System(usize),
}

/// The order of the combined log's rows: [`Message::ordered_at`], then the
/// sequence.
///
/// [`Message::ordered_at`]: cayenchat_model::Message::ordered_at
pub type CombinedKey = (cayenchat_model::Timestamp, u64);

pub fn combined_key(message: &cayenchat_model::Message) -> CombinedKey {
    (message.ordered_at, message.sequence)
}

/// Merges `lines` (oldest first, from [`newest_lines`]) with the system
/// lines by [`CombinedKey`], keeping the newest `limit`.
fn combined_rows(
    lines: Vec<(CombinedKey, ConversationId, usize)>,
    system: &std::collections::VecDeque<(NetworkId, cayenchat_model::Message)>,
    limit: usize,
) -> Vec<(CombinedKey, CombinedRow)> {
    let mut rows: Vec<(CombinedKey, CombinedRow)> = lines
        .into_iter()
        .map(|(key, id, index)| (key, CombinedRow::Line(id, index)))
        .chain(
            system
                .iter()
                .enumerate()
                .map(|(index, (_, message))| (combined_key(message), CombinedRow::System(index))),
        )
        .collect();
    // Two runs that are nearly in order, so this is close to a merge.
    rows.sort_by_key(|(key, _)| *key);
    rows.drain(..rows.len().saturating_sub(limit));
    rows
}

/// A log's message indexes in [`CombinedKey`] order, or `None` when the log
/// itself is in that order.
type KeyOrder = Option<Box<[u32]>>;

/// A conversation log is in sequence order, which is not always
/// [`CombinedKey`] order (requested history is appended after newer lines).
/// Cache the order by revision. Use a separate cache for each application state.
#[derive(Default)]
pub struct CombinedOrders(HashMap<ConversationId, (u64, KeyOrder)>);

impl CombinedOrders {
    /// Up to `limit` rows, oldest first. Resolve indexes against the same
    /// state before applying more events.
    pub fn rows(
        &mut self,
        state: &AppState,
        excluded: Option<ConversationId>,
        limit: usize,
    ) -> Vec<(CombinedKey, CombinedRow)> {
        let lines = newest_lines(state.conversations(), excluded, limit, self);
        combined_rows(lines, state.system_messages(), limit)
    }

    /// [`Self::rows`] without system lines, for a screen that holds only the
    /// conversations' values, as (key, conversation, message index).
    pub fn lines(
        &mut self,
        conversations: &[cayenchat_model::Conversation],
        excluded: Option<ConversationId>,
        limit: usize,
    ) -> Vec<(CombinedKey, ConversationId, usize)> {
        newest_lines(conversations, excluded, limit, self)
    }

    /// Looks at the conversations that changed since the last call.
    fn update(
        &mut self,
        conversations: &[cayenchat_model::Conversation],
        excluded: Option<ConversationId>,
    ) {
        let order = |messages: &[cayenchat_model::Message]| {
            if messages.is_sorted_by_key(combined_key) {
                return None;
            }
            let mut order: Vec<u32> = (0..messages.len() as u32).collect();
            order.sort_by_key(|&index| combined_key(&messages[index as usize]));
            Some(order.into_boxed_slice())
        };
        for conversation in conversations {
            if Some(conversation.id) == excluded {
                continue;
            }
            let known = self.0.get(&conversation.id);
            if known.is_none_or(|(revision, _)| *revision != conversation.revision) {
                let entry = (conversation.revision, order(&conversation.messages));
                self.0.insert(conversation.id, entry);
            }
        }
        if self.0.len() > conversations.len() {
            self.0
                .retain(|id, _| conversations.iter().any(|c| c.id == *id));
        }
    }
}

/// The newest `limit` lines, by [`CombinedKey`], held by every conversation
/// except `excluded` (whatever their activity flag or provenance), oldest
/// first, as (key, conversation, message index). Merges the conversations'
/// newest ends, so beyond the logs that changed (see [`CombinedOrders`]) the
/// cost grows with `limit` and the number of conversations, not with every
/// retained line (with several servers there are many conversations).
fn newest_lines(
    conversations: &[cayenchat_model::Conversation],
    excluded: Option<ConversationId>,
    limit: usize,
    orders: &mut CombinedOrders,
) -> Vec<(CombinedKey, ConversationId, usize)> {
    use std::collections::BinaryHeap;

    orders.update(conversations, excluded);
    let order_of = |position: usize| {
        orders
            .0
            .get(&conversations[position].id)
            .and_then(|(_, order)| order.as_deref())
    };
    // The message at `rank` in key order, as a heap entry.
    let head = |position: usize, rank: usize| {
        let index = order_of(position).map_or(rank, |order| order[rank] as usize);
        let key = combined_key(&conversations[position].messages[index]);
        (key, position, rank, index)
    };
    // Newest on top.
    let mut heads: BinaryHeap<(CombinedKey, usize, usize, usize)> = conversations
        .iter()
        .enumerate()
        .filter(|(_, conversation)| Some(conversation.id) != excluded)
        .filter_map(|(position, conversation)| {
            let rank = conversation.messages.len().checked_sub(1)?;
            Some(head(position, rank))
        })
        .collect();
    let mut rows = Vec::with_capacity(limit.min(1024));
    while rows.len() < limit
        && let Some((key, position, rank, index)) = heads.pop()
    {
        rows.push((key, conversations[position].id, index));
        if let Some(previous) = rank.checked_sub(1) {
            heads.push(head(position, previous));
        }
    }
    rows.reverse();
    rows
}

#[cfg(test)]
mod tests;
