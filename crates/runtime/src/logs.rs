// SPDX-License-Identifier: MPL-2.0
//! GPUI-free owner of asynchronous conversation log persistence.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};

use cayenchat_irc_core::text::strip_formatting;
use cayenchat_storage::{
    ConversationLog,
    chatlog::{ChatLogger, Kind, Notify, Record, Retired, Scope, Status},
};

const PENDING_LIMIT: usize = 64;
const MAX_RETIRED: usize = 8;

/// A writer failure or exclusive directory lock for the host to report.
pub enum Notice {
    Failed(String),
    Locked,
}

/// Asynchronous writer and bounded pending confirmations for own messages.
pub struct ConversationLogs {
    options: ConversationLog,
    directory: Option<PathBuf>,
    logger: Option<ChatLogger>,
    retired: Vec<Retired>,
    notify: Notify,
    pending: HashMap<(cayenchat_model::NetworkId, u64), Record>,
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

    /// Whether the configured writer currently accepts records in this scope.
    pub fn wants(&self, scope: Scope) -> bool {
        self.logger.is_some()
            && match scope {
                Scope::Channel => self.options.channels,
                Scope::Private => self.options.private,
            }
    }

    /// Appends a record asynchronously when its scope is enabled.
    pub fn log(&self, mut record: Record) {
        if self.wants(record.scope)
            && let Some(logger) = &self.logger
        {
            record.time = received_time(Some(record.time), SystemTime::now());
            logger.log(record);
        }
    }

    /// Holds an own message until the server confirms it; the queue is bounded.
    pub fn hold(&mut self, network: cayenchat_model::NetworkId, local_id: u64, record: Record) {
        if self.pending.len() < PENDING_LIMIT {
            self.pending.insert((network, local_id), record);
        }
    }

    /// Writes a held message with the server's confirmed text and timestamp.
    pub fn release(
        &mut self,
        network: cayenchat_model::NetworkId,
        local_id: u64,
        text: Option<&str>,
        action: Option<&str>,
        server_time: Option<SystemTime>,
    ) {
        if let Some(mut record) = self.pending.remove(&(network, local_id)) {
            if let Some(time) = server_time {
                record.time = received_time(Some(time), SystemTime::now());
            }
            let text = if record.kind == Kind::Action {
                action
            } else {
                text
            };
            if let Some(text) = text {
                record.body = strip_formatting(text);
            }
            self.log(record);
        }
    }

    /// Forgets a held message the server refused.
    pub fn drop_pending(&mut self, network: cayenchat_model::NetworkId, local_id: u64) {
        self.pending.remove(&(network, local_id));
    }

    /// Forgets held messages belonging to a disconnected network.
    pub fn drop_network(&mut self, network: cayenchat_model::NetworkId) {
        self.pending.retain(|(owner, _), _| *owner != network);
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
}

const SERVER_TIME_TOLERANCE: Duration = Duration::from_secs(24 * 60 * 60);

pub fn received_time(server: Option<SystemTime>, now: SystemTime) -> SystemTime {
    match server {
        Some(time) => {
            let gap = time
                .duration_since(now)
                .unwrap_or_else(|error| error.duration());
            if gap <= SERVER_TIME_TOLERANCE {
                time
            } else {
                now
            }
        }
        None => now,
    }
}
