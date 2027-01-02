// SPDX-License-Identifier: MPL-2.0
//! The daemon served in this process, with a fake translator. Starting it as
//! a process of its own is tested in `crates/cayenslated`.

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;

use super::*;
use cayenchat_storage::credentials::MemoryBackend;

mod server;
mod stall;
mod status;

/// Short enough for a Unix socket even with a long `TMPDIR`.
fn tempdir() -> tempfile::TempDir {
    if cfg!(unix) && std::env::temp_dir().as_os_str().len() + 40 > 100 {
        return tempfile::Builder::new()
            .prefix("cy")
            .tempdir_in("/tmp")
            .unwrap();
    }
    tempfile::tempdir().unwrap()
}

fn endpoint(directory: &Path) -> PathBuf {
    if cfg!(windows) {
        let name = directory.file_name().unwrap().to_string_lossy();
        return format!(r"\\.\pipe\cayenslated-test-{name}").into();
    }
    directory.join("d").join("daemon-v1.sock")
}

/// The same destination written another way: a Windows pipe's name ignores
/// case.
fn respelled(endpoint: &Path) -> PathBuf {
    if cfg!(windows) {
        let name = endpoint.to_string_lossy().to_ascii_uppercase();
        return name.into();
    }
    endpoint.to_owned()
}

/// A daemon served on a thread; `ended` hears when it has exited.
struct Running {
    _directory: tempfile::TempDir,
    endpoint: PathBuf,
    /// Where the daemon keeps its settings.
    models: PathBuf,
    ended: Receiver<io::Result<()>>,
    /// What the daemon keeps its API key in.
    credentials: Arc<MemoryBackend>,
}

/// An in-memory credential store, and what opens it.
fn memory() -> (Arc<MemoryBackend>, OpenCredentials) {
    let backend = Arc::new(MemoryBackend::new(CredentialBackendKind::System));
    let shared = backend.clone();
    (
        backend,
        Arc::new(move |_| CredentialStore::with_backend(shared.clone())),
    )
}

/// For a test that is to stall nothing.
fn unstalled() -> Stall {
    Stall {
        after: STALL_EXIT,
        stalled: Arc::new(|| {}),
    }
}

fn run(translator: Translator, idle: Duration) -> Running {
    let (credentials, opener) = memory();
    run_with_source(
        translator,
        idle,
        unstalled(),
        credentials,
        opener,
        Source::official(),
    )
}

fn run_with(
    translator: Translator,
    idle: Duration,
    credentials: Arc<MemoryBackend>,
    opener: OpenCredentials,
) -> Running {
    run_with_source(
        translator,
        idle,
        unstalled(),
        credentials,
        opener,
        Source::official(),
    )
}

fn run_from(translator: Translator, idle: Duration, source: Source) -> Running {
    let (credentials, opener) = memory();
    run_with_source(translator, idle, unstalled(), credentials, opener, source)
}

fn run_with_source(
    translator: Translator,
    idle: Duration,
    stall: Stall,
    credentials: Arc<MemoryBackend>,
    opener: OpenCredentials,
    source: Source,
) -> Running {
    run_in(
        tempdir(),
        translator,
        idle,
        stall,
        credentials,
        opener,
        source,
    )
}

