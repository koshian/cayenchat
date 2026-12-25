// SPDX-License-Identifier: MPL-2.0
//! Getting, checking and removing models through the daemon (D131), against a
//! local server that serves a small stand-in for a model, in a temporary
//! directory.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

use sha2::{Digest, Sha256};

use super::*;
use crate::daemon::models::{statuses_from_text, statuses_to_text};
use crate::download;
use crate::model::{ModelSpec, ModelStore};

const SIZE: usize = 40_000;
const MODEL: ModelId = ModelId::Plamo0_8b;

fn body() -> Vec<u8> {
    (0..SIZE).map(|i| (i % 251) as u8).collect()
}

fn sha256(bytes: &[u8]) -> &'static str {
    let digest: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Box::leak(digest.into_boxed_str())
}

fn good_spec(model: ModelId) -> ModelSpec {
    static SHA: OnceLock<&'static str> = OnceLock::new();
    ModelSpec {
        bytes: SIZE as u64,
        sha256: SHA.get_or_init(|| sha256(&body())),
        ..model.spec()
    }
}

/// The publisher's file is not the one the spec pins.
fn wrong_spec(model: ModelId) -> ModelSpec {
    ModelSpec {
        sha256: sha256(b"another file"),
        ..good_spec(model)
    }
}

/// What the server has done. While it is closed the server sends the model
/// slowly (so a download stays in progress and does not time out); open, it
/// sends the rest at once.
#[derive(Default)]
struct Gate {
    open: AtomicBool,
    requests: AtomicUsize,
    /// The first byte each request asked for.
    starts: Mutex<Vec<usize>>,
}

impl Gate {
    fn open(&self) {
        self.open.store(true, Ordering::SeqCst);
    }
}

fn serve_model(gate: Arc<Gate>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model.gguf", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let stream = stream.unwrap();
            let gate = gate.clone();
            thread::spawn(move || {
                let _ = answer(stream, &gate);
            });
        }
    });
    url
}

fn answer(mut stream: std::net::TcpStream, gate: &Gate) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut start = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim().is_empty() {
            break;
        }
        if let Some(rest) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
            start = rest.trim().trim_end_matches('-').parse().unwrap();
        }
    }
    gate.requests.fetch_add(1, Ordering::SeqCst);
    gate.starts.lock().unwrap().push(start);
    let body = body();
    let rest = &body[start..];
    let status = if start > 0 {
        "206 Partial Content"
    } else {
        "200 OK"
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        rest.len()
    )?;
    let mut sent = 0;
    while sent < rest.len() {
        let step = if gate.open.load(Ordering::SeqCst) {
            rest.len() - sent
        } else {
            16.min(rest.len() - sent)
        };
        stream.write_all(&rest[sent..sent + step])?;
        sent += step;
        if !gate.open.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}

fn source_of(url: String, spec: fn(ModelId) -> ModelSpec) -> Source {
    Source {
        spec,
        fetch: Arc::new(move |store, cancel, progress| {
            download::download_from(&url, false, store, cancel, progress)
        }),
        release_within: Duration::from_secs(5),
        failure_kept: Duration::ZERO,
    }
}

/// A daemon that gets its models from a local server.
fn serving(gate: &Arc<Gate>, idle: Duration) -> Running {
    run_from(
        upper(Arc::default()),
        idle,
        source_of(serve_model(gate.clone()), good_spec),
    )
}

fn store(daemon: &Running) -> ModelStore {
    ModelStore::with_spec(&daemon.models, good_spec(MODEL))
}

fn status(client: &Client) -> ModelStatus {
    client.models().unwrap()[0]
}

fn installed(client: &Client) -> bool {
    status(client).installed
}

/// Puts the finished file there, as another process would.
fn install_by_hand(store: &ModelStore) {
    fs::create_dir_all(store.directory()).unwrap();
    fs::write(store.path(), body()).unwrap();
}

