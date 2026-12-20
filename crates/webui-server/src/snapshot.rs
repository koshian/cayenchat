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
    io::{self, Write},
    sync::Arc,
};

use cayenchat_app::{
    AppState, ChatState, ConnectionStatus,
    stream::{
        Change, ChatStateSync, Item, MAX_DETAIL_CONVERSATIONS, MAX_SYNC_LINES, Omitted, Scope,
        SubscriptionId, Value,
    },
};
use cayenchat_model::{ConversationKind, NetworkId};
use serde::Serialize;

const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;
const MAX_FIELD_BYTES: usize = 1_024;

/// The sync of one subscription, taken on the thread that owns the state.
/// It owns its data, so the JSON is written elsewhere.
pub struct Capture {
    subscription: SubscriptionId,
    items: Vec<Item>,
}

/// Opens the subscription both the body of `GET /api/snapshot` and the live
/// stream start from: the members and newest lines of the first
/// conversations (a read-only body has no selection to prefer).
pub fn subscribe(state: &mut AppState) -> Option<SubscriptionId> {
    let scope = Scope {
        detail: state
            .conversations()
            .iter()
            .take(MAX_DETAIL_CONVERSATIONS)
            .map(|conversation| conversation.id)
            .collect(),
        lines: MAX_SYNC_LINES,
        ..Scope::default()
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
    let subscription = subscribe(state)?;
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
        encode(&chat, &sync)
    }
}

/// The JSON of the values a replica holds, within the response size cap.
/// The same text is the body of `GET /api/snapshot` and each `snapshot`
/// event of the live stream.
pub(crate) fn encode(chat: &ChatState, sync: &ChatStateSync) -> Result<Arc<[u8]>, io::Error> {
    if !sync.is_ready() {
        return Err(io::Error::other("the sync did not finish"));
    }
    let mut writer = BoundedWriter(Vec::new());
    serde_json::to_writer(&mut writer, &Snapshot::of(chat, sync.omitted()))?;
    Ok(writer.0.into())
}

#[derive(Serialize)]
struct Snapshot {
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
    members: Option<Vec<String>>,
    messages: Option<Vec<MessageView>>,
}

#[derive(Serialize)]
struct MessageView {
    time: String,
    sender: String,
    text: String,
    activity: bool,
    notice: bool,
    action: bool,
}

impl Snapshot {
    /// Copies display values only; credentials, paths, account metadata,
    /// native state and protocol types have no representation here.
    fn of(chat: &ChatState, omitted: Omitted) -> Self {
        Self {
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
                    members: chat.members(conversation.id).map(|members| {
                        members
                            .iter()
                            .map(|member| bounded(&member.label()))
                            .collect()
                    }),
                    messages: chat.lines(conversation.id).map(|lines| {
                        lines
                            .iter()
                            .map(|message| MessageView {
                                time: message.time.to_string(),
                                sender: bounded(&message.sender),
                                text: bounded(&message.text),
                                activity: message.activity,
                                notice: message.notice,
                                action: message.action,
                            })
                            .collect()
                    }),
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

fn bounded(value: &str) -> String {
    if value.len() <= MAX_FIELD_BYTES {
        return value.to_owned();
    }
    let mut end = MAX_FIELD_BYTES - '…'.len_utf8();
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &value[..end])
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
    let sub = subscribe(&mut state).unwrap();
    let mut chat = ChatState::default();
    let mut sync = ChatStateSync::default();
    assert!(encode(&chat, &sync).is_err());
    for item in poll(&mut state, sub, |_| String::new()).unwrap() {
        assert!(encode(&chat, &sync).is_err());
        sync.feed(&mut chat, sub, item);
    }
    assert!(encode(&chat, &sync).is_ok());
    sync.disconnected();
    assert!(encode(&chat, &sync).is_err());
}