fn run_in(
    directory: tempfile::TempDir,
    translator: Translator,
    idle: Duration,
    stall: Stall,
    credentials: Arc<MemoryBackend>,
    opener: OpenCredentials,
    source: Source,
) -> Running {
    let endpoint = endpoint(directory.path());
    let models = directory.path().join("models");
    let (done, ended) = mpsc::channel();
    let (at, kept) = (endpoint.clone(), models.clone());
    thread::spawn(move || {
        let _ = done.send(serve_from(
            &at, translator, &kept, idle, stall, source, opener,
        ));
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    // Until it listens. The idle time starts over after this connection.
    while platform::connect(&endpoint, deadline).is_err() {
        assert!(Instant::now() < deadline, "the daemon did not start");
        thread::sleep(Duration::from_millis(5));
    }
    Running {
        _directory: directory,
        endpoint,
        models,
        ended,
        credentials,
    }
}

impl Running {
    /// The daemon that is started after this one has left: the same endpoint
    /// and files.
    fn next(self, source: Source) -> Running {
        let (_, opener) = memory();
        let translator = upper(Arc::default());
        run_in(
            self._directory,
            translator,
            KEPT,
            unstalled(),
            self.credentials,
            opener,
            source,
        )
    }

    fn client(&self) -> Client {
        // Never started: the daemon under test is already there.
        Client::new(&self.endpoint, "/nonexistent/cayenslated", "/nonexistent")
    }
}

const KEPT: Duration = Duration::from_secs(120);
/// The idle time of a daemon that is to leave during its test. The first
/// request must arrive within it, also on a slow machine: a daemon that has
/// left is started again, and there is no program to start here.
const SHORT: Duration = Duration::from_secs(2);

fn request(text: &str) -> Request {
    Request {
        text: text.into(),
        source: None,
        target: Some(Language::English),
        model: None,
    }
}

fn ask(client: &Client, text: &str) -> Result<Translation, Error> {
    client.translate(&request(text), Device::Cpu, &CancelToken::new())
}

/// What the worker of [`upper`] or [`gated`] has done. A test waits for
/// `waiting` rather than a fixed time: until the worker runs `wait`, a
/// release or a cancellation can get there first.
#[derive(Default)]
struct Seen {
    waiting: AtomicUsize,
    cancelled: AtomicUsize,
}

/// Translates to upper case; `wait` holds until it is cancelled.
fn upper(seen: Arc<Seen>) -> Translator {
    Translator::from_fn(move |request, cancel| {
        if request.text == "wait" {
            seen.waiting.fetch_add(1, Ordering::SeqCst);
            while !cancel.is_cancelled() {
                thread::sleep(Duration::from_millis(5));
            }
        }
        if cancel.is_cancelled() {
            seen.cancelled.fetch_add(1, Ordering::SeqCst);
            return Err(Error::Cancelled);
        }
        Ok(request.text.to_uppercase())
    })
}

mod models;

fn until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_translation_says_where_it_ran() {
    let daemon = run(upper(Arc::default()), KEPT);
    let client = daemon.client();
    for (device, code) in [(Device::Cpu, "a"), (Device::Gpu, "b")] {
        let translated = client
            .translate(&request(code), device, &CancelToken::new())
            .unwrap();
        assert_eq!(translated.text, code.to_uppercase());
        assert_eq!(translated.device, Some((device, false)));
    }
}

#[test]
fn cancelling_one_request_leaves_the_others() {
    let seen = Arc::new(Seen::default());
    let daemon = run(upper(seen.clone()), KEPT);
    let waiting = Arc::new(daemon.client());
    let cancel = CancelToken::new();
    let first = {
        let (client, cancel) = (waiting.clone(), cancel.clone());
        thread::spawn(move || client.translate(&request("wait"), Device::Cpu, &cancel))
    };
    until(|| seen.waiting.load(Ordering::SeqCst) == 1);
    let other = daemon.client();
    let second = thread::spawn(move || ask(&other, "next"));
    // Likely queued behind the first by now; it succeeds either way.
    thread::sleep(Duration::from_millis(100));
    cancel.cancel();
    assert_eq!(first.join().unwrap(), Err(Error::Cancelled));
    assert_eq!(second.join().unwrap().unwrap().text, "NEXT");
    until(|| seen.cancelled.load(Ordering::SeqCst) == 1);
}

#[test]
fn release_cancels_what_uses_the_model_and_answers_when_it_is_gone() {
    let seen = Arc::new(Seen::default());
    let daemon = run(upper(seen.clone()), KEPT);
    let waiting = daemon.client();
    let first = thread::spawn(move || ask(&waiting, "wait"));
    until(|| seen.waiting.load(Ordering::SeqCst) == 1);
    daemon.client().release(ModelId::default()).unwrap();
    assert_eq!(first.join().unwrap(), Err(Error::Cancelled));
    assert_eq!(seen.cancelled.load(Ordering::SeqCst), 1);
    assert_eq!(ask(&daemon.client(), "after").unwrap().text, "AFTER");
}

#[test]
fn release_with_no_daemon_starts_none() {
    let directory = tempdir();
    let client = Client::new(
        endpoint(directory.path()),
        "/nonexistent/cayenslated",
        "/nonexistent",
    );
    client.release(ModelId::default()).unwrap();
}

#[test]
fn what_is_not_a_request_is_refused() {
    let daemon = run(upper(Arc::default()), KEPT);
    let long = format!(
        "{PROTOCOL} translate - en 0.8b cpu {}\n",
        MAX_INPUT_BYTES + 1
    );
    for header in [
        long.as_str(),
        "cayenslated/1 translate - en 0.8b cpu 1\n",
        "cayenslated/2 translate - en 9b cpu 1\n",
        "cayenslated/2 translate - en 0.8b npu 1\n",
        "cayenslated/2 translate - en 0.8b auto 1\n",
        "cayenslated/2 settings\n",
        "cayenslated/2 settings 9b -\n",
        "cayenslated/2 settings - npu\n",
        "cayenslated/2 settings - - -\n",
        "cayenslated/2 translate - en 0.8b cpu 0\n",
        "cayenslated/2 release\n",
        "cayenslated/2 release all\n",
        "cayenchat-translate/2 translate - - - 1\n",
    ] {
        let mut stream =
            platform::connect(&daemon.endpoint, Instant::now() + Duration::from_secs(20)).unwrap();
        stream.write_all(header.as_bytes()).unwrap();
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        assert!(
            answer.starts_with(b"err bad-input "),
            "{header:?}: {}",
            String::from_utf8_lossy(&answer)
        );
    }
    assert_eq!(ask(&daemon.client(), ""), Err(Error::BadInput));
}

#[test]
fn a_full_queue_is_busy_and_release_still_gets_through() {
    let seen = Arc::new(Seen::default());
    let daemon = run(upper(seen.clone()), KEPT);
    let client = Arc::new(daemon.client());
    let send = || {
        let client = client.clone();
        thread::spawn(move || ask(&client, "wait"))
    };
    let running = send();
    until(|| seen.waiting.load(Ordering::SeqCst) == 1);
    // One more than the queue holds: once one is refused, the queue is full.
    let waiting: Vec<_> = (0..=MAX_QUEUED).map(|_| send()).collect();
    until(|| waiting.iter().any(|sent| sent.is_finished()));
    assert_eq!(ask(&client, "one more"), Err(Error::Busy));
    client.release(ModelId::default()).unwrap();
    assert_eq!(running.join().unwrap(), Err(Error::Cancelled));
    let (busy, cancelled): (Vec<_>, Vec<_>) = waiting
        .into_iter()
        .map(|sent| sent.join().unwrap())
        .partition(|result| *result == Err(Error::Busy));
    assert_eq!(busy.len(), 1);
    assert!(
        cancelled
            .iter()
            .all(|result| *result == Err(Error::Cancelled))
    );
}

#[test]
fn an_idle_daemon_exits_and_frees_the_endpoint() {
    let daemon = run(upper(Arc::default()), Duration::from_millis(500));
    daemon
        .ended
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .unwrap();
    // The lock and the endpoint are free again.
    serve(
        &daemon.endpoint,
        upper(Arc::default()),
        &daemon.models,
        Duration::ZERO,
        memory().1,
    )
    .unwrap();
}

#[test]
fn a_running_request_keeps_the_daemon() {
    let seen = Arc::new(Seen::default());
    let daemon = run(upper(seen.clone()), SHORT);
    let client = daemon.client();
    let cancel = CancelToken::new();
    let stop = cancel.clone();
    let longer = SHORT + Duration::from_millis(500);
    let canceller = thread::spawn(move || {
        until(|| seen.waiting.load(Ordering::SeqCst) == 1);
        thread::sleep(longer);
        stop.cancel();
    });
    let started = Instant::now();
    assert_eq!(
        client.translate(&request("wait"), Device::Cpu, &cancel),
        Err(Error::Cancelled)
    );
    assert!(started.elapsed() >= longer);
    canceller.join().unwrap();
    daemon
        .ended
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .unwrap();
}

/// Somebody else's server at the path (in a shared place) gets nothing.
/// A daemon that takes connections and answers nothing (#1736) is reported,
/// also by a translation, which would otherwise wait [`CALL_DEADLINE`].
#[cfg(unix)]
#[test]
fn a_daemon_that_answers_nothing_is_said_to_be_not_responding() {
    let directory = tempdir();
    let path = directory.path().join("s.sock");
    // Never accepts: the backlog takes the connections and keeps them.
    let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let mut client = Client::new(&path, "/nonexistent/cayenslated", "/nonexistent");
    client.answer_within = Duration::from_millis(200);
    assert_eq!(client.settings(), Err(Error::NotResponding));
    assert_eq!(client.models(), Err(Error::NotResponding));
    assert_eq!(ask(&client, "a"), Err(Error::NotResponding));
    assert_eq!(
        client.translate_server(&request("a"), "http://127.0.0.1:1", &CancelToken::new()),
        Err(Error::NotResponding)
    );
}

/// A daemon of another protocol version refuses every request line, and is
/// reported as that rather than as a text too long to translate.
#[cfg(unix)]
#[test]
fn a_daemon_of_another_version_is_said_to_be_incompatible() {
    let directory = tempdir();
    let path = directory.path().join("s.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 256];
            let _ = io::Read::read(&mut stream, &mut request);
            let _ = io::Write::write_all(&mut stream, b"err bad-input 0\n");
        }
    });
    let client = Client::new(&path, "/nonexistent/cayenslated", "/nonexistent");
    assert_eq!(client.settings(), Err(Error::Incompatible));
    assert_eq!(client.models(), Err(Error::Incompatible));
    assert_eq!(client.server(), Err(Error::Incompatible));
    assert_eq!(ask(&client, "a"), Err(Error::Incompatible));
}

