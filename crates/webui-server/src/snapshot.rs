// SPDX-License-Identifier: MPL-2.0
//! The body of `GET /api/snapshot`: the current values a subscriber of the
//! common event stream (D128) is given when it subscribes.
//!
//! There is no snapshot model of the web server's own. [`capture`] opens a
//! subscription on the host's state, takes the sync that opens its queue and
//! closes it again, so the body is exactly what any second subscriber would
//! start from, with the stream's own bounds and its rule that a conversation
//! is delivered only with the network it belongs to. [`Capture::encode`]
//! applies that sync to a [`ChatState`] and writes its values as JSON.

use std::{
    collections::HashMap,
    io::{self, Write},
    ops::Range,
    sync::Arc,
};

use cayenchat_app::{
    AppState, ChatState, ConnectionStatus,
    stream::{
        Change, ChatStateSync, Item, MAX_DETAIL_CONVERSATIONS, MAX_SYNC_LINES, Scope,
        SubscriptionId, Value,
    },
};
use cayenchat_model::{ConversationId, ConversationKind, Member, Message, NetworkId};
use serde::Serialize;

const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;
const MAX_FIELD_BYTES: usize = 1_024;

/// The sync of one subscription, taken on the thread that owns the state.
/// It owns its data, so the JSON is written elsewhere.
pub struct Capture {
    subscription: SubscriptionId,
    items: Vec<Item>,
}

/// The conversation one browser screen has selected and where the logs it
/// holds end, as the query of `GET /api/events` names them. They only shape
/// that subscription's sync.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selected {
    /// The scope of the IDs below ([`cayenchat_app::stream::IdSpace`]).
    id_space: String,
    conversation: ConversationId,
    /// [`Scope::resume_after`], at most [`MAX_DETAIL_CONVERSATIONS`] of them.
    resume: HashMap<ConversationId, u64>,
}

/// A number of digits only: `parse` alone would also take a sign.
fn decimal<T: std::str::FromStr>(text: &str) -> Option<T> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse().ok())?
}

impl Selected {
    /// Exactly `id_space=<16 lower-case hex>&conversation=<decimal u32>`,
    /// then optionally `&resume=<u32>.<u64>,…` with each conversation once
    /// and no more of them than a subscription has details of; anything else
    /// is `None`.
    pub(crate) fn from_query(query: &str) -> Option<Self> {
        let (id_space, rest) = query
            .strip_prefix("id_space=")?
            .split_once("&conversation=")?;
        let (conversation, points) = match rest.split_once("&resume=") {
            Some((conversation, points)) => (conversation, Some(points)),
            None => (rest, None),
        };
        let hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
        if id_space.len() != 16 || !id_space.bytes().all(hex) {
            return None;
        }
        let mut resume = HashMap::new();
        for point in points.into_iter().flat_map(|points| points.split(',')) {
            let (id, sequence) = point.split_once('.')?;
            if resume.len() == MAX_DETAIL_CONVERSATIONS
                || resume
                    .insert(ConversationId(decimal(id)?), decimal(sequence)?)
                    .is_some()
            {
                return None;
            }
        }
        Some(Self {
            id_space: id_space.to_owned(),
            conversation: ConversationId(decimal(conversation)?),
            resume,
        })
    }
}

/// Opens the subscription both the body of `GET /api/snapshot` and the live
/// stream start from: the members and newest lines of the `selected`
/// conversation, then of the first ones, up to the detail limit. A selection
/// of another ID scope (the host restarted) or of a conversation that is gone
/// is ignored, as the same number may name something else; so are the resume
/// points of another scope.
pub fn subscribe(state: &mut AppState, selected: Option<&Selected>) -> Option<SubscriptionId> {
    let id_space = state.id_space().to_string();
    let same_scope = selected.filter(|selected| selected.id_space == id_space);
    let selected = same_scope
        .map(|selected| selected.conversation)
        .filter(|id| state.conversation(*id).is_some());
    let others = state
        .conversations()
        .iter()
        .map(|conversation| conversation.id)
        .filter(|id| Some(*id) != selected);
    let scope = Scope {
        detail: selected
            .into_iter()
            .chain(others)
            .take(MAX_DETAIL_CONVERSATIONS)
            .collect(),
        lines: MAX_SYNC_LINES,
        resume_after: same_scope.map_or_else(HashMap::new, |selected| selected.resume.clone()),
    };
    state.subscribe(&scope)
}

