// SPDX-License-Identifier: GPL-3.0-only
//! Reads the JSON of `GET /api/snapshot` and of each `snapshot` event of the
//! live stream (the same text) into the values of the common stream, which
//! [`ChatState`](cayenchat_app::ChatState) applies. Each body is one complete
//! sync (D133).

use std::collections::HashSet;

use cayenchat_app::stream::{
    ConversationInfo, NetworkInfo, Value,
    wire::{MemberView, MessageView, StatusView},
};
use cayenchat_model::{ConversationId, ConversationKind, Member, NetworkId};
use serde::{Deserialize, Deserializer, de::Error as _};

pub(crate) struct Snapshot {
    /// The scope of the IDs in `values`; only to be compared.
    pub(crate) id_space: String,
    /// In sync order.
    pub(crate) values: Vec<Value>,
    pub(crate) omitted: Omitted,
}

#[derive(Default, Deserialize)]
pub(crate) struct Omitted {
    pub(crate) networks: usize,
    pub(crate) conversations: usize,
    pub(crate) detail: usize,
}

/// `None` for a body that is cut off or does not describe consistent values:
/// unknown or repeated IDs, or lines out of sequence order.
pub(crate) fn decode(json: &str) -> Option<Snapshot> {
    let body: Body = serde_json::from_str(json).ok()?;
    let mut values = Vec::new();
    let mut networks = HashSet::new();
    for (position, network) in body.networks.into_iter().enumerate() {
        let id = NetworkId(network.id);
        if !networks.insert(id) {
            return None;
        }
        values.push(Value::Network(NetworkInfo {
            id,
            name: network.name,
            position,
            status: network.status.into(),
        }));
    }
    let mut conversations = HashSet::new();
    for conversation in body.conversations {
        let id = ConversationId(conversation.id);
        let network = NetworkId(conversation.network);
        if !conversations.insert(id) || !networks.contains(&network) {
            return None;
        }
        values.push(Value::Conversation(ConversationInfo {
            id,
            network,
            kind: match conversation.kind {
                Kind::Channel => ConversationKind::Channel,
                // The peer's key stays with the host.
                Kind::Private => ConversationKind::Private {
                    peer_key: String::new(),
                },
            },
            name: conversation.name,
            joined: conversation.joined,
            topic: conversation.topic,
            mode_label: None,
        }));
        // The host sends the details of a conversation together or not at all.
        let (members, messages) = match (conversation.members, conversation.messages) {
            (Some(members), Some(messages)) => (Some(members), Some(messages)),
            (None, None) => (None, None),
            _ => return None,
        };
        if let Some(members) = members {
            values.push(Value::Members {
                conversation: id,
                members: members.into_iter().map(Member::from).collect(),
            });
        }
        if let Some(messages) = messages {
            let lines = messages
                .into_iter()
                .map(MessageView::into_message)
                .collect::<Option<Vec<_>>>()?;
            if !lines
                .windows(2)
                .all(|pair| pair[0].sequence < pair[1].sequence)
            {
                return None;
            }
            values.push(Value::Lines {
                conversation: id,
                lines,
                omitted_before: conversation.omitted_before.map(|sequence| sequence.0),
                history_gap: conversation.history_gap,
            });
        }
    }
    Some(Snapshot {
        id_space: body.id_space,
        values,
        omitted: body.omitted,
    })
}

#[derive(Deserialize)]
struct Body {
    id_space: String,
    networks: Vec<NetworkBody>,
    conversations: Vec<ConversationBody>,
    omitted: Omitted,
}

#[derive(Deserialize)]
struct NetworkBody {
    id: u32,
    name: String,
    status: StatusView,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Channel,
    Private,
}

#[derive(Deserialize)]
struct ConversationBody {
    id: u32,
    network: u32,
    kind: Kind,
    name: String,
    joined: bool,
    topic: String,
    // The host writes these keys even when the value is `null`; `serde` would
    // otherwise read a missing one as `null`.
    #[serde(deserialize_with = "Option::deserialize")]
    members: Option<Vec<MemberView>>,
    #[serde(deserialize_with = "Option::deserialize")]
    messages: Option<Vec<MessageView>>,
    #[serde(deserialize_with = "Option::deserialize")]
    omitted_before: Option<Decimal>,
    history_gap: bool,
}

/// A `u64` the host sends as decimal text, because JSON numbers lose it past
/// 2^53.
struct Decimal(u64);

impl<'de> Deserialize<'de> for Decimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map(Self).map_err(D::Error::custom)
    }
}