/// Without an executable to start there is no engine, which is not a failed
/// start.
#[test]
fn a_daemon_with_no_program_is_unavailable() {
    let directory = tempdir();
    let client = Client::locating(endpoint(directory.path()), || None, "/nonexistent");
    assert_eq!(client.settings(), Err(Error::Unavailable));
    assert_eq!(client.settings(), Err(Error::Unavailable));
}

/// A translation that takes longer than the wait for the settings is not
/// taken for a daemon that answers nothing.
#[test]
fn a_long_translation_is_waited_for() {
    let open = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen::default());
    let daemon = run(gated(open.clone(), seen.clone()), KEPT);
    let mut client = daemon.client();
    client.answer_within = Duration::from_secs(2);
    let opener = thread::spawn(move || {
        until(|| seen.waiting.load(Ordering::SeqCst) == 1);
        thread::sleep(Duration::from_secs(3));
        open.store(true, Ordering::SeqCst);
    });
    assert_eq!(ask(&client, "wait").unwrap().text, "WAIT");
    opener.join().unwrap();
}

#[cfg(unix)]
#[test]
fn a_server_of_another_user_gets_no_text() {
    let directory = tempdir();
    let path = directory.path().join("s.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    // SAFETY: geteuid has no preconditions.
    let other = unsafe { libc::geteuid() } + 1;
    let deadline = Instant::now() + Duration::from_secs(20);
    let refused = platform::connect_to_user(&path, deadline, other).err();
    assert_eq!(
        refused.map(|error| error.kind()),
        Some(io::ErrorKind::PermissionDenied)
    );
    let mut sent = Vec::new();
    listener.accept().unwrap().0.read_to_end(&mut sent).unwrap();
    assert!(sent.is_empty());
    // The same server is taken when the user is the expected one.
    assert!(platform::connect_own_user(&path, deadline).is_ok());
}

/// Waits for a daemon that was asked to leave to exit, well within [`KEPT`].
fn has_left(daemon: &Running) {
    daemon
        .ended
        .recv_timeout(Duration::from_secs(20))
        .expect("the daemon did not leave")
        .unwrap();
}

#[test]
fn a_leave_with_nothing_to_do_ends_the_daemon_and_frees_the_endpoint() {
    let daemon = run(upper(Arc::default()), KEPT);
    ask(&daemon.client(), "a").unwrap();
    daemon.client().leave();
    has_left(&daemon);
    assert!(!platform::is_held(&daemon.endpoint).unwrap());
    // The lock and the endpoint are free again.
    serve(
        &daemon.endpoint,
        upper(Arc::default()),
        &daemon.models,
        Duration::ZERO,
        memory().1,
    )
    .unwrap();
}

#[test]
fn a_leave_is_kept_until_the_translations_before_and_after_it_are_answered() {
    let open = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen::default());
    let daemon = run(gated(open.clone(), seen.clone()), KEPT);
    let client = Arc::new(daemon.client());
    let send = |text: &'static str| {
        let client = client.clone();
        thread::spawn(move || ask(&client, text))
    };
    let running = send("wait");
    until(|| seen.waiting.load(Ordering::SeqCst) == 1);
    let queued = send("queued");
    client.leave();
    let later = send("later");
    // Time to arrive while the first still holds the daemon.
    thread::sleep(Duration::from_millis(200));
    assert!(daemon.ended.try_recv().is_err());
    open.store(true, Ordering::SeqCst);
    assert_eq!(running.join().unwrap().unwrap().text, "WAIT");
    assert_eq!(queued.join().unwrap().unwrap().text, "QUEUED");
    assert_eq!(later.join().unwrap().unwrap().text, "LATER");
    has_left(&daemon);
}

