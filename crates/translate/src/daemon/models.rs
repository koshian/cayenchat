// SPDX-License-Identifier: MPL-2.0
//! The model files of the daemon (D131): getting, checking and removing them.
//!
//! Both products ask the daemon for these, so there is one place that
//! downloads a model, one that deletes it, and the files are seen the same
//! way by both. The work is [`crate::download`] (resume, SHA-256, rename),
//! [`ModelStore`] and the lock files they share; this module only runs it on
//! threads of the daemon, keeps what each model's work is doing, and keeps the
//! daemon from leaving while any runs.
//!
//! What is shown of a model is read from the directory each time (a file made
//! or removed by another process is seen at once) together with what the
//! daemon's own work is doing. Work is kept per model and per request:
//! whatever ends a download (a removal, a cancel, a newer download) takes its
//! entry away, and a download that finds its entry gone drops its result.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::CancelToken;
use crate::download::{self, DownloadError, Phase, Progress, Verified};
use crate::ipc::{Busy, Reason};
use crate::model::{ModelSpec, ModelStore};
use crate::{Error, ModelId};

use super::settings::{self, Update};

/// Why a download did not finish (a cancelled one is not a failure).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The server could not be reached or sent something unusable.
    Network,
    /// A file could not be written.
    Io,
    /// The finished file's SHA-256 differs; it was deleted.
    Mismatch,
}

impl Failure {
    const fn code(self) -> &'static str {
        match self {
            Failure::Network => "network",
            Failure::Io => "io",
            Failure::Mismatch => "mismatch",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        [Failure::Network, Failure::Io, Failure::Mismatch]
            .into_iter()
            .find(|failure| failure.code() == code)
    }
}

/// What the daemon is doing for a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    Idle,
    Downloading(Progress),
    /// The last download failed; a new one resumes it.
    Failed(Failure),
}

/// One model as the daemon sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelStatus {
    pub model: ModelId,
    /// The finished file is there, with its size. Whether its content is
    /// right is checked when it is loaded, as before.
    pub installed: bool,
    /// Bytes of an interrupted download that a new one continues.
    pub partial: u64,
    /// The number [`Client::fetch_model`](super::Client::fetch_model)
    /// answered for the download that installed the file, until that file is
    /// seen to be gone. It is kept beside the file, so a later daemon tells it
    /// too: this one may leave as soon as the download ends.
    pub installed_by: Option<u64>,
    pub work: Work,
}

impl ModelStatus {
    /// One line of the answer to `models`.
    fn line(&self) -> String {
        let work = match self.work {
            Work::Idle => "-".to_owned(),
            Work::Downloading(Progress { phase, done, total }) => {
                let phase = match phase {
                    Phase::Downloading => "downloading",
                    Phase::Verifying => "verifying",
                };
                format!("{phase} {done} {total}")
            }
            Work::Failed(failure) => format!("failed {}", failure.code()),
        };
        format!(
            "{} {} {} {} {work}\n",
            self.model.code(),
            u8::from(self.installed),
            self.partial,
            self.installed_by
                .map_or_else(|| "-".to_owned(), |job| job.to_string()),
        )
    }

    fn from_line(line: &str) -> Option<Self> {
        let fields: Vec<&str> = line.split(' ').collect();
        let [model, installed, partial, installed_by, work @ ..] = &fields[..] else {
            return None;
        };
        let progress = |phase, done: &str, total: &str| {
            Some(Work::Downloading(Progress {
                phase,
                done: done.parse().ok()?,
                total: total.parse().ok()?,
            }))
        };
        let work = match work {
            ["-"] => Some(Work::Idle),
            ["downloading", done, total] => progress(Phase::Downloading, done, total),
            ["verifying", done, total] => progress(Phase::Verifying, done, total),
            ["failed", failure] => Failure::from_code(failure).map(Work::Failed),
            _ => None,
        }?;
        Some(Self {
            model: ModelId::from_code(model)?,
            installed: match *installed {
                "0" => false,
                "1" => true,
                _ => return None,
            },
            partial: partial.parse().ok()?,
            installed_by: match *installed_by {
                "-" => None,
                job => Some(job.parse().ok()?),
            },
            work,
        })
    }
}

