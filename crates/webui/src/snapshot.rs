// SPDX-License-Identifier: GPL-3.0-only
//! Reads the JSON of `GET /api/snapshot` and of each `snapshot` event of the
//! live stream (the same text) into the values of the common stream, which
//! [`ChatState`](cayenchat_app::ChatState) applies. Each body is one complete
//! sync (D133).

use std::collections::HashSet;

use cayenchat_app::{
    ConnectionStatus,
    stream::{ConversationInfo, NetworkInfo, Value},
};
use cayenchat_model::{
    ConversationId, ConversationKind, Highlights, Links, Member, Message, NetworkId, Provenance,
    TimeOfDay, Timestamp,
};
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
                .map(MessageBody::into_message)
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
    status: StatusBody,
}

#[derive(Deserialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
enum StatusBody {
    Connecting,
    SigningIn,
    Online,
    Disconnected(String),
}

impl From<StatusBody> for ConnectionStatus {
    fn from(status: StatusBody) -> Self {
        match status {
            StatusBody::Connecting => Self::Connecting,
            StatusBody::SigningIn => Self::SigningIn,
            StatusBody::Online => Self::Online,
            StatusBody::Disconnected(reason) => Self::Disconnected(reason),
        }
    }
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
    members: Option<Vec<MemberBody>>,
    #[serde(deserialize_with = "Option::deserialize")]
    messages: Option<Vec<MessageBody>>,
    #[serde(deserialize_with = "Option::deserialize")]
    omitted_before: Option<Decimal>,
    history_gap: bool,
}

#[derive(Deserialize)]
struct MemberBody {
    nickname: String,
    #[serde(deserialize_with = "Option::deserialize")]
    symbol: Option<char>,
    operator: bool,
}

impl From<MemberBody> for Member {
    fn from(member: MemberBody) -> Self {
        Self {
            nickname: member.nickname,
            symbol: member.symbol,
            operator: member.operator,
        }
    }
}

#[derive(Deserialize)]
struct MessageBody {
    sequence: Decimal,
    time: String,
    ordered_at: Decimal,
    sender: String,
    text: String,
    #[serde(default)]
    activity: bool,
    #[serde(default)]
    alert: bool,
    #[serde(default)]
    notice: bool,
    #[serde(default)]
    action: bool,
    #[serde(default)]
    delivery_failed: bool,
    #[serde(default)]
    highlights: Vec<std::ops::Range<usize>>,
    #[serde(default)]
    links: Vec<LinkBody>,
}

#[derive(Deserialize)]
struct LinkBody {
    range: std::ops::Range<usize>,
    url: String,
}

impl MessageBody {
    /// `None` for a time that is not `HH:MM`.
    fn into_message(self) -> Option<Message> {
        let time = parse_time_of_day(&self.time)?;
        let text = self.text;
        // A span that does not lie on the text is dropped, so whatever draws
        // the line can slice by it.
        let fits = |range: &std::ops::Range<usize>| text.get(range.clone()).is_some();
        let highlights = Highlights::new(self.highlights.into_iter().filter(&fits).collect());
        let links = Links::new(
            self.links
                .into_iter()
                .filter(|link| fits(&link.range))
                .map(|link| (link.range, link.url))
                .collect(),
        );
        Some(Message {
            time,
            sequence: self.sequence.0,
            timestamp: None,
            ordered_at: Timestamp::from_millis(self.ordered_at.0),
            native_id: None,
            account: None,
            sender: self.sender,
            text,
            highlights,
            links,
            activity: self.activity,
            alert: self.alert,
            notice: self.notice,
            action: self.action,
            provenance: Provenance::Live,
            delivery_failed: self.delivery_failed,
        })
    }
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

fn parse_time_of_day(value: &str) -> Option<TimeOfDay> {
    let (hour, minute) = value.split_once(':')?;
    if hour.len() != 2 || minute.len() != 2 {
        return None;
    }
    let hour = hour.parse::<u8>().ok()?;
    let minute = minute.parse::<u8>().ok()?;
    (hour < 24 && minute < 60).then(|| TimeOfDay::new(hour, minute))
}