#[test]
fn the_model_list_is_read_back_whole() {
    let statuses: Vec<ModelStatus> = ModelId::ALL
        .into_iter()
        .enumerate()
        .map(|(i, model)| ModelStatus {
            model,
            installed: i == 1,
            partial: i as u64 * 7,
            installed_by: (i == 1).then_some(u64::MAX),
            work: match i {
                0 => Work::Idle,
                1 => Work::Downloading(download::Progress {
                    phase: download::Phase::Verifying,
                    done: 3,
                    total: 9,
                }),
                2 => Work::Failed(Failure::Mismatch),
                _ => Work::Failed(Failure::Network),
            },
        })
        .collect();
    let text = statuses_to_text(&statuses);
    assert_eq!(statuses_from_text(&text), Some(statuses));
    for bad in [
        "",
        "0.8b 1 0 - -\n",
        "0.8b 2 0 - -\n2b 0 0 - -\n8b 0 0 - -\n31b 0 0 - -\n",
        "0.8b 0 0 - failed oops\n2b 0 0 - -\n8b 0 0 - -\n31b 0 0 - -\n",
        "0.8b 0 0 - -\n0.8b 0 0 - -\n8b 0 0 - -\n31b 0 0 - -\n",
    ] {
        assert_eq!(statuses_from_text(bad), None, "{bad:?}");
    }
}

#[test]
fn a_model_is_downloaded_verified_and_installed_by_the_daemon() {
    let gate = Arc::new(Gate::default());
    gate.open();
    let daemon = serving(&gate, KEPT);
    let client = daemon.client();
    assert_eq!(
        status(&client),
        ModelStatus {
            model: MODEL,
            installed: false,
            partial: 0,
            installed_by: None,
            work: Work::Idle
        }
    );
    let job = client.fetch_model(MODEL).unwrap();
    // The file is there before the job ends: wait for the job itself.
    until(|| status(&client).installed_by == job);
    let done = status(&client);
    assert_eq!(
        (done.installed, done.partial, done.work),
        (true, 0, Work::Idle)
    );
    assert_eq!(fs::read(store(&daemon).path()).unwrap(), body());
    // Nothing to get now: no second request to the server.
    client.fetch_model(MODEL).unwrap();
    assert_eq!(gate.requests.load(Ordering::SeqCst), 1);
}

#[test]
fn a_leave_while_a_model_is_got_waits_for_the_download() {
    let gate = Arc::new(Gate::default());
    let daemon = serving(&gate, KEPT);
    let client = daemon.client();
    client.fetch_model(MODEL).unwrap();
    until(|| status(&client).partial > 100);
    client.leave();
    thread::sleep(Duration::from_millis(300));
    assert!(daemon.ended.try_recv().is_err());
    // Later requests are answered and do not take the leave back.
    assert_eq!(status(&client).installed_by, None);
    gate.open();
    has_left(&daemon);
    assert_eq!(fs::read(store(&daemon).path()).unwrap(), body());
}

/// The window that asked learns of its download from the next daemon when
/// this one leaves as soon as it ends (#1976); a download stopped and asked
/// for again elsewhere has its own number there too.
#[test]
fn the_next_daemon_tells_which_download_installed_the_file() {
    let gate = Arc::new(Gate::default());
    let daemon = serving(&gate, KEPT);
    let (window, other) = (daemon.client(), daemon.client());
    let first = window.fetch_model(MODEL).unwrap();
    until(|| status(&window).partial > 100);
    other.cancel_model(MODEL).unwrap();
    let second = other.fetch_model(MODEL).unwrap();
    assert_ne!(first, second);
    other.leave();
    gate.open();
    has_left(&daemon);
    let next = daemon.next(source_of(serve_model(gate.clone()), good_spec));
    assert_eq!(status(&next.client()).installed_by, second);
}

#[test]
fn clients_getting_the_same_model_share_one_download() {
    let gate = Arc::new(Gate::default());
    let daemon = serving(&gate, KEPT);
    let (first, second) = (daemon.client(), daemon.client());
    let job = first.fetch_model(MODEL).unwrap();
    until(|| matches!(status(&second).work, Work::Downloading(p) if p.done > 0));
    // The other product asks while it runs, and sees its progress.
    assert_eq!(second.fetch_model(MODEL).unwrap(), job);
    assert!(matches!(status(&second).work, Work::Downloading(_)));
    gate.open();
    until(|| installed(&first) && installed(&second));
    until(|| status(&first).installed_by == job);
    assert_eq!(gate.requests.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(store(&daemon).path()).unwrap(), body());
}

#[test]
fn a_file_that_does_not_match_is_not_installed_and_is_reported() {
    let gate = Arc::new(Gate::default());
    gate.open();
    let daemon = run_from(
        upper(Arc::default()),
        KEPT,
        source_of(serve_model(gate), wrong_spec),
    );
    let client = daemon.client();
    client.fetch_model(MODEL).unwrap();
    until(|| status(&client).work == Work::Failed(Failure::Mismatch));
    let failed = status(&client);
    assert!(!failed.installed);
    assert_eq!(failed.partial, 0, "the file that did not match is deleted");
    assert!(!store(&daemon).path().exists());
    // The report goes when the user asks again (a retry) or dismisses it.
    client.cancel_model(MODEL).unwrap();
    assert_eq!(status(&client).work, Work::Idle);
}

