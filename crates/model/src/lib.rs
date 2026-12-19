// SPDX-License-Identifier: MPL-2.0
//! Small, UI-independent domain types. These are not IRC wire types.

pub mod attachment;
pub mod display;
pub mod names;
pub mod phrase;
pub mod uri;

use std::{borrow::Cow, num::NonZeroU64, ops::Range};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NetworkId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConversationId(pub u32);

#[derive(Clone, Debug)]
pub struct Network {
    pub id: NetworkId,
    pub name: String,
}

/// What a conversation is, as far as the application and its presentation
/// need to know. Target syntax and case mapping stay with the protocol
/// adapter, which supplies the folded key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationKind {
    /// A shared conversation several people join (IRC: a channel).
    Channel,
    /// A one-to-one conversation. `peer_key` identifies the other person
    /// within the conversation's network, folded by the adapter (IRC: the
    /// RFC 1459 case-mapped nickname); it is never compared across networks.
    Private { peer_key: String },
}

/// Someone in a channel. The rank is kept apart from the nickname, so no
/// character of a nickname is ever read as a rank.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Member {
    pub nickname: String,
    /// Shown before the nickname: the symbol of the highest rank held.
    pub symbol: Option<char>,
    /// Listed with the operators: the highest rank held is above voice.
    pub operator: bool,
}

/// How one channel's member list changed because of an activity. The
/// adapter keeps the rules that decide it (names, ranks kept, size limits);
/// the activity and these changes travel together under one conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberChange {
    /// Joined with no rank.
    Joined { nickname: String },
    /// Left, named as the list had them.
    Left { nickname: String },
    /// Changed nickname; the rank stays with them.
    Renamed { from: String, to: String },
    /// Highest rank changed: how they are now listed.
    Role(Member),
}

impl Member {
    /// A member without a rank.
    pub fn plain(nickname: impl Into<String>) -> Self {
        Self {
            nickname: nickname.into(),
            symbol: None,
            operator: false,
        }
    }

    /// The entry as the member list shows it (`@alice`).
    pub fn label(&self) -> Cow<'_, str> {
        match self.symbol {
            Some(symbol) => Cow::Owned(format!("{symbol}{}", self.nickname)),
            None => Cow::Borrowed(&self.nickname),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Conversation {
    pub id: ConversationId,
    pub network: NetworkId,
    pub kind: ConversationKind,
    /// Display name, and for IRC the message target (channel name or the
    /// peer's current nickname).
    pub name: String,
    pub topic: String,
    pub messages: Vec<Message>,
    /// The participants of a joined channel, as the adapter last reported
    /// them; empty while not known.
    pub members: Vec<Member>,
    /// The settings in force on a joined channel as one short label, already
    /// in the source's notation (IRC: `+nt`, never with mode arguments).
    /// Presentation shows it as it is. `None` while not known, empty when
    /// nothing is set.
    pub mode_label: Option<String>,
    /// Grows whenever `name` or `messages` change, to a value no conversation
    /// had before, so a view of them can tell it must be rebuilt. 0 until the
    /// first change.
    pub revision: u64,
    /// Grows when the participant list changes, independently of log lines.
    pub members_revision: u64,
}

impl Conversation {
    pub fn is_private(&self) -> bool {
        matches!(self.kind, ConversationKind::Private { .. })
    }

    /// The folded key of a private conversation's peer.
    pub fn peer_key(&self) -> Option<&str> {
        match &self.kind {
            ConversationKind::Private { peer_key } => Some(peer_key),
            ConversationKind::Channel => None,
        }
    }
}

/// Local wall-clock time a message arrived, to the minute. Stored as a number
/// rather than text: logs keep thousands of messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeOfDay {
    minutes: u16,
}

impl TimeOfDay {
    pub fn new(hour: u8, minute: u8) -> Self {
        Self {
            minutes: u16::from(hour % 24) * 60 + u16::from(minute % 60),
        }
    }
}

impl std::fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:02}:{:02}", self.minutes / 60, self.minutes % 60)
    }
}

/// When a message happened according to its source, as milliseconds since
/// the Unix epoch (UTC). Only a source-supplied time is kept here (IRC:
/// server-time) in [`Message::timestamp`], so it can serve as a history
/// reference. Presentation uses [`TimeOfDay`] instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp {
    /// One more than the milliseconds, so `Option<Timestamp>` takes no more
    /// room than the number in every retained message.
    millis: NonZeroU64,
}

impl Timestamp {
    pub fn from_millis(millis: u64) -> Self {
        Self {
            millis: NonZeroU64::MIN.saturating_add(millis),
        }
    }

