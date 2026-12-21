// SPDX-License-Identifier: MPL-2.0
//! Public fields shared by the subscription transport and the JSON export.
//! Never serialize a host Message, network, or conversation by default.

use super::*;
use cayenchat_model::{Highlights, Links, Provenance, TimeOfDay, Timestamp};
use serde::{Deserialize, Serialize};
use std::ops::Range;

pub const MAX_FIELD_BYTES: usize = 1_024;

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
pub enum StatusView {
    Connecting,
    SigningIn,
    Online,
    Disconnected(String),
}

#[derive(Serialize, Deserialize)]
pub struct MemberView {
    nickname: String,
    #[serde(deserialize_with = "Option::deserialize")]
    symbol: Option<char>,
    operator: bool,
}

/// Flags that are false and lists that are empty are left out, which keeps
/// an ordinary line small within the response cap.
#[derive(Serialize, Deserialize)]
pub struct MessageView {
    /// A decimal `u64`, as text: JSON numbers lose it past 2^53.
    sequence: String,
    time: String,
    /// Milliseconds since the Unix epoch, as text like `sequence`.
    ordered_at: String,
    sender: String,
    text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    activity: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    alert: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    notice: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    action: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    delivery_failed: bool,
    /// Byte ranges of `text` as sent here (UTF-8).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    highlights: Vec<Range<usize>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    links: Vec<LinkView>,
}

#[derive(Serialize, Deserialize)]
struct LinkView {
    range: Range<usize>,
    url: String,
}

impl MemberView {
    pub fn of(member: &Member) -> Self {
        Self {
            nickname: bounded(&member.nickname),
            symbol: member.symbol,
            operator: member.operator,
        }
    }
}

impl MessageView {
    pub fn of(message: &Message) -> Self {
        // Spans are kept to what is left of a cut text: a highlight is
        // shortened, a link that lost a part is dropped, as is one whose
        // URL is too long to send whole.
        let kept = kept_bytes(&message.text);
        Self {
            sequence: message.sequence.to_string(),
            time: message.time.to_string(),
            ordered_at: message.ordered_at.as_millis().to_string(),
            sender: bounded(&message.sender),
            text: bounded(&message.text),
            activity: message.activity,
            alert: message.alert,
            notice: message.notice,
            action: message.action,
            delivery_failed: message.delivery_failed,
            highlights: message
                .highlights
                .as_slice()
                .iter()
                .filter(|range| range.start < kept)
                .map(|range| range.start..range.end.min(kept))
                .collect(),
            links: message
                .links
                .as_slice()
                .iter()
                .filter(|(range, url)| range.end <= kept && url.len() <= MAX_FIELD_BYTES)
                .map(|(range, url)| LinkView {
                    range: range.clone(),
                    url: url.clone(),
                })
                .collect(),
        }
    }
}

/// How many bytes of `value` [`bounded`] keeps.
fn kept_bytes(value: &str) -> usize {
    if value.len() <= MAX_FIELD_BYTES {
        return value.len();
    }
    let mut end = MAX_FIELD_BYTES - '…'.len_utf8();
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    end
}

pub fn bounded(value: &str) -> String {
    if value.len() <= MAX_FIELD_BYTES {
        return value.to_owned();
    }
    format!("{}…", &value[..kept_bytes(value)])
}

impl From<MemberView> for Member {
    fn from(
        MemberView {
            nickname,
            symbol,
            operator,
        }: MemberView,
    ) -> Self {
        Member {
            nickname,
            symbol,
            operator,
        }
    }
}

impl MessageView {
    pub fn into_message(self) -> Option<Message> {
        let (hours, minutes) = self.time.split_once(':')?;
        let h = hours.parse::<u8>().ok()?;
        let m = minutes.parse::<u8>().ok()?;
        if hours.len() != 2 || minutes.len() != 2 || h >= 24 || m >= 60 {
            return None;
        }
        let mut marks = self.highlights;
        marks.retain(|span| self.text.get(span.clone()).is_some());
        let mut links = Vec::new();
        for LinkView { range, url } in self.links {
            if self.text.get(range.clone()).is_some() {
                links.push((range, url));
            }
        }
        Some(Message {
            native_id: None,
            account: None,
            timestamp: None,
            provenance: Provenance::Live,
            time: TimeOfDay::new(h, m),
            ordered_at: Timestamp::from_millis(self.ordered_at.parse().ok()?),
            sequence: self.sequence.parse().ok()?,
            highlights: Highlights::new(marks),
            links: Links::new(links),
            sender: self.sender,
            text: self.text,
            action: self.action,
            alert: self.alert,
            notice: self.notice,
            delivery_failed: self.delivery_failed,
            activity: self.activity,
        })
    }
}

impl From<StatusView> for ConnectionStatus {
    fn from(value: StatusView) -> Self {
        match value {
            StatusView::Online => Self::Online,
            StatusView::Disconnected(text) => Self::Disconnected(text),
            StatusView::SigningIn => Self::SigningIn,
            StatusView::Connecting => Self::Connecting,
        }
    }
}