/// Takes what waits for `subscription`. `label` gives the public name of a
/// network: the stream's own name for it is the connection host, which must
/// not leave the process. `None` when the subscription is over.
pub fn poll(
    state: &mut AppState,
    subscription: SubscriptionId,
    label: impl Fn(NetworkId) -> String,
) -> Option<Vec<Item>> {
    let mut items = state.poll_subscription(subscription, usize::MAX)?;
    for item in &mut items {
        match item {
            Item::Value(Value::Network(info))
            | Item::Change(Change::Set(Value::Network(info)))
            | Item::Change(Change::NetworkAdded(info)) => info.name = label(info.id),
            // A conversation that appears later (a join, a new private
            // chat) gets the same members and lines as the first ones; its
            // current values are queued after this batch. Over the detail
            // limit it stays without them.
            Item::Change(Change::ConversationAdded(info)) => {
                state.follow(subscription, info.id, MAX_SYNC_LINES);
            }
            _ => {}
        }
    }
    Some(items)
}

/// Takes the current values from `state` through one short subscription.
/// `None` when no subscription could be opened.
pub fn capture(state: &mut AppState, label: impl Fn(NetworkId) -> String) -> Option<Capture> {
    let subscription = subscribe(state, None)?;
    let items = poll(state, subscription, label);
    state.unsubscribe(subscription);
    Some(Capture {
        subscription,
        items: items?,
    })
}

impl Capture {
    /// Encodes within the HTTP response size cap.
    pub fn encode(self) -> Result<Arc<[u8]>, io::Error> {
        let mut chat = ChatState::default();
        let mut sync = ChatStateSync::default();
        for item in self.items {
            sync.feed(&mut chat, self.subscription, item);
        }
        encode(&chat, &sync, None)
    }
}

/// The JSON of the values a replica holds, within the response size cap.
/// The same text is the body of `GET /api/snapshot` and each `snapshot`
/// event of the live stream. A stream with a selection in this ID scope
/// leaves members and lines out rather than fail ([`Snapshot::fit`]).
pub(crate) fn encode(
    chat: &ChatState,
    sync: &ChatStateSync,
    selected: Option<&Selected>,
) -> Result<Arc<[u8]>, io::Error> {
    if !sync.is_ready() {
        return Err(io::Error::other("the sync did not finish"));
    }
    let mut snapshot = Snapshot::of(chat, sync);
    let json = write_bounded(&snapshot).or_else(|error| {
        let Some(selected) = selected.filter(|selected| selected.id_space == snapshot.id_space)
        else {
            return Err(error);
        };
        snapshot.fit(selected.conversation)?;
        write_bounded(&snapshot)
    })?;
    Ok(json.into())
}

fn write_bounded(value: &impl Serialize) -> Result<Vec<u8>, io::Error> {
    let mut writer = BoundedWriter(Vec::new());
    serde_json::to_writer(&mut writer, value)?;
    Ok(writer.0)
}