    pub fn as_millis(self) -> u64 {
        self.millis.get() - 1
    }

    /// `None` for instants before 1970 or beyond the representable range.
    pub fn from_system_time(time: std::time::SystemTime) -> Option<Self> {
        let millis = time.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
        Some(Self::from_millis(u64::try_from(millis).ok()?))
    }

    pub fn to_system_time(self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(self.as_millis())
    }
}

/// A message's identifier in its source protocol (IRC: the `msgid` tag),
/// opaque and compared exactly. It is only meaningful within the backend and
/// conversation it came from; it is never the application's identity for a
/// message, which is [`Message::sequence`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NativeMessageId(Box<str>);

impl NativeMessageId {
    /// Longest identifier kept. Real identifiers are short (IRC servers use
    /// 20–40 characters); a longer one is not retained.
    pub const MAX_BYTES: usize = 128;

    /// `None` when `id` is empty, too long, or contains anything but visible
    /// ASCII. Such an identifier is treated as absent rather than truncated,
    /// so it can never compare equal to a different message's.
    pub fn new(id: &str) -> Option<Self> {
        (!id.is_empty()
            && id.len() <= Self::MAX_BYTES
            && id.bytes().all(|byte| byte.is_ascii_graphic()))
        .then(|| Self(id.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The authenticated services account a message's sender was logged in to
/// when the message was sent (IRC: the `account` tag). It names an identity
/// only within the network the message came from; never compare accounts of
/// different networks. `None` means not logged in or not reported.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ServicesAccount(Box<Box<str>>);

impl ServicesAccount {
    /// Longest account name kept; a longer one is treated as absent.
    pub const MAX_BYTES: usize = 128;

    /// `None` for an empty name, the `*` placeholder ("not logged in" in
    /// other extensions), an over-long name, or one with whitespace or
    /// controls.
    ///
    /// The name is boxed twice on purpose: a thin pointer keeps
    /// `Option<ServicesAccount>` at 8 bytes in every retained message, and
    /// most messages have none.
    pub fn new(name: &str) -> Option<Self> {
        (!name.is_empty()
            && name != "*"
            && name.len() <= Self::MAX_BYTES
            && !name.chars().any(|ch| ch.is_whitespace() || ch.is_control()))
        .then(|| Self(Box::new(name.into())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Parts of a message's text found when it was added, such as highlights or
/// links, in text order.
///
/// Boxed for a thin pointer: an empty set is 8 bytes in every retained
/// message and allocates nothing, and most messages have none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spans<T>(Option<Box<Box<[T]>>>);

impl<T> Default for Spans<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> Spans<T> {
    pub fn new(spans: Vec<T>) -> Self {
        Self((!spans.is_empty()).then(|| Box::new(spans.into_boxed_slice())))
    }

    pub fn as_slice(&self) -> &[T] {
        self.0.as_deref().map_or(&[], |spans| spans)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}

/// Byte ranges of a message's text drawn in the highlight color.
pub type Highlights = Spans<Range<usize>>;

/// Web links in a message's text: each byte range with its parsed URL.
pub type Links = Spans<(Range<usize>, String)>;

/// How a message reached the client. Only live messages may notify or be
/// highlighted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Provenance {
    /// Delivered as it happened.
    #[default]
    Live,
    /// History the server or a bouncer sent by itself (playback on join,
    /// a history batch nobody asked for, a bouncer's own log replay).
    Replayed,
    /// History this client explicitly requested.
    Requested,
}

impl Provenance {
    /// Replayed or requested history rather than a live message.
    pub fn is_history(self) -> bool {
        self != Self::Live
    }
}

/// One retained timeline item, as the logs present it. Protocol adapters
/// fill it; nothing in it is a wire type.
#[derive(Clone, Debug)]
pub struct Message {
    /// Display-only local time of day: the source's time when it supplied
    /// one, otherwise the receipt time.
    pub time: TimeOfDay,
    /// The application's identity for this message, unique within the
    /// running app and never reused, and its order key: messages keep the
    /// order in which they were added (arrival order), which later lines
    /// never change. Logs are never re-sorted by [`Message::timestamp`].
    pub sequence: u64,
    /// The source's own time for this message (IRC: server-time), when it
    /// supplied a valid one.
    pub timestamp: Option<Timestamp>,
    /// The instant views that mix several conversations (the combined log)
    /// order this line by, then by [`Message::sequence`]: the source's time
    /// when it supplied one, but never later than the receipt time (a wrong
    /// clock must not pin a line at the end), otherwise the receipt time.
    pub ordered_at: Timestamp,
    /// The source's own identifier (IRC: `msgid`), when it supplied a
    /// usable one.
    pub native_id: Option<NativeMessageId>,
    /// The sender's services account when the message was sent, if the
    /// source reported one. Not shown in the log.
    pub account: Option<ServicesAccount>,
    pub sender: String,
    pub text: String,
    /// Byte ranges of `text` that mention us or contain a keyword, drawn in
    /// the highlight color. Decided once when the message arrives; empty
    /// for history, activity and our own messages.
    pub highlights: Highlights,
    /// The links in `text` (`app::links::find`), found when the text was
    /// set rather than on every draw.
    pub links: Links,
    pub activity: bool,
    /// An activity line the user should not miss, such as being kicked or
    /// refused entry to a channel; drawn in the warning color.
    pub alert: bool,
    /// Received as a NOTICE (the text also carries a `[NOTICE]` marker); drawn
    /// in the notice color.
    pub notice: bool,
    /// A `/me` action (IRC: CTCP ACTION). `text` holds only the action's own
    /// text (`waves`); the log draws it as `* alice waves`. Decided once when
    /// the message arrives.
    pub action: bool,
    pub provenance: Provenance,
    /// Our own message the server rejected or never confirmed. Only set
    /// when the source confirms sends (IRC: `echo-message`).
    pub delivery_failed: bool,
}

impl Message {
    /// History replayed by a server or bouncer, or requested by us; never
    /// highlighted or notified.
    pub fn is_history(&self) -> bool {
        self.provenance.is_history()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_of_day_formats_with_two_digit_fields() {
        assert_eq!(TimeOfDay::new(9, 5).to_string(), "09:05");
        assert_eq!(TimeOfDay::new(23, 59).to_string(), "23:59");
    }

    #[test]
    fn timestamps_round_trip_milliseconds_and_reject_pre_epoch_times() {
        use std::time::{Duration, UNIX_EPOCH};
        let time = UNIX_EPOCH + Duration::from_millis(1_319_042_451_620);
        let stamp = Timestamp::from_system_time(time).unwrap();
        assert_eq!(stamp.as_millis(), 1_319_042_451_620);
        assert_eq!(stamp.to_system_time(), time);
        // Sub-millisecond precision is not kept.
        let finer = time + Duration::from_micros(700);
        assert_eq!(Timestamp::from_system_time(finer), Some(stamp));
        assert_eq!(
            Timestamp::from_system_time(UNIX_EPOCH).unwrap().as_millis(),
            0
        );
        assert!(Timestamp::from_system_time(UNIX_EPOCH - Duration::from_secs(1)).is_none());
    }

    #[test]
    fn services_accounts_are_bounded_single_tokens() {
        assert_eq!(ServicesAccount::new("alice").unwrap().as_str(), "alice");
        assert!(ServicesAccount::new("").is_none());
        assert!(ServicesAccount::new("*").is_none());
        assert!(ServicesAccount::new("a b").is_none());
        assert!(ServicesAccount::new(&"a".repeat(129)).is_none());
        assert!(ServicesAccount::new(&"a".repeat(128)).is_some());
    }

    #[test]
    fn native_ids_are_opaque_bounded_visible_ascii() {
        assert_eq!(
            NativeMessageId::new("01K6ABCDEF").map(|id| id.as_str().to_owned()),
            Some("01K6ABCDEF".into())
        );
        // Case matters; identifiers are compared exactly.
        assert_ne!(NativeMessageId::new("abc"), NativeMessageId::new("ABC"));
        let longest = "x".repeat(NativeMessageId::MAX_BYTES);
        assert!(NativeMessageId::new(&longest).is_some());
        for unusable in [
            String::new(),
            format!("{longest}x"),
            "has space".into(),
            "tab\tx".into(),
            "caf\u{e9}".into(),
            "bad\u{FFFD}".into(),
            "nul\0".into(),
        ] {
            assert!(NativeMessageId::new(&unusable).is_none(), "{unusable:?}");
        }
    }

    #[test]
    fn provenance_separates_live_messages_from_both_kinds_of_history() {
        assert!(!Provenance::Live.is_history());
        assert!(Provenance::Replayed.is_history());
        assert!(Provenance::Requested.is_history());
        assert_eq!(Provenance::default(), Provenance::Live);
    }

    #[test]
    fn retained_message_size_stays_bounded() {
        // 64 bytes before timestamps and native IDs were retained, 96 with
        // them, 104 with the services account, 112 with the highlights and
        // 120 with the links (one thin pointer each); the texts, ranges and
        // URLs live on the heap only when present.
        println!("size_of::<Message>() = {}", std::mem::size_of::<Message>());
        assert!(std::mem::size_of::<Message>() <= 120);
    }
}
