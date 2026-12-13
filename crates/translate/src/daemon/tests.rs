// SPDX-License-Identifier: MPL-2.0
//! The daemon served in this process, with a fake translator. Starting it as
//! a process of its own is tested in `crates/cayenslated`.

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;

use super::*;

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

/// A daemon served on a thread; `ended` hears when it has exited.
struct Running {
    _directory: tempfile::TempDir,
    endpoint: PathBuf,
    ended: Receiver<io::Result<()>>,
}

fn run(translator: Translator, idle: Duration) -> Running {
    let directory = tempdir();
    let endpoint = endpoint(directory.path());
    let (done, ended) = mpsc::channel();
    let at = endpoint.clone();
    thread::spawn(move || {
        let _ = done.send(serve(&at, translator, idle));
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
        ended,
    }
}

impl Running {
    fn client(&self) -> Client {
        // Never started: the daemon under test is already there.
        Client::new(&self.endpoint, "/nonexistent/cayenslated", "/nonexistent")
    }
}

const KEPT: Duration = Duration::from_secs(120);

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

/// Translates to upper case; `wait` holds until it is cancelled.
fn upper(cancelled: Arc<AtomicUsize>) -> Translator {
    Translator::from_fn(move |request, cancel| {
        while request.text == "wait" && !cancel.is_cancelled() {
            thread::sleep(Duration::from_millis(5));
        }
        if cancel.is_cancelled() {
            cancelled.fetch_add(1, Ordering::SeqCst);
            return Err(Error::Cancelled);
        }
        Ok(request.text.to_uppercase())
    })
}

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
    let cancelled = Arc::new(AtomicUsize::new(0));
    let daemon = run(upper(cancelled.clone()), KEPT);
    let waiting = Arc::new(daemon.client());
    let cancel = CancelToken::new();
    let first = {
        let (client, cancel) = (waiting.clone(), cancel.clone());
        thread::spawn(move || client.translate(&request("wait"), Device::Cpu, &cancel))
    };
    let other = daemon.client();
    let second = thread::spawn(move || ask(&other, "next"));
    thread::sleep(Duration::from_millis(100));
    cancel.cancel();
    assert_eq!(first.join().unwrap(), Err(Error::Cancelled));
    assert_eq!(second.join().unwrap().unwrap().text, "NEXT");
    until(|| cancelled.load(Ordering::SeqCst) == 1);
}

#[test]
fn release_cancels_what_uses_the_model_and_answers_when_it_is_gone() {
    let cancelled = Arc::new(AtomicUsize::new(0));
    let daemon = run(upper(cancelled.clone()), KEPT);
    let waiting = daemon.client();
    let first = thread::spawn(move || ask(&waiting, "wait"));
    thread::sleep(Duration::from_millis(100));
    daemon.client().release(ModelId::default()).unwrap();
    assert_eq!(first.join().unwrap(), Err(Error::Cancelled));
    assert_eq!(cancelled.load(Ordering::SeqCst), 1);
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
        "cayenslated/2 translate - en 0.8b cpu 1\n",
        "cayenslated/1 translate - en - cpu 1\n",
        "cayenslated/1 translate - en 0.8b npu 1\n",
        "cayenslated/1 translate - en 0.8b cpu 0\n",
        "cayenslated/1 release\n",
        "cayenslated/1 release all\n",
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
    let daemon = run(upper(Arc::default()), KEPT);
    let client = Arc::new(daemon.client());
    // One running and the queue full behind it.
    let waiting: Vec<_> = (0..=MAX_QUEUED)
        .map(|_| {
            let client = client.clone();
            let sent = thread::spawn(move || ask(&client, "wait"));
            thread::sleep(Duration::from_millis(30));
            sent
        })
        .collect();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(ask(&client, "one more"), Err(Error::Busy));
    client.release(ModelId::default()).unwrap();
    for sent in waiting {
        assert_eq!(sent.join().unwrap(), Err(Error::Cancelled));
    }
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
    serve(&daemon.endpoint, upper(Arc::default()), Duration::ZERO).unwrap();
}

#[test]
fn a_running_request_keeps_the_daemon() {
    let daemon = run(upper(Arc::default()), Duration::from_millis(100));
    let client = daemon.client();
    let cancel = CancelToken::new();
    let stop = cancel.clone();
    let canceller = thread::spawn(move || {
        thread::sleep(Duration::from_millis(600));
        stop.cancel();
    });
    let started = Instant::now();
    assert_eq!(
        client.translate(&request("wait"), Device::Cpu, &cancel),
        Err(Error::Cancelled)
    );
    assert!(started.elapsed() >= Duration::from_millis(600));
    canceller.join().unwrap();
    daemon
        .ended
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .unwrap();
}

/// In a shared place somebody else could have made the directory first.
#[cfg(unix)]
#[test]
fn a_socket_in_a_directory_open_to_others_gets_no_text() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempdir();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    let path = directory.path().join("s.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = Client::new(&path, "/nonexistent/cayenslated", "/nonexistent");
    assert!(matches!(ask(&client, "secret"), Err(Error::Engine(_))));
    assert!(listener.accept().is_err(), "the client connected");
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
    starts.failed(now);
    assert!(starts.allowed(now));
    starts.failed(now);
    assert!(!starts.allowed(now + Duration::from_secs(1)));
    assert!(starts.allowed(now + Duration::from_secs(2)));
    for _ in 0..100 {
        starts.failed(now);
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
