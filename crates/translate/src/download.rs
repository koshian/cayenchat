// SPDX-License-Identifier: MPL-2.0
//! Downloads the model: resumable, bounded by the expected size and checked
//! against its SHA-256 before it becomes the model file.
//!
//! The bytes go to `<file>.part`. A later call continues from what is there
//! with a `Range` request; a server that answers `200` instead of `206` makes
//! it start over. Only a file whose size and SHA-256 match is renamed to the
//! final name, so [`ModelStore::is_installed`] never sees a half file.

use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use crate::CancelToken;
use crate::model::{HashError, ModelStore};

/// What the download is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Downloading,
    /// Reading the finished file to compare its SHA-256.
    Verifying,
}

/// Progress, in bytes of the file (of the partial file while verifying).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub done: u64,
    pub total: u64,
}

#[derive(Debug)]
pub enum DownloadError {
    Cancelled,
    /// The request failed or the server answered something unusable.
    Network(String),
    /// A file operation failed.
    Io(io::Error),
    /// The finished file's SHA-256 differs; it was deleted.
    Mismatch,
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DownloadError::Cancelled => f.write_str("the download was cancelled"),
            DownloadError::Network(message) => write!(f, "download failed: {message}"),
            DownloadError::Io(error) => write!(f, "could not write the model file: {error}"),
            DownloadError::Mismatch => f.write_str("the downloaded file's checksum does not match"),
        }
    }
}

impl std::error::Error for DownloadError {}

impl From<io::Error> for DownloadError {
    fn from(error: io::Error) -> Self {
        DownloadError::Io(error)
    }
}

const CHUNK: usize = 64 * 1024;
/// One read on the socket that gets no data for this long fails (a later call
/// resumes the download). The cancel token is looked at between reads, so a
/// cancel takes effect within this time even when the server went silent.
const READ_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(10)
};

/// A download whose file is whole and verified but still has its partial name,
/// so nothing counts it as there. [`Verified::install`] gives it the final
/// name: call it where the result is acted on, so that the file appears
/// together with what follows from it (#1232). Dropped instead, the partial
/// file stays and the next download verifies it again.
#[derive(Debug)]
#[must_use]
pub struct Verified {
    store: ModelStore,
    /// Keeps other downloads off the partial file; `None` when the finished
    /// file was there already.
    pending: Option<WriterGuard>,
}

impl Verified {
    /// Renames the partial file to the model file, unless `cancel` is set.
    /// Only reads and changes directory entries, so it is cheap enough for
    /// the UI thread.
    ///
    /// A process sharing the directory that does not take the lock (an older
    /// CayenChat) may have named the file since it was verified here. A model
    /// file that is there is kept, and nothing is removed before the rename
    /// (which replaces a file of the wrong size), so a failure loses nothing.
    pub fn install(self, cancel: &CancelToken) -> Result<(), DownloadError> {
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        if self.store.is_installed() {
            return Ok(());
        }
        if self.pending.is_none() {
            return Err(io::Error::from(io::ErrorKind::NotFound).into());
        }
        // Nothing of the check is kept: every load hashes the file again
        // (#1205).
        fs::rename(self.store.partial_path(), self.store.path()).or_else(|error| {
            // Named by another process just now.
            if self.store.is_installed() {
                Ok(())
            } else {
                Err(error.into())
            }
        })
    }
}

/// Downloads the model of `store` from the publisher (Hugging Face, over
/// HTTPS only), resuming a partial file, and verifies it; the file gets its
/// name from [`Verified::install`]. Blocks; run it on a background thread.
/// `progress` is called after each chunk, at most about once per percent.
pub fn download(
    store: &ModelStore,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(Progress),
) -> Result<Verified, DownloadError> {
    download_from(&store.spec().url(), true, store, cancel, progress)
}

