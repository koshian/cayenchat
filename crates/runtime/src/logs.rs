// SPDX-License-Identifier: MPL-2.0
//! GPUI-free owner of conversation log persistence: which session effects
//! become lines, and the asynchronous writer that stores them.
//!
//! Only what is sent and received now is logged. Replayed history, the
//! server log, failed sends and CTCP other than ACTION never are.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};

use cayenchat_app::{
    AppState, Kind as MessageKind,
    events::{Effect, LogKind as LineKind, LogLine, OwnMessage},
};
use cayenchat_irc_core::text::{nickname_key, strip_formatting};
use cayenchat_model::{ConversationId, NetworkId};
use cayenchat_storage::{
    ConversationLog, ServerProfile,
    chatlog::{ChatLogger, Kind, Notify, Record, Retired, Scope, Status},
};

use crate::ConversationIds;

const PENDING_LIMIT: usize = 64;
const MAX_RETIRED: usize = 8;

/// A writer failure or exclusive directory lock for the host to report.
pub enum Notice {
    Failed(String),
    Locked,
}

/// What names the files a network's lines are written to.
pub struct LogSource<'a> {
    pub ids: &'a ConversationIds,
    pub state: &'a AppState,
    /// The saved servers, to tell apart ones that share a name.
    pub servers: &'a [ServerProfile],
    /// The profile the network was connected from, if it still has a session.
    pub profile_id: Option<&'a str>,
}

/// Asynchronous writer and bounded pending confirmations for own messages.
pub struct ConversationLogs {
    options: ConversationLog,
    directory: Option<PathBuf>,
    logger: Option<ChatLogger>,
    retired: Vec<Retired>,
    notify: Notify,
    pending: HashMap<(NetworkId, u64), Record>,
    announced_lock: bool,
}

impl ConversationLogs {
    /// Starts a writer when the saved options enable logs in a directory.
    pub fn new(options: &ConversationLog, notify: Notify) -> Self {
        let mut logs = Self {
            options: ConversationLog::default(),
            directory: None,
            logger: None,
            retired: Vec::new(),
            notify,
            pending: HashMap::new(),
            announced_lock: false,
        };
        logs.apply(options);
        logs
    }

    /// Applies changed settings, stopping or replacing the writer as needed.
    pub fn apply(&mut self, options: &ConversationLog) {
        let directory = options.resolved_directory();
        let wanted = options.enabled() && directory.is_some();
        if !wanted || self.directory != directory {
            self.stop();
        }
        if wanted && self.logger.is_none() {
            self.logger = directory.clone().map(|directory| {
                ChatLogger::start_after(directory, &self.retired, Some(Arc::clone(&self.notify)))
            });
            self.directory = directory;
            self.announced_lock = false;
        }
        self.options = options.clone();
        let options = &self.options;
        self.pending.retain(|_, record| match record.scope {
            Scope::Channel => options.channels,
            Scope::Private => options.private,
        });
    }

    /// Stops accepting new records and retires the writer without waiting.
    pub fn stop(&mut self) {
        if let Some(logger) = self.logger.take() {
            self.retired.retain(|retired| !retired.is_finished());
            if self.retired.len() >= MAX_RETIRED {
                self.retired.remove(0);
            }
            self.retired.push(logger.retire());
        }
        self.directory = None;
        self.pending.clear();
    }

    /// Stops the writer and waits up to `timeout` for queued records to flush.
    pub fn finish(&mut self, timeout: Duration) {
        self.stop();
        let deadline = std::time::Instant::now() + timeout;
        for retired in &self.retired {
            retired.wait(deadline.saturating_duration_since(std::time::Instant::now()));
        }
    }

    /// Writes, holds or forgets whatever `effect` asks of the conversation
    /// logs; effects that concern only a frontend are ignored.
    pub fn persist(&mut self, source: &LogSource<'_>, network: NetworkId, effect: &Effect) {
        match effect {
            Effect::Received(received) if received.log => {
                let (scope, conversation) = match &received.channel {
                    Some(channel) => (Scope::Channel, channel.as_str()),
                    None => (Scope::Private, received.sender.as_str()),
                };
                if let Some(kind) = message_kind(received.kind, &received.text) {
                    self.write(self.record(
                        source,
                        network,
                        scope,
                        conversation,
                        received.channel_id,
                        kind,
                        &received.sender,
                        &received.text,
                        received.server_time,
                    ));
                }
            }
            Effect::Log(line) => self.write_line(source, network, line),
            Effect::OwnMessage(message) => self.own_message(source, network, message),
            Effect::ReleaseOwnMessage {
                local_id,
                text,
                action,
                server_time,
            } => self.release(
                network,
                *local_id,
                text.as_deref(),
                action.as_deref(),
                *server_time,
            ),
            Effect::DropOwnMessage { local_id } => {
                self.pending.remove(&(network, *local_id));
            }
            // The connection ended: nothing held will be confirmed.
            Effect::DropOwnMessages => self.pending.retain(|(owner, _), _| *owner != network),
            Effect::Received(_)
            | Effect::MembersChanged(_)
            | Effect::Parted(_)
            | Effect::JoinSelected { .. } => {}
        }
    }