/// A daemon from before `leave` refuses it, and one that answers nothing
/// holds it: the product's quit is held up only briefly, and nothing is
/// started.
#[cfg(unix)]
#[test]
fn a_leave_that_is_not_answered_returns_soon() {
    let directory = tempdir();
    let path = directory.path().join("s.sock");
    // Never accepts.
    let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let client = Client::new(&path, "/nonexistent/cayenslated", "/nonexistent");
    let started = Instant::now();
    client.leave();
    assert!(started.elapsed() >= LEAVE_DEADLINE);
    assert!(started.elapsed() < LEAVE_DEADLINE + Duration::from_secs(5));
}

/// Translates to upper case; `wait` neither ends nor heeds a cancellation
/// until `open` is set, like an engine that is loading a model.
fn gated(open: Arc<AtomicBool>, seen: Arc<Seen>) -> Translator {
    Translator::from_fn(move |request, _| {
        if request.text == "wait" {
            seen.waiting.fetch_add(1, Ordering::SeqCst);
            while !open.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(5));
            }
        }
        Ok(request.text.to_uppercase())
    })
}

#[test]
fn a_daemon_that_is_leaving_keeps_its_lock_and_release_waits_for_the_model() {
    let open = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen::default());
    let daemon = run(gated(open.clone(), seen.clone()), SHORT);
    let cancel = CancelToken::new();
    let stop = cancel.clone();
    let canceller = thread::spawn(move || {
        until(|| seen.waiting.load(Ordering::SeqCst) == 1);
        stop.cancel();
    });
    assert_eq!(
        daemon
            .client()
            .translate(&request("wait"), Device::Cpu, &cancel),
        Err(Error::Cancelled)
    );
    canceller.join().unwrap();
    // No connection now: the daemon stops taking clients, and then waits for
    // the model it cannot let go of yet.
    thread::sleep(SHORT + Duration::from_secs(1));
    assert!(platform::is_held(&daemon.endpoint).unwrap());
    // Requests that find it leaving start no daemon beside it (there is no
    // program here) and count no failed start.
    let mut successor = daemon.client();
    successor.start_wait = Duration::from_millis(200);
    for _ in 0..2 {
        let error = ask(&successor, "a").unwrap_err().to_string();
        assert!(error.contains("starting or leaving"), "{error}");
    }
    let other_spelling = respelled(&daemon.endpoint);
    // A successor cannot start under the other spelling. (Elsewhere it is the
    // same path, where this process waits for its own server instead.)
    if cfg!(windows) {
        assert!(is_taken(
            &serve(
                &other_spelling,
                upper(Arc::default()),
                &daemon.models,
                KEPT,
                memory().1,
            )
            .unwrap_err()
        ));
    }
    let client = Client::new(other_spelling, "/nonexistent/cayenslated", "/nonexistent");
    let released = thread::spawn(move || client.release(ModelId::default()));
    thread::sleep(Duration::from_millis(300));
    assert!(!released.is_finished(), "released while the model is held");
    assert!(daemon.ended.try_recv().is_err());
    open.store(true, Ordering::SeqCst);
    released.join().unwrap().unwrap();
    daemon
        .ended
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .unwrap();
    assert!(!platform::is_held(&daemon.endpoint).unwrap());
    // Once it is free, the very next request starts one.
    let error = ask(&successor, "a").unwrap_err().to_string();
    assert!(error.contains("could not start"), "{error}");
}