#[test]
fn a_download_that_fails_is_reported_and_can_be_retried() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = attempts.clone();
    let source = Source {
        spec: good_spec,
        fetch: Arc::new(move |_, _, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            Err(download::DownloadError::Network("down".into()))
        }),
        release_within: Duration::from_secs(5),
        failure_kept: Duration::ZERO,
    };
    let daemon = run_from(upper(Arc::default()), KEPT, source);
    let client = daemon.client();
    client.fetch_model(MODEL).unwrap();
    until(|| status(&client).work == Work::Failed(Failure::Network));
    client.fetch_model(MODEL).unwrap();
    until(|| attempts.load(Ordering::SeqCst) == 2);
    until(|| status(&client).work == Work::Failed(Failure::Network));
}

/// The other product quits while a model is got, and the download then fails:
/// the window still watching is told before the daemon leaves (#1980), and the
/// next daemon has no old failure to show.
#[test]
fn a_leave_waits_for_a_failed_download_to_be_told() {
    let gate = Arc::new(Gate::default());
    let fail = gate.clone();
    let source = Source {
        fetch: Arc::new(move |_, _, _| {
            until(|| fail.open.load(Ordering::SeqCst));
            Err(download::DownloadError::Network("down".into()))
        }),
        failure_kept: Duration::from_secs(2),
        ..source_of(String::new(), good_spec)
    };
    let daemon = run_from(upper(Arc::default()), KEPT, source);
    let client = daemon.client();
    client.fetch_model(MODEL).unwrap();
    client.leave();
    gate.open();
    // As late as a window's next look.
    thread::sleep(Duration::from_millis(500));
    assert_eq!(status(&client).work, Work::Failed(Failure::Network));
    has_left(&daemon);
    let next = daemon.next(source_of(String::new(), good_spec));
    assert_eq!(status(&next.client()).work, Work::Idle);
}

#[test]
fn a_cancelled_download_keeps_what_it_got_and_is_resumed() {
    let gate = Arc::new(Gate::default());
    let daemon = serving(&gate, KEPT);
    let client = daemon.client();
    let first = client.fetch_model(MODEL).unwrap();
    until(|| status(&client).partial > 100);
    client.cancel_model(MODEL).unwrap();
    let stopped = status(&client);
    assert_eq!(stopped.work, Work::Idle);
    assert!(!stopped.installed);
    // The client left: the cancelled download stops at its next read.
    until(|| {
        let before = status(&client).partial;
        thread::sleep(Duration::from_millis(100));
        before == status(&client).partial
    });
    let kept = status(&client).partial;
    assert!(kept > 0 && kept < SIZE as u64);
    gate.open();
    let second = client.fetch_model(MODEL).unwrap();
    assert_ne!(first, second, "a new download has a number of its own");
    until(|| status(&client).installed_by == second);
    assert_eq!(client.fetch_model(MODEL).unwrap(), None);
    assert_eq!(fs::read(store(&daemon).path()).unwrap(), body());
    let starts = gate.starts.lock().unwrap().clone();
    assert_eq!(starts.len(), 2);
    assert!(starts[1] > 0, "continued from the partial file: {starts:?}");
}

#[test]
fn a_download_s_number_goes_with_the_file_it_installed() {
    let gate = Arc::new(Gate::default());
    gate.open();
    let daemon = serving(&gate, KEPT);
    let client = daemon.client();
    let store = store(&daemon);
    let get = || {
        let job = client.fetch_model(MODEL).unwrap();
        until(|| status(&client).installed_by == job);
    };
    // Removed by the daemon, and put back before anything looked.
    get();
    client.remove_model(MODEL).unwrap();
    install_by_hand(&store);
    assert_eq!(status(&client).installed_by, None);
    // Removed by another process, seen, and put back.
    fs::remove_file(store.path()).unwrap();
    get();
    fs::remove_file(store.path()).unwrap();
    assert!(!installed(&client));
    install_by_hand(&store);
    assert_eq!(status(&client).installed_by, None);
    // Removed by another process and got again: the file that shows up
    // meanwhile is not the earlier download's.
    fs::remove_file(store.path()).unwrap();
    get();
    fs::remove_file(store.path()).unwrap();
    gate.open.store(false, Ordering::SeqCst);
    let requests = gate.requests.load(Ordering::SeqCst);
    client.fetch_model(MODEL).unwrap();
    // Only once the server is asked: a file put there earlier would be found
    // by the download, which would finish with it.
    until(|| gate.requests.load(Ordering::SeqCst) > requests);
    install_by_hand(&store);
    let meanwhile = status(&client);
    assert!(matches!(meanwhile.work, Work::Downloading(_)));
    assert!(meanwhile.installed);
    assert_eq!(meanwhile.installed_by, None);
    client.cancel_model(MODEL).unwrap();
}