    /// Our own quit from every channel we are in, with `reason` (the QUIT
    /// text we sent, or why the connection ended). Call it before the
    /// connection state is reset, while the channels still count as joined.
    pub fn log_own_quit(&mut self, source: &LogSource<'_>, network: NetworkId, reason: &str) {
        if !self.wants(Scope::Channel) {
            return;
        }
        for line in source.state.own_quit_lines(network, reason) {
            self.write_line(source, network, &line);
        }
    }

    /// Current writer status, when logging is enabled.
    pub fn status(&self) -> Option<Status> {
        self.logger.as_ref().map(ChatLogger::status)
    }

    /// Takes a failure or lock notice once, without waiting for disk I/O.
    pub fn notice(&mut self) -> Option<Notice> {
        let logger = self.logger.as_ref()?;
        if let Some(failure) = logger.take_announcement() {
            return Some(Notice::Failed(failure));
        }
        if logger.status().locked && !self.announced_lock {
            self.announced_lock = true;
            return Some(Notice::Locked);
        }
        None
    }

    /// Whether the configured writer currently accepts records in this scope.
    fn wants(&self, scope: Scope) -> bool {
        self.logger.is_some()
            && match scope {
                Scope::Channel => self.options.channels,
                Scope::Private => self.options.private,
            }
    }

    /// The record for one line, or `None` when that kind of conversation
    /// is not logged. Channel records use `channel_id`; private records use
    /// `conversation`. `text` still has IRC formatting.
    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        source: &LogSource<'_>,
        network: NetworkId,
        scope: Scope,
        conversation: &str,
        channel_id: Option<ConversationId>,
        kind: Kind,
        nick: &str,
        text: &str,
        time: Option<SystemTime>,
    ) -> Option<Record> {
        if !self.wants(scope) {
            return None;
        }
        let conversation = match scope {
            Scope::Channel => source
                .ids
                .resume_name(network, channel_id?)?
                .to_ascii_lowercase(),
            Scope::Private => nickname_key(source.state.name_rule(network), conversation),
        };
        let profile_id = source.profile_id?;
        let profile = source.servers.iter().find(|p| p.id == profile_id)?;
        Some(Record {
            time: time.unwrap_or_else(SystemTime::now),
            network: network_directory(source.servers, profile),
            scope,
            conversation,
            kind,
            nick: nick.to_owned(),
            body: strip_formatting(text),
        })
    }

    fn write_line(&mut self, source: &LogSource<'_>, network: NetworkId, line: &LogLine) {
        let kind = match line.kind {
            LineKind::Text(kind) => match message_kind(kind, &line.body) {
                Some(kind) => kind,
                None => return,
            },
            LineKind::Join => Kind::Join,
            LineKind::Part => Kind::Part,
            LineKind::Quit => Kind::Quit,
            LineKind::Nick => Kind::Nick,
            LineKind::Kick => Kind::Kick,
            LineKind::Mode => Kind::Mode,
            LineKind::Topic => Kind::Topic,
        };
        let scope = if line.private {
            Scope::Private
        } else {
            Scope::Channel
        };
        self.write(self.record(
            source,
            network,
            scope,
            &line.conversation,
            line.channel_id,
            kind,
            &line.nick,
            &line.body,
            line.time,
        ));
    }

    /// Our line is logged once the server's echo confirms it, or at once
    /// when the server sends none.
    fn own_message(&mut self, source: &LogSource<'_>, network: NetworkId, message: &OwnMessage) {
        let scope = if message.private {
            Scope::Private
        } else {
            Scope::Channel
        };
        // `text` only shows a CTCP ACTION as `* …`; `action` is its own text.
        let (kind, body) = match &message.action {
            Some(action) => (Kind::Action, action),
            None if message.notice => (Kind::Notice, &message.text),
            None => (Kind::Msg, &message.text),
        };
        let record = self.record(
            source,
            network,
            scope,
            &message.conversation,
            message.channel_id,
            kind,
            &message.own_nickname,
            body,
            None,
        );
        match message.local_id {
            Some(local_id) => {
                if let Some(record) = record
                    && self.pending.len() < PENDING_LIMIT
                {
                    self.pending.insert((network, local_id), record);
                }
            }
            None => self.write(record),
        }
    }

    /// Writes a held message with the server's confirmed text and timestamp.
    fn release(
        &mut self,
        network: NetworkId,
        local_id: u64,
        text: Option<&str>,
        action: Option<&str>,
        server_time: Option<SystemTime>,
    ) {
        if let Some(mut record) = self.pending.remove(&(network, local_id)) {
            if let Some(time) = server_time {
                record.time = time;
            }
            let text = if record.kind == Kind::Action {
                action
            } else {
                text
            };
            if let Some(text) = text {
                record.body = strip_formatting(text);
            }
            self.write(Some(record));
        }
    }

    /// Appends a record asynchronously if its kind of log is on now,
    /// whenever it was made.
    fn write(&self, record: Option<Record>) {
        if let Some(mut record) = record
            && self.wants(record.scope)
            && let Some(logger) = &self.logger
        {
            record.time = received_time(record.time, SystemTime::now());
            logger.log(record);
        }
    }
}