#[test]
fn a_refused_request_leaves_the_device_of_the_running_one() {
    let open = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen::default());
    let daemon = run(gated(open.clone(), seen.clone()), KEPT);
    let client = daemon.client();
    let first =
        thread::spawn(move || client.translate(&request("wait"), Device::Gpu, &CancelToken::new()));
    until(|| seen.waiting.load(Ordering::SeqCst) == 1);
    assert_eq!(ask(&daemon.client(), " "), Err(Error::BadInput));
    open.store(true, Ordering::SeqCst);
    assert_eq!(
        first.join().unwrap().unwrap().device,
        Some((Device::Gpu, false))
    );
}

/// Two requests lose one daemon: one failure, so the next one starts it.
#[cfg(unix)]
#[test]
fn requests_that_lose_the_same_daemon_count_one_failure() {
    let directory = tempdir();
    let path = directory.path().join("s.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let client = Arc::new(Client::new(
        &path,
        directory.path().join("missing"),
        directory.path(),
    ));
    let lost: Vec<_> = (0..2)
        .map(|_| {
            let client = client.clone();
            thread::spawn(move || ask(&client, "a"))
        })
        .collect();
    // Both translations are sent before either is cut off. Each request first
    // asks for the settings on a connection of its own, which is answered.
    let mut translations = Vec::new();
    while translations.len() < 2 {
        let (mut stream, _) = listener.accept().unwrap();
        let header = crate::ipc::read_header(&mut stream).unwrap();
        if header.starts_with(&format!("{PROTOCOL} translate ")) {
            translations.push(stream);
        } else {
            stream.write_all(b"ok 0\n").unwrap();
        }
    }
    drop(translations);
    drop(listener);
    for sent in lost {
        let error = sent.join().unwrap().unwrap_err().to_string();
        assert!(error.contains("stopped before answering"), "{error}");
    }
    let error = ask(&client, "a").unwrap_err();
    assert!(error.to_string().contains("could not start"), "{error}");
}

#[test]
fn a_daemon_that_cannot_be_started_is_an_error() {
    let directory = tempdir();
    let client = Client::new(
        endpoint(directory.path()),
        directory.path().join("missing"),
        directory.path(),
    );
    for _ in 0..2 {
        assert!(matches!(ask(&client, "a"), Err(Error::Engine(_))));
    }
    // Two failures in a row: the next start waits.
    let error = ask(&client, "a").unwrap_err();
    assert!(error.to_string().contains("keeps failing"), "{error}");
}

#[test]
fn repeated_failures_are_spaced_out() {
    let mut starts = Starts::default();
    let now = Instant::now();
    starts.failed(starts.epoch, now);
    assert!(starts.allowed(now));
    // Another request of the same daemon: the same failure.
    starts.failed(starts.epoch - 1, now);
    assert!(starts.allowed(now));
    starts.failed(starts.epoch, now);
    assert!(!starts.allowed(now + Duration::from_secs(1)));
    assert!(starts.allowed(now + Duration::from_secs(2)));
    for _ in 0..100 {
        starts.failed(starts.epoch, now);
    }
    assert!(!starts.allowed(now + Duration::from_secs(59)));
    assert!(starts.allowed(now + MAX_BACKOFF));
    starts.succeeded();
    assert!(starts.allowed(now));
}