impl From<&ConnectionStatus> for StatusView {
    fn from(status: &ConnectionStatus) -> Self {
        match status {
            ConnectionStatus::Connecting => Self::Connecting,
            ConnectionStatus::SigningIn => Self::SigningIn,
            ConnectionStatus::Online => Self::Online,
            ConnectionStatus::Disconnected(reason) => Self::Disconnected(bounded(reason)),
        }
    }
}

/// One transport record. Additions and replacements share the same public
/// value: the receiving ChatState already upserts both by ID. A subscription
/// number is local to the connection and need not be exposed.
#[derive(Serialize, Deserialize)]
enum Record {
    Begin,
    Network(u32, String, usize, StatusView),
    Conversation(u32, u32, bool, String, bool, String),
    Members(u32, Vec<MemberView>),
    Lines(u32, Vec<MessageView>, Option<u64>, bool),
    Order(u32, Vec<u32>),
    End(usize, usize, usize, u64),
    RemoveNetwork(u32),
    RemoveConversation(u32),
    Join(u32, String),
    Leave(u32, String),
    Rename(u32, String, String),
    Role(u32, MemberView),
    Replace(u32, u64, u64, Vec<MessageView>),
    Trim(u32, u64),
}

impl Record {
    fn of(item: &Item) -> Self {
        use Change as C;
        use MemberChange as M;
        match item {
            Item::SyncBegin(_) => Self::Begin,
            Item::SyncEnd(o, space) => Self::End(o.networks, o.conversations, o.detail, space.0),
            Item::Change(C::NetworkAdded(n)) => Self::network(n),
            Item::Change(C::ConversationAdded(c)) => Self::conversation(c),
            Item::Value(v) | Item::Change(C::Set(v)) => match v {
                Value::Network(n) => Self::network(n),
                Value::Conversation(c) => Self::conversation(c),
                Value::Members {
                    conversation,
                    members,
                } => Self::Members(conversation.0, members.iter().map(MemberView::of).collect()),
                Value::Lines {
                    conversation,
                    lines,
                    omitted_before,
                    history_gap,
                } => Self::Lines(
                    conversation.0,
                    lines.iter().map(MessageView::of).collect(),
                    *omitted_before,
                    *history_gap,
                ),
                Value::Order {
                    network,
                    conversations,
                } => Self::Order(network.0, conversations.iter().map(|id| id.0).collect()),
            },
            Item::Change(C::NetworkRemoved(id)) => Self::RemoveNetwork(id.0),
            Item::Change(C::ConversationRemoved(id)) => Self::RemoveConversation(id.0),
            Item::Change(C::Member {
                conversation: ConversationId(id),
                change,
            }) => match change {
                M::Joined { nickname } => Self::Join(*id, bounded(nickname)),
                M::Left { nickname } => Self::Leave(*id, bounded(nickname)),
                M::Renamed { from, to } => Self::Rename(*id, bounded(from), bounded(to)),
                M::Role(m) => Self::Role(*id, MemberView::of(m)),
            },
            Item::Change(C::Lines {
                conversation,
                from,
                to,
                lines,
            }) => Self::Replace(
                conversation.0,
                *from,
                *to,
                lines.iter().map(MessageView::of).collect(),
            ),
            Item::Change(C::Trimmed {
                conversation,
                before,
            }) => Self::Trim(conversation.0, *before),
        }
    }

    fn network(n: &NetworkInfo) -> Self {
        Self::Network(n.id.0, bounded(&n.name), n.position, (&n.status).into())
    }

    fn conversation(c: &ConversationInfo) -> Self {
        Self::Conversation(
            c.id.0,
            c.network.0,
            matches!(c.kind, ConversationKind::Private { .. }),
            bounded(&c.name),
            c.joined,
            bounded(&c.topic),
        )
    }