fn download_from(
    url: &str,
    https_only: bool,
    store: &ModelStore,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(Progress),
) -> Result<Verified, DownloadError> {
    let total = store.spec().bytes;
    let verified = |pending| Verified {
        store: store.clone(),
        pending,
    };
    if store.is_installed() {
        return Ok(verified(None));
    }
    fs::create_dir_all(store.directory())?;
    // One writer per partial file among all processes: a call that comes while
    // an earlier one (cancelled, but still waiting for the server; or another
    // process's) is running, or verified and not yet installed, waits for it.
    // Another process's progress is shown meanwhile, once per percent.
    let mut shown = store.partial_bytes().min(total) * 100 / total;
    let writer = WriterGuard::acquire(store.lock_path(), cancel, &mut || {
        let done = store.partial_bytes().min(total);
        if done * 100 / total > shown {
            shown = done * 100 / total;
            progress(Progress {
                phase: Phase::Downloading,
                done,
                total,
            });
        }
    })?;
    if store.is_installed() {
        return Ok(verified(None));
    }
    let partial = store.partial_path();
    let mut have = store.partial_bytes();
    if have > total {
        fs::remove_file(&partial)?;
        have = 0;
    }
    if have < total {
        have = fetch(url, https_only, store, have, cancel, progress)?;
    }
    if have != total {
        return Err(DownloadError::Network(
            "the server sent fewer bytes than expected".into(),
        ));
    }
    verify(store, cancel, progress)?;
    Ok(verified(Some(writer)))
}

/// The lock files this process holds, each with its open, locked handle. The
/// window that started a download only cancels it on close and does not wait,
/// so a download started right after may find the old one still waiting for
/// the server; and a removal has to tell this process's lock from another's.
static WRITING: Mutex<Vec<(PathBuf, File)>> = Mutex::new(Vec::new());

fn writing() -> MutexGuard<'static, Vec<(PathBuf, File)>> {
    WRITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Takes the lock on `path` (a [`ModelStore::lock_path`]) that keeps the