/// The answer to `models`: one line per model, in [`ModelId::ALL`] order.
pub(super) fn statuses_to_text(statuses: &[ModelStatus]) -> String {
    statuses.iter().map(ModelStatus::line).collect()
}

/// Reads the answer to `models`; `None` unless it names every model once.
pub(super) fn statuses_from_text(text: &str) -> Option<Vec<ModelStatus>> {
    let statuses: Vec<ModelStatus> = text
        .lines()
        .map(ModelStatus::from_line)
        .collect::<Option<_>>()?;
    let models: Vec<ModelId> = statuses.iter().map(|status| status.model).collect();
    (models == ModelId::ALL).then_some(statuses)
}

/// Why a request about a model's files was not carried out.
#[derive(Debug, PartialEq, Eq)]
pub enum ModelError {
    /// The files are in use: another process downloads the model, or a
    /// removal is under way, or the engine did not let go of it in time.
    /// Nothing was changed.
    InUse,
    /// A file could not be written or removed.
    Storage,
    /// The daemon could not be asked.
    Daemon(Error),
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModelError::InUse => f.write_str("the translation model is in use"),
            ModelError::Storage => {
                f.write_str("the translation model file could not be written or removed")
            }
            ModelError::Daemon(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ModelError {}

/// How a model is downloaded and how long a removal waits for the engine.
/// The daemon of a release uses [`Source::official`]; a test serves its own.
#[derive(Clone)]
pub(crate) struct Source {
    pub(crate) spec: fn(ModelId) -> ModelSpec,
    pub(crate) fetch: Fetch,
    /// Longest wait for the engine to let go of a model before its removal.
    pub(crate) release_within: Duration,
    /// How long a failed download still keeps the daemon from leaving, so that
    /// the windows watching it are told why. [`Work::Failed`] is only in
    /// memory, so that no later daemon shows an old failure.
    pub(crate) failure_kept: Duration,
}

pub(crate) type Fetch = Arc<
    dyn Fn(&ModelStore, &CancelToken, &mut dyn FnMut(Progress)) -> Result<Verified, DownloadError>
        + Send
        + Sync,
>;

impl Source {
    pub(crate) fn official() -> Self {
        Self {
            spec: ModelId::spec,
            fetch: Arc::new(download::download),
            release_within: Duration::from_secs(60),
            // Watching windows look twice a second (`translate-ui`).
            failure_kept: Duration::from_secs(5),
        }
    }
}

/// The work of one model: its request's number (so a result is told from an
/// older request's) and what it is doing.
struct Entry {
    id: u64,
    cancel: CancelToken,
    work: Work,
}

#[derive(Default)]
struct Jobs {
    next: u64,
    entries: HashMap<ModelId, Entry>,
    /// Models whose files are being removed: nothing else starts on them.
    removing: HashSet<ModelId>,
}

impl Jobs {
    fn is_current(&self, model: ModelId, id: u64) -> bool {
        self.entries.get(&model).is_some_and(|entry| entry.id == id)
    }

    /// Ends the work of `model`, if any, so that it applies nothing.
    fn drop_entry(&mut self, model: ModelId) {
        if let Some(entry) = self.entries.remove(&model) {
            entry.cancel.cancel();
        }
    }
}

/// Where the number of the download that installed a model's file is kept:
/// beside the file, for every daemon that serves this directory.
fn number_path(store: &ModelStore) -> PathBuf {
    store
        .directory()
        .join(format!("{}.job", store.spec().file_name))
}

fn record_number(store: &ModelStore, id: u64) {
    if let Err(error) = fs::write(number_path(store), id.to_string()) {
        log::warn!("translation model download number not saved: {error}");
    }
}

fn recorded_number(store: &ModelStore) -> Option<u64> {
    let mut text = String::new();
    // No more than a `u64` takes: what is on disk is not trusted.
    File::open(number_path(store))
        .ok()?
        .take(21)
        .read_to_string(&mut text)
        .ok()?;
    text.parse().ok()
}

/// Whether the finished file is there. When it is not, the number of the
/// download that installed it is forgotten, so that a file put there later is
/// not taken for that download's. Called with the jobs locked.
fn installed(store: &ModelStore) -> bool {
    let installed = store.is_installed();
    if !installed {
        let _ = fs::remove_file(number_path(store));
    }
    installed
}

pub(super) struct Models {
    directory: PathBuf,
    source: Source,
    jobs: Mutex<Jobs>,
    /// Counts the work against the daemon's idle time.
    busy: Busy,
}

impl Models {
    pub(super) fn new(directory: PathBuf, source: Source, busy: Busy) -> Self {
        // Downloads are numbered from the time the daemon started, so a
        // number a window kept does not name one of a later daemon.
        let next = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos() as u64);
        let jobs = Jobs {
            next,
            ..Jobs::default()
        };
        Self {
            directory,
            source,
            jobs: Mutex::new(jobs),
            busy,
        }
    }

    fn store(&self, model: ModelId) -> ModelStore {
        ModelStore::with_spec(&self.directory, (self.source.spec)(model))
    }

    fn jobs(&self) -> MutexGuard<'_, Jobs> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Every model, read from the directory and the daemon's own work.
    pub(super) fn statuses(&self) -> Vec<ModelStatus> {
        let jobs = self.jobs();
        ModelId::ALL
            .into_iter()
            .map(|model| {
                let store = self.store(model);
                let installed = installed(&store);
                ModelStatus {
                    model,
                    installed,
                    partial: store.partial_bytes(),
                    installed_by: installed.then(|| recorded_number(&store)).flatten(),
                    work: jobs.entries.get(&model).map_or(Work::Idle, |e| e.work),
                }
            })
            .collect()
    }

    /// Starts getting `model` on a thread of its own, unless it is there or
    /// being got already (a second request joins the first: one download).
    /// A failed earlier one is started again, from the partial file.
    /// Returns the number of the download, none when the model is there.
    pub(super) fn fetch(self: &Arc<Self>, model: ModelId) -> Result<Option<u64>, Reason> {
        let store = self.store(model);
        let total = store.spec().bytes;
        let mut jobs = self.jobs();
        if jobs.removing.contains(&model) {
            return Err(Reason::InUse);
        }
        if let Some(Entry {
            id,
            work: Work::Downloading(_),
            ..
        }) = jobs.entries.get(&model)
        {
            return Ok(Some(*id));
        }
        if installed(&store) {
            return Ok(None);
        }
        let id = jobs.next;
        jobs.next += 1;
        let cancel = CancelToken::new();
        jobs.entries.insert(
            model,
            Entry {
                id,
                cancel: cancel.clone(),
                work: Work::Downloading(Progress {
                    phase: Phase::Downloading,
                    done: store.partial_bytes().min(total),
                    total,
                }),
            },
        );
        let counted = self.busy.begin();
        let this = self.clone();
        let spawned = thread::Builder::new()
            .name("translate-model".into())
            .spawn(move || {
                if this.run(model, id, &store, &cancel) {
                    // The daemon may have been told to leave.
                    thread::sleep(this.source.failure_kept);
                }
                drop(counted);
            });
        if spawned.is_err() {
            jobs.entries.remove(&model);
            return Err(Reason::Storage);
        }
        Ok(Some(id))
    }

    /// Runs `act` unless the files of `model` are being removed, which
    /// nothing may start on: the removal begins under the same lock, so what
    /// `act` queues is there before the engine is told to let go of the model
    /// (and is cancelled with it), or is refused.
    pub(super) fn unless_removing<T>(
        &self,
        model: ModelId,
        act: impl FnOnce() -> Result<T, Reason>,
    ) -> Result<T, Reason> {
        let jobs = self.jobs();
        if jobs.removing.contains(&model) {
            return Err(Reason::NoModel);
        }
        let done = act();
        drop(jobs);
        done
    }

    /// Returns whether there is a failure to tell.
    fn run(&self, model: ModelId, id: u64, store: &ModelStore, cancel: &CancelToken) -> bool {
        let mut first = false;
        let result = (self.source.fetch)(store, cancel, &mut |progress| {
            if let Some(entry) = self.jobs().entries.get_mut(&model)
                && entry.id == id
            {
                entry.work = Work::Downloading(progress);
            }
        })
        .and_then(|verified| {
            // The file gets its name only while this request is still the
            // model's work: a removal that took it away has deleted the files
            // and must not find the model back.
            let jobs = self.jobs();
            if !jobs.is_current(model, id) {
                return Err(DownloadError::Cancelled);
            }
            let installed = verified.install(cancel);
            // The first model on this machine becomes the default, for both
            // products and whether or not a window watches. Decided here,
            // one install at a time, so that models finishing together
            // do not both think they are first.
            first = installed.is_ok()
                && ModelId::ALL
                    .into_iter()
                    .filter(|other| *other != model)
                    .all(|other| !self.store(other).is_installed());
            drop(jobs);
            installed
        });
        if first {
            let settings = settings::Store::in_directory(&self.directory);
            if let Err(error) = settings.update(Update {
                model: Some(model),
                device: None,
            }) {
                log::warn!("translation default model not saved: {error}");
            }
        }
        let mut jobs = self.jobs();
        if !jobs.is_current(model, id) {
            return false;
        }
        match result {
            // Told only now, with the default model saved.
            Ok(()) => {
                record_number(store, id);
                jobs.entries.remove(&model);
            }
            Err(DownloadError::Cancelled) => {
                jobs.entries.remove(&model);
            }
            Err(error) => {
                log::warn!("translation model download failed: {error}");
                let failure = match error {
                    DownloadError::Mismatch => Failure::Mismatch,
                    DownloadError::Io(_) => Failure::Io,
                    DownloadError::Network(_) | DownloadError::Cancelled => Failure::Network,
                };
                if let Some(entry) = jobs.entries.get_mut(&model) {
                    entry.work = Work::Failed(failure);
                }
                return true;
            }
        }
        false
    }

    /// Stops the download of `model`; what was fetched stays, to be continued
    /// or removed. A failure that was shown is cleared.
    pub(super) fn cancel(&self, model: ModelId) {
        self.jobs().drop_entry(model);
    }

    /// Deletes the files of `model`: stops its download, has `release` let go
    /// of it (it gets the longest wait; false means the engine still holds
    /// it), and removes the finished and the partial file. When it cannot
    /// let go, or another process is downloading the model, nothing is
    /// removed. Requests for the model are refused meanwhile.
    pub(super) fn remove(
        &self,
        model: ModelId,
        release: impl FnOnce(Duration) -> bool,
    ) -> Result<(), Reason> {
        {
            let mut jobs = self.jobs();
            if !jobs.removing.insert(model) {
                return Err(Reason::InUse);
            }
            jobs.drop_entry(model);
        }
        let result = if release(self.source.release_within) {
            self.store(model).remove().map_err(|error| {
                if error.kind() == io::ErrorKind::WouldBlock {
                    Reason::InUse
                } else {
                    log::warn!("translation model removal failed: {error}");
                    Reason::Storage
                }
            })
        } else {
            Err(Reason::InUse)
        };
        let mut jobs = self.jobs();
        jobs.removing.remove(&model);
        // Forgets the number if the file went; a failed removal that left
        // the file keeps it.
        installed(&self.store(model));
        drop(jobs);
        result
    }
}
