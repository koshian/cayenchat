// SPDX-License-Identifier: MPL-2.0
use super::*;
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

#[test]
fn a_server_model_mismatch_has_the_server_reason_for_cli_callers() {
    assert_eq!(Reason::from(&Error::ModelMismatch), Reason::Server);
}

struct Echo(Mutex<Vec<Command>>);

impl Handler for Echo {
    fn handle(&self, command: Command, _: &Peer) -> Result<String, Reason> {
        let text = match &command {
            Command::Translate(request) | Command::Panel(request) => request.text.clone(),
        };
        self.0.lock().unwrap().push(command.clone());
        match (&command, text.as_str()) {
            (_, "off") => Err(Reason::Disabled),
            (Command::Translate(_), text) => Ok(text.to_uppercase()),
            (Command::Panel(_), _) => Ok(String::new()),
        }
    }
}

fn request(text: &str) -> Request {
    Request {
        text: text.into(),
        source: Some(Language::Japanese),
        target: None,
        model: None,
    }
}

/// A scratch directory short enough to hold a Unix socket: a socket path must
/// fit `sockaddr_un.sun_path` (104 bytes on macOS), which a long `TMPDIR`
/// exceeds. Falls back to `/tmp` then.
fn tempdir() -> std::io::Result<tempfile::TempDir> {
    let base = std::env::temp_dir();
    // Room for the directory's own name and `/ipc/translate.sock`.
    if cfg!(unix) && base.as_os_str().len() + 40 > 100 {
        return tempfile::Builder::new().prefix("cy").tempdir_in("/tmp");
    }
    tempfile::tempdir()
}

#[cfg(unix)]
fn endpoint(directory: &Path) -> std::path::PathBuf {
    directory.join("ipc").join("translate.sock")
}

#[cfg(windows)]
fn endpoint(directory: &Path) -> std::path::PathBuf {
    // A name of its own per test run.
    let name = directory.file_name().unwrap().to_string_lossy();
    format!(r"\\.\pipe\cayenchat-test-{name}").into()
}

fn start(directory: &Path) -> (Server, Arc<Echo>, std::path::PathBuf) {
    let handler = Arc::new(Echo(Mutex::default()));
    let path = endpoint(directory);
    let server = Server::start(&path, handler.clone()).expect("start");
    (server, handler, path)
}

#[test]
fn translate_and_panel_round_trip() {
    let directory = tempdir().unwrap();
    let (_server, handler, path) = start(directory.path());
    assert_eq!(
        translate(&path, &request("héllo\nworld")).unwrap(),
        "HÉLLO\nWORLD"
    );
    open_panel(&path, &request("panel")).unwrap();
    let seen = handler.0.lock().unwrap().clone();
    assert_eq!(
        seen,
        [
            Command::Translate(request("héllo\nworld")),
            Command::Panel(request("panel"))
        ]
    );
}

#[test]
fn the_model_of_a_request_reaches_the_handler() {
    let directory = tempdir().unwrap();
    let (_server, handler, path) = start(directory.path());
    for model in ModelId::ALL {
        let mut asked = request("m");
        asked.model = Some(model);
        translate(&path, &asked).unwrap();
        open_panel(&path, &asked).unwrap();
    }
    let seen = handler.0.lock().unwrap().clone();
    let models: Vec<_> = seen
        .iter()
        .map(|command| match command {
            Command::Translate(request) | Command::Panel(request) => request.model.unwrap(),
        })
        .collect();
    let expected: Vec<_> = ModelId::ALL.into_iter().flat_map(|m| [m, m]).collect();
    assert_eq!(models, expected);
}

#[test]
fn a_refusal_carries_its_reason() {
    let directory = tempdir().unwrap();
    let (_server, _handler, path) = start(directory.path());
    assert!(matches!(
        translate(&path, &request("off")),
        Err(ClientError::Refused(Reason::Disabled))
    ));
}

#[test]
fn nobody_listening_is_not_running() {
    let directory = tempdir().unwrap();
    let error = translate(&endpoint(directory.path()), &request("x")).unwrap_err();
    assert!(matches!(error, ClientError::NotRunning(_)), "{error}");
    assert!(error.to_string().contains("not running"));
}