#[test]
fn the_command_line_is_read() {
    let parse = |arguments: &[&str]| Arguments::parse(arguments.iter().map(OsString::from));
    let models = if cfg!(windows) { r"C:\m" } else { "/m" };
    assert_eq!(
        parse(&["--endpoint", "e", "--models", models, "--idle-ms", "20"]),
        Some(Arguments {
            endpoint: "e".into(),
            models: models.into(),
            idle: Duration::from_millis(20),
        })
    );
    assert_eq!(
        parse(&["--endpoint", "e", "--models", models]).map(|a| a.idle),
        Some(IDLE_EXIT)
    );
    assert_eq!(parse(&["--endpoint", "e"]), None);
    assert_eq!(parse(&["--endpoint", "e", "--models", "relative"]), None);
    assert_eq!(parse(&["--endpoint"]), None);
    assert_eq!(parse(&["--other", "x"]), None);
}

/// Answers with the text; its GPU load fails while `broken` says so.
fn gpu_translator(broken: Arc<AtomicBool>) -> Translator {
    struct Echo;
    impl crate::worker::Backend for Echo {
        fn translate(&mut self, request: &Request, _: &CancelToken) -> Result<String, Error> {
            Ok(request.text.clone())
        }
    }
    let loader: crate::worker::Loader = Box::new(move |_, device, _| {
        let ran = if broken.load(Ordering::SeqCst) {
            Device::Cpu
        } else {
            device
        };
        Ok((Box::new(Echo) as Box<dyn crate::worker::Backend>, ran))
    });
    Translator::with_loader(loader, KEPT)
}

