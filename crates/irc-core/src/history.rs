// SPDX-License-Identifier: MPL-2.0
//! Channel history requested with IRCv3 `draft/chathistory` (opt-in per
//! server, experimental).
//!
//! Two kinds of request share one bounded queue and one outstanding slot:
//!
//! - when we join a channel, `CHATHISTORY LATEST <channel> * <limit>` asks
//!   for its latest lines (recent history);
//! - when we join a channel again after a reconnect and the application
//!   knows the newest message it received before the link dropped
//!   ([`HistoryResume`]), `CHATHISTORY LATEST <channel> <reference>
//!   <limit>` asks only for what came after it (reconnect gap recovery);
//! - when the user scrolls to the top of a channel's log, the application
//!   asks for one older page, `CHATHISTORY BEFORE <channel> <reference>
//!   <limit>`, where the reference is the oldest message it holds (see
//!   [`MessageReference`]).
//!
//! - once per connection, `CHATHISTORY TARGETS <from> <to> <limit>` asks which
//!   conversations had messages in the time since the previous connection
//!   ended (direct messages the server kept while we were away). Each
//!   direct-message target it names gets the same `LATEST` request as a
//!   joined channel, with the peer's nickname as target. Channel targets are
//!   ignored: joined channels ask for their own history on join.
//!
//! Requests go out one at a time, so joining many channels does not burst
//! commands. The reply is a `chathistory` batch whose single parameter is
//! the channel; every line in it (and in batches nested inside it) is
//! consumed here, never treated as live traffic, and its PRIVMSG/NOTICE
//! lines are handed on as they arrive ([`Observed::Message`], at most
//! [`MAX_HISTORY_LINES`] per reply), so a slow reply shows what it has.
//! What is known only at the end (the beginning of history, lines possibly
//! missing, a failure) is reported once in [`Finished`]. A batch that never
//! ends, `FAIL CHATHISTORY` or a timeout ends the request as a failure and
//! keeps the lines already handed on; everything lives in the connection's
//! worker, so a reconnect starts empty and cannot receive an old
//! connection's answer. Every older-page request ends in exactly one
//! [`Finished`] (lines, the beginning of history, or a failure), so the
//! application never waits for an answer that cannot come. The lines come
//! in the server's order, which need not be chronological; the application
//! orders them (see `spec/architecture.md`).
//!
//! Only negotiated `batch` makes a reply recognizable, so the capability is
//! requested only after `batch` is acknowledged (see `cap`). The
//! specification also allows replies without batches; this client does not
//! use that form.

use std::{collections::VecDeque, time::Duration, time::SystemTime};

use irc::proto::{Command as IrcCommand, Message as IrcMessage, Prefix, Response};
use tokio::time::Instant;

use cayenchat_model::names::CaseMapping;
use encoding_rs::Encoding;

use crate::isupport::ChanTypes;
use crate::tags;

/// Lines asked for per request. The server's `CHATHISTORY` limit lowers it;
/// this client never asks for more.
pub const HISTORY_LIMIT: usize = 50;
/// Lines kept from one reply. Servers MAY return more than asked for; the
/// rest is dropped.
pub const MAX_HISTORY_LINES: usize = 100;
/// Requests waiting to be sent. Joining more channels at once skips the
/// rest; an older page asked for while it is full fails at once.
const MAX_QUEUED: usize = 64;
/// Direct-message targets asked history for after one `TARGETS` reply.
const MAX_DISCOVERED: usize = 16;
/// Entries kept from one `TARGETS` reply (servers may return more than
/// asked for).
const MAX_TARGET_ENTRIES: usize = 64;
/// The batch type of a `TARGETS` reply, as irc-proto spells it.
const TARGETS_BATCH: &str = "DRAFT/CHATHISTORY-TARGETS";
/// A request without a reply is given up after this long, and the next one
/// is sent.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// Abandoned requests whose late reply is still swallowed.
const MAX_ABANDONED: usize = 8;
/// Nested batches followed inside one reply.
const MAX_NESTED: usize = 16;
/// Longest msgid used as a reference; longer ones are not kept by the
/// application either (`model::NativeMessageId`).
const MAX_MSGID_BYTES: usize = 128;
/// The reply tag saying no older (for BEFORE) messages remain.
const END_TAG: &str = "draft/chathistory-end";
/// Channels a connection may resume; more than a network can have
/// conversations.
const MAX_RESUME: usize = 1024;
/// How far a timestamp reference for gap recovery reaches back, for clock
/// skew between the servers of a network (the specification suggests 1 to
/// 10 s). The lines this repeats are already shown and dropped as
/// duplicates.
const RESUME_SKEW: Duration = Duration::from_secs(5);

/// One line of requested history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryMessage {
    pub sender: String,
    pub text: String,
    pub notice: bool,
    pub server_time: Option<SystemTime>,
    pub msgid: Option<String>,
    /// The sender's services account (`account-tag`), when reported.
    pub account: Option<String>,
}

/// A message the application holds, as a CHATHISTORY reference: its
/// `msgid` and its server time, whichever it has. The connection picks the
/// type the server accepts (`MSGREFTYPES`), preferring msgid because it is
/// exact; a timestamp reference skips other messages of the same
/// millisecond.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageReference {
    pub msgid: Option<String>,
    pub time: Option<SystemTime>,
}

/// Where a channel's log stopped when the previous connection ended: the
/// newest message received from the server before the link dropped. On
/// this connection our JOIN of `channel` asks only for what came after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryResume {
    pub channel: String,
    pub after: MessageReference,
}

/// How an older-page request ended ([`crate::Event::OlderChannelHistory`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OlderHistoryStatus {
    /// Lines arrived and the server did not say they were the oldest.
    More,
    /// The server has nothing older: an empty reply, or one marked
    /// `draft/chathistory-end`.
    Beginning,
    /// Nothing can be said: the request failed, timed out, could not be
    /// sent, or the capability went away.
    Failed,
}

/// What a request asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    /// The latest lines, on join.
    Latest,
    /// The latest lines after a reference, on the first join after a
    /// reconnect.
    Resume,
    /// One page before a reference, for the application's request
    /// `request`.
    Before { request: u64 },
    /// Which conversations had messages between `from` and `to`.
    Targets { from: SystemTime, to: SystemTime },
}

/// One conversation named by a `TARGETS` reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryTarget {
    pub name: String,
    pub latest: SystemTime,
}

/// A request that ended.
#[derive(Debug, PartialEq)]
pub(crate) struct Finished {
    pub channel: String,
    pub page: Page,
    /// How many lines of the reply were kept and streamed
    /// ([`Observed::Message`]) before it ended.
    pub lines: usize,
    /// How many entries a `TARGETS` reply had that were kept.
    pub targets: usize,
    /// The reply said nothing older remains (BEFORE only).
    pub end: bool,
    /// A resumed request whose reply reached its limit without the end
    /// tag: lines between the reference and the oldest one returned may be
    /// missing.
    pub incomplete: bool,
    /// The request failed or was given up. Lines streamed before that stay
    /// shown.
    pub failed: bool,
    pub note: Option<String>,
}

impl Finished {
    fn failed(channel: String, page: Page, note: Option<String>) -> Self {
        Self {
            channel,
            page,
            lines: 0,
            targets: 0,
            end: false,
            incomplete: false,
            failed: true,
            note,
        }
    }

    /// An older-page request that cannot be sent on this connection.
    pub(crate) fn failed_older(channel: String, request: u64) -> Self {
        let note = format!("Older history for {channel} is not available on this connection.");
        Self::failed(channel, Page::Before { request }, Some(note))
    }

    /// The status reported for an older page.
    pub(crate) fn older_status(&self) -> OlderHistoryStatus {
        if self.failed {
            OlderHistoryStatus::Failed
        } else if self.end || self.lines == 0 {
            OlderHistoryStatus::Beginning
        } else {
            OlderHistoryStatus::More
        }
    }
}

/// A line of a reply that arrived while its request is still being
/// answered.
#[derive(Debug, PartialEq)]
pub(crate) struct Streamed {
    pub channel: String,
    pub page: Page,
    pub message: HistoryMessage,
}

/// What [`HistoryRequests::observe`] did with an incoming line.
#[derive(Debug, PartialEq)]
pub(crate) enum Observed {
    /// Not part of a history reply; process it as usual.
    Unrelated,
    /// Part of a reply; nothing else may see it.
    Consumed,
    /// A message line of a reply, to be shown at once; the request ends
    /// later in [`Observed::Finished`].
    Message(Streamed),
    /// A request ended: its lines (possibly none), or a failure.
    Finished(Finished),
}

#[derive(Debug)]
struct Queued {
    channel: String,
    page: Page,
    /// The command's arguments after `CHATHISTORY <subcommand> <channel>`.
    selector: String,
    limit: usize,
}

#[derive(Debug)]
struct Outstanding {
    channel: String,
    page: Page,
    sent: Instant,
    /// The reply batch's reference once it opened.
    reference: Option<String>,
    /// The reply batch carried `draft/chathistory-end`.
    end: bool,
    /// Lines asked for.
    limit: usize,
    nested: Vec<String>,
    /// A reply nested past the tracking bound is consumed fail-closed until
    /// its root batch ends, so deeper lines cannot escape as live traffic.
    nested_overflowed: bool,
    /// Lines streamed so far (at most [`MAX_HISTORY_LINES`]).
    kept: usize,
    targets: Vec<HistoryTarget>,
    dropped: usize,
}

/// Which reference types the server accepts (`MSGREFTYPES`). Without the
/// token a server supports both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReferenceTypes {
    msgid: bool,
    timestamp: bool,
}