fn raw(path: &Path, bytes: &[u8]) -> String {
    let mut stream = platform::connect(path, Instant::now() + Duration::from_secs(60)).unwrap();
    stream.write_all(bytes).unwrap();
    let mut answer = Vec::new();
    // The server answers and closes; a reset after the answer is fine.
    let _ = stream.read_to_end(&mut answer);
    String::from_utf8_lossy(&answer).into_owned()
}

#[test]
fn malformed_and_oversized_requests_are_refused_unread() {
    let directory = tempdir().unwrap();
    let (_server, handler, path) = start(directory.path());
    let too_long = format!("{PROTOCOL} translate - - - {}\n", MAX_INPUT_BYTES + 1);
    for header in [
        "garbage\n".to_owned(),
        format!("{PROTOCOL} translate - - -\n"),
        format!("{PROTOCOL} translate xx - - 1\nx"),
        format!("{PROTOCOL} translate - - 3b 1\nx"),
        format!("{PROTOCOL} frobnicate - - - 1\nx"),
        format!("{PROTOCOL} translate - - - 0\n"),
        "cayenchat-translate/1 translate - - - 1\nx".to_owned(),
        too_long,
    ] {
        let answer = raw(&path, header.as_bytes());
        assert!(
            answer.starts_with("err bad-input "),
            "{header:?}: {answer:?}"
        );
    }
    // Not UTF-8.
    let mut bytes = format!("{PROTOCOL} translate - - 2\n").into_bytes();
    bytes.extend([0xff, 0xfe]);
    assert!(raw(&path, &bytes).starts_with("err bad-input "));
    // An endless header line is cut off.
    assert!(handler.0.lock().unwrap().is_empty());
    let endless = vec![b'a'; MAX_HEADER + 10];
    assert!(!raw(&path, &endless).starts_with("ok"));
}

#[test]
fn closing_removes_the_endpoint_and_frees_it() {
    let directory = tempdir().unwrap();
    let (server, _handler, path) = start(directory.path());
    // A second door at the same place is refused while the first runs.
    assert!(Server::start(&path, Arc::new(Echo(Mutex::default()))).is_err());
    drop(server);
    assert!(matches!(
        translate(&path, &request("x")),
        Err(ClientError::NotRunning(_))
    ));
    let (_again, _handler, path) = start(directory.path());
    assert_eq!(translate(&path, &request("a")).unwrap(), "A");
}

#[cfg(unix)]
#[test]
fn only_the_owner_can_reach_the_socket() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempdir().unwrap();
    let (_server, _handler, path) = start(directory.path());
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
}

#[cfg(unix)]
#[test]
fn a_wide_open_directory_is_closed_and_a_stale_socket_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempdir().unwrap();
    let path = endpoint(directory.path());
    let folder = path.parent().unwrap();
    std::fs::create_dir(folder).unwrap();
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    // What a crashed run leaves: a socket file nobody listens on.
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    assert!(path.exists());
    let handler = Arc::new(Echo(Mutex::default()));
    let _server = Server::start(&path, handler).unwrap();
    let mode = std::fs::metadata(folder).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    assert_eq!(translate(&path, &request("a")).unwrap(), "A");
}