#[test]
fn what_another_process_does_to_the_files_is_seen_without_a_restart() {
    let gate = Arc::new(Gate::default());
    let daemon = serving(&gate, KEPT);
    let client = daemon.client();
    let store = store(&daemon);
    install_by_hand(&store);
    assert!(installed(&client));
    fs::remove_file(store.path()).unwrap();
    assert!(!installed(&client));
    fs::write(store.partial_path(), b"12345").unwrap();
    assert_eq!(status(&client).partial, 5);
    // And the other way: a removal by the daemon is seen by the file.
    client.remove_model(MODEL).unwrap();
    assert!(!store.partial_path().exists());
}

#[test]
fn a_removal_stops_what_translates_with_the_model_and_deletes_it() {
    let gate = Arc::new(Gate::default());
    let daemon = serving(&gate, KEPT);
    let client = daemon.client();
    let store = store(&daemon);
    install_by_hand(&store);
    let waiting = {
        let client = daemon.client();
        thread::spawn(move || ask(&client, "wait"))
    };
    // The worker is inside the request.
    thread::sleep(Duration::from_millis(300));
    client.remove_model(MODEL).unwrap();
    assert_eq!(waiting.join().unwrap(), Err(Error::Cancelled));
    assert!(!store.path().exists());
    assert!(!installed(&client));
}

#[test]
fn a_model_the_engine_does_not_let_go_of_stays_on_disk() {
    let open = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen::default());
    let gate = Arc::new(Gate::default());
    let source = Source {
        release_within: Duration::from_millis(300),
        ..source_of(serve_model(gate), good_spec)
    };
    let daemon = run_from(gated(open.clone(), seen.clone()), KEPT, source);
    let client = daemon.client();
    let store = store(&daemon);
    install_by_hand(&store);
    fs::write(store.partial_path(), b"12345").unwrap();
    let waiting = {
        let client = daemon.client();
        thread::spawn(move || ask(&client, "wait"))
    };
    until(|| seen.waiting.load(Ordering::SeqCst) == 1);
    // It cannot be released while the request runs, so nothing is removed.
    assert_eq!(client.remove_model(MODEL), Err(ModelError::InUse));
    assert!(store.path().exists() && store.partial_path().exists());
    assert!(installed(&client));
    open.store(true, Ordering::SeqCst);
    waiting.join().unwrap().unwrap();
    client.remove_model(MODEL).unwrap();
    assert!(!store.path().exists() && !store.partial_path().exists());
}

#[test]
fn another_process_downloading_keeps_the_files_in_place() {
    let gate = Arc::new(Gate::default());
    let daemon = serving(&gate, KEPT);
    let client = daemon.client();
    let store = store(&daemon);
    install_by_hand(&store);
    fs::write(store.partial_path(), b"12345").unwrap();
    // The lock another process (an older CayenChat, a daemon of another
    // endpoint) holds while it writes this model's files.
    let lock = File::create(
        store
            .directory()
            .join(format!("{}.lock", store.spec().file_name)),
    )
    .unwrap();
    lock.lock().unwrap();
    assert_eq!(client.remove_model(MODEL), Err(ModelError::InUse));
    assert!(store.path().exists() && store.partial_path().exists());
    assert!(installed(&client));
    lock.unlock().unwrap();
    client.remove_model(MODEL).unwrap();
    assert!(!store.path().exists() && !store.partial_path().exists());
}

#[test]
fn removing_while_downloading_leaves_nothing_behind() {
    let gate = Arc::new(Gate::default());
    // It leaves when the download thread is done: the idle exit waits for it.
    let daemon = serving(&gate, SHORT);
    let client = daemon.client();
    client.fetch_model(MODEL).unwrap();
    until(|| status(&client).partial > 100);
    client.remove_model(MODEL).unwrap();
    let after = status(&client);
    assert_eq!((after.installed, after.partial), (false, 0));
    assert_eq!(after.work, Work::Idle);
    // Let the server finish: the cancelled download must not name the file.
    gate.open();
    daemon
        .ended
        .recv_timeout(Duration::from_secs(30))
        .unwrap()
        .unwrap();
    let store = store(&daemon);
    assert!(!store.path().exists());
    assert!(!store.partial_path().exists());
}