/// processes sharing a model directory off each other's partial file; `None`
/// when another one holds it. The system gives it back when the handle is
/// closed, also when the process dies, so the file is left in place (removing
/// it would let two processes lock two different files).
fn try_lock(path: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Runs `remove` while no other process can write the partial file of `lock`;
/// does not wait, but fails with `WouldBlock` when one is. A download of this
/// process does not stop it: its lock keeps the others out, and it has been
/// cancelled by whoever removes the files.
pub(crate) fn exclude_other_processes(
    lock: &Path,
    remove: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    // Held during `remove`, so this process's lock cannot go away meanwhile.
    let writing = writing();
    if writing.iter().any(|(path, _)| path == lock) {
        return remove();
    }
    let file = match try_lock(lock) {
        Ok(Some(file)) => file,
        Ok(None) => return Err(io::ErrorKind::WouldBlock.into()),
        // No model directory, so nothing to remove.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let result = remove();
    // Closing alone may release it late on Windows.
    let _ = file.unlock();
    result
}

/// Holds the right to write one partial file until dropped, against this and
/// every other process.
#[derive(Debug)]
struct WriterGuard(PathBuf);

impl WriterGuard {
    /// Waits for the current writer of `path` to finish; gives up with
    /// `Cancelled` when `cancel` is set meanwhile. A cancelled writer of this
    /// process ends within `READ_TIMEOUT`; one of another process may take as
    /// long as its download, and `other_process` is called while it does.
    fn acquire(
        path: PathBuf,
        cancel: &CancelToken,
        other_process: &mut dyn FnMut(),
    ) -> Result<Self, DownloadError> {
        loop {
            if cancel.is_cancelled() {
                return Err(DownloadError::Cancelled);
            }
            let mut in_other_process = false;
            {
                let mut writing = writing();
                if !writing.iter().any(|(held, _)| *held == path) {
                    match try_lock(&path)? {
                        Some(file) => {
                            writing.push((path.clone(), file));
                            return Ok(WriterGuard(path));
                        }
                        None => in_other_process = true,
                    }
                }
            }
            if in_other_process {
                other_process();
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for WriterGuard {
    fn drop(&mut self) {
        writing().retain(|(path, file)| {
            let ours = *path == self.0;
            if ours {
                let _ = file.unlock();
            }
            !ours
        });
    }
}

/// Appends the bytes from `have` on to the partial file; returns its new size.
fn fetch(
    url: &str,
    https_only: bool,
    store: &ModelStore,
    mut have: u64,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(Progress),
) -> Result<u64, DownloadError> {
    let total = store.spec().bytes;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(https_only)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        // Each read on the socket, headers and body alike, may wait this long.
        .timeout_per_read(Some(READ_TIMEOUT))
        // A backstop for the whole body (the model is a few hundred MB).
        .timeout_recv_body(Some(Duration::from_secs(3 * 3600)))
        .build()
        .into();
    let mut request = agent.get(url);
    if have > 0 {
        request = request.header("Range", format!("bytes={have}-"));
    }
    let response = request.call();
    // A cancel that came while waiting for the server wins over what the
    // server (or a proxy) answered, an error included.
    if cancel.is_cancelled() {
        return Err(DownloadError::Cancelled);
    }
    let response = response.map_err(|error| DownloadError::Network(error.to_string()))?;
    let status = response.status().as_u16();
    let resumed = match status {
        206 => true,
        200 => false,
        416 => {
            // The partial file is not a prefix of what the server has.
            let _ = fs::remove_file(store.partial_path());
            return Err(DownloadError::Network(
                "the partial file was refused".into(),
            ));
        }
        other => return Err(DownloadError::Network(format!("HTTP status {other}"))),
    };
    if !resumed {
        have = 0;
    }
    // Before the file is touched: a cancel that came while waiting for the
    // response must not truncate or extend the partial file.
    if cancel.is_cancelled() {
        return Err(DownloadError::Cancelled);
    }
    let mut file = if resumed {
        OpenOptions::new().append(true).open(store.partial_path())?
    } else {
        File::create(store.partial_path())?
    };
    // Every read on the socket has a time limit (`READ_TIMEOUT`), so this
    // thread is never stuck for longer than that: it looks at the cancel
    // token between reads and gives the connection up when it returns.
    let mut body = response.into_body();
    let mut reader = body.as_reader();
    let mut buffer = vec![0u8; CHUNK];
    let mut last_report = u64::MAX;
    loop {
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) => {
                if cancel.is_cancelled() {
                    return Err(DownloadError::Cancelled);
                }
                return Err(DownloadError::Network(error.to_string()));
            }
        };
        // Never write more than the file is known to hold.
        if have + read as u64 > total {
            return Err(DownloadError::Network(
                "the server sent too many bytes".into(),
            ));
        }
        file.write_all(&buffer[..read])?;
        have += read as u64;
        let percent = have * 100 / total;
        if percent != last_report {
            last_report = percent;
            progress(Progress {
                phase: Phase::Downloading,
                done: have,
                total,
            });
        }
    }
    file.flush()?;
    file.sync_all()?;
    Ok(have)
}

/// Compares the partial file's SHA-256; a mismatch deletes it.
fn verify(
    store: &ModelStore,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), DownloadError> {
    let total = store.spec().bytes;
    let mut file = File::open(store.partial_path())?;
    let mut last_report = u64::MAX;
    let digest = crate::model::hash(&mut file, total, cancel, &mut |done| {
        let percent = done * 100 / total;
        if percent != last_report {
            last_report = percent;
            progress(Progress {
                phase: Phase::Verifying,
                done,
                total,
            });
        }
    })
    .map_err(|error| match error {
        HashError::Cancelled => DownloadError::Cancelled,
        HashError::Io(error) => DownloadError::Io(error),
        // Longer than the pinned file: the same as a different hash.
        HashError::TooLong => DownloadError::Mismatch,
    });
    drop(file);
    let digest = match digest {
        Ok(digest) => digest,
        Err(DownloadError::Mismatch) => {
            let _ = fs::remove_file(store.partial_path());
            return Err(DownloadError::Mismatch);
        }
        Err(error) => return Err(error),
    };
    if digest != store.spec().sha256 {
        let _ = fs::remove_file(store.partial_path());
        return Err(DownloadError::Mismatch);
    }
    // A cancel that came with the last chunk must not complete the file.
    if cancel.is_cancelled() {
        return Err(DownloadError::Cancelled);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;
    use std::time::Instant;

    use sha2::{Digest, Sha256};

    use super::*;
    use crate::model::{ModelSpec, PLAMO_3_TRANSLATE_0_8B};

    const BODY: &[u8] = b"0123456789abcdefghij";

    fn sha256(bytes: &[u8]) -> &'static str {
        let digest: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Box::leak(digest.into_boxed_str())
    }

    /// Serves `BODY` over plain HTTP, honouring `Range: bytes=N-` when
    /// `ranges` is set, and counts the requests.
    fn serve(ranges: bool) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model.gguf", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let counter = count.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                counter.fetch_add(1, Ordering::SeqCst);
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut start = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(rest) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        start = rest.trim().trim_end_matches('-').parse().unwrap();
                    }
                }
                let (status, body) = if ranges && start > 0 {
                    ("206 Partial Content", &BODY[start..])
                } else {
                    ("200 OK", BODY)
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        (url, count)
    }

    fn store(dir: &std::path::Path, sha: &'static str) -> ModelStore {
        ModelStore::with_spec(
            dir,
            ModelSpec {
                bytes: BODY.len() as u64,
                sha256: sha,
                ..PLAMO_3_TRANSLATE_0_8B
            },
        )
    }

    #[test]
    fn downloads_and_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let (url, _) = serve(true);
        let mut seen = Vec::new();
        let verified = download_from(&url, false, &store, &CancelToken::new(), &mut |p| {
            seen.push(p)
        })
        .unwrap();
        // Not there until it is installed.
        assert!(!store.is_installed());
        verified.install(&CancelToken::new()).unwrap();
        assert!(store.is_installed());
        assert!(!store.partial_path().exists());
        assert_eq!(fs::read(store.path()).unwrap(), BODY);
        assert!(seen.iter().any(|p| p.phase == Phase::Verifying));
    }

    #[test]
    fn resumes_a_partial_file_with_a_range_request() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        fs::write(store.partial_path(), &BODY[..8]).unwrap();
        let (url, _) = serve(true);
        install(download_from(
            &url,
            false,
            &store,
            &CancelToken::new(),
            &mut |_| {},
        ));
        assert_eq!(fs::read(store.path()).unwrap(), BODY);
    }

    fn install(result: Result<Verified, DownloadError>) {
        result.unwrap().install(&CancelToken::new()).unwrap();
    }

    #[test]
    fn a_verified_file_that_was_not_installed_is_installed_without_a_request() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let (url, count) = serve(true);
        let cancel = CancelToken::new();
        let verified = download_from(&url, false, &store, &cancel, &mut |_| {}).unwrap();
        // Cancelled after the check, before the name.
        cancel.cancel();
        assert!(matches!(
            verified.install(&cancel),
            Err(DownloadError::Cancelled)
        ));
        assert!(!store.path().exists());
        assert_eq!(fs::read(store.partial_path()).unwrap(), BODY);
        install(download_from(
            &url,
            false,
            &store,
            &CancelToken::new(),
            &mut |_| {},
        ));
        assert!(store.is_installed());
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    /// A verified download of `BODY` that is not yet installed.
    fn pending(store: &ModelStore) -> Verified {
        let (url, _) = serve(true);
        download_from(&url, false, store, &CancelToken::new(), &mut |_| {}).unwrap()
    }

    #[test]
    fn a_late_install_keeps_a_file_that_was_named_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let verified = pending(&store);
        // Another process, which does not take the lock, verifies the same
        // partial file and names it first.
        fs::rename(store.partial_path(), store.path()).unwrap();
        verified.install(&CancelToken::new()).unwrap();
        assert_eq!(fs::read(store.path()).unwrap(), BODY);
    }

    #[test]
    fn an_install_replaces_a_file_of_the_wrong_size() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let verified = pending(&store);
        fs::write(store.path(), b"short").unwrap();
        verified.install(&CancelToken::new()).unwrap();
        assert_eq!(fs::read(store.path()).unwrap(), BODY);
    }

    #[test]
    fn a_failed_rename_removes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let verified = pending(&store);
        fs::remove_file(store.partial_path()).unwrap();
        fs::write(store.path(), b"short").unwrap();
        assert!(matches!(
            verified.install(&CancelToken::new()),
            Err(DownloadError::Io(_))
        ));
        assert_eq!(fs::read(store.path()).unwrap(), b"short");
    }

    #[test]
    fn starts_over_when_the_server_ignores_the_range() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        fs::write(store.partial_path(), b"stale").unwrap();
        let (url, _) = serve(false);
        install(download_from(
            &url,
            false,
            &store,
            &CancelToken::new(),
            &mut |_| {},
        ));
        assert_eq!(fs::read(store.path()).unwrap(), BODY);
    }

    #[test]
    fn a_wrong_checksum_deletes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(b"something else"));
        let (url, _) = serve(true);
        let result = download_from(&url, false, &store, &CancelToken::new(), &mut |_| {});
        assert!(matches!(result, Err(DownloadError::Mismatch)));
        assert!(!store.path().exists());
        assert!(!store.partial_path().exists());
    }

    #[test]
    fn a_byte_appended_at_the_last_progress_report_is_a_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let (url, _) = serve(true);
        let partial = store.partial_path();
        let result = download_from(&url, false, &store, &CancelToken::new(), &mut |p| {
            if p.phase == Phase::Verifying && p.done == p.total {
                use std::io::Write;
                let mut file = fs::OpenOptions::new().append(true).open(&partial).unwrap();
                file.write_all(b"x").unwrap();
            }
        });
        assert!(matches!(result, Err(DownloadError::Mismatch)));
        assert!(!store.path().exists());
    }

    #[test]
    fn a_cancel_at_the_last_progress_report_makes_no_finished_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let (url, _) = serve(true);
        let cancel = CancelToken::new();
        let canceller = cancel.clone();
        let result = download_from(&url, false, &store, &cancel, &mut |p| {
            if p.phase == Phase::Verifying && p.done == p.total {
                canceller.cancel();
            }
        });
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert!(!store.path().exists());
        assert!(store.partial_path().exists());
    }

    #[test]
    fn refuses_plain_http_in_production() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let (url, count) = serve(true);
        let result = download_from(&url, true, &store, &CancelToken::new(), &mut |_| {});
        assert!(matches!(result, Err(DownloadError::Network(_))));
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn cancel_stops_before_the_next_chunk_and_keeps_the_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let (url, _) = serve(true);
        let cancel = CancelToken::new();
        cancel.cancel();
        let result = download_from(&url, false, &store, &cancel, &mut |_| {});
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert!(!store.is_installed());
    }

    /// Sends the headers and the first five bytes of `BODY`, then goes silent
    /// with the connection open. The sleeping thread keeps the socket.
    fn serve_then_stall() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model.gguf", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    BODY.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&BODY[..5]);
                let _ = stream.flush();
                thread::sleep(Duration::from_secs(30));
            }
        });
        url
    }

    #[test]
    fn cancel_ends_a_download_whose_body_stalls() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let url = serve_then_stall();
        let cancel = CancelToken::new();
        let canceller = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            canceller.cancel();
        });
        let started = Instant::now();
        let result = download_from(&url, false, &store, &cancel, &mut |_| {});
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        // Within one read timeout (plus slack): the cancel ended it.
        assert!(
            started.elapsed() < READ_TIMEOUT * 3,
            "{:?}",
            started.elapsed()
        );
        assert!(!store.is_installed());
        assert_eq!(fs::read(store.partial_path()).unwrap(), &BODY[..5]);
    }

    #[test]
    fn a_cancel_while_waiting_wins_over_a_late_connection_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model.gguf", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(600));
            // A proxy refusing late, like a 502 to CONNECT.
            let _ = stream.write_all(b"garbage\r\n\r\n");
        });
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let cancel = CancelToken::new();
        let canceller = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            canceller.cancel();
        });
        let result = download_from(&url, false, &store, &cancel, &mut |_| {});
        assert!(
            matches!(result, Err(DownloadError::Cancelled)),
            "{result:?}"
        );
    }

    /// Answers the first request only after `delay`, with the whole body.
    fn serve_late(delay: Duration) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model.gguf", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                }
                thread::sleep(delay);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    BODY.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(BODY);
            }
        });
        url
    }

    #[test]
    fn a_new_download_waits_for_a_cancelled_one_that_still_waits_for_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let sha = sha256(BODY);
        let late = serve_late(Duration::from_millis(600));
        let (fast, _) = serve(true);
        let old_done = Arc::new(AtomicUsize::new(0));

        let old_cancel = CancelToken::new();
        let old = {
            let (store, cancel, done) =
                (store(dir.path(), sha), old_cancel.clone(), old_done.clone());
            thread::spawn(move || {
                let result = download_from(&late, false, &store, &cancel, &mut |_| {});
                done.store(1, Ordering::SeqCst);
                result
            })
        };
        thread::sleep(Duration::from_millis(150));
        // The window closes: the old download is cancelled, not awaited.
        old_cancel.cancel();

        let store = store(dir.path(), sha);
        let mut old_was_done_at_first_progress = None;
        install(download_from(
            &fast,
            false,
            &store,
            &CancelToken::new(),
            &mut |_| {
                old_was_done_at_first_progress.get_or_insert(old_done.load(Ordering::SeqCst) == 1);
            },
        ));
        assert_eq!(old_was_done_at_first_progress, Some(true));
        assert!(matches!(old.join().unwrap(), Err(DownloadError::Cancelled)));
        assert_eq!(fs::read(store.path()).unwrap(), BODY);
    }

    #[test]
    fn a_cancelled_download_does_not_touch_the_partial_file_after_a_late_response() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        fs::write(store.partial_path(), &BODY[..8]).unwrap();
        let url = serve_late(Duration::from_millis(400));
        let cancel = CancelToken::new();
        let canceller = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            canceller.cancel();
        });
        let result = download_from(&url, false, &store, &cancel, &mut |_| {});
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert_eq!(fs::read(store.partial_path()).unwrap(), &BODY[..8]);
    }

    const CHILD_DIRECTORY: &str = "CAYENCHAT_TEST_DOWNLOAD_DIRECTORY";
    const CHILD_URL: &str = "CAYENCHAT_TEST_DOWNLOAD_URL";

    /// The other process of [`OtherProcess`], not a test of its own: it
    /// downloads, and after its first chunk says so and stays there, holding
    /// the lock, until a line arrives on its standard input.
    #[test]
    #[ignore = "run by the tests of two processes"]
    fn the_other_process() {
        let (Ok(directory), Ok(url)) = (std::env::var(CHILD_DIRECTORY), std::env::var(CHILD_URL))
        else {
            return;
        };
        let store = store(Path::new(&directory), sha256(BODY));
        let mut held = false;
        install(download_from(
            &url,
            false,
            &store,
            &CancelToken::new(),
            &mut |_| {
                if !held {
                    held = true;
                    fs::write(store.directory().join("holding"), b"").unwrap();
                    let mut input = String::new();
                    io::stdin().read_line(&mut input).unwrap();
                }
            },
        ));
    }

    /// A second process of this test binary in the middle of a download into
    /// `directory`: five bytes are in the partial file.
    struct OtherProcess {
        child: Option<Child>,
        continue_download: Arc<AtomicBool>,
    }

    impl OtherProcess {
        fn downloading(directory: &Path) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/model.gguf", listener.local_addr().unwrap());
            let continue_download = Arc::new(AtomicBool::new(false));
            let server_continue = continue_download.clone();
            thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    BODY.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&BODY[..5]);
                // Keep the response open until the parent lets the child
                // continue, so the child never races a socket timeout while
                // holding the download lock for the test.
                while !server_continue.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(10));
                }
                let _ = stream.write_all(&BODY[5..]);
            });
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "download::tests::the_other_process", "--ignored"])
                .env(CHILD_DIRECTORY, directory)
                .env(CHILD_URL, url)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut other = OtherProcess {
                child: Some(child),
                continue_download,
            };
            let started = Instant::now();
            while !directory.join("holding").exists() {
                let child = other.child.as_mut().unwrap();
                if let Some(status) = child.try_wait().unwrap() {
                    let child = other.child.take().unwrap();
                    let output = child.wait_with_output().unwrap();
                    panic!(
                        "child exited early with {}; stdout: {}; stderr: {}",
                        status,
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr),
                    );
                }
                assert!(started.elapsed() < Duration::from_secs(30));
                thread::sleep(Duration::from_millis(10));
            }
            other
        }

        /// Lets it finish its download.
        fn finish(mut self) {
            self.continue_download.store(true, Ordering::SeqCst);
            self.child
                .as_mut()
                .unwrap()
                .stdin
                .take()
                .unwrap()
                .write_all(b"\n")
                .unwrap();
            let output = self.child.take().unwrap().wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "child exited with {}; stdout: {}; stderr: {}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
        }
    }

    impl Drop for OtherProcess {
        fn drop(&mut self) {
            self.continue_download.store(true, Ordering::SeqCst);
            if let Some(child) = &mut self.child {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[test]
    fn a_download_waits_for_the_one_of_another_process() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let other = OtherProcess::downloading(dir.path());
        let (url, count) = serve(true);

        // Waiting can be cancelled.
        let cancel = CancelToken::new();
        let canceller = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            canceller.cancel();
        });
        let result = download_from(&url, false, &store, &cancel, &mut |_| {});
        assert!(matches!(result, Err(DownloadError::Cancelled)));

        let waiting = {
            let (store, url) = (store.clone(), url.clone());
            thread::spawn(move || {
                install(download_from(
                    &url,
                    false,
                    &store,
                    &CancelToken::new(),
                    &mut |_| {},
                ));
            })
        };
        thread::sleep(Duration::from_millis(300));
        assert!(!waiting.is_finished());
        other.finish();
        waiting.join().unwrap();
        assert_eq!(fs::read(store.path()).unwrap(), BODY);
        // What the other one fetched was used.
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn another_process_keeps_its_partial_file_from_being_removed() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let other = OtherProcess::downloading(dir.path());
        assert_eq!(
            store.remove().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(store.partial_path()).unwrap(), &BODY[..5]);
        other.finish();
        assert!(store.is_installed());
        store.remove().unwrap();
        assert!(!store.path().exists());
    }

    #[test]
    fn a_process_that_died_leaves_no_lock() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        drop(OtherProcess::downloading(dir.path()));
        store.remove().unwrap();
        assert!(!store.partial_path().exists());
    }

    /// A cancelled download of this process may still wait for the server
    /// when its partial file is removed.
    #[test]
    fn the_own_lock_does_not_stop_a_removal() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let verified = pending(&store);
        store.remove().unwrap();
        assert!(!store.partial_path().exists());
        drop(verified);
    }

    #[test]
    fn a_body_that_stalls_ends_with_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), sha256(BODY));
        let url = serve_then_stall();
        let result = download_from(&url, false, &store, &CancelToken::new(), &mut |_| {});
        assert!(matches!(result, Err(DownloadError::Network(_))));
        assert_eq!(fs::read(store.partial_path()).unwrap(), &BODY[..5]);
    }
}