/// CTCP other than ACTION is not a message.
fn message_kind(kind: MessageKind, text: &str) -> Option<Kind> {
    match kind {
        MessageKind::Action => Some(Kind::Action),
        _ if text.starts_with('\u{1}') => None,
        MessageKind::Notice => Some(Kind::Notice),
        MessageKind::Message => Some(Kind::Msg),
    }
}

/// The server's name in the log's path: the display name, else the host.
/// Servers that share it, compared without regard to case (many file systems
/// ignore it), are told apart by the end of their profile ID
/// (generated IDs share their `custom-` start).
fn network_directory(servers: &[ServerProfile], profile: &ServerProfile) -> String {
    let label = |profile: &ServerProfile| {
        if profile.display_name.is_empty() {
            profile.host.clone()
        } else {
            profile.display_name.clone()
        }
    };
    let name = label(profile);
    let folded = name.to_lowercase();
    let shared = servers
        .iter()
        .any(|other| other.id != profile.id && label(other).to_lowercase() == folded);
    if shared {
        let mut short: Vec<char> = profile.id.chars().rev().take(8).collect();
        short.reverse();
        let short: String = short.into_iter().collect();
        format!("{name} ({short})")
    } else {
        name
    }
}

const SERVER_TIME_TOLERANCE: Duration = Duration::from_secs(24 * 60 * 60);

/// A server's time is believed within a day of ours.
fn received_time(server: SystemTime, now: SystemTime) -> SystemTime {
    let gap = server
        .duration_since(now)
        .unwrap_or_else(|error| error.duration());
    if gap <= SERVER_TIME_TOLERANCE {
        server
    } else {
        now
    }
}

#[cfg(test)]
mod tests {
    use cayenchat_storage::Settings;

    use super::*;

    fn directories(settings: &Settings) -> Vec<String> {
        settings
            .servers
            .iter()
            .map(|profile| network_directory(&settings.servers, profile))
            .collect()
    }

    #[test]
    fn servers_differing_only_in_case_get_different_directories() {
        let mut settings = Settings::default();
        settings.add_server("a.example.net").display_name = "Libera".into();
        settings.add_server("b.example.net").display_name = "libera".into();
        settings.add_server("c.example.net").display_name = "Other".into();
        let names = directories(&settings);
        let first = names.len() - 3;
        assert_ne!(
            names[first].to_lowercase(),
            names[first + 1].to_lowercase(),
            "{names:?}"
        );
        assert!(names[first].starts_with("Libera (") && names[first + 1].starts_with("libera ("));
        assert_eq!(names[first + 2], "Other");
    }

    #[test]
    fn servers_added_with_the_same_name_get_different_directories() {
        let mut settings = Settings::default();
        for _ in 0..2 {
            settings.add_server("irc.example.net").display_name = "SameNetwork".into();
        }
        let names = directories(&settings);
        assert_ne!(names[names.len() - 2], names[names.len() - 1], "{names:?}");
    }

    #[test]
    fn server_time_is_believed_within_a_day() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let hour = Duration::from_secs(3600);
        let day = Duration::from_secs(48 * 3600);
        assert_eq!(received_time(now + hour, now), now + hour);
        assert_eq!(received_time(now - hour, now), now - hour);
        assert_eq!(received_time(now + day, now), now);
        assert_eq!(received_time(now - day, now), now);
    }
}
