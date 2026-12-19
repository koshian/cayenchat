// SPDX-License-Identifier: GPL-3.0-only
use super::{CombinedKey, CombinedOrders, combined_key, newest_lines};
use cayenchat_model::{Conversation, ConversationId, Message, NetworkId, TimeOfDay, Timestamp};

fn keys_at(millis: u64, sequence: u64) -> CombinedKey {
    (Timestamp::from_millis(millis), sequence)
}

fn newest(
    conversations: &[Conversation],
    excluded: Option<ConversationId>,
    limit: usize,
) -> Vec<(CombinedKey, ConversationId, usize)> {
    newest_lines(
        conversations,
        excluded,
        limit,
        &mut CombinedOrders::default(),
    )
}

/// The plain definition: every line collected, then sorted.
fn collect_and_sort(
    conversations: &[Conversation],
    excluded: Option<ConversationId>,
    limit: usize,
) -> Vec<(CombinedKey, ConversationId, usize)> {
    let mut rows: Vec<_> = conversations
        .iter()
        .filter(|c| Some(c.id) != excluded)
        .flat_map(|c| {
            c.messages
                .iter()
                .enumerate()
                .map(move |(index, m)| (combined_key(m), c.id, index))
        })
        .collect();
    rows.sort_unstable_by_key(|(key, _, _)| *key);
    rows.drain(..rows.len().saturating_sub(limit));
    rows
}

#[test]
fn merged_tails_match_collecting_and_sorting() {
    // Interleaved arrivals across three conversations on two networks,
    // with activity and requested-history lines and an empty conversation.
    let mut conversations: Vec<Conversation> = (0..4)
        .map(|id| Conversation {
            id: ConversationId(id + 1),
            network: NetworkId(id / 2 + 1),
            kind: cayenchat_model::ConversationKind::Channel,
            name: format!("#c{id}"),
            topic: String::new(),
            messages: Vec::new(),
            members: Vec::new(),
            mode_label: None,
            revision: 0,
            members_revision: 0,
        })
        .collect();
    for sequence in 1..=500u64 {
        let target = [0, 1, 1, 2, 0, 2, 1][sequence as usize % 7];
        conversations[target].messages.push(Message {
            time: TimeOfDay::new(0, 0),
            sequence,
            timestamp: None,
            // Some lines are older than lines before them in their log, as
            // requested history appended later is.
            ordered_at: Timestamp::from_millis(if sequence % 11 == 0 {
                sequence / 10
            } else {
                sequence
            }),
            native_id: None,
            account: None,
            delivery_failed: false,
            sender: "bob".into(),
            text: String::new(),
            highlights: Default::default(),
            links: Default::default(),
            activity: sequence % 5 == 0,
            alert: false,
            notice: false,
            action: false,
            provenance: if sequence % 11 == 0 {
                cayenchat_model::Provenance::Requested
            } else {
                cayenchat_model::Provenance::Live
            },
        });
    }
    let mut orders = CombinedOrders::default();
    for excluded in [None, Some(ConversationId(2)), Some(ConversationId(4))] {
        for limit in [0, 1, 7, 100, 1_000] {
            let expected = collect_and_sort(&conversations, excluded, limit);
            assert_eq!(newest(&conversations, excluded, limit), expected);
            assert_eq!(
                newest_lines(&conversations, excluded, limit, &mut orders),
                expected,
                "kept orders, excluded {excluded:?}, limit {limit}"
            );
        }
    }
}

#[test]
fn system_lines_merge_with_conversation_lines_by_time_then_sequence() {
    use super::{CombinedRow, combined_rows};
    // Sequences 5 and 2 are kept in that order, but their times are not.
    let system: std::collections::VecDeque<_> = [(5u64, 50), (6, 20)]
        .into_iter()
        .map(|(sequence, millis)| {
            let message = Message {
                time: TimeOfDay::new(0, 0),
                sequence,
                timestamp: None,
                ordered_at: Timestamp::from_millis(millis),
                native_id: None,
                account: None,
                delivery_failed: false,
                sender: "server".into(),
                text: String::new(),
                highlights: Default::default(),
                links: Default::default(),
                activity: true,
                alert: false,
                notice: false,
                action: false,
                provenance: cayenchat_model::Provenance::Live,
            };
            (NetworkId(1), message)
        })
        .collect();
    let lines = vec![
        (keys_at(10, 1), ConversationId(1), 0),
        (keys_at(20, 3), ConversationId(1), 1),
    ];
    let rows = combined_rows(lines.clone(), &system, 10);
    assert_eq!(
        rows,
        [
            (keys_at(10, 1), CombinedRow::Line(ConversationId(1), 0)),
            (keys_at(20, 3), CombinedRow::Line(ConversationId(1), 1)),
            (keys_at(20, 6), CombinedRow::System(1)),
            (keys_at(50, 5), CombinedRow::System(0)),
        ]
    );
    assert_eq!(combined_rows(lines, &system, 2), rows[2..]);
}
