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