impl Default for ReferenceTypes {
    fn default() -> Self {
        Self {
            msgid: true,
            timestamp: true,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct HistoryRequests {
    /// The server's `CHATHISTORY` ISUPPORT value; 0 or absent means none.
    server_limit: Option<usize>,
    reference_types: ReferenceTypes,
    queue: VecDeque<Queued>,
    outstanding: Option<Outstanding>,
    /// Channels whose first join resumes after a reference; each entry is
    /// used (or dropped) by that join.
    resume: Vec<HistoryResume>,
    /// Channels of abandoned requests: a late reply is swallowed, not shown
    /// as live or as another request's reply.
    abandoned: VecDeque<String>,
    /// A late reply being swallowed, and its nested batches.
    discarding: Vec<String>,
    /// The connection's encoding when it is not UTF-8: a server that folds
    /// the bytes of a name in that encoding returns a target that the
    /// decoded name only matches through the same bytes.
    wire: Option<&'static Encoding>,
}

impl HistoryRequests {
    /// Reads the connection's encoding (a WHATWG label); UTF-8 and unknown
    /// labels need no wire-side comparison.
    pub(crate) fn with_wire_encoding(mut self, label: &str) -> Self {
        self.wire = irc::proto::charsets::Charset::for_label(label)
            .map(|charset| charset.encoding)
            .filter(|e| *e != encoding_rs::UTF_8);
        self
    }

    /// Whether `target`, as decoded from a reply's `BATCH` line, is
    /// `channel` as the server would return it. Some servers (soju) fold
    /// the case of the encoded bytes of a name, which breaks the escapes
    /// and double-byte codes of ISO-2022-JP: the decoded target is then
    /// not the name in any case. So the name is encoded, folded byte by
    /// byte and decoded again, which gives the same text for the same
    /// bytes. Only for names that are not ASCII, where the plain
    /// comparison cannot apply.
    fn same_on_wire(&self, mapping: CaseMapping, channel: &str, target: &str) -> bool {
        let Some(encoding) = self.wire else {
            return false;
        };
        if channel.is_ascii() {
            return false;
        }
        let (bytes, _, unmappable) = encoding.encode(channel);
        if unmappable {
            return false;
        }
        // Letters only, or the connection's mapping with `[]\~` too: the
        // server's own folding is not known for bytes of the encoding.
        [CaseMapping::Ascii, mapping].into_iter().any(|mapping| {
            let folded: Vec<u8> = bytes
                .iter()
                .map(|&byte| match byte {
                    0x00..=0x7f => mapping.fold_char(char::from(byte)) as u8,
                    _ => byte,
                })
                .collect();
            encoding.decode_without_bom_handling(&folded).0 == target
        })
    }

    /// Whether `target` of a reply's `BATCH` line names `channel`.
    fn names(&self, mapping: CaseMapping, channel: &str, target: &str) -> bool {
        mapping.same(channel, target) || self.same_on_wire(mapping, channel, target)
    }

    /// Requests for a connection that resumes `resume` (at most
    /// [`MAX_RESUME`] channels).
    pub(crate) fn with_resume(mut resume: Vec<HistoryResume>) -> Self {
        resume.truncate(MAX_RESUME);
        Self {
            resume,
            ..Self::default()
        }
    }

    /// Reads `CHATHISTORY=<n>` and `MSGREFTYPES=<types>` (and their
    /// removal) from RPL_ISUPPORT.
    pub(crate) fn isupport(&mut self, message: &IrcMessage) {
        for token in crate::isupport_tokens(message).into_iter().flatten() {
            if token.eq_ignore_ascii_case("-CHATHISTORY") {
                self.server_limit = None;
            } else if token.eq_ignore_ascii_case("-MSGREFTYPES") {
                self.reference_types = ReferenceTypes::default();
            } else if let Some((name, value)) = token.split_once('=') {
                if name.eq_ignore_ascii_case("CHATHISTORY") {
                    self.server_limit = value.parse().ok();
                } else if name.eq_ignore_ascii_case("MSGREFTYPES") {
                    // Unknown types are ignored; a list naming none of ours
                    // leaves no usable reference.
                    let listed = |kind: &str| value.split(',').any(|item| item == kind);
                    self.reference_types = ReferenceTypes {
                        msgid: listed("msgid"),
                        timestamp: listed("timestamp"),
                    };
                }
            }
        }
    }

    /// Lines to ask for: our own limit, lowered by the server's.
    pub(crate) fn limit(&self) -> usize {
        match self.server_limit {
            Some(limit) if limit > 0 => limit.min(HISTORY_LIMIT),
            _ => HISTORY_LIMIT,
        }
    }

    /// The `msgid=` or `timestamp=` selector for `reference`, preferring
    /// msgid, within what the server accepts.
    fn selector(&self, reference: &MessageReference) -> Option<String> {
        let msgid = reference.msgid.as_deref().filter(|id| {
            !id.is_empty()
                && id.len() <= MAX_MSGID_BYTES
                && id.bytes().all(|b| b.is_ascii_graphic())
        });
        if self.reference_types.msgid
            && let Some(id) = msgid
        {
            return Some(format!("msgid={id}"));
        }
        if self.reference_types.timestamp
            && let Some(time) = reference.time
        {
            return Some(format!("timestamp={}", tags::format_server_time(time)));
        }
        None
    }

    /// Queues a request for `channel`'s latest lines, unless one is already
    /// queued or being answered. The first join of a channel this
    /// connection resumes asks only for the lines after its reference, when
    /// the server accepts one of its reference types; otherwise, and on
    /// later joins, for the latest lines. Returns a note when the queue is
    /// full.
    pub(crate) fn enqueue(&mut self, mapping: CaseMapping, channel: &str) -> Option<String> {
        let latest = |name: &str, page: &Page| {
            matches!(page, Page::Latest | Page::Resume) && mapping.same(name, channel)
        };
        if self
            .queue
            .iter()
            .any(|queued| latest(&queued.channel, &queued.page))
            || self
                .outstanding
                .as_ref()
                .is_some_and(|o| latest(&o.channel, &o.page))
        {
            return None;
        }
        if self.queue.len() >= MAX_QUEUED {
            return Some(format!(
                "History for {channel} was not requested: {MAX_QUEUED} requests are already waiting."
            ));
        }
        let resume = self
            .resume
            .iter()
            .position(|resume| mapping.same(&resume.channel, channel))
            .map(|index| self.resume.swap_remove(index));
        let resumed = resume.and_then(|resume| {
            let mut after = resume.after;
            after.time = after.time.map(|time| {
                time.checked_sub(RESUME_SKEW)
                    .unwrap_or(std::time::UNIX_EPOCH)
            });
            self.selector(&after)
        });
        let (page, selector) = match resumed {
            Some(selector) => (Page::Resume, selector),
            None => (Page::Latest, "*".into()),
        };
        self.queue.push_back(Queued {
            channel: channel.to_owned(),
            page,
            selector,
            // Lowered to the server's limit when sent.
            limit: HISTORY_LIMIT,
        });
        None
    }

    /// Queues one `TARGETS` request for the conversations with messages
    /// since `since` (the previous connection's end, or a day back), ahead
    /// of everything else. At most once per connection: the caller decides.
    pub(crate) fn enqueue_targets(&mut self, since: SystemTime, now: SystemTime) {
        if self.queue.len() >= MAX_QUEUED {
            return;
        }
        self.queue.push_front(Queued {
            channel: "*".into(),
            page: Page::Targets {
                from: since.min(now),
                // Servers store their own clock; leave room for skew.
                to: now + Duration::from_secs(300),
            },
            selector: String::new(),
            limit: MAX_DISCOVERED,
        });
    }

    /// The direct-message peers worth asking history for: nicknames only
    /// (joined channels ask on join), each once whatever its case, the
    /// newest first, at most [`MAX_DISCOVERED`].
    pub(crate) fn direct_targets(mapping: CaseMapping, targets: &[HistoryTarget]) -> Vec<String> {
        let mut peers: Vec<&HistoryTarget> = targets
            .iter()
            .filter(|target| {
                !crate::valid_channel(&target.name)
                    && crate::valid_nickname(&target.name)
                    && !target.name.contains(['!', '@'])
            })
            .collect();
        peers.sort_by_key(|target| std::cmp::Reverse(target.latest));
        let mut names: Vec<String> = Vec::new();
        for target in peers {
            if names.len() == MAX_DISCOVERED {
                break;
            }
            if !names
                .iter()
                .any(|name| crate::text::same_nickname(mapping, name, &target.name))
            {
                names.push(target.name.clone());
            }
        }
        names
    }

    /// A resumed request failed: the channel still gets its latest lines,
    /// as on any join, unless the queue is full.
    fn fall_back(&mut self, finished: &Finished) {
        if finished.page == Page::Resume && self.queue.len() < MAX_QUEUED {
            self.queue.push_back(Queued {
                channel: finished.channel.clone(),
                page: Page::Latest,
                selector: "*".into(),
                limit: HISTORY_LIMIT,
            });
        }
    }

    /// Queues the application's request `request` for up to `limit` lines of
    /// `channel` before `reference`. It goes ahead of queued recent-history
    /// requests, because the user is waiting for it. A request that cannot
    /// be queued ends at once.
    pub(crate) fn enqueue_older(
        &mut self,
        mapping: CaseMapping,
        channel: &str,
        request: u64,
        reference: &MessageReference,
        limit: usize,
    ) -> Result<(), Finished> {
        let page = Page::Before { request };
        let fail = |note: String| Finished::failed(channel.to_owned(), page.clone(), Some(note));
        let Some(selector) = self.selector(reference) else {
            return Err(fail(format!(
                "Older history for {channel} was not requested: the server accepts no reference this client has."
            )));
        };
        let older = |name: &str, page: &Page| {
            matches!(page, Page::Before { .. }) && mapping.same(name, channel)
        };
        if self
            .queue
            .iter()
            .any(|queued| older(&queued.channel, &queued.page))
            || self
                .outstanding
                .as_ref()
                .is_some_and(|o| older(&o.channel, &o.page))
        {
            return Err(fail(format!(
                "Older history for {channel} is already being requested."
            )));
        }
        if self.queue.len() >= MAX_QUEUED {
            return Err(fail(format!(
                "Older history for {channel} was not requested: {MAX_QUEUED} requests are already waiting."
            )));
        }
        self.queue.push_front(Queued {
            channel: channel.to_owned(),
            page,
            selector,
            limit: limit.max(1),
        });
        Ok(())
    }

    /// Drops queued requests for a channel we left. Older-page requests
    /// among them end as failures.
    pub(crate) fn forget(&mut self, mapping: CaseMapping, channel: &str) -> Vec<Finished> {
        let mut ended = Vec::new();
        self.queue.retain(|queued| {
            if !mapping.same(&queued.channel, channel) {
                return true;
            }
            if let Page::Before { .. } = queued.page {
                ended.push(Finished::failed(
                    queued.channel.clone(),
                    queued.page.clone(),
                    None,
                ));
            }
            false
        });
        ended
    }

    /// The next request when none is being answered.
    pub(crate) fn next_request(&mut self, now: Instant) -> Option<(String, Page, IrcCommand)> {
        if self.outstanding.is_some() {
            return None;
        }
        let queued = self.queue.pop_front()?;
        let limit = queued.limit.min(self.limit());
        let command = match &queued.page {
            Page::Targets { from, to } => IrcCommand::Raw(
                "CHATHISTORY".into(),
                vec![
                    "TARGETS".into(),
                    format!("timestamp={}", tags::format_server_time(*from)),
                    format!("timestamp={}", tags::format_server_time(*to)),
                    limit.to_string(),
                ],
            ),
            page => IrcCommand::Raw(
                "CHATHISTORY".into(),
                vec![
                    if matches!(page, Page::Before { .. }) {
                        "BEFORE"
                    } else {
                        "LATEST"
                    }
                    .into(),
                    queued.channel.clone(),
                    queued.selector,
                    limit.to_string(),
                ],
            ),
        };
        self.outstanding = Some(Outstanding {
            channel: queued.channel.clone(),
            page: queued.page.clone(),
            sent: now,
            reference: None,
            end: false,
            limit,
            nested: Vec::new(),
            nested_overflowed: false,
            kept: 0,
            targets: Vec::new(),
            dropped: 0,
        });
        Some((queued.channel, queued.page, command))
    }

    /// When the outstanding request times out; no timer runs otherwise.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.outstanding
            .as_ref()
            .map(|outstanding| outstanding.sent + RESPONSE_TIMEOUT)
    }

    /// Gives up the outstanding request if it timed out.
    pub(crate) fn tick(&mut self, now: Instant) -> Option<Observed> {
        let outstanding = self.outstanding.as_ref()?;
        if now < outstanding.sent + RESPONSE_TIMEOUT {
            return None;
        }
        let outstanding = self.outstanding.take()?;
        if let Some(reference) = outstanding.reference.clone() {
            // The reply already started: swallow the rest of its batch.
            self.discarding.push(reference);
            self.discarding.extend(outstanding.nested.iter().cloned());
        } else {
            if self.abandoned.len() >= MAX_ABANDONED {
                self.abandoned.pop_front();
            }
            self.abandoned.push_back(outstanding.channel.clone());
        }
        let kept = outstanding.kept;
        let note = if kept > 0 {
            format!(
                "History for {} did not end within {} s; the {kept} lines received stay shown.",
                outstanding.channel,
                RESPONSE_TIMEOUT.as_secs()
            )
        } else {
            format!(
                "History for {} was not answered within {} s.",
                outstanding.channel,
                RESPONSE_TIMEOUT.as_secs()
            )
        };
        let mut finished = Finished::failed(outstanding.channel, outstanding.page, Some(note));
        finished.lines = kept;
        self.fall_back(&finished);
        Some(Observed::Finished(finished))
    }

    /// The capability went away: nothing is requested any more. Returns the
    /// requests that end without lines: the one being answered and every
    /// queued older-page request.
    pub(crate) fn reset(&mut self) -> Vec<Finished> {
        let mut ended: Vec<Finished> = self
            .outstanding
            .take()
            .map(|o| Finished::failed(o.channel, o.page, None))
            .into_iter()
            .collect();
        ended.extend(self.queue.drain(..).filter_map(|queued| {
            matches!(queued.page, Page::Before { .. })
                .then(|| Finished::failed(queued.channel, queued.page, None))
        }));
        // Resume entries not used yet stay: a channel joined later on this
        // connection is still the one that was cut off.
        *self = Self {
            server_limit: self.server_limit,
            reference_types: self.reference_types,
            wire: self.wire,
            resume: std::mem::take(&mut self.resume),
            ..Self::default()
        };
        ended
    }

    /// `observe_with` for a connection that negotiated `server-time`.
    #[cfg(test)]
    pub(crate) fn observe(&mut self, message: &IrcMessage) -> Observed {
        self.observe_with(message, CaseMapping::default(), true)
    }

    /// `server_time` is whether `server-time` is enabled on this
    /// connection: only then is a reply line's `time` tag trusted, as for
    /// live lines.
    pub(crate) fn observe_with(
        &mut self,
        message: &IrcMessage,
        mapping: CaseMapping,
        server_time: bool,
    ) -> Observed {
        let batch_tag = tags::tag_value(message, "batch");
        // Past the nesting limit the reply's deeper batches are not tracked:
        // swallow every line (BATCH open and close included) that hangs off
        // one. A line is let through when the batch it belongs to (the batch a
        // BATCH close ends, otherwise its batch tag) is the root, a tracked
        // batch or a discarded reply, so the root close still finishes the
        // reply even when it carries a batch tag.
        if let (Some(outstanding), Some(parent)) = (&self.outstanding, batch_tag)
            && outstanding.nested_overflowed
        {
            let closed = match &message.command {
                IrcCommand::BATCH(reference, ..) => reference.strip_prefix('-'),
                _ => None,
            };
            let known = |reference: &str| {
                outstanding.reference.as_deref() == Some(reference)
                    || outstanding.nested.iter().any(|open| open == reference)
                    || self.discarding.iter().any(|open| open == reference)
            };
            if !known(closed.unwrap_or(parent)) {
                return Observed::Consumed;
            }
        }
        if let IrcCommand::BATCH(reference, kind, params) = &message.command {
            return self.observe_batch(
                mapping,
                reference,
                kind.as_ref().map(|k| k.to_str()),
                params,
                batch_tag,
                tags::has_tag(message, END_TAG),
            );
        }
        if let Some(reference) = batch_tag
            && self.discarding.iter().any(|open| open == reference)
        {
            return Observed::Consumed;
        }
        let Some(outstanding) = self.outstanding.as_mut() else {
            return Observed::Unrelated;
        };
        if let Some(reference) = batch_tag
            && (outstanding.reference.as_deref() == Some(reference)
                || outstanding.nested.iter().any(|open| open == reference))
        {
            if let Page::Targets { .. } = outstanding.page {
                if let Some(target) = target_line(message)
                    && outstanding.targets.len() < MAX_TARGET_ENTRIES
                {
                    outstanding.targets.push(target);
                }
                return Observed::Consumed;
            }
            // Without event-playback only PRIVMSG and NOTICE may appear;
            // anything else is dropped rather than applied as live state.
            if let Some(line) = history_line(message, &outstanding.channel, mapping, server_time) {
                if outstanding.kept < MAX_HISTORY_LINES {
                    outstanding.kept += 1;
                    return Observed::Message(Streamed {
                        channel: outstanding.channel.clone(),
                        page: outstanding.page.clone(),
                        message: line,
                    });
                }
                outstanding.dropped += 1;
            }
            return Observed::Consumed;
        }
        if outstanding.reference.is_none()
            && let Some(note) = failure(message, &outstanding.channel)
        {
            let outstanding = self.outstanding.take().expect("outstanding request");
            let note = if matches!(outstanding.page, Page::Targets { .. }) {
                note.replacen("History for *", "History targets", 1)
            } else {
                note
            };
            let finished = Finished::failed(outstanding.channel, outstanding.page, Some(note));
            self.fall_back(&finished);
            return Observed::Finished(finished);
        }
        Observed::Unrelated
    }

    fn observe_batch(
        &mut self,
        mapping: CaseMapping,
        reference: &str,
        kind: Option<&str>,
        params: &Option<Vec<String>>,
        parent: Option<&str>,
        end: bool,
    ) -> Observed {
        if let Some(reference) = reference.strip_prefix('-') {
            if let Some(index) = self.discarding.iter().position(|open| open == reference) {
                self.discarding.remove(index);
                return Observed::Consumed;
            }
            let Some(outstanding) = self.outstanding.as_mut() else {
                return Observed::Unrelated;
            };
            if let Some(index) = outstanding.nested.iter().position(|open| open == reference) {
                outstanding.nested.remove(index);
                return Observed::Consumed;
            }
            if outstanding.reference.as_deref() != Some(reference) {
                return Observed::Unrelated;
            }
            let outstanding = self.outstanding.take().expect("outstanding request");
            let note = (outstanding.dropped > 0).then(|| {
                format!(
                    "History for {} had {} more lines than kept ({MAX_HISTORY_LINES}).",
                    outstanding.channel, outstanding.dropped
                )
            });
            let mut note = note;
            if matches!(outstanding.page, Page::Targets { .. }) {
                // Each direct-message peer asks for its latest lines like a
                // joined channel; the caller sends them one at a time.
                let peers = Self::direct_targets(mapping, &outstanding.targets);
                for peer in &peers {
                    if let Some(full) = self.enqueue(mapping, peer) {
                        note = Some(full);
                        break;
                    }
                }
                note = note.or_else(|| {
                    Some(format!(
                        "History targets: {} direct-message conversation(s) asked for history.",
                        peers.len()
                    ))
                });
            }
            let incomplete = outstanding.page == Page::Resume
                && !outstanding.end
                && outstanding.kept + outstanding.dropped >= outstanding.limit;
            return Observed::Finished(Finished {
                channel: outstanding.channel,
                page: outstanding.page,
                lines: outstanding.kept,
                targets: outstanding.targets.len(),
                end: outstanding.end,
                incomplete,
                failed: false,
                note,
            });
        }
        let Some(reference) = reference.strip_prefix('+') else {
            return Observed::Unrelated;
        };
        if !tags::followed_batch(reference) {
            return Observed::Unrelated;
        }
        // A batch inside a reply belongs to it.
        if let Some(parent) = parent {
            if self.discarding.iter().any(|open| open == parent) {
                if self.discarding.len() < MAX_NESTED + 1 {
                    self.discarding.push(reference.to_owned());
                }
                return Observed::Consumed;
            }
            if let Some(outstanding) = self.outstanding.as_mut()
                && (outstanding.reference.as_deref() == Some(parent)
                    || outstanding.nested.iter().any(|open| open == parent))
            {
                if outstanding.nested.len() < MAX_NESTED {
                    outstanding.nested.push(reference.to_owned());
                } else {
                    outstanding.nested_overflowed = true;
                }
                return Observed::Consumed;
            }
        }
        // irc-proto upper-cases batch types. A TARGETS reply's batch has no
        // target parameter.
        if kind == Some(TARGETS_BATCH) {
            if let Some(outstanding) = self.outstanding.as_mut()
                && outstanding.reference.is_none()
                && matches!(outstanding.page, Page::Targets { .. })
            {
                outstanding.reference = Some(reference.to_owned());
                return Observed::Consumed;
            }
            return Observed::Unrelated;
        }
        if kind != Some("CHATHISTORY") {
            return Observed::Unrelated;
        }
        let Some(target) = params.as_ref().and_then(|params| params.first()) else {
            return Observed::Unrelated;
        };
        if self
            .outstanding
            .as_ref()
            .is_some_and(|o| o.reference.is_none() && self.names(mapping, &o.channel, target))
        {
            let outstanding = self.outstanding.as_mut().expect("outstanding request");
            outstanding.reference = Some(reference.to_owned());
            outstanding.end = end;
            return Observed::Consumed;
        }
        if let Some(index) = self
            .abandoned
            .iter()
            .position(|channel| self.names(mapping, channel, target))
        {
            self.abandoned.remove(index);
            self.discarding.push(reference.to_owned());
            return Observed::Consumed;
        }
        // Someone else's history batch (bouncer playback): replay handling.
        Observed::Unrelated
    }
}

/// One `CHATHISTORY TARGETS <target> <timestamp>` line of a reply.
fn target_line(message: &IrcMessage) -> Option<HistoryTarget> {
    let IrcCommand::Raw(verb, args) = &message.command else {
        return None;
    };
    if !verb.eq_ignore_ascii_case("CHATHISTORY") {
        return None;
    }
    let [subcommand, name, latest, ..] = args.as_slice() else {
        return None;
    };
    if !subcommand.eq_ignore_ascii_case("TARGETS") || name.is_empty() || name.len() > 64 {
        return None;
    }
    Some(HistoryTarget {
        name: name.clone(),
        latest: tags::parse_server_time(latest)?,
    })
}

/// A PRIVMSG or NOTICE in a reply about `channel` (a channel, or a peer's
/// nickname for a direct-message conversation).
fn history_line(
    message: &IrcMessage,
    channel: &str,
    mapping: CaseMapping,
    server_time: bool,
) -> Option<HistoryMessage> {
    let (target, text, notice) = match &message.command {
        IrcCommand::PRIVMSG(target, text) => (target, text, false),
        IrcCommand::NOTICE(target, text) => (target, text, true),
        _ => return None,
    };
    if ChanTypes::ALL.is_channel(channel) {
        if !mapping.same(target, channel) {
            return None;
        }
    } else {
        // A conversation with `channel`: they wrote to us (the target is
        // us, whoever we are) or we wrote to them.
        let from_peer = matches!(&message.prefix,
            Some(Prefix::Nickname(nickname, _, _)) if crate::text::same_nickname(mapping, nickname, channel));
        if !from_peer && !crate::text::same_nickname(mapping, target, channel) {
            return None;
        }
    }
    // CTCP other than ACTION is never chat, live or from history (D029).
    if text.starts_with('\u{1}') && crate::text::action_text(text).is_none() {
        return None;
    }
    let sender = match &message.prefix {
        Some(Prefix::Nickname(nickname, _, _)) => nickname.clone(),
        Some(Prefix::ServerName(name)) => name.clone(),
        None => "server".into(),
    };
    // What we sent to a password service (replayed by a bouncer) is not kept.
    let text = if ChanTypes::ALL.is_channel(channel) {
        text.clone()
    } else {
        crate::echo_text(target, text.clone())
    };
    Some(HistoryMessage {
        sender,
        text,
        notice,
        // The reply carries the time the server recorded; a missing or
        // invalid one, or any when `server-time` is not enabled (as for
        // live lines), shows the receipt time.
        server_time: tags::server_time(message, server_time),
        msgid: tags::msgid(message).map(str::to_owned),
        account: tags::account(message).map(str::to_owned),
    })
}

/// `FAIL CHATHISTORY <code> ...` or a numeric rejecting the command, while
/// waiting for the reply to `channel`.
fn failure(message: &IrcMessage, channel: &str) -> Option<String> {
    match &message.command {
        IrcCommand::Raw(verb, args)
            if verb.eq_ignore_ascii_case("FAIL")
                && args
                    .first()
                    .is_some_and(|command| command.eq_ignore_ascii_case("CHATHISTORY")) =>
        {
            let code = args.get(1).map_or("", String::as_str);
            let description = args.last().map_or("", String::as_str);
            Some(format!(
                "History for {channel} is unavailable ({code}): {description}"
            ))
        }
        IrcCommand::Response(
            response @ (Response::ERR_UNKNOWNCOMMAND | Response::ERR_NEEDMOREPARAMS),
            args,
        ) if args
            .get(1)
            .is_some_and(|command| command.eq_ignore_ascii_case("CHATHISTORY")) =>
        {
            Some(format!(
                "History for {channel} is unavailable: the server rejected CHATHISTORY ({response:?})."
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> IrcMessage {
        line.parse().unwrap()
    }

    fn feed(requests: &mut HistoryRequests, lines: &[&str]) -> Vec<Observed> {
        lines
            .iter()
            .map(|line| requests.observe(&parse(line)))
            .collect()
    }

    /// The lines of a reply that were streamed, in the order they arrived.
    fn streamed(observed: &[Observed]) -> Vec<&HistoryMessage> {
        observed
            .iter()
            .filter_map(|observed| match observed {
                Observed::Message(streamed) => Some(&streamed.message),
                _ => None,
            })
            .collect()
    }

    fn sent(requests: &mut HistoryRequests, now: Instant) -> Option<String> {
        requests
            .next_request(now)
            .map(|(_, _, command)| IrcMessage::from(command).to_string().trim_end().to_owned())
    }

    #[test]
    fn channels_are_deduplicated_under_the_servers_case_mapping() {
        let queued = |mapping| {
            let mut requests = HistoryRequests::default();
            requests.enqueue(mapping, "#foo[1]");
            requests.enqueue(mapping, "#FOO{1}");
            requests.queue.len()
        };
        assert_eq!(queued(CaseMapping::Rfc1459), 1);
        assert_eq!(queued(CaseMapping::Ascii), 2);
    }

    #[test]
    fn limits_follow_isupport_and_the_hard_cap() {
        let mut requests = HistoryRequests::default();
        assert_eq!(requests.limit(), HISTORY_LIMIT);
        requests.isupport(&parse(
            ":srv 005 me CHATHISTORY=20 CHANTYPES=# :are supported",
        ));
        assert_eq!(requests.limit(), 20);
        requests.isupport(&parse(":srv 005 me CHATHISTORY=1000 :are supported"));
        assert_eq!(requests.limit(), HISTORY_LIMIT, "our cap wins");
        requests.isupport(&parse(":srv 005 me CHATHISTORY=0 :are supported"));
        assert_eq!(requests.limit(), HISTORY_LIMIT, "0 means no server limit");
        requests.isupport(&parse(":srv 005 me CHATHISTORY=x :are supported"));
        assert_eq!(requests.limit(), HISTORY_LIMIT);
        requests.isupport(&parse(":srv 005 me CHATHISTORY=10 :are supported"));
        requests.isupport(&parse(":srv 005 me -CHATHISTORY :are supported"));
        assert_eq!(requests.limit(), HISTORY_LIMIT);
    }

    #[test]
    fn the_trailing_description_does_not_change_history_tokens() {
        let mut requests = HistoryRequests::default();
        requests.isupport(&parse(
            ":srv 005 me CHATHISTORY=20 MSGREFTYPES=msgid :CHATHISTORY=1 MSGREFTYPES=timestamp",
        ));
        requests.isupport(&parse(":srv 005 me CHANTYPES=# :-CHATHISTORY"));
        requests.isupport(&parse(":srv 005 me CHANTYPES=# :-MSGREFTYPES"));
        assert_eq!(requests.limit(), 20);
        assert!(requests.reference_types.msgid);
        assert!(!requests.reference_types.timestamp);
    }

    #[test]
    fn requests_go_out_one_at_a_time_without_duplicates() {
        let mut requests = HistoryRequests::default();
        requests.isupport(&parse(":srv 005 me CHATHISTORY=30 :are supported"));
        let now = Instant::now();
        assert!(requests.next_deadline().is_none(), "idle: no timer");
        for channel in ["#a", "#b", "#A"] {
            assert!(requests.enqueue(CaseMapping::default(), channel).is_none());
        }
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY LATEST #a * 30")
        );
        assert!(
            requests.enqueue(CaseMapping::default(), "#a").is_none(),
            "being answered"
        );
        assert!(sent(&mut requests, now).is_none(), "one at a time");
        assert_eq!(requests.next_deadline(), Some(now + RESPONSE_TIMEOUT));
        let finished = feed(
            &mut requests,
            &[
                "@draft/chathistory-end :srv BATCH +r1 chathistory #a",
                "@batch=r1;time=2026-09-27T23:58:31.123Z;msgid=m1 :bob!u@h PRIVMSG #a :one",
                "@batch=r1;msgid=m2 :bob!u@h NOTICE #a :two",
                "@batch=r1 :bob!u@h PRIVMSG #a :\u{1}VERSION\u{1}",
                "@batch=r1 :bob!u@h NOTICE #a :\u{1}AVATAR bob.png\u{1}",
                ":srv BATCH -r1",
            ],
        );
        // The lines are handed on as they arrive, not at the end.
        assert_eq!(finished[0], Observed::Consumed);
        assert!(matches!(finished[1], Observed::Message(_)));
        assert!(matches!(finished[2], Observed::Message(_)));
        assert_eq!(finished[3], Observed::Consumed);
        assert_eq!(finished[4], Observed::Consumed);
        let messages = streamed(&finished);
        let Observed::Finished(Finished {
            channel,
            lines,
            note,
            ..
        }) = &finished[5]
        else {
            panic!("{finished:?}");
        };
        assert_eq!(channel, "#a");
        assert!(note.is_none());
        assert_eq!(*lines, 2);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].msgid.as_deref(), Some("m1"));
        assert!(messages[0].server_time.is_some());
        assert!(messages[1].notice && messages[1].server_time.is_none());
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY LATEST #b * 30")
        );
        assert!(sent(&mut requests, now).is_none());
    }

    #[test]
    fn empty_replies_failures_and_unknown_commands_end_the_request() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        for channel in ["#empty", "#fail", "#old"] {
            requests.enqueue(CaseMapping::default(), channel);
        }
        sent(&mut requests, now);
        let observed = feed(
            &mut requests,
            &[":srv BATCH +e chathistory #empty", ":srv BATCH -e"],
        );
        assert!(matches!(
            &observed[1],
            Observed::Finished(Finished {
                lines: 0,
                note: None,
                failed: false,
                ..
            })
        ));

        sent(&mut requests, now);
        let observed = feed(
            &mut requests,
            &[":srv FAIL CHATHISTORY INVALID_TARGET LATEST #fail :Messages could not be retrieved"],
        );
        assert!(
            matches!(&observed[0], Observed::Finished(Finished { channel, note: Some(note), failed: true, .. })
            if channel == "#fail" && note.contains("INVALID_TARGET"))
        );

        sent(&mut requests, now);
        let observed = feed(&mut requests, &[":srv 421 me CHATHISTORY :Unknown command"]);
        assert!(
            matches!(&observed[0], Observed::Finished(Finished { channel, note: Some(_), .. }) if channel == "#old")
        );
        // Other failures are not ours.
        requests.enqueue(CaseMapping::default(), "#x");
        sent(&mut requests, now);
        assert_eq!(
            feed(&mut requests, &[":srv FAIL METADATA KEY_INVALID x :bad"])[0],
            Observed::Unrelated
        );
    }

    #[test]
    fn live_lines_playback_and_other_batches_are_not_consumed() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        requests.enqueue(CaseMapping::default(), "#a");
        sent(&mut requests, now);
        let observed = feed(
            &mut requests,
            &[
                // Automatic playback for another channel, and a netsplit.
                ":srv BATCH +p chathistory #other",
                "@batch=p :bob!u@h PRIVMSG #other :played back",
                ":srv BATCH +n netsplit a b",
                // Live traffic while waiting.
                ":bob!u@h PRIVMSG #a :live",
                ":srv BATCH +r chathistory #a",
                // Live line between reply lines stays live.
                ":carol!u@h PRIVMSG #a :also live",
                "@batch=r :bob!u@h PRIVMSG #a :history",
                ":srv BATCH -p",
            ],
        );
        assert_eq!(
            observed,
            [
                Observed::Unrelated,
                Observed::Unrelated,
                Observed::Unrelated,
                Observed::Unrelated,
                Observed::Consumed,
                Observed::Unrelated,
                // The reply's own line is ours, whatever else is going on.
                Observed::Message(Streamed {
                    channel: "#a".into(),
                    page: Page::Latest,
                    message: HistoryMessage {
                        sender: "bob".into(),
                        text: "history".into(),
                        notice: false,
                        server_time: None,
                        msgid: None,
                        account: None,
                    },
                }),
                Observed::Unrelated,
            ]
        );
    }