impl Snapshot {
    /// Keeps the members and lines that fit the size cap, those of `first`
    /// before the others in their order, and counts the rest as omitted.
    fn fit(&mut self, first: ConversationId) -> Result<(), io::Error> {
        let mut details: Vec<_> = self
            .conversations
            .iter_mut()
            .map(|c| c.members.take().zip(c.messages.take()))
            .collect();
        // Measured with the largest count it can end up with.
        self.omitted.detail += details.iter().flatten().count();
        let mut room = MAX_SNAPSHOT_BYTES - write_bounded(self)?.len();
        let mut order: Vec<usize> = (0..details.len()).collect();
        order.sort_by_key(|&index| self.conversations[index].id != first.0);
        for index in order {
            let Some(detail) = details[index].take() else {
                continue;
            };
            // A little more than the two values add in place of their `null`s.
            if let Ok(json) = write_bounded(&detail)
                && json.len() <= room
            {
                room -= json.len();
                let conversation = &mut self.conversations[index];
                (conversation.members, conversation.messages) = (Some(detail.0), Some(detail.1));
                self.omitted.detail -= 1;
            }
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Snapshot {
    /// The scope of the IDs below ([`cayenchat_app::stream::IdSpace`]): an
    /// opaque string, only to be compared.
    id_space: String,
    networks: Vec<NetworkView>,
    conversations: Vec<ConversationView>,
    /// What the sync left out because of a limit. Not a complete picture
    /// when any of these is not zero.
    omitted: OmittedView,
}

#[derive(Serialize)]
struct OmittedView {
    networks: usize,
    conversations: usize,
    detail: usize,
}

#[derive(Serialize)]
struct NetworkView {
    id: u32,
    name: String,
    status: StatusView,
}

#[derive(Serialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
enum StatusView {
    Connecting,
    SigningIn,
    Online,
    Disconnected(String),
}

#[derive(Serialize)]
struct ConversationView {
    id: u32,
    network: u32,
    kind: &'static str,
    name: String,
    joined: bool,
    topic: String,
    /// `null` for a conversation outside the sync's detail scope.
    members: Option<Vec<MemberView>>,
    messages: Option<Vec<MessageView>>,
    /// The sequence of the newest older line the host retains but the sync
    /// did not include, as `sequence` in [`MessageView`].
    omitted_before: Option<String>,
    /// Lines were lost between a resumed sync and the lines held before it.
    history_gap: bool,
}

#[derive(Serialize)]
struct MemberView {
    nickname: String,
    symbol: Option<char>,
    operator: bool,
}

/// Flags that are false and lists that are empty are left out, which keeps
/// an ordinary line small within the response cap.
#[derive(Serialize)]
struct MessageView {
    /// A decimal `u64`, as text: JSON numbers lose it past 2^53.
    sequence: String,
    time: String,
    /// Milliseconds since the Unix epoch, as text like `sequence`.
    ordered_at: String,
    sender: String,
    text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    activity: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    alert: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    notice: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    action: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    delivery_failed: bool,
    /// Byte ranges of `text` as sent here (UTF-8).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    highlights: Vec<Range<usize>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    links: Vec<LinkView>,
}

#[derive(Serialize)]
struct LinkView {
    range: Range<usize>,
    url: String,
}

impl Snapshot {
    /// Copies display values only; credentials, paths, account metadata,
    /// native state and protocol types have no representation here.
    fn of(chat: &ChatState, sync: &ChatStateSync) -> Self {
        let omitted = sync.omitted();
        Self {
            id_space: sync.id_space().to_string(),
            networks: chat
                .networks()
                .iter()
                .map(|network| NetworkView {
                    id: network.id.0,
                    name: bounded(&network.name),
                    status: match chat
                        .status(network.id)
                        .expect("a synchronized network always carries its status")
                    {
                        ConnectionStatus::Connecting => StatusView::Connecting,
                        ConnectionStatus::SigningIn => StatusView::SigningIn,
                        ConnectionStatus::Online => StatusView::Online,
                        ConnectionStatus::Disconnected(reason) => {
                            StatusView::Disconnected(bounded(reason))
                        }
                    },
                })
                .collect(),
            conversations: chat
                .conversations()
                .iter()
                .map(|conversation| ConversationView {
                    id: conversation.id.0,
                    network: conversation.network.0,
                    kind: match &conversation.kind {
                        ConversationKind::Channel => "channel",
                        ConversationKind::Private { .. } => "private",
                    },
                    name: bounded(&conversation.name),
                    joined: chat.is_active_channel(conversation.id),
                    topic: bounded(&conversation.topic),
                    members: chat
                        .members(conversation.id)
                        .map(|members| members.iter().map(MemberView::of).collect()),
                    messages: chat
                        .lines(conversation.id)
                        .map(|lines| lines.iter().map(MessageView::of).collect()),
                    omitted_before: chat
                        .omitted_before(conversation.id)
                        .map(|sequence| sequence.to_string()),
                    history_gap: chat.history_gap(conversation.id),
                })
                .collect(),
            omitted: OmittedView {
                networks: omitted.networks,
                conversations: omitted.conversations,
                detail: omitted.detail,
            },
        }
    }
}

impl MemberView {
    fn of(member: &Member) -> Self {
        Self {
            nickname: bounded(&member.nickname),
            symbol: member.symbol,
            operator: member.operator,
        }
    }
}

impl MessageView {
    fn of(message: &Message) -> Self {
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

fn bounded(value: &str) -> String {
    if value.len() <= MAX_FIELD_BYTES {
        return value.to_owned();
    }
    format!("{}…", &value[..kept_bytes(value)])
}

struct BoundedWriter(Vec<u8>);

impl Write for BoundedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > MAX_SNAPSHOT_BYTES {
            return Err(io::Error::other("snapshot exceeds the response size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn only_a_completed_sync_can_publish_an_empty_snapshot() {
    let mut state = AppState::with_networks(Vec::new());
    let sub = subscribe(&mut state, None).unwrap();
    let mut chat = ChatState::default();
    let mut sync = ChatStateSync::default();
    assert!(encode(&chat, &sync, None).is_err());
    for item in poll(&mut state, sub, |_| String::new()).unwrap() {
        assert!(encode(&chat, &sync, None).is_err());
        sync.feed(&mut chat, sub, item);
    }
    assert!(encode(&chat, &sync, None).is_ok());
    sync.disconnected();
    assert!(encode(&chat, &sync, None).is_err());
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use cayenchat_app::stream::{ConversationInfo, IdSpace, NetworkInfo, Omitted};
    use cayenchat_model::{
        ConversationId, Highlights, Links, MemberChange, NativeMessageId, Provenance,
        ServicesAccount, TimeOfDay, Timestamp,
    };

    use super::*;

    const NETWORK: NetworkId = NetworkId(1);
    const ROOM: ConversationId = ConversationId(2);
    /// The first integer a JSON number (an `f64`) cannot tell from the next.
    const BIG: u64 = 1 << 53;

    fn line(sequence: u64, text: &str) -> Message {
        Message {
            time: TimeOfDay::new(12, 34),
            sequence,
            timestamp: None,
            ordered_at: Timestamp::from_millis(BIG + 1),
            native_id: NativeMessageId::new("native-secret"),
            account: ServicesAccount::new("account-secret"),
            sender: "alice".into(),
            text: text.into(),
            highlights: Highlights::default(),
            links: Links::default(),
            activity: false,
            alert: false,
            notice: false,
            action: false,
            provenance: Provenance::Live,
            delivery_failed: false,
        }
    }

    /// A replica synced with one private conversation holding these values.
    struct Replica {
        chat: ChatState,
        sync: ChatStateSync,
        subscription: SubscriptionId,
    }

    impl Replica {
        fn new(members: Vec<Member>, lines: Vec<Message>, omitted_before: Option<u64>) -> Self {
            let subscription = subscribe(&mut AppState::with_networks(Vec::new()), None).unwrap();
            let mut replica = Self {
                chat: ChatState::default(),
                sync: ChatStateSync::default(),
                subscription,
            };
            for item in [
                Item::SyncBegin(subscription),
                Item::Value(Value::Network(NetworkInfo {
                    id: NETWORK,
                    name: "Public".into(),
                    position: 0,
                    status: ConnectionStatus::Online,
                })),
                Item::Value(Value::Conversation(ConversationInfo {
                    id: ROOM,
                    network: NETWORK,
                    kind: ConversationKind::Private {
                        peer_key: "peer-secret".into(),
                    },
                    name: "alice".into(),
                    joined: false,
                    topic: String::new(),
                    mode_label: None,
                })),
                Item::Value(Value::Members {
                    conversation: ROOM,
                    members,
                }),
                Item::Value(Value::Lines {
                    conversation: ROOM,
                    lines,
                    omitted_before,
                    history_gap: false,
                }),
                Item::SyncEnd(Omitted::default(), IdSpace::default()),
            ] {
                replica.feed(item);
            }
            replica
        }

        fn feed(&mut self, item: Item) {
            self.sync.feed(&mut self.chat, self.subscription, item);
        }

        fn room(&self) -> serde_json::Value {
            let body = encode(&self.chat, &self.sync, None).unwrap();
            let text = std::str::from_utf8(&body).unwrap();
            for secret in ["secret", "account", "peer_key", "native"] {
                assert!(!text.contains(secret), "{secret}");
            }
            serde_json::Value::from_str(text).unwrap()["conversations"][0].take()
        }
    }

    #[test]
    fn adjacent_large_sequences_and_equal_texts_stay_apart_and_keep_corrections() {
        let mut replica = Replica::new(
            Vec::new(),
            vec![line(BIG, "same"), line(BIG + 1, "same")],
            Some(BIG - 1),
        );
        let room = replica.room();
        let messages = &room["messages"];
        assert_eq!(messages[0]["sequence"], "9007199254740992");
        assert_eq!(messages[1]["sequence"], "9007199254740993");
        assert_eq!(messages[0]["ordered_at"], "9007199254740993");
        assert_eq!(room["omitted_before"], "9007199254740991");
        assert_eq!(room["history_gap"], false);
        assert!(messages[1].get("delivery_failed").is_none());

        let mut corrected = line(BIG + 1, "same");
        corrected.delivery_failed = true;
        corrected.alert = true;
        replica.feed(Item::Change(Change::Lines {
            conversation: ROOM,
            from: BIG + 1,
            to: BIG + 2,
            lines: vec![corrected],
        }));
        let messages = replica.room()["messages"].take();
        assert_eq!(messages.as_array().unwrap().len(), 2);
        assert_eq!(messages[1]["sequence"], "9007199254740993");
        assert_eq!(messages[1]["delivery_failed"], true);
        assert_eq!(messages[1]["alert"], true);
        assert!(messages[0].get("delivery_failed").is_none());
    }

    #[test]
    fn members_keep_name_and_rank_through_a_role_change() {
        let mut replica = Replica::new(vec![Member::plain("@odd")], Vec::new(), None);
        let room = replica.room();
        assert_eq!(room["messages"], serde_json::json!([]));
        assert_eq!(
            room["members"],
            serde_json::json!([{"nickname": "@odd", "symbol": null, "operator": false}])
        );
        replica.feed(Item::Change(Change::Member {
            conversation: ROOM,
            change: MemberChange::Role(Member {
                nickname: "@odd".into(),
                symbol: Some('@'),
                operator: true,
            }),
        }));
        assert_eq!(
            replica.room()["members"],
            serde_json::json!([{"nickname": "@odd", "symbol": "@", "operator": true}])
        );
    }

    #[test]
    fn spans_stay_inside_a_cut_text() {
        // The cut keeps 1,020 bytes: a three-byte character straddles it.
        let text = format!("{}あ{}", "x".repeat(1_019), "y".repeat(100));
        let mut long = line(1, &text);
        long.highlights = Highlights::new(vec![0..4, 1_000..1_100, 1_022..1_030]);
        long.links = Links::new(vec![
            (0..4, "https://example.test/".into()),
            (10..14, "x".repeat(MAX_FIELD_BYTES + 1)),
            (1_010..1_100, "https://example.test/cut".into()),
        ]);
        let replica = Replica::new(Vec::new(), vec![long], None);
        let message = replica.room()["messages"][0].take();
        assert_eq!(message["text"], format!("{}…", "x".repeat(1_019)));
        assert_eq!(
            message["highlights"],
            serde_json::json!([{"start": 0, "end": 4}, {"start": 1000, "end": 1019}])
        );
        assert_eq!(
            message["links"],
            serde_json::json!([
                {"range": {"start": 0, "end": 4}, "url": "https://example.test/"}
            ])
        );
    }

    #[test]
    fn a_body_over_the_size_cap_is_refused() {
        // Control characters take six bytes each in JSON.
        let text = "\u{1}".repeat(MAX_FIELD_BYTES);
        let lines = (0..1_500).map(|index| line(index, &text)).collect();
        let replica = Replica::new(Vec::new(), lines, None);
        assert!(encode(&replica.chat, &replica.sync, None).is_err());
    }
}
