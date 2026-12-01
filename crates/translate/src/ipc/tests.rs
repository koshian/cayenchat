// SPDX-License-Identifier: MPL-2.0
use super::*;
use std::sync::Mutex;

struct Echo(Mutex<Vec<Command>>);

impl Handler for Echo {
    fn handle(&self, command: Command) -> Result<String, Reason> {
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
    }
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
    let directory = tempfile::tempdir().unwrap();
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
fn a_refusal_carries_its_reason() {
    let directory = tempfile::tempdir().unwrap();
    let (_server, _handler, path) = start(directory.path());
    assert!(matches!(
        translate(&path, &request("off")),
        Err(ClientError::Refused(Reason::Disabled))
    ));
}

#[test]
fn nobody_listening_is_not_running() {
    let directory = tempfile::tempdir().unwrap();
    let error = translate(&endpoint(directory.path()), &request("x")).unwrap_err();
    assert!(matches!(error, ClientError::NotRunning(_)), "{error}");
    assert!(error.to_string().contains("not running"));
}

fn raw(path: &Path, bytes: &[u8]) -> String {
    let mut stream = platform::connect(path).unwrap();
    stream.write_all(bytes).unwrap();
    let mut answer = Vec::new();
    // The server answers and closes; a reset after the answer is fine.
    let _ = stream.read_to_end(&mut answer);
    String::from_utf8_lossy(&answer).into_owned()
}

#[test]
fn malformed_and_oversized_requests_are_refused_unread() {
    let directory = tempfile::tempdir().unwrap();
    let (_server, handler, path) = start(directory.path());
    let too_long = format!("{PROTOCOL} translate - - {}\n", MAX_INPUT_BYTES + 1);
    for header in [
        "garbage\n".to_owned(),
        format!("{PROTOCOL} translate - -\n"),
        format!("{PROTOCOL} translate xx - 1\nx"),
        format!("{PROTOCOL} frobnicate - - 1\nx"),
        format!("{PROTOCOL} translate - - 0\n"),
        "cayenchat-translate/2 translate - - 1\nx".to_owned(),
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
    let directory = tempfile::tempdir().unwrap();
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
    let directory = tempfile::tempdir().unwrap();
    let (_server, _handler, path) = start(directory.path());
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
}

#[cfg(unix)]
#[test]
fn a_wide_open_directory_is_closed_and_a_stale_socket_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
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
    let directory = tempfile::tempdir().unwrap();
    let path = endpoint(directory.path());
    std::fs::create_dir(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "mine").unwrap();
    assert!(Server::start(&path, Arc::new(Echo(Mutex::default()))).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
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
        fn handle(&self, _: Command) -> Result<String, Reason> {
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
    let directory = tempfile::tempdir().unwrap();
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
    let directory = tempfile::tempdir().unwrap();
    let (server, handler, path) = start(directory.path());
    let mut peer = UnixStream::connect(&path).unwrap();
    peer.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    // The header, but not the five bytes it announces.
    peer.write_all(b"cayenchat-translate/1 translate - - 5\n")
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
    #[cfg(unix)]
    let mut peer = std::os::unix::net::UnixStream::connect(path).unwrap();
    #[cfg(windows)]
    let mut peer = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    peer.write_all(b"cayenchat-translate/1 translate - - 5\n")
        .unwrap();
    peer
}

#[test]
fn the_door_opens_again_at_once_with_connections_left_over() {
    let directory = tempfile::tempdir().unwrap();
    let (server, _handler, path) = start(directory.path());
    // Several clients that wait for the rest of their request stay connected
    // while the door closes and opens again.
    let peers: Vec<_> = (0..4).map(|_| half_request(&path)).collect();
    std::thread::sleep(std::time::Duration::from_millis(100));
    drop(server);
    // The name is free again once the old connections have ended (their
    // threads end on their own: they do not wait for the clients).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let again = loop {
        match Server::start(&path, Arc::new(Echo(Mutex::default()))) {
            Ok(server) => break server,
            Err(error) if std::time::Instant::now() > deadline => {
                panic!("the door did not open again: {error}")
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    };
    assert_eq!(translate(&path, &request("a")).unwrap(), "A");
    drop((again, peers));
}