#[cfg(unix)]
#[test]
fn a_regular_file_at_the_path_is_not_removed() {
    let directory = tempdir().unwrap();
    let path = endpoint(directory.path());
    std::fs::create_dir(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "mine").unwrap();
    assert!(Server::start(&path, Arc::new(Echo(Mutex::default()))).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
}

#[cfg(unix)]
#[test]
fn a_fifo_at_the_lock_path_is_refused_without_blocking() {
    let directory = tempdir().unwrap();
    let path = endpoint(directory.path());
    std::fs::create_dir(path.parent().unwrap()).unwrap();
    use std::os::unix::ffi::OsStrExt;
    let mut lock_name = path.file_name().unwrap().to_os_string();
    lock_name.push(".cayenchat-translate.lock");
    let lock = path.parent().unwrap().join(lock_name);
    let lock = std::ffi::CString::new(lock.as_os_str().as_bytes()).unwrap();
    // SAFETY: a valid NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(lock.as_ptr(), 0o600) }, 0);
    assert!(Server::start(&path, Arc::new(Echo(Mutex::default()))).is_err());
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn different_socket_names_in_one_directory_have_independent_locks() {
    let directory = tempdir().unwrap();
    let first = directory.path().join("sample.sock");
    let second = directory.path().join("sample.other");
    let first_server = Server::start(&first, Arc::new(Echo(Mutex::default()))).unwrap();
    let second_server = Server::start(&second, Arc::new(Echo(Mutex::default()))).unwrap();
    assert_eq!(translate(&first, &request("a")).unwrap(), "A");
    assert_eq!(translate(&second, &request("b")).unwrap(), "B");
    drop((first_server, second_server));
    assert!(!first.exists());
    assert!(!second.exists());
}

#[cfg(unix)]
#[test]
fn a_socket_named_like_the_old_lock_suffix_can_listen() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("other.lock");
    let server = Server::start(&path, Arc::new(Echo(Mutex::default()))).unwrap();
    assert_eq!(translate(&path, &request("a")).unwrap(), "A");
    drop(server);
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn of_two_doors_started_at_once_exactly_one_listens() {
    use std::sync::Barrier;
    // Each thread opens the lock file anew. `flock` contends across these
    // separate open file descriptions even within one process.
    for _ in 0..50 {
        let directory = tempdir().unwrap();
        let path = endpoint(directory.path());
        let barrier = Arc::new(Barrier::new(2));
        let starts: Vec<_> = (0..2)
            .map(|_| {
                let (path, barrier) = (path.clone(), barrier.clone());
                thread::spawn(move || {
                    barrier.wait();
                    Server::start(&path, Arc::new(Echo(Mutex::default())))
                })
            })
            .collect();
        let mut servers: Vec<_> = starts
            .into_iter()
            .filter_map(|start| start.join().unwrap().ok())
            .collect();
        assert_eq!(servers.len(), 1);
        assert_eq!(translate(&path, &request("a")).unwrap(), "A");
        drop(servers.pop());
        assert!(!path.exists());
        assert!(matches!(
            translate(&path, &request("x")),
            Err(ClientError::NotRunning(_))
        ));
    }
}

#[test]
fn connections_over_the_limit_are_told_busy() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// Every call waits for the gate and counts itself in.
    struct Gate {
        entered: AtomicUsize,
        open: Mutex<mpsc::Receiver<()>>,
    }
    impl Handler for Gate {
        fn handle(&self, _: Command, _: &Peer) -> Result<String, Reason> {
            self.entered.fetch_add(1, Ordering::SeqCst);
            let _ = self.open.lock().unwrap().recv();
            Ok(String::new())
        }
    }
    let (release, open) = mpsc::channel();
    let gate = Arc::new(Gate {
        entered: AtomicUsize::new(0),
        open: Mutex::new(open),
    });
    let directory = tempdir().unwrap();
    let path = endpoint(directory.path());
    let _server = Server::start(&path, gate.clone()).unwrap();
    let waiting: Vec<_> = (0..MAX_CONNECTIONS)
        .map(|_| {
            let path = path.clone();
            thread::spawn(move || open_panel(&path, &request("a")))
        })
        .collect();
    // Wait until all of them are inside the handler: every slot is taken.
    let deadline = Instant::now() + Duration::from_secs(10);
    while gate.entered.load(Ordering::SeqCst) < MAX_CONNECTIONS {
        assert!(Instant::now() < deadline, "the connections were not served");
        thread::sleep(Duration::from_millis(10));
    }
    let over = open_panel(&path, &request("b"));
    for _ in 0..MAX_CONNECTIONS {
        release.send(()).unwrap();
    }
    for handle in waiting {
        handle.join().unwrap().unwrap();
    }
    assert!(
        matches!(over, Err(ClientError::Refused(Reason::Busy))),
        "{over:?}"
    );
}

#[cfg(unix)]
#[test]
fn closing_ends_a_connection_that_waits_for_the_rest_of_its_request() {
    use std::os::unix::net::UnixStream;
    let directory = tempdir().unwrap();
    let (server, handler, path) = start(directory.path());
    let mut peer = UnixStream::connect(&path).unwrap();
    peer.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    // The header, but not the five bytes it announces.
    peer.write_all(b"cayenchat-translate/2 translate - - - 5\n")
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    drop(server);
    // The connection is ended at once; the late body is never served.
    let _ = peer.write_all(b"hello");
    let mut answer = Vec::new();
    let _ = peer.read_to_end(&mut answer);
    assert!(answer.is_empty(), "{:?}", String::from_utf8_lossy(&answer));
    assert!(handler.0.lock().unwrap().is_empty());
}

/// A client that has connected and sent part of its request, then stays.
fn half_request(path: &Path) -> impl Sized {
    // The same connection a client makes (the named pipe carries the user's
    // SID in its name, so the test's own prefix cannot be opened directly).
    let mut peer = platform::connect(path, Instant::now() + Duration::from_secs(60)).unwrap();
    peer.write_all(b"cayenchat-translate/2 translate - - - 5\n")
        .unwrap();
    peer
}

#[test]
fn the_door_opens_again_at_once_with_connections_left_over() {
    let directory = tempdir().unwrap();
    let (server, _handler, path) = start(directory.path());
    // Several clients that wait for the rest of their request stay connected
    // while the door closes and opens again.
    let peers: Vec<_> = (0..4).map(|_| half_request(&path)).collect();
    drop(server);
    // `Server::start` itself waits for the old connections to release the
    // endpoint (they do not wait for their clients): no retry is needed.
    let again = Server::start(&path, Arc::new(Echo(Mutex::default()))).unwrap();
    assert_eq!(translate(&path, &request("a")).unwrap(), "A");
    drop((again, peers));
}

/// A request that has reached the handler and waits there for its answer,
/// until the sender is dropped (the way the app's door cancels it).
struct Waiting {
    entered: Mutex<mpsc::Sender<()>>,
    cancel: Mutex<mpsc::Receiver<()>>,
}

impl Handler for Waiting {
    fn handle(&self, _: Command, _: &Peer) -> Result<String, Reason> {
        self.entered.lock().unwrap().send(()).unwrap();
        // Returns when the sender is gone.
        let _ = self.cancel.lock().unwrap().recv();
        Err(Reason::Disabled)
    }
}

#[test]
fn the_door_opens_again_with_an_answer_still_awaited() {
    let directory = tempdir().unwrap();
    let path = endpoint(directory.path());
    let (entered, reached) = mpsc::channel();
    let (door, cancel) = mpsc::channel::<()>();
    let waiting = Arc::new(Waiting {
        entered: Mutex::new(entered),
        cancel: Mutex::new(cancel),
    });
    let server = Server::start(&path, waiting).unwrap();
    let old_client = {
        let path = path.clone();
        thread::spawn(move || translate(&path, &request("old")))
    };
    // The request is in the handler, and the client waits for its answer.
    reached.recv().unwrap();
    // The door closes the way the app does: its commands are cancelled, then
    // the server is dropped, and the next one opens at once.
    drop(door);
    drop(server);
    let handler = Arc::new(Echo(Mutex::default()));
    let again = Server::start(&path, handler).unwrap();
    // The old request is over (refused or cut off, never answered), and the
    // new connection is answered.
    assert!(old_client.join().unwrap().is_err());
    assert_eq!(translate(&path, &request("new")).unwrap(), "NEW");
    drop(again);
}

#[test]
fn the_door_does_not_open_before_the_old_connection_is_released() {
    let directory = tempdir().unwrap();
    let path = endpoint(directory.path());
    let (entered, reached) = mpsc::channel();
    let (door, cancel) = mpsc::channel::<()>();
    let waiting = Arc::new(Waiting {
        entered: Mutex::new(entered),
        cancel: Mutex::new(cancel),
    });
    let server = Server::start(&path, waiting).unwrap();
    let old_client = {
        let path = path.clone();
        thread::spawn(move || translate(&path, &request("old")))
    };
    reached.recv().unwrap();
    // The old handler still holds its answer: the endpoint is not released,
    // so the next door is not opened (instead of racing the old handle).
    drop(server);
    let handler = Arc::new(Echo(Mutex::default()));
    let early = Server::start_waiting(&path, handler.clone(), Duration::from_millis(50));
    assert_eq!(early.err().map(|e| e.kind()), Some(io::ErrorKind::TimedOut));
    // Once the old handler has answered, the door opens.
    drop(door);
    let again = Server::start(&path, handler).unwrap();
    assert!(old_client.join().unwrap().is_err());
    assert_eq!(translate(&path, &request("new")).unwrap(), "NEW");
    drop(again);
}

#[test]
fn a_listening_door_closes_and_opens_again_without_the_caller_waiting() {
    let directory = tempdir().unwrap();
    let path = endpoint(directory.path());
    let (entered, reached) = mpsc::channel();
    let (door, cancel) = mpsc::channel::<()>();
    let waiting = Arc::new(Waiting {
        entered: Mutex::new(entered),
        cancel: Mutex::new(cancel),
    });
    let first = Listening::open(&path, waiting);
    let old_client = {
        let path = path.clone();
        thread::spawn(move || {
            // The door opens on its own thread: retry until it is there.
            loop {
                match translate(&path, &request("old")) {
                    Err(ClientError::NotRunning(_)) => thread::sleep(Duration::from_millis(5)),
                    other => return other,
                }
            }
        })
    };
    // The request is in the handler, awaiting its answer.
    reached.recv().unwrap();
    // Closing and opening again return at once, though the old handler still
    // holds its answer (the new door waits for it on its own thread).
    let started = std::time::Instant::now();
    drop(first);
    let again = Listening::open(&path, Arc::new(Echo(Mutex::default())));
    assert!(started.elapsed() < Duration::from_secs(1));
    // The old handler gives its answer up: the old connection is over, and
    // the new door opens and answers.
    drop(door);
    assert!(old_client.join().unwrap().is_err());
    // (Until then a client may still meet the old door, which refuses it.)
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let answer = loop {
        match translate(&path, &request("new")) {
            Err(_) if std::time::Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            other => break other,
        }
    };
    assert_eq!(answer.unwrap(), "NEW");
    drop(again);
}

#[cfg(unix)]
#[test]
fn a_door_whose_socket_file_is_gone_still_closes() {
    let directory = tempdir().unwrap();
    let (server, _handler, path) = start(directory.path());
    std::fs::remove_file(&path).unwrap();
    // `wake` cannot reach the thread; it ends by itself within a slice.
    let started = std::time::Instant::now();
    drop(server);
    assert!(started.elapsed() < Duration::from_secs(2));
    let again = Server::start(&path, Arc::new(Echo(Mutex::default()))).unwrap();
    assert_eq!(translate(&path, &request("a")).unwrap(), "A");
    drop(again);
}

/// Waits until the client has gone, the way the app's bridge does.
#[cfg(unix)]
struct WatchesPeer {
    entered: Mutex<mpsc::Sender<()>>,
    seen: Mutex<mpsc::Sender<()>>,
}

#[cfg(unix)]
impl Handler for WatchesPeer {
    fn handle(&self, _: Command, peer: &Peer) -> Result<String, Reason> {
        self.entered.lock().unwrap().send(()).unwrap();
        let limit = std::time::Instant::now() + Duration::from_secs(5);
        while !peer.is_gone() && std::time::Instant::now() < limit {
            thread::sleep(Duration::from_millis(10));
        }
        if peer.is_gone() {
            self.seen.lock().unwrap().send(()).unwrap();
        }
        Err(Reason::Disabled)
    }
}

#[cfg(unix)]
#[test]
fn the_handler_sees_the_client_go() {
    use std::io::Write;
    let directory = tempdir().unwrap();
    let path = endpoint(directory.path());
    let (entered, reached) = mpsc::channel();
    let (seen, gone) = mpsc::channel();
    let handler = Arc::new(WatchesPeer {
        entered: Mutex::new(entered),
        seen: Mutex::new(seen),
    });
    let server = Server::start(&path, handler).unwrap();
    let mut client = std::os::unix::net::UnixStream::connect(&path).unwrap();
    client
        .write_all(format!("{PROTOCOL} translate - - - 2\nhi").as_bytes())
        .unwrap();
    reached.recv_timeout(Duration::from_secs(5)).unwrap();
    // Still connected: not gone.
    assert!(gone.recv_timeout(Duration::from_millis(100)).is_err());
    drop(client);
    assert!(gone.recv_timeout(Duration::from_secs(5)).is_ok());
    drop(server);
}

/// The caller's side of a server that never answers, or answers slowly.
#[cfg(unix)]
mod deadline {
    use super::*;
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::time::{Duration, Instant};

    fn socket(directory: &Path) -> (UnixListener, std::path::PathBuf) {
        let path = directory.join("s.sock");
        (UnixListener::bind(&path).unwrap(), path)
    }

    #[test]
    fn a_server_that_never_answers_ends_the_call_at_the_deadline() {
        let directory = tempdir().unwrap();
        let (listener, path) = socket(directory.path());
        let _silent = thread::spawn(move || {
            let held = listener.accept();
            thread::sleep(Duration::from_secs(3));
            drop(held);
        });
        let started = Instant::now();
        let result = call_within(
            &path,
            "translate",
            &request("a"),
            Duration::from_millis(300),
        );
        assert!(
            matches!(result, Err(ClientError::TimedOut(_))),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn an_answer_that_trickles_in_does_not_extend_the_deadline() {
        let directory = tempdir().unwrap();
        let (listener, path) = socket(directory.path());
        let _slow = thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            // "ok 1\n" one byte at a time, each well inside the deadline.
            for byte in b"ok 1\nA" {
                thread::sleep(Duration::from_millis(150));
                if peer.write_all(&[*byte]).is_err() {
                    return;
                }
            }
        });
        let result = call_within(
            &path,
            "translate",
            &request("a"),
            Duration::from_millis(400),
        );
        assert!(
            matches!(result, Err(ClientError::TimedOut(_))),
            "{result:?}"
        );
    }

    #[test]
    fn a_slow_answer_within_the_deadline_is_delivered() {
        let directory = tempdir().unwrap();
        let (listener, path) = socket(directory.path());
        let _slow = thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(300));
            let _ = peer.write_all(b"ok 1\nA");
            thread::sleep(Duration::from_millis(100));
        });
        let result = call_within(&path, "translate", &request("a"), Duration::from_secs(10));
        assert_eq!(result.unwrap(), "A");
    }

    #[test]
    fn a_server_that_stops_after_the_header_ends_the_call_at_the_deadline() {
        let directory = tempdir().unwrap();
        let (listener, path) = socket(directory.path());
        let _stuck = thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            let _ = peer.write_all(b"ok 5\nA");
            thread::sleep(Duration::from_secs(3));
        });
        let started = Instant::now();
        let result = call_within(
            &path,
            "translate",
            &request("a"),
            Duration::from_millis(300),
        );
        assert!(
            matches!(result, Err(ClientError::TimedOut(_))),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// A Linux listener whose backlog is full holds a plain `connect`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_backlog_ends_the_call_at_the_deadline() {
        let directory = tempdir().unwrap();
        let (listener, path) = socket(directory.path());
        // A small queue (the default can be thousands), never accepted from:
        // fill it until a connect cannot finish.
        // SAFETY: listen on the listener's own descriptor.
        unsafe {
            libc::listen(std::os::fd::AsRawFd::as_raw_fd(&listener), 1);
        }
        let mut queued = Vec::new();
        loop {
            let until = Instant::now() + Duration::from_millis(50);
            match platform::connect_until(&path, until) {
                Ok(stream) => queued.push(stream),
                Err(error) => {
                    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                    break;
                }
            }
            assert!(queued.len() < 4096, "the backlog never filled");
        }
        let started = Instant::now();
        let result = call_within(
            &path,
            "translate",
            &request("a"),
            Duration::from_millis(300),
        );
        assert!(
            matches!(result, Err(ClientError::TimedOut(_))),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        drop((queued, listener));
    }

    #[test]
    fn a_server_that_hangs_up_fails_at_once() {
        let directory = tempdir().unwrap();
        let (listener, path) = socket(directory.path());
        let _gone = thread::spawn(move || drop(listener.accept()));
        let started = Instant::now();
        let result = call_within(&path, "translate", &request("a"), Duration::from_secs(30));
        assert!(matches!(result, Err(ClientError::Io(_))), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

/// The server's side against peers that are slow or silent (#1207). Each test
/// waits until the server has counted the connection, then for the slot to be
/// given back, and checks that this took about the deadline (so the slot was
/// not simply free to begin with) and that a request is served afterwards.
/// Run on Unix and in the Windows CI, where `CancelIoEx` and
/// `DisconnectNamedPipe` have to end a blocked read and `FlushFileBuffers`.
mod server_limits {
    use super::*;

    const SHORT: Limits = Limits {
        receive: Duration::from_millis(300),
        send: Duration::from_millis(300),
    };

    /// The least a deadline of `SHORT` may take to show, with some slack for
    /// the clock and for the peer's own start.
    const AT_LEAST: Duration = Duration::from_millis(200);

    /// Waits for no longer than this for the server to count or free a slot.
    const WAIT: Duration = Duration::from_secs(10);

    struct Slow(Duration, usize);

    impl Handler for Slow {
        fn handle(&self, _: Command, _: &Peer) -> Result<String, Reason> {
            thread::sleep(self.0);
            Ok("x".repeat(self.1))
        }
    }

    /// A large answer to the first request, a small one to the rest.
    struct FirstLarge(std::sync::atomic::AtomicBool, usize);

    impl Handler for FirstLarge {
        fn handle(&self, _: Command, _: &Peer) -> Result<String, Reason> {
            let first = !self.0.swap(true, Ordering::SeqCst);
            Ok("x".repeat(if first { self.1 } else { 2 }))
        }
    }

    fn open(directory: &Path, handler: Arc<dyn Handler>) -> (Server, std::path::PathBuf) {
        let path = endpoint(directory);
        let server = Server::start_unless(&path, handler, RELEASE_WAIT, || false, SHORT).unwrap();
        (server, path)
    }

    fn connect(path: &Path) -> Box<dyn Duplex> {
        platform::connect(path, Instant::now() + Duration::from_secs(60)).unwrap()
    }

    /// Connections the server at `path` is still serving.
    fn served(path: &Path) -> usize {
        let active = PREVIOUS.lock().unwrap().get(path).cloned().unwrap();
        active.state.lock().unwrap().connections
    }

    /// Until the server has counted `n` connections.
    fn wait_counted(path: &Path, n: usize) {
        let limit = Instant::now() + WAIT;
        while served(path) < n && Instant::now() < limit {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(served(path), n, "the connections were not counted");
    }

    /// Until every slot is given back; says when that was.
    fn wait_free(path: &Path) -> Instant {
        let limit = Instant::now() + WAIT;
        while served(path) > 0 && Instant::now() < limit {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(served(path), 0, "connection slots were not given back");
        Instant::now()
    }

    fn header(length: usize) -> String {
        format!("{PROTOCOL} translate - - - {length}\n")
    }

    /// What the server sent before it ended the connection (it has ended it
    /// when this is called).
    fn rest(peer: &mut Box<dyn Duplex>) -> Vec<u8> {
        let mut rest = Vec::new();
        let _ = peer.read_to_end(&mut rest);
        rest
    }

    #[test]
    fn a_silent_peer_is_ended_and_its_slot_given_back() {
        let directory = tempdir().unwrap();
        let (server, path) = open(directory.path(), Arc::new(Slow(Duration::ZERO, 2)));
        let started = Instant::now();
        let mut peers: Vec<_> = (0..MAX_CONNECTIONS).map(|_| connect(&path)).collect();
        wait_counted(&path, MAX_CONNECTIONS);
        let freed = wait_free(&path);
        assert!(
            freed - started >= AT_LEAST,
            "freed after {:?}",
            freed - started
        );
        for peer in &mut peers {
            assert!(rest(peer).is_empty());
        }
        assert_eq!(translate(&path, &request("a")).unwrap(), "xx");
        drop(server);
    }

    /// The header is in time; the body is awaited past the deadline: the
    /// deadline covers the whole request, not the header.
    #[test]
    fn a_body_that_does_not_come_is_ended_at_the_deadline() {
        let directory = tempdir().unwrap();
        let handler = Arc::new(Echo(Mutex::default()));
        let (server, path) = open(directory.path(), handler.clone());
        // Before `connect`: the server's deadline starts at its accept.
        let started = Instant::now();
        let mut peer = connect(&path);
        peer.write_all(header(2).as_bytes()).unwrap();
        peer.flush().unwrap();
        wait_counted(&path, 1);
        let freed = wait_free(&path);
        assert!(
            freed - started >= AT_LEAST,
            "freed after {:?}",
            freed - started
        );
        // The late body is never served.
        let _ = peer.write_all(b"hi");
        assert!(rest(&mut peer).is_empty());
        assert!(handler.0.lock().unwrap().is_empty());
        assert_eq!(translate(&path, &request("a")).unwrap(), "A");
        drop(server);
    }

    /// Every byte is a read that succeeds, yet the whole request is late: the
    /// connection is cut near the deadline, while the request is still being
    /// sent. Dropping the request once it has all been read is not enough.
    #[test]
    fn a_request_that_trickles_in_is_ended_at_the_total_deadline() {
        // The deadline, with a second for a loaded machine.
        let at_most = SHORT.receive + Duration::from_secs(1);
        let directory = tempdir().unwrap();
        let handler = Arc::new(Echo(Mutex::default()));
        let (server, path) = open(directory.path(), handler.clone());
        // Before `connect`: the server's deadline starts at its accept.
        let started = Instant::now();
        let mut peer = connect(&path);
        wait_counted(&path, 1);
        // At this pace sending all of it takes over 5 seconds.
        let request = format!("{}{}", header(100), "x".repeat(100));
        let mut sent = 0;
        for byte in request.bytes() {
            if served(&path) == 0 || peer.write_all(&[byte]).is_err() {
                break;
            }
            sent += 1;
            thread::sleep(Duration::from_millis(40));
        }
        let freed = wait_free(&path);
        assert!(sent < request.len(), "the whole request was sent");
        let after = freed - started;
        assert!(
            after >= SHORT.receive && after <= at_most,
            "freed after {after:?}"
        );
        assert!(rest(&mut peer).is_empty());
        assert!(handler.0.lock().unwrap().is_empty());
        drop(server);
    }

    #[test]
    fn a_peer_that_hangs_up_half_way_frees_its_slot() {
        let directory = tempdir().unwrap();
        let (server, path) = open(directory.path(), Arc::new(Slow(Duration::ZERO, 2)));
        let peer = half_request(&path);
        wait_counted(&path, 1);
        drop(peer);
        wait_free(&path);
        assert_eq!(translate(&path, &request("a")).unwrap(), "xx");
        drop(server);
    }

    /// The answer is not read. Unix: larger than the socket buffers, so the
    /// write blocks. Windows: a small answer is buffered, and the flush waits
    /// until the client has read it.
    #[test]
    fn a_peer_that_does_not_read_the_answer_is_ended() {
        let directory = tempdir().unwrap();
        let size = if cfg!(unix) { 16 * 1024 * 1024 } else { 2 };
        let (server, path) = open(
            directory.path(),
            Arc::new(FirstLarge(Default::default(), size)),
        );
        // Before `connect`: the server may be writing the answer before this
        // thread runs again after sending the request.
        let started = Instant::now();
        let mut peer = connect(&path);
        peer.write_all(format!("{}hi", header(2)).as_bytes())
            .unwrap();
        peer.flush().unwrap();
        wait_counted(&path, 1);
        let freed = wait_free(&path);
        assert!(
            freed - started >= AT_LEAST,
            "freed after {:?}",
            freed - started
        );
        drop(peer);
        assert_eq!(translate(&path, &request("a")).unwrap(), "xx");
        drop(server);
    }

    #[test]
    fn a_slow_but_honest_translation_is_not_cut() {
        let directory = tempdir().unwrap();
        // Longer than both limits together.
        let (server, path) = open(
            directory.path(),
            Arc::new(Slow(Duration::from_millis(900), 2)),
        );
        let started = Instant::now();
        assert_eq!(translate(&path, &request("a")).unwrap(), "xx");
        assert!(started.elapsed() >= Duration::from_millis(900));
        drop(server);
    }
}

#[test]
fn a_second_door_at_the_same_place_reports_that_it_could_not_open() {
    let directory = tempdir().unwrap();
    let path = endpoint(directory.path());
    let _first = Listening::open(&path, Arc::new(Echo(Mutex::default())));
    // Wait until the first door answers.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while matches!(
        translate(&path, &request("up")),
        Err(ClientError::NotRunning(_))
    ) && std::time::Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(5));
    }
    let (failed, report) = mpsc::channel();
    let _second = Listening::open_or(&path, Arc::new(Echo(Mutex::default())), move |kind| {
        let _ = failed.send(kind);
    });
    // In one process the first door's release is what is waited for, so the
    // kind is not `AddrInUse` here; another process gives that kind.
    report.recv_timeout(Duration::from_secs(10)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_door_blocked_by_a_file_reports_a_kind_other_than_in_use() {
    let directory = tempdir().unwrap();
    let path = endpoint(directory.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"not a socket").unwrap();
    let (failed, report) = mpsc::channel();
    let _door = Listening::open_or(&path, Arc::new(Echo(Mutex::default())), move |kind| {
        let _ = failed.send(kind);
    });
    let kind = report.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_ne!(kind, io::ErrorKind::AddrInUse);
}