    fn item(self) -> Option<Item> {
        use MemberChange as M;
        let member = |id, change| {
            Item::Change(Change::Member {
                conversation: ConversationId(id),
                change,
            })
        };
        Some(match self {
            Self::Begin => Item::SyncBegin(REMOTE),
            Self::End(networks, conversations, detail, space) => Item::SyncEnd(
                Omitted {
                    networks,
                    conversations,
                    detail,
                },
                IdSpace(space),
            ),
            Self::Network(id, name, position, status) => Item::Value(Value::Network(NetworkInfo {
                id: NetworkId(id),
                name,
                position,
                status: status.into(),
            })),
            Self::Conversation(id, network, private, name, joined, topic) => {
                Item::Value(Value::Conversation(ConversationInfo {
                    id: ConversationId(id),
                    network: NetworkId(network),
                    name,
                    joined,
                    topic,
                    mode_label: None,
                    kind: if private {
                        ConversationKind::Private {
                            peer_key: String::new(),
                        }
                    } else {
                        ConversationKind::Channel
                    },
                }))
            }
            Self::Members(id, members) => Item::Value(Value::Members {
                conversation: ConversationId(id),
                members: members.into_iter().map(Member::from).collect(),
            }),
            Self::Lines(id, lines, omitted_before, history_gap) => Item::Value(Value::Lines {
                conversation: ConversationId(id),
                lines: messages(lines)?,
                omitted_before,
                history_gap,
            }),
            Self::Order(id, order) => Item::Value(Value::Order {
                network: NetworkId(id),
                conversations: order.into_iter().map(ConversationId).collect(),
            }),
            Self::RemoveNetwork(id) => Item::Change(Change::NetworkRemoved(NetworkId(id))),
            Self::RemoveConversation(id) => {
                Item::Change(Change::ConversationRemoved(ConversationId(id)))
            }
            Self::Join(id, nickname) => member(id, M::Joined { nickname }),
            Self::Leave(id, nickname) => member(id, M::Left { nickname }),
            Self::Rename(id, from, to) => member(id, M::Renamed { from, to }),
            Self::Role(id, m) => member(id, M::Role(m.into())),
            Self::Replace(id, from, to, lines) if from <= to => {
                let lines = messages(lines)?;
                if !lines.iter().all(|line| (from..to).contains(&line.sequence)) {
                    return None;
                }
                Item::Change(Change::Lines {
                    conversation: ConversationId(id),
                    from,
                    to,
                    lines,
                })
            }
            Self::Replace(..) => return None,
            Self::Trim(id, before) => Item::Change(Change::Trimmed {
                conversation: ConversationId(id),
                before,
            }),
        })
    }
}

fn messages(lines: Vec<MessageView>) -> Option<Vec<Message>> {
    let lines = lines
        .into_iter()
        .map(MessageView::into_message)
        .collect::<Option<Vec<_>>>()?;
    lines
        .windows(2)
        .all(|p| p[0].sequence < p[1].sequence)
        .then_some(lines)
}

/// One ordered connection has one subscription. Reset its decoder when
/// replacing the connection, including when the remote host restarted.
const REMOTE: SubscriptionId = SubscriptionId(1);

/// The next record, only in the exact form [`append`] writes. The CBOR
/// decoder alone accepts others, such as an array that declares more
/// elements than it holds.
fn decode(bytes: &mut &[u8], encoded: &mut Vec<u8>) -> Option<Record> {
    let start = *bytes;
    let record: Record = ciborium::from_reader(&mut *bytes).ok()?;
    encoded.clear();
    ciborium::into_writer(&record, &mut *encoded).ok()?;
    (start[..start.len() - bytes.len()] == encoded[..]).then_some(record)
}

/// Append one CBOR record. The host has already replaced network names
/// with their public labels before crossing the transport boundary.
pub fn append(item: &Item, bytes: &mut Vec<u8>) -> std::io::Result<()> {
    ciborium::into_writer(&Record::of(item), bytes).map_err(std::io::Error::other)
}

impl ChatStateSync {
    /// Accept only complete frames in order. A malformed frame cannot
    /// publish half a batch, nor can a sync that does not describe
    /// consistent values replace the view. The caller discards this
    /// connection on error. Report possibly corrected lines to consumers
    /// that cache their layout.
    pub fn feed_frame(
        &mut self,
        chat: &mut ChatState,
        mut bytes: &[u8],
    ) -> Option<HashSet<(ConversationId, u64)>> {
        if bytes.is_empty() || bytes.len() > MAX_SYNC_BYTES {
            return None;
        }
        let mut items = Vec::new();
        let mut syncing = self.is_syncing();
        let mut started = syncing || self.is_ready();
        let mut encoded = Vec::new();
        while !bytes.is_empty() {
            let item = decode(&mut bytes, &mut encoded)?.item()?;
            match &item {
                Item::SyncBegin(_) if !started => {
                    started = true;
                    syncing = true;
                }
                Item::SyncEnd(..) if syncing => syncing = false,
                Item::Value(_) if started => (),
                Item::Change(_) if started && !syncing => (),
                _ => return None,
            }
            items.push(item);
        }
        let mut changed = HashSet::new();
        for item in items {
            // ChatState ignores what it cannot place, which would turn a
            // broken sync into a smaller view.
            if let Some(staging) = &self.staging {
                match &item {
                    Item::Value(value) if !staging.admits_in_sync(value) => return None,
                    Item::SyncEnd(..) if !staging.details_are_paired() => return None,
                    _ => {}
                }
            }
            if self.is_ready() {
                match &item {
                    Item::Change(Change::Lines {
                        conversation,
                        lines,
                        ..
                    })
                    | Item::Value(Value::Lines {
                        conversation,
                        lines,
                        ..
                    }) => {
                        changed.extend(lines.iter().map(|line| (*conversation, line.sequence)));
                    }
                    _ => {}
                }
            }
            self.feed(chat, REMOTE, item);
        }
        Some(changed)
    }
}