    #[test]
    fn nested_batches_and_non_message_lines_stay_inside_the_reply() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        requests.enqueue(CaseMapping::default(), "#a");
        sent(&mut requests, now);
        let observed = feed(
            &mut requests,
            &[
                ":srv BATCH +r chathistory #a",
                "@batch=r :srv BATCH +inner draft/multiline #a",
                "@batch=inner :bob!u@h PRIVMSG #a :nested",
                "@batch=inner :srv BATCH -inner",
                // Not allowed without event-playback: dropped, not applied.
                "@batch=r :bob!u@h JOIN #a",
                "@batch=r :bob!u@h PRIVMSG #elsewhere :wrong target",
                "@batch=r :bob!u@h PRIVMSG #a :after",
                ":srv BATCH -r",
            ],
        );
        let texts: Vec<_> = streamed(&observed)
            .iter()
            .map(|m| m.text.as_str())
            .collect();
        assert_eq!(texts, ["nested", "after"]);
        assert!(
            observed
                .iter()
                .filter(|o| **o == Observed::Consumed)
                .count()
                == 5,
            "{observed:?}"
        );
        let Observed::Finished(Finished { lines: 2, .. }) = &observed[7] else {
            panic!("{observed:?}");
        };
    }

    #[test]
    fn over_nested_history_reply_stays_out_of_the_live_path() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        requests.enqueue(CaseMapping::default(), "#a");
        sent(&mut requests, now);
        assert_eq!(
            requests.observe(&parse(":srv BATCH +r chathistory #a")),
            Observed::Consumed
        );

        let mut parent = "r".to_owned();
        for depth in 0..=MAX_NESTED {
            let reference = format!("n{depth}");
            assert_eq!(
                requests.observe(&parse(&format!(
                    "@batch={parent} :srv BATCH +{reference} draft/multiline #a"
                ))),
                Observed::Consumed
            );
            parent = reference;
        }
        // The seventeenth nested level exceeds the tracking bound. Its line
        // and deeper descendants remain consumed until the reply ends.
        assert!(
            requests
                .outstanding
                .as_ref()
                .is_some_and(|outstanding| outstanding.nested_overflowed)
        );
        assert_eq!(
            requests.observe(&parse("@batch=unknown :bob!u@h PRIVMSG #a :history")),
            Observed::Consumed
        );
        assert_eq!(
            requests.observe(&parse(&format!(
                "@batch={parent} :srv BATCH +deep draft/multiline #a"
            ))),
            Observed::Consumed
        );
        assert_eq!(
            requests.observe(&parse("@batch=deep :bob!u@h PRIVMSG #a :deeper history")),
            Observed::Consumed
        );
        assert!(matches!(
            requests.observe(&parse("@batch=r :bob!u@h PRIVMSG #a :root history")),
            Observed::Message(Streamed { message, .. }) if message.text == "root history"
        ));
        assert!(matches!(
            requests.observe(&parse(":srv BATCH -r")),
            Observed::Finished(Finished { lines: 1, .. })
        ));
    }

    /// Starts a reply for `#a` (with `#b` queued behind it) and nests batches
    /// until the tracking bound is exceeded; returns the innermost reference.
    fn overflowing_reply(requests: &mut HistoryRequests, now: Instant) -> String {
        requests.enqueue(CaseMapping::default(), "#a");
        requests.enqueue(CaseMapping::default(), "#b");
        sent(requests, now);
        assert_eq!(
            requests.observe(&parse(":srv BATCH +r chathistory #a")),
            Observed::Consumed
        );
        let mut parent = "r".to_owned();
        for depth in 0..=MAX_NESTED {
            let reference = format!("n{depth}");
            assert_eq!(
                requests.observe(&parse(&format!(
                    "@batch={parent} :srv BATCH +{reference} draft/multiline #a"
                ))),
                Observed::Consumed
            );
            parent = reference;
        }
        assert!(
            requests
                .outstanding
                .as_ref()
                .is_some_and(|outstanding| outstanding.nested_overflowed)
        );
        parent
    }

    #[test]
    fn live_lines_without_batch_tags_are_not_swallowed_while_overflowing() {
        let mut requests = HistoryRequests::default();
        overflowing_reply(&mut requests, Instant::now());
        assert_eq!(
            requests.observe(&parse(":carol!u@h PRIVMSG #a :live")),
            Observed::Unrelated
        );
        assert_eq!(
            requests.observe(&parse(":srv BATCH +live netsplit a b")),
            Observed::Unrelated
        );
    }

    #[test]
    fn the_root_close_ends_an_overflowing_reply_and_the_queue_continues() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        overflowing_reply(&mut requests, now);
        assert!(matches!(
            requests.observe(&parse("@batch=r :bob!u@h PRIVMSG #a :root history")),
            Observed::Message(Streamed { message, .. }) if message.text == "root history"
        ));
        // The nested batches are never closed; the root close still ends it.
        let Observed::Finished(Finished { lines: 1, .. }) =
            requests.observe(&parse(":srv BATCH -r"))
        else {
            panic!("overflowing reply did not finish");
        };
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY LATEST #b * 50")
        );
    }

    #[test]
    fn wrapped_history_reply_finishes_after_nested_batch_limit() {
        for depth in [MAX_NESTED, MAX_NESTED + 1] {
            let mut requests = HistoryRequests::default();
            let now = Instant::now();
            requests.enqueue(CaseMapping::default(), "#a");
            requests.enqueue(CaseMapping::default(), "#b");
            sent(&mut requests, now);

            assert_eq!(
                requests.observe(&parse("@batch=outer :srv BATCH +r chathistory #a")),
                Observed::Consumed
            );
            let mut parent = "r".to_owned();
            for index in 0..depth {
                let reference = format!("n{index}");
                assert_eq!(
                    requests.observe(&parse(&format!(
                        "@batch={parent} :srv BATCH +{reference} draft/multiline #a"
                    ))),
                    Observed::Consumed
                );
                parent = reference;
            }
            assert!(matches!(
                requests.observe(&parse("@batch=r :bob!u@h PRIVMSG #a :root history")),
                Observed::Message(Streamed { message, .. }) if message.text == "root history"
            ));
            for index in (0..depth).rev() {
                let reference = format!("n{index}");
                let parent = if index == 0 {
                    "r".to_owned()
                } else {
                    format!("n{}", index - 1)
                };
                assert_eq!(
                    requests.observe(&parse(&format!("@batch={parent} :srv BATCH -{reference}"))),
                    Observed::Consumed
                );
            }
            let Observed::Finished(Finished { lines: 1, .. }) =
                requests.observe(&parse("@batch=outer :srv BATCH -r"))
            else {
                panic!("wrapped reply at depth {depth} did not finish");
            };
            assert_eq!(
                sent(&mut requests, now).as_deref(),
                Some("CHATHISTORY LATEST #b * 50")
            );
        }
    }

    #[test]
    fn replies_are_bounded_and_unended_batches_keep_the_lines_shown() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        requests.enqueue(CaseMapping::default(), "#a");
        sent(&mut requests, now);
        requests.observe(&parse(":srv BATCH +r chathistory #a"));
        let mut shown = 0;
        for index in 0..MAX_HISTORY_LINES + 7 {
            let line = format!("@batch=r :bob!u@h PRIVMSG #a :{index}");
            match requests.observe(&parse(&line)) {
                Observed::Message(_) => shown += 1,
                other => assert_eq!(other, Observed::Consumed),
            }
        }
        assert_eq!(shown, MAX_HISTORY_LINES);
        let Observed::Finished(Finished { lines, note, .. }) =
            requests.observe(&parse(":srv BATCH -r"))
        else {
            panic!();
        };
        assert_eq!(lines, MAX_HISTORY_LINES);
        assert!(note.unwrap().contains("7 more lines"));

        // A reply that never ends has shown its lines already; the timeout
        // ends the request as a failure with a note, once.
        requests.enqueue(CaseMapping::default(), "#b");
        sent(&mut requests, now);
        requests.observe(&parse(":srv BATCH +s chathistory #b"));
        assert!(matches!(
            requests.observe(&parse("@batch=s :bob!u@h PRIVMSG #b :partial")),
            Observed::Message(Streamed { message, .. }) if message.text == "partial"
        ));
        assert!(requests.tick(now + RESPONSE_TIMEOUT / 2).is_none());
        let Some(Observed::Finished(Finished {
            channel,
            lines: 1,
            failed: true,
            note: Some(_),
            ..
        })) = requests.tick(now + RESPONSE_TIMEOUT)
        else {
            panic!();
        };
        assert_eq!(channel, "#b");
        assert!(requests.tick(now + RESPONSE_TIMEOUT * 2).is_none());
        assert!(requests.next_deadline().is_none());
    }

    #[test]
    fn late_replies_to_abandoned_requests_are_swallowed() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        requests.enqueue(CaseMapping::default(), "#slow");
        requests.enqueue(CaseMapping::default(), "#next");
        sent(&mut requests, now);
        assert!(requests.tick(now + RESPONSE_TIMEOUT).is_some());
        sent(&mut requests, now + RESPONSE_TIMEOUT);
        let observed = feed(
            &mut requests,
            &[
                ":srv BATCH +late chathistory #slow",
                "@batch=late :bob!u@h PRIVMSG #slow :too late",
                ":srv BATCH -late",
                ":srv BATCH +r chathistory #next",
                ":srv BATCH -r",
            ],
        );
        assert!(observed[..4].iter().all(|o| *o == Observed::Consumed));
        assert!(
            matches!(&observed[4], Observed::Finished(Finished { channel, .. }) if channel == "#next")
        );
    }

    #[test]
    fn the_rest_of_a_started_reply_is_swallowed_after_the_timeout() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        requests.enqueue(CaseMapping::default(), "#slow");
        sent(&mut requests, now);
        let before = feed(
            &mut requests,
            &[
                ":srv BATCH +r chathistory #slow",
                "@batch=r :bob!u@h PRIVMSG #slow :before",
            ],
        );
        assert_eq!(before[0], Observed::Consumed);
        assert!(matches!(before[1], Observed::Message(_)));
        assert!(requests.tick(now + RESPONSE_TIMEOUT).is_some());
        let after = feed(
            &mut requests,
            &[
                "@batch=r :bob!u@h PRIVMSG #slow :late history",
                ":srv BATCH -r",
                "@batch=r :bob!u@h PRIVMSG #slow :live",
            ],
        );
        assert_eq!(after[..2], [Observed::Consumed, Observed::Consumed]);
        assert_eq!(after[2], Observed::Unrelated);
        assert!(requests.discarding.is_empty());
    }

    #[test]
    fn reset_drops_the_queue_and_reports_the_outstanding_request() {
        let mut requests = HistoryRequests::default();
        requests.isupport(&parse(":srv 005 me CHATHISTORY=10 :are supported"));
        requests.enqueue(CaseMapping::default(), "#a");
        requests.enqueue(CaseMapping::default(), "#b");
        sent(&mut requests, Instant::now());
        let ended = requests.reset();
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].channel, "#a");
        assert_eq!(ended[0].page, Page::Latest);
        assert!(requests.next_request(Instant::now()).is_none());
        assert_eq!(requests.limit(), 10, "ISUPPORT survives");
        // A reply arriving afterwards is not ours.
        assert_eq!(
            requests.observe(&parse(":srv BATCH +r chathistory #a")),
            Observed::Unrelated
        );
        requests.enqueue(CaseMapping::default(), "#c");
        requests.forget(CaseMapping::default(), "#C");
        assert!(requests.next_request(Instant::now()).is_none());
    }

    #[test]
    fn the_queue_is_bounded() {
        let mut requests = HistoryRequests::default();
        for index in 0..MAX_QUEUED {
            assert!(
                requests
                    .enqueue(CaseMapping::default(), &format!("#c{index}"))
                    .is_none()
            );
        }
        assert!(
            requests
                .enqueue(CaseMapping::default(), "#overflow")
                .is_some()
        );
        assert_eq!(requests.queue.len(), MAX_QUEUED);
    }

    fn reference(msgid: Option<&str>, secs: Option<u64>) -> MessageReference {
        MessageReference {
            msgid: msgid.map(str::to_owned),
            time: secs.map(|secs| std::time::UNIX_EPOCH + Duration::from_millis(secs * 1000 + 123)),
        }
    }

    fn finished(observed: Observed) -> Finished {
        match observed {
            Observed::Finished(finished) => finished,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn older_pages_ask_before_the_msgid_within_both_limits() {
        let mut requests = HistoryRequests::default();
        requests.isupport(&parse(
            ":srv 005 me CHATHISTORY=20 MSGREFTYPES=timestamp,msgid :are supported",
        ));
        let now = Instant::now();
        let both = reference(Some("m1"), Some(1_790_550_000));
        requests
            .enqueue_older(CaseMapping::default(), "#a", 7, &both, 100)
            .unwrap();
        // msgid is exact, so it is preferred whatever the server's order.
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY BEFORE #a msgid=m1 20"),
            "the server's limit"
        );
        requests.observe(&parse(":srv BATCH +r chathistory #a"));
        requests.observe(&parse(":srv BATCH -r"));

        requests.isupport(&parse(":srv 005 me CHATHISTORY=0 :are supported"));
        requests
            .enqueue_older(CaseMapping::default(), "#a", 8, &both, 500)
            .unwrap();
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY BEFORE #a msgid=m1 50"),
            "CayenChat's own cap"
        );
        requests.observe(&parse(":srv BATCH +s chathistory #a"));
        requests.observe(&parse(":srv BATCH -s"));

        requests
            .enqueue_older(CaseMapping::default(), "#a", 9, &both, 3)
            .unwrap();
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY BEFORE #a msgid=m1 3"),
            "the application's room"
        );
    }

    #[test]
    fn older_pages_fall_back_to_timestamps_the_server_accepts() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        let answer = |requests: &mut HistoryRequests, reference: &str| {
            requests.observe(&parse(&format!(":srv BATCH +{reference} chathistory #a")));
            requests.observe(&parse(&format!(":srv BATCH -{reference}")));
        };
        // No msgid (legacy encodings do not ask for message-tags).
        requests
            .enqueue_older(
                CaseMapping::default(),
                "#a",
                1,
                &reference(None, Some(1_790_550_000)),
                50,
            )
            .unwrap();
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY BEFORE #a timestamp=2026-09-27T23:00:00.123Z 50")
        );
        answer(&mut requests, "a");
        // An identifier unusable on the wire is not sent.
        requests
            .enqueue_older(
                CaseMapping::default(),
                "#a",
                2,
                &reference(Some("bad id"), Some(1_790_550_000)),
                50,
            )
            .unwrap();
        assert!(sent(&mut requests, now).unwrap().contains("timestamp="));
        answer(&mut requests, "b");
        // A server accepting only timestamps.
        requests.isupport(&parse(":srv 005 me MSGREFTYPES=timestamp :are supported"));
        requests
            .enqueue_older(
                CaseMapping::default(),
                "#a",
                3,
                &reference(Some("m1"), Some(1_790_550_000)),
                50,
            )
            .unwrap();
        assert!(sent(&mut requests, now).unwrap().contains("timestamp="));
        answer(&mut requests, "c");
        // A message with only a msgid cannot be referred to there.
        let refused = requests
            .enqueue_older(
                CaseMapping::default(),
                "#a",
                4,
                &reference(Some("m1"), None),
                50,
            )
            .unwrap_err();
        assert_eq!(refused.page, Page::Before { request: 4 });
        assert_eq!(refused.older_status(), OlderHistoryStatus::Failed);
        // Nothing we know.
        requests.isupport(&parse(":srv 005 me MSGREFTYPES=future :are supported"));
        assert!(
            requests
                .enqueue_older(
                    CaseMapping::default(),
                    "#a",
                    5,
                    &reference(Some("m1"), Some(1)),
                    50
                )
                .is_err()
        );
        // Removing the token restores both.
        requests.isupport(&parse(":srv 005 me -MSGREFTYPES :are supported"));
        requests
            .enqueue_older(
                CaseMapping::default(),
                "#a",
                6,
                &reference(Some("m1"), None),
                50,
            )
            .unwrap();
        assert!(sent(&mut requests, now).unwrap().contains("msgid=m1"));
    }

    #[test]
    fn older_pages_jump_the_join_queue_once_per_channel() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        requests.enqueue(CaseMapping::default(), "#a");
        requests.enqueue(CaseMapping::default(), "#b");
        let anchor = reference(Some("m1"), None);
        requests
            .enqueue_older(CaseMapping::default(), "#c", 1, &anchor, 50)
            .unwrap();
        let again = requests
            .enqueue_older(CaseMapping::default(), "#C", 2, &anchor, 50)
            .unwrap_err();
        assert_eq!(again.page, Page::Before { request: 2 });
        assert!(
            sent(&mut requests, now)
                .unwrap()
                .starts_with("CHATHISTORY BEFORE #c")
        );
        // Still one per channel while it is being answered, while a LATEST
        // for the same channel may queue beside it.
        assert!(
            requests
                .enqueue_older(CaseMapping::default(), "#c", 3, &anchor, 50)
                .is_err()
        );
        assert!(requests.enqueue(CaseMapping::default(), "#c").is_none());
        assert_eq!(requests.queue.len(), 3);
        assert!(sent(&mut requests, now).is_none(), "one at a time");
    }

    #[test]
    fn older_page_replies_report_the_beginning_of_history() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        let anchor = reference(Some("m9"), None);

        requests
            .enqueue_older(CaseMapping::default(), "#a", 1, &anchor, 50)
            .unwrap();
        sent(&mut requests, now);
        let observed = feed(
            &mut requests,
            &[
                ":srv BATCH +r chathistory #a",
                "@batch=r;msgid=m7;time=2026-09-27T23:50:00.000Z :bob!u@h PRIVMSG #a :seven",
                "@batch=r;msgid=m8 :bob!u@h PRIVMSG #a :eight",
                ":srv BATCH -r",
            ],
        );
        let page = finished(observed.into_iter().last().unwrap());
        assert_eq!(page.page, Page::Before { request: 1 });
        assert_eq!(page.older_status(), OlderHistoryStatus::More);
        assert_eq!(page.lines, 2);

        requests
            .enqueue_older(CaseMapping::default(), "#a", 2, &anchor, 50)
            .unwrap();
        sent(&mut requests, now);
        let observed = feed(
            &mut requests,
            &[
                "@draft/chathistory-end :srv BATCH +s chathistory #a",
                "@batch=s;msgid=m1 :bob!u@h PRIVMSG #a :first",
                ":srv BATCH -s",
            ],
        );
        let page = finished(observed.into_iter().last().unwrap());
        assert_eq!(page.older_status(), OlderHistoryStatus::Beginning);
        assert_eq!(page.lines, 1);

        requests
            .enqueue_older(CaseMapping::default(), "#a", 3, &anchor, 50)
            .unwrap();
        sent(&mut requests, now);
        let observed = feed(
            &mut requests,
            &[":srv BATCH +t chathistory #a", ":srv BATCH -t"],
        );
        let page = finished(observed.into_iter().last().unwrap());
        assert_eq!(page.older_status(), OlderHistoryStatus::Beginning, "empty");

        requests
            .enqueue_older(CaseMapping::default(), "#a", 4, &anchor, 50)
            .unwrap();
        sent(&mut requests, now);
        let page = finished(requests.observe(&parse(
            ":srv FAIL CHATHISTORY INVALID_MSGREFTYPE BEFORE #a :msgid-based history requests are not supported",
        )));
        assert_eq!(page.page, Page::Before { request: 4 });
        assert_eq!(page.older_status(), OlderHistoryStatus::Failed);

        requests
            .enqueue_older(CaseMapping::default(), "#a", 5, &anchor, 50)
            .unwrap();
        sent(&mut requests, now);
        let Some(Observed::Finished(page)) = requests.tick(now + RESPONSE_TIMEOUT) else {
            panic!();
        };
        assert_eq!(page.page, Page::Before { request: 5 });
        assert_eq!(page.older_status(), OlderHistoryStatus::Failed);
    }

    #[test]
    fn parting_or_losing_the_capability_ends_older_page_requests() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        let anchor = reference(Some("m1"), None);
        requests
            .enqueue_older(CaseMapping::default(), "#a", 1, &anchor, 50)
            .unwrap();
        requests.enqueue(CaseMapping::default(), "#b");
        requests
            .enqueue_older(CaseMapping::default(), "#b", 2, &anchor, 50)
            .unwrap();
        let ended = requests.forget(CaseMapping::default(), "#B");
        assert_eq!(ended.len(), 1, "the LATEST is dropped silently");
        assert_eq!(ended[0].page, Page::Before { request: 2 });
        assert!(ended[0].failed);

        requests
            .enqueue_older(CaseMapping::default(), "#c", 3, &anchor, 50)
            .unwrap();
        sent(&mut requests, now);
        let ended = requests.reset();
        let pages: Vec<_> = ended.iter().map(|f| f.page.clone()).collect();
        assert_eq!(
            pages,
            [Page::Before { request: 3 }, Page::Before { request: 1 }],
            "the one being answered, then the queued one"
        );
        assert!(ended.iter().all(|f| f.failed && f.lines == 0));
        assert!(requests.queue.is_empty() && requests.next_deadline().is_none());
    }

    fn resume(channel: &str, msgid: Option<&str>, secs: Option<u64>) -> HistoryResume {
        HistoryResume {
            channel: channel.into(),
            after: reference(msgid, secs),
        }
    }

    #[test]
    fn the_first_join_after_a_reconnect_asks_only_for_what_came_after() {
        let mut requests = HistoryRequests::with_resume(vec![
            resume("#a", Some("m9"), Some(1_790_550_000)),
            resume("#b", None, Some(1_790_550_000)),
        ]);
        requests.isupport(&parse(":srv 005 me CHATHISTORY=30 :are supported"));
        let now = Instant::now();
        requests.enqueue(CaseMapping::default(), "#A");
        requests.enqueue(CaseMapping::default(), "#b");
        requests.enqueue(CaseMapping::default(), "#c");
        let (channel, page, _) = requests.next_request(now).unwrap();
        assert_eq!((channel.as_str(), &page), ("#A", &Page::Resume));
        requests.observe(&parse(":srv BATCH +r chathistory #a"));
        requests.observe(&parse(":srv BATCH -r"));
        // A timestamp reference reaches back a few seconds for clock skew;
        // what that repeats is dropped as duplicates by the application.
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY LATEST #b timestamp=2026-09-27T22:59:55.123Z 30")
        );
        requests.observe(&parse(":srv BATCH +s chathistory #b"));
        requests.observe(&parse(":srv BATCH -s"));
        // A channel with nothing to resume from asks for its latest lines.
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY LATEST #c * 30")
        );
        requests.observe(&parse(":srv BATCH +t chathistory #c"));
        requests.observe(&parse(":srv BATCH -t"));
        // Each reference is used once: joining again asks for the latest.
        requests.enqueue(CaseMapping::default(), "#a");
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY LATEST #a * 30")
        );
    }

    #[test]
    fn resuming_uses_msgid_first_and_nothing_the_server_refuses() {
        let now = Instant::now();
        let mut requests =
            HistoryRequests::with_resume(vec![resume("#a", Some("m9"), Some(1_790_550_000))]);
        requests.enqueue(CaseMapping::default(), "#a");
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY LATEST #a msgid=m9 50")
        );

        let mut requests = HistoryRequests::with_resume(vec![resume("#a", Some("m9"), None)]);
        requests.isupport(&parse(":srv 005 me MSGREFTYPES=timestamp :are supported"));
        requests.enqueue(CaseMapping::default(), "#a");
        let (_, page, command) = requests.next_request(now).unwrap();
        assert_eq!(page, Page::Latest, "no usable reference: not a resume");
        assert!(
            IrcMessage::from(command)
                .to_string()
                .contains("LATEST #a * 50")
        );
    }

    #[test]
    fn a_full_resumed_reply_may_have_missed_lines() {
        let now = Instant::now();
        let full = |end: bool, lines: usize| {
            let mut requests = HistoryRequests::with_resume(vec![resume("#a", Some("m1"), None)]);
            requests.isupport(&parse(":srv 005 me CHATHISTORY=3 :are supported"));
            requests.enqueue(CaseMapping::default(), "#a");
            sent(&mut requests, now);
            let tag = if end { "@draft/chathistory-end " } else { "" };
            requests.observe(&parse(&format!("{tag}:srv BATCH +r chathistory #a")));
            for index in 0..lines {
                requests.observe(&parse(&format!("@batch=r :bob!u@h PRIVMSG #a :{index}")));
            }
            finished(requests.observe(&parse(":srv BATCH -r")))
        };
        let reply = full(false, 3);
        assert_eq!(reply.page, Page::Resume);
        assert!(reply.incomplete);
        assert!(!full(true, 3).incomplete, "the server says that was all");
        assert!(!full(false, 2).incomplete, "fewer than asked for");
        assert!(full(false, 0).lines == 0);

        // A plain LATEST is never incomplete: its limit is the point.
        let mut requests = HistoryRequests::default();
        requests.isupport(&parse(":srv 005 me CHATHISTORY=3 :are supported"));
        requests.enqueue(CaseMapping::default(), "#a");
        sent(&mut requests, now);
        requests.observe(&parse(":srv BATCH +r chathistory #a"));
        for index in 0..3 {
            requests.observe(&parse(&format!("@batch=r :bob!u@h PRIVMSG #a :{index}")));
        }
        assert!(!finished(requests.observe(&parse(":srv BATCH -r"))).incomplete);
    }

    #[test]
    fn history_time_tag_is_trusted_only_with_server_time() {
        let message = parse("@time=2099-01-01T00:00:00.000Z;msgid=m1 :bob!u@h PRIVMSG #a :hi");
        let line = |enabled| history_line(&message, "#a", CaseMapping::default(), enabled).unwrap();
        let on = line(true);
        assert!(on.server_time.is_some());
        let off = line(false);
        // Everything but the time is kept.
        assert_eq!(off.server_time, None);
        assert_eq!(off.msgid.as_deref(), Some("m1"));
        assert_eq!(off.sender, "bob");
        assert_eq!(off.text, "hi");
    }

    #[test]
    fn observe_drops_the_history_time_without_server_time() {
        let mut requests = HistoryRequests::default();
        requests.enqueue(CaseMapping::default(), "#a");
        sent(&mut requests, Instant::now());
        requests.observe_with(
            &parse(":srv BATCH +r chathistory #a"),
            CaseMapping::default(),
            false,
        );
        let observed = requests.observe_with(
            &parse("@batch=r;time=2099-01-01T00:00:00.000Z :bob!u@h PRIVMSG #a :hi"),
            CaseMapping::default(),
            false,
        );
        let Observed::Message(streamed) = observed else {
            panic!("expected a message");
        };
        assert_eq!(streamed.message.server_time, None);
    }

    #[test]
    fn history_lines_keep_the_account_they_were_sent_under() {
        let line = |text: &str| {
            history_line(
                &text.parse::<IrcMessage>().unwrap(),
                "#test",
                CaseMapping::default(),
                true,
            )
            .unwrap()
        };
        let with =
            line("@account=alice;time=2026-09-28T00:00:00.000Z :alice!u@h PRIVMSG #test :hi");
        assert_eq!(with.account.as_deref(), Some("alice"));
        assert_eq!(line(":bob!u@h PRIVMSG #test :hi").account, None);
    }

    #[test]
    fn history_lines_do_not_keep_credentials_sent_to_services() {
        let line = |text: &str, channel: &str| {
            history_line(
                &text.parse::<IrcMessage>().unwrap(),
                channel,
                CaseMapping::default(),
                true,
            )
            .unwrap()
            .text
        };
        assert_eq!(
            line(":me!u@h PRIVMSG Q :AUTH alice dummy", "Q"),
            "[redacted]"
        );
        assert_eq!(
            line(":me!u@h NOTICE NickServ :IDENTIFY dummy", "NickServ"),
            "[redacted]"
        );
        assert_eq!(line(":me!u@h PRIVMSG Q :WHOIS #chan", "Q"), "[redacted]");
        assert_eq!(
            line(
                ":Q!TheQBot@CServe.quakenet.org NOTICE me :You are now logged in",
                "Q"
            ),
            "You are now logged in"
        );
        assert_eq!(line(":me!u@h PRIVMSG bob :AUTH x y", "bob"), "AUTH x y");
    }

    #[test]
    fn a_failed_resume_falls_back_to_the_latest_lines() {
        let now = Instant::now();
        let mut requests = HistoryRequests::with_resume(vec![
            resume("#a", Some("m1"), None),
            resume("#b", Some("m2"), None),
        ]);
        requests.enqueue(CaseMapping::default(), "#a");
        sent(&mut requests, now);
        let failed = finished(requests.observe(&parse(
            ":srv FAIL CHATHISTORY INVALID_MSGREFTYPE LATEST #a :msgid-based history requests are not supported",
        )));
        assert_eq!(failed.page, Page::Resume);
        assert!(failed.failed && !failed.incomplete);
        assert_eq!(
            sent(&mut requests, now).as_deref(),
            Some("CHATHISTORY LATEST #a * 50")
        );
        // A timeout falls back too, once: the fallback is a plain LATEST.
        let Some(Observed::Finished(_)) = requests.tick(now + RESPONSE_TIMEOUT) else {
            panic!();
        };
        assert!(requests.next_request(now).is_none());
        // Losing the capability keeps unused references for a later join.
        requests.reset();
        requests.enqueue(CaseMapping::default(), "#b");
        assert!(sent(&mut requests, now).unwrap().contains("msgid=m2"));
    }

    fn at(secs: u64) -> SystemTime {
        std::time::UNIX_EPOCH + Duration::from_secs(secs)
    }

    /// Runs a TARGETS request answered with `lines` and returns what
    /// finished, with the requests that follow drained.
    fn discover(requests: &mut HistoryRequests, lines: &[&str]) -> (Finished, Vec<String>) {
        let now = Instant::now();
        requests.enqueue_targets(at(1_790_000_000), at(1_790_003_600));
        let mut all = vec![":srv BATCH +t draft/chathistory-targets".to_owned()];
        all.extend(lines.iter().map(|line| format!("@batch=t {line}")));
        all.push(":srv BATCH -t".into());
        let asked = sent(requests, now).unwrap();
        assert_eq!(
            asked,
            "CHATHISTORY TARGETS timestamp=2026-09-21T14:13:20.000Z timestamp=2026-09-21T15:18:20.000Z 16",
            "the window starts at the disconnect and leaves room for clock skew"
        );
        let observed = feed(
            requests,
            &all.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        assert!(
            observed[..observed.len() - 1]
                .iter()
                .all(|o| matches!(o, Observed::Consumed))
        );
        let finished = finished(observed.into_iter().last().unwrap());
        let mut followers = Vec::new();
        while let Some(line) = sent(requests, now) {
            followers.push(line);
            requests.outstanding = None;
        }
        (finished, followers)
    }

    #[test]
    fn targets_ask_for_the_latest_lines_of_unknown_direct_messages_only() {
        let mut requests = HistoryRequests::default();
        let (finished, followers) = discover(
            &mut requests,
            &[
                "CHATHISTORY TARGETS carol 2026-09-21T10:00:00.000Z",
                "CHATHISTORY TARGETS #chan 2026-09-21T10:30:00.000Z",
                "CHATHISTORY TARGETS Bob 2026-09-21T10:20:00.000Z",
                // The same peer in another case: once.
                "CHATHISTORY TARGETS BOB 2026-09-21T10:10:00.000Z",
                "CHATHISTORY TARGETS bad!name 2026-09-21T10:11:00.000Z",
                "CHATHISTORY TARGETS dave not-a-time",
            ],
        );
        assert_eq!(finished.targets, 5, "unparsable lines are skipped");
        assert!(!finished.failed && finished.lines == 0);
        // Newest first; the channel is not requested (a joined channel asks
        // on join); no case duplicates.
        assert_eq!(
            followers,
            [
                "CHATHISTORY LATEST Bob * 50",
                "CHATHISTORY LATEST carol * 50",
            ]
        );
    }

    #[test]
    fn discovery_is_bounded_and_shares_the_request_queue() {
        let mut requests = HistoryRequests::default();
        let lines: Vec<String> = (0..80)
            .map(|n| {
                format!(
                    "CHATHISTORY TARGETS peer{n} 2026-09-21T10:{:02}:00.000Z",
                    n % 60
                )
            })
            .collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let (finished, followers) = discover(&mut requests, &refs);
        assert_eq!(finished.targets, MAX_TARGET_ENTRIES);
        assert_eq!(followers.len(), MAX_DISCOVERED);
        // A hostile server cannot make TARGETS requests pile up: the caller
        // asks once, and a full queue refuses another.
        for _ in 0..MAX_QUEUED + 5 {
            requests.enqueue_targets(at(1), at(2));
        }
        assert!(requests.queue.len() <= MAX_QUEUED);
    }

    #[test]
    fn a_failed_or_unanswered_targets_request_ends_without_asking_anything() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        requests.enqueue_targets(at(1_790_000_000), at(1_790_003_600));
        sent(&mut requests, now).unwrap();
        let observed = requests.observe(&parse("FAIL CHATHISTORY INVALID_PARAMS TARGETS :bad"));
        let ended = finished(observed);
        assert!(ended.failed);
        assert!(
            ended
                .note
                .unwrap()
                .starts_with("History targets is unavailable")
        );
        assert!(sent(&mut requests, now).is_none());

        requests.enqueue_targets(at(1_790_000_000), at(1_790_003_600));
        sent(&mut requests, now).unwrap();
        let timed_out = requests.tick(now + RESPONSE_TIMEOUT).unwrap();
        assert!(finished(timed_out).failed);
    }

    #[test]
    fn direct_message_history_keeps_both_directions_only() {
        let mut requests = HistoryRequests::default();
        let now = Instant::now();
        requests.enqueue(CaseMapping::default(), "bob");
        assert_eq!(
            sent(&mut requests, now).unwrap(),
            "CHATHISTORY LATEST bob * 50"
        );
        let observed = feed(
            &mut requests,
            &[
                ":srv BATCH +r chathistory bob",
                "@batch=r;msgid=1;time=2026-09-21T10:00:00.000Z :bob!u@h PRIVMSG alice :hi",
                "@batch=r;msgid=2;time=2026-09-21T10:01:00.000Z :alice!u@h PRIVMSG bob :yo",
                "@batch=r;msgid=3 :carol!u@h PRIVMSG alice :not this conversation",
                "@batch=r;msgid=4 :bob!u@h NOTICE alice :\u{1}VERSION\u{1}",
                ":srv BATCH -r",
            ],
        );
        let lines: Vec<_> = streamed(&observed)
            .iter()
            .map(|m| (m.sender.as_str(), m.text.as_str()))
            .collect();
        assert_eq!(lines, [("bob", "hi"), ("alice", "yo")]);
        assert_eq!(finished(observed.into_iter().last().unwrap()).lines, 2);
    }

    /// The line a server sends when it folds the bytes of `channel` in
    /// `label`'s encoding, decoded like the line codec does.
    fn folded_batch_line(label: &str, channel: &str) -> String {
        let encoding = Encoding::for_label(label.as_bytes()).unwrap();
        let (bytes, _, _) = encoding.encode(channel);
        let mut line = b"@draft/chathistory-end :srv BATCH +r1 chathistory ".to_vec();
        line.extend(bytes.iter().map(u8::to_ascii_lowercase));
        line.extend(b"\r\n");
        irc::proto::charsets::decode_line(&line, encoding, None)
    }

    #[test]
    fn a_reply_with_the_target_folded_on_the_wire_is_recognised() {
        const CHANNEL: &str = "!AB12日本語:*.jp";
        let mut requests = HistoryRequests::default().with_wire_encoding("ISO-2022-JP");
        requests.isupport(&parse(":srv 005 me CHATHISTORY=50 :are supported"));
        requests.enqueue(CaseMapping::default(), CHANNEL);
        sent(&mut requests, Instant::now());
        let line = folded_batch_line("ISO-2022-JP", CHANNEL);
        assert!(!line.contains("日本語"), "the target is broken: {line}");
        let observed = feed(
            &mut requests,
            &[
                line.trim_end(),
                "@batch=r1 :bob!u@h PRIVMSG !AB12日本語:*.jp :one",
                ":srv BATCH -r1",
            ],
        );
        assert_eq!(observed[0], Observed::Consumed);
        assert_eq!(streamed(&observed).len(), 1);
        assert!(matches!(
            &observed[2],
            Observed::Finished(Finished {
                lines: 1,
                failed: false,
                ..
            })
        ));
        assert!(requests.next_deadline().is_none(), "no timeout is left");
    }

    #[test]
    fn a_folded_target_without_a_request_stays_a_replay() {
        let mut requests = HistoryRequests::default().with_wire_encoding("ISO-2022-JP");
        let line = folded_batch_line("ISO-2022-JP", "!AB12日本語:*.jp");
        assert_eq!(
            feed(&mut requests, &[line.trim_end()])[0],
            Observed::Unrelated
        );
        // Another channel's folded target is not this request's.
        requests.enqueue(CaseMapping::default(), "!AB12日本:*.jp");
        sent(&mut requests, Instant::now());
        assert_eq!(
            feed(&mut requests, &[line.trim_end()])[0],
            Observed::Unrelated
        );
    }

    #[test]
    fn plain_comparison_is_unchanged_for_every_encoding() {
        for label in ["UTF-8", "ISO-2022-JP"] {
            let mut requests = HistoryRequests::default().with_wire_encoding(label);
            requests.enqueue(CaseMapping::default(), "#Café");
            sent(&mut requests, Instant::now());
            let observed = feed(&mut requests, &[":srv BATCH +r1 chathistory #Cafe"]);
            assert_eq!(observed[0], Observed::Unrelated, "{label}");
            let observed = feed(&mut requests, &[":srv BATCH +r2 chathistory #cAFé"]);
            assert_eq!(observed[0], Observed::Consumed, "{label}");
        }
    }
}