#[test]
fn a_fallback_is_kept_until_a_retry_is_asked_for_that_model() {
    let broken = Arc::new(AtomicBool::new(true));
    let daemon = run(gpu_translator(broken.clone()), KEPT);
    let models = tempdir();
    for model in [ModelId::Plamo0_8b, ModelId::Plamo2b] {
        let store = crate::model::ModelStore::for_model(models.path(), model);
        std::fs::File::create(store.path())
            .unwrap()
            .set_len(model.spec().bytes)
            .unwrap();
    }
    let client = Arc::new(Client::new(
        &daemon.endpoint,
        "/nonexistent/cayenslated",
        "/nonexistent",
    ));
    // The app's translator, whose requests go to the daemon.
    let app = Translator::daemon(client, models.path());
    app.set_device(Device::Gpu);
    let ask = |model| {
        let (done, result) = mpsc::channel();
        let request = Request {
            model: Some(model),
            ..request("x")
        };
        app.submit(request, CancelToken::new(), move |translated| {
            let _ = done.send(translated);
        })
        .unwrap();
        result.recv().unwrap().unwrap();
        app.device_in_use()
    };
    let fell_back = Some((Device::Cpu, true));
    let gpu = Some((Device::Gpu, false));
    assert_eq!(ask(ModelId::Plamo0_8b), fell_back);
    assert_eq!(ask(ModelId::Plamo2b), fell_back);
    broken.store(false, Ordering::SeqCst);
    // The same device again is not a retry.
    app.set_device(Device::Gpu);
    assert_eq!(ask(ModelId::Plamo0_8b), fell_back);
    // Another client's plain request keeps it too.
    let other = daemon
        .client()
        .translate(&request("x"), Device::Gpu, &CancelToken::new())
        .unwrap();
    assert_eq!(other.device, fell_back);
    app.retry_gpu();
    assert_eq!(ask(ModelId::Plamo0_8b), gpu);
    // Only the model asked for was tried again.
    let other = daemon
        .client()
        .translate(
            &Request {
                model: Some(ModelId::Plamo2b),
                ..request("x")
            },
            Device::Gpu,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(other.device, fell_back);
    assert_eq!(ask(ModelId::Plamo2b), gpu);
}

#[test]
fn a_gpu_retry_is_consumed_when_the_daemon_answers_with_an_engine_error() {
    let daemon = run(
        Translator::from_fn(|_, _| Err(crate::Error::Engine("failed".into()))),
        KEPT,
    );
    let mut consumed = false;
    let result =
        daemon
            .client()
            .translate_retrying_gpu(&request("x"), &CancelToken::new(), &mut consumed);
    assert!(matches!(result, Err(crate::Error::Engine(_))));
    assert!(consumed);
}

/// Answers with the model the request names, which says what the daemon chose.
fn model_echo() -> Translator {
    Translator::from_fn(|request, _| Ok(request.model.map_or("none", ModelId::code).to_owned()))
}

#[test]
fn settings_start_as_the_defaults_and_change_by_item() {
    let daemon = run(model_echo(), KEPT);
    let (first, second) = (daemon.client(), daemon.client());
    // The CPU until the user chooses (D118).
    assert_eq!(first.settings().unwrap(), Settings::default());
    assert_eq!(Settings::default().device, DeviceChoice::Cpu);
    // `second` has not looked since: its change must not carry the model along.
    first
        .change_settings(Update {
            model: Some(ModelId::Plamo2b),
            ..Update::default()
        })
        .unwrap();
    let after = second
        .change_settings(Update {
            device: Some(DeviceChoice::Gpu),
            ..Update::default()
        })
        .unwrap();
    assert_eq!(
        after,
        Settings {
            model: ModelId::Plamo2b,
            device: DeviceChoice::Gpu
        }
    );
    assert_eq!(first.settings().unwrap(), after);
    assert!(daemon.models.join(settings::FILE).is_file());
}

#[test]
fn what_a_request_leaves_out_follows_the_settings_and_what_it_names_wins() {
    let daemon = run(model_echo(), KEPT);
    let client = daemon.client();
    client
        .change_settings(Update {
            model: Some(ModelId::Plamo8b),
            device: Some(DeviceChoice::Cpu),
        })
        .unwrap();
    let cancel = CancelToken::new();
    let by_settings = client
        .translate_on_default_device(&request("a"), &cancel)
        .unwrap();
    assert_eq!(by_settings.text, "8b");
    assert_eq!(by_settings.device, Some((Device::Cpu, false)));
    client
        .change_settings(Update {
            device: Some(DeviceChoice::Auto),
            ..Update::default()
        })
        .unwrap();
    let auto = client
        .translate_on_default_device(&request("a"), &cancel)
        .unwrap();
    assert_eq!(auto.device, Some((Device::Gpu, false)));
    // Named model and device: the settings are not consulted.
    let named = Request {
        model: Some(ModelId::Plamo31b),
        ..request("a")
    };
    let explicit = client.translate(&named, Device::Cpu, &cancel).unwrap();
    assert_eq!(explicit.text, "31b");
    assert_eq!(explicit.device, Some((Device::Cpu, false)));
}

#[test]
fn settings_that_cannot_be_saved_stay_as_they_were() {
    let daemon = run(model_echo(), KEPT);
    // The directory's place is taken by a file.
    std::fs::write(&daemon.models, "").unwrap();
    let client = daemon.client();
    let update = Update {
        model: Some(ModelId::Plamo2b),
        ..Update::default()
    };
    assert!(client.change_settings(update).is_err());
    assert_eq!(client.settings().unwrap(), Settings::default());
}

#[test]
fn daemons_of_one_model_directory_do_not_undo_each_others_items() {
    let (first, second) = (run(model_echo(), KEPT), model_echo());
    // Another endpoint, the same models: the file is shared.
    let other = tempdir();
    let (at, kept) = (endpoint(other.path()), first.models.clone());
    let (done, _ended) = mpsc::channel();
    thread::spawn(move || {
        let _ = done.send(serve(&at, second, &kept, KEPT, memory().1));
    });
    let other_client = Client::new(
        endpoint(other.path()),
        "/nonexistent/cayenslated",
        "/nonexistent",
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while platform::connect(&endpoint(other.path()), deadline).is_err() {
        assert!(Instant::now() < deadline, "the second daemon did not start");
        thread::sleep(Duration::from_millis(5));
    }
    first
        .client()
        .change_settings(Update {
            model: Some(ModelId::Plamo8b),
            ..Update::default()
        })
        .unwrap();
    let after = other_client
        .change_settings(Update {
            device: Some(DeviceChoice::Gpu),
            ..Update::default()
        })
        .unwrap();
    let both = Settings {
        model: ModelId::Plamo8b,
        device: DeviceChoice::Gpu,
    };
    assert_eq!(after, both);
    assert_eq!(first.client().settings().unwrap(), both);
    let answered = first
        .client()
        .translate_on_default_device(&request("a"), &CancelToken::new())
        .unwrap();
    assert_eq!(answered.text, "8b");
}

#[test]
fn choosing_the_device_lets_a_failed_gpu_be_tried_again_once() {
    let broken = Arc::new(AtomicBool::new(true));
    let daemon = run(gpu_translator(broken.clone()), KEPT);
    let client = daemon.client();
    let choose = |device| {
        client
            .change_settings(Update {
                device: Some(device),
                ..Update::default()
            })
            .unwrap();
    };
    let ask = || {
        client
            .translate_on_default_device(&request("x"), &CancelToken::new())
            .unwrap()
            .device
    };
    choose(DeviceChoice::Auto);
    assert_eq!(ask(), Some((Device::Cpu, true)));
    broken.store(false, Ordering::SeqCst);
    // Saving the same choice again is no new choice.
    choose(DeviceChoice::Auto);
    assert_eq!(ask(), Some((Device::Cpu, true)));
    choose(DeviceChoice::Gpu);
    assert_eq!(ask(), Some((Device::Gpu, false)));
}

#[test]
fn a_rejected_request_leaves_the_gpu_retry_to_the_next() {
    let broken = Arc::new(AtomicBool::new(true));
    let daemon = run(gpu_translator(broken.clone()), KEPT);
    let client = daemon.client();
    let choose = |device| {
        client
            .change_settings(Update {
                device: Some(device),
                ..Update::default()
            })
            .unwrap();
    };
    let ask = |text| client.translate_on_default_device(&request(text), &CancelToken::new());
    choose(DeviceChoice::Auto);
    assert_eq!(ask("x").unwrap().device, Some((Device::Cpu, true)));
    broken.store(false, Ordering::SeqCst);
    choose(DeviceChoice::Gpu);
    // Not taken up: nothing was asked of the GPU.
    assert!(ask(" ").is_err());
    assert_eq!(ask("x").unwrap().device, Some((Device::Gpu, false)));
}

#[test]
fn a_command_translator_leaves_the_model_and_device_to_the_settings() {
    let daemon = run(model_echo(), KEPT);
    daemon
        .client()
        .change_settings(Update {
            model: Some(ModelId::Plamo8b),
            device: Some(DeviceChoice::Gpu),
        })
        .unwrap();
    let client = Arc::new(daemon.client());
    // No model file here: only the daemon knows which model is used.
    let models = tempdir();
    let command = Translator::daemon_defaults(client, models.path());
    command.set_device(Device::Cpu);
    let ask = |model| {
        let (done, result) = mpsc::channel();
        let request = Request {
            model,
            ..request("x")
        };
        command
            .submit(request, CancelToken::new(), move |translated| {
                let _ = done.send(translated);
            })
            .map(|()| result.recv().unwrap().unwrap())
    };
    assert_eq!(ask(None).unwrap(), "8b");
    assert_eq!(command.device_in_use(), Some((Device::Gpu, false)));
    // A model it names is checked here, and used as named.
    assert!(matches!(ask(Some(ModelId::Plamo2b)), Err(Error::NoModel)));
}

#[test]
fn requests_at_the_same_time_try_the_gpu_again_only_once() {
    let broken = Arc::new(AtomicBool::new(true));
    let attempts = Arc::new(AtomicUsize::new(0));
    struct Echo;
    impl crate::worker::Backend for Echo {
        fn translate(&mut self, request: &Request, _: &CancelToken) -> Result<String, Error> {
            Ok(request.text.clone())
        }
    }
    let (down, tried) = (broken.clone(), attempts.clone());
    let loader: crate::worker::Loader = Box::new(move |_, device, _| {
        if device == Device::Gpu {
            tried.fetch_add(1, Ordering::SeqCst);
        }
        let ran = if down.load(Ordering::SeqCst) {
            Device::Cpu
        } else {
            device
        };
        Ok((Box::new(Echo) as Box<dyn crate::worker::Backend>, ran))
    });
    let directory = tempdir();
    let store = settings::Store::in_directory(directory.path());
    let daemon = Daemon {
        translator: Arc::new(Translator::with_loader(loader, KEPT)),
        seen: Mutex::new(super::DeviceSeen {
            device: store.load().device,
            retry_gpu: Vec::new(),
        }),
        store,
        credentials: memory().1,
        server: Mutex::new(()),
        server_requests: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        models: Arc::new(Models::new(
            directory.path().to_owned(),
            Source::official(),
            Default::default(),
        )),
        busy: Default::default(),
    };
    let choose = |device| {
        daemon
            .update(Update {
                model: None,
                device: Some(device),
            })
            .unwrap();
    };
    // All read before any is run: their order is the order they are taken up.
    let read = |text: &str| {
        let message = format!("cayenslated/2 translate - en - - {}\n{text}", text.len());
        let mut stream = std::io::Cursor::new(message.into_bytes());
        // The header is the line the protocol reads; the body follows it.
        daemon.read(&mut stream).unwrap().unwrap()
    };
    choose(DeviceChoice::Auto);
    let replies: Vec<_> = (0..6).map(|_| read("x")).collect();
    for reply in replies {
        assert_eq!(reply(&Peer::none()).unwrap().tag, Some("cpu-fallback"));
    }
    let first = attempts.load(Ordering::SeqCst);
    assert_eq!(first, 1);
    broken.store(false, Ordering::SeqCst);
    choose(DeviceChoice::Gpu);
    let replies: Vec<_> = (0..6).map(|_| read("x")).collect();
    for reply in replies {
        reply(&Peer::none()).unwrap();
    }
    assert_eq!(attempts.load(Ordering::SeqCst), first + 1);
}