#[test]
fn a_download_and_a_removal_of_one_model_do_not_start_on_each_other() {
    let directory = tempdir();
    let gate = Arc::new(Gate::default());
    let models = Arc::new(Models::new(
        directory.path().to_owned(),
        source_of(serve_model(gate), good_spec),
        Default::default(),
    ));
    let during = models.clone();
    models
        .remove(MODEL, |_| {
            // Asked for while the files are being removed.
            assert_eq!(during.fetch(MODEL), Err(Reason::InUse));
            assert_eq!(during.remove(MODEL, |_| true), Err(Reason::InUse));
            true
        })
        .unwrap();
    // Not for ever: the model can be got when the removal is over.
    models.fetch(MODEL).unwrap();
    models.cancel(MODEL);
    // And a removal that was refused did not leave the model locked.
    assert_eq!(models.remove(MODEL, |_| false), Err(Reason::InUse));
    models.remove(MODEL, |_| true).unwrap();
}

#[test]
fn the_daemon_stays_while_a_download_runs_and_leaves_when_it_is_done() {
    let gate = Arc::new(Gate::default());
    let daemon = serving(&gate, SHORT);
    let client = daemon.client();
    client.fetch_model(MODEL).unwrap();
    // No connection for longer than the idle time.
    thread::sleep(SHORT + Duration::from_secs(1));
    assert!(daemon.ended.try_recv().is_err(), "left during the download");
    gate.open();
    let ended = daemon
        .ended
        .recv_timeout(Duration::from_secs(30))
        .expect("the daemon did not leave after the download");
    ended.unwrap();
    // It finished what it was doing before it left.
    assert_eq!(fs::read(store(&daemon).path()).unwrap(), body());
    assert!(!platform::is_held(&daemon.endpoint).unwrap());
}

#[test]
fn a_model_that_is_not_named_is_refused() {
    let gate = Arc::new(Gate::default());
    let daemon = serving(&gate, KEPT);
    for message in [
        "cayenslated/2 fetch 99b\n",
        "cayenslated/2 remove\n",
        "cayenslated/2 models extra\n",
    ] {
        let mut stream = platform::connect(&daemon.endpoint, Instant::now() + KEPT).unwrap();
        let error = ipc::send(stream.as_mut(), message.as_bytes()).unwrap_err();
        assert!(
            matches!(error, ipc::ClientError::Refused(Reason::BadInput)),
            "{message:?}: {error:?}"
        );
    }
}

#[test]
fn the_first_model_installed_becomes_the_default_whoever_watches() {
    let gate = Arc::new(Gate::default());
    gate.open();
    let daemon = serving(&gate, KEPT);
    let client = daemon.client();
    // Not the built-in default, so the change shows.
    let first = ModelId::ALL
        .into_iter()
        .find(|model| *model != ModelId::default())
        .unwrap();
    let second = ModelId::default();
    assert_ne!(client.settings().unwrap().model, first);
    client.fetch_model(first).unwrap();
    until(|| client.settings().unwrap().model == first);
    // A second one does not take it over.
    client.fetch_model(second).unwrap();
    until(|| {
        client
            .models()
            .unwrap()
            .iter()
            .filter(|s| s.installed)
            .count()
            == 2
    });
    assert_eq!(client.settings().unwrap().model, first);
}

#[test]
fn nothing_translates_with_a_model_while_its_files_are_being_removed() {
    let open = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen::default());
    let gate = Arc::new(Gate::default());
    let daemon = run_from(
        gated(open.clone(), seen.clone()),
        KEPT,
        source_of(serve_model(gate), good_spec),
    );
    let client = daemon.client();
    let store = store(&daemon);
    install_by_hand(&store);
    let waiting = {
        let client = daemon.client();
        thread::spawn(move || ask(&client, "wait"))
    };
    until(|| seen.waiting.load(Ordering::SeqCst) == 1);
    let removal = {
        let client = daemon.client();
        thread::spawn(move || client.remove_model(MODEL))
    };
    // The removal waits for the engine to let go of the model.
    thread::sleep(Duration::from_millis(300));
    assert_eq!(ask(&client, "again"), Err(Error::NoModel));
    assert!(store.path().exists());
    open.store(true, Ordering::SeqCst);
    let _ = waiting.join().unwrap();
    removal.join().unwrap().unwrap();
    assert!(!store.path().exists());
}
