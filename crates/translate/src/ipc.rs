// SPDX-License-Identifier: MPL-2.0
//! The local door to the translation (#1179, experimental): other programs on
//! this computer, started by the same user, can have a text translated or
//! opened in the translation window. It is a Unix domain socket (macOS,
//! Linux, FreeBSD) or a named pipe (Windows), reachable by the owner only and
//! never by the network.
//!
//! The wire format is one request and one answer per connection. Both start
//! with a header line, then the bytes it announces:
//!
//! ```text
//! cayenchat-translate/2 <translate|panel> <source|-> <target|-> <model|-> <bytes>\n<text>
//! ok <bytes>\n<text>
//! err <reason> <bytes>\n<message>
//! ```
//!
//! `-` is the omission: for a language the model's own (detect,
//! Japanese/English switching), for the model the app's choice (the default
//! model of its settings for `translate`; for `panel` the one selected in the
//! open translation window, or the settings' for a new window). A model is
//! `0.8b`, `2b`, `8b` or `31b`. The text is UTF-8 and at most
//! [`MAX_INPUT_BYTES`]; a header or length over the
//! limits is refused before the body is read. The server only calls a
//! [`Handler`]; what the handler may do (and whether the translation is on)
//! is decided there, so nothing here loads the model or reads settings.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::{Error, Language, MAX_INPUT_BYTES, ModelId, Request};

#[cfg(unix)]
#[path = "ipc_unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "ipc_windows.rs"]
mod platform;
#[cfg(not(any(unix, windows)))]
mod platform {
    //! No transport on this system: starting fails, every call fails.
    use super::*;

    pub(super) struct Listener;

    pub(super) fn bind(_: &Path) -> io::Result<Listener> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    impl Listener {
        pub(super) fn accept(&self) -> io::Result<Box<dyn Duplex>> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }

        pub(super) fn wake(&self) -> bool {
            false
        }
    }

    pub(super) fn connect(_: &Path, _: Instant) -> io::Result<Box<dyn Duplex>> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// A connected peer, whatever the transport.
pub(crate) trait Duplex: Read + Write + Send {
    /// Writes out what is buffered, so the peer can read the answer before
    /// the connection closes.
    fn finish(&mut self) -> io::Result<()> {
        self.flush()
    }

    /// Something that makes this connection's blocked reads and writes fail,
    /// callable from another thread while the connection is still open (the
    /// server calls it only then). `None` when the transport has no such way.
    fn aborter(&self) -> Option<Aborter> {
        None
    }

    /// Tells whether the peer closed its end, for as long as this connection
    /// is served. `None` when the transport cannot tell.
    fn probe(&self) -> Option<Probe> {
        None
    }
}

pub(crate) type Aborter = Box<dyn Fn() + Send + Sync>;
pub(crate) type Probe = Box<dyn Fn() -> bool + Send + Sync>;

/// The client of a command being answered. A client sends nothing after its
/// request, so a connection that is closed is a client that has gone and no
/// longer wants the answer.
pub struct Peer {
    probe: Option<Probe>,
}

impl Peer {
    /// Whether the client closed the connection. Cheap, does not block.
    pub fn is_gone(&self) -> bool {
        self.probe.as_ref().is_some_and(|probe| probe())
    }
}

/// The connections of one server that are being served, so closing the server
/// can end them instead of leaving them to a peer's pace.
#[derive(Default)]
struct Connections {
    closed: bool,
    next: u64,
    aborters: HashMap<u64, Aborter>,
}

/// A served connection's claim on the server's table. Dropping it (also
/// after a panic, or when the thread could not start) gives the entry back.
struct Slot {
    id: u64,
    connections: Arc<Mutex<Connections>>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .aborters
            .remove(&self.id);
    }
}

/// The connections of one server that are still alive, which hold its
/// endpoint (a Windows pipe's name lives until the last server handle is
/// closed). A server that is started at the same place waits for them.
#[derive(Default)]
struct Active {
    state: Mutex<Counts>,
    ended: Condvar,
}

#[derive(Default)]
struct Counts {
    /// Connections being served (at most `MAX_CONNECTIONS`).
    connections: usize,
    /// The accept thread, which holds the listening handle.
    listeners: usize,
}

impl Active {
    /// Counts one more unless `MAX_CONNECTIONS` are being served.
    fn enter(self: &Arc<Self>) -> Option<Count> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.connections >= MAX_CONNECTIONS {
            return None;
        }
        state.connections += 1;
        Some(Count {
            active: self.clone(),
            listener: false,
        })
    }

    /// Counts the accept thread, until the guard is dropped.
    fn listen(self: &Arc<Self>) -> Count {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .listeners += 1;
        Count {
            active: self.clone(),
            listener: true,
        }
    }

    /// Waits until no connection and no accept thread is left, for at most
    /// `limit`; false when something still holds the endpoint.
    fn wait_idle(&self, limit: Duration) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (state, _) = self
            .ended
            .wait_timeout_while(state, limit, |state| {
                state.connections > 0 || state.listeners > 0
            })
            .unwrap_or_else(|e| e.into_inner());
        state.connections == 0 && state.listeners == 0
    }
}

/// One connection (or the accept thread) counted in [`Active`]; given back
/// when dropped.
struct Count {
    active: Arc<Active>,
    listener: bool,
}

impl Drop for Count {
    fn drop(&mut self) {
        let mut state = self.active.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.listener {
            state.listeners -= 1;
        } else {
            state.connections -= 1;
        }
        drop(state);
        self.active.ended.notify_all();
    }
}

/// The connections of the server that last listened at each path. Stopping
/// and opening again happen here, in order: [`Server::start`] first waits
/// for the accept thread and the connections of the previous server of its
/// path to end (they are aborted when it closes, so this is short), so the
/// endpoint is released before the next one is made. When something does
/// not end in time, the new server is not opened.
static PREVIOUS: LazyLock<Mutex<HashMap<PathBuf, Arc<Active>>>> = LazyLock::new(Mutex::default);

/// Longest wait for the previous server's accept thread and connections.
const RELEASE_WAIT: Duration = Duration::from_secs(5);

/// A connection with its slot. The slot is declared first so it is given back
/// (and the aborter can no longer be called) before the stream closes; the
/// count is last, so it is given back only after the stream is closed.
struct Served {
    _slot: Slot,
    stream: Box<dyn Duplex>,
    _count: Count,
}

const PROTOCOL: &str = "cayenchat-translate/2";

/// Longest header line, in bytes.
const MAX_HEADER: usize = 128;

/// Longest answer a client reads: the model's output (768 tokens) fits well
/// within it.
const MAX_ANSWER: usize = 64 * 1024;

/// How long a served connection may take (#1207). They bound only what the
/// peer controls; the handler's own time (inference) has no limit here.
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// From the accept to the last byte of the request, in total: a read that
    /// succeeds does not extend it. A request is at most
    /// `MAX_HEADER + MAX_INPUT_BYTES` (about 2 KB) that a local client writes
    /// in one go, so 30 seconds is generous even for a machine under load.
    receive: Duration,
    /// For the answer and the end of the connection (on Windows the flush
    /// waits until the client has read it). An answer is at most
    /// `MAX_ANSWER` and fits the buffers of the socket or pipe.
    send: Duration,
}

impl Limits {
    const DEFAULT: Self = Self {
        receive: Duration::from_secs(30),
        send: Duration::from_secs(10),
    };
}

/// Connections served at once. A further one is answered `busy` at once.
pub const MAX_CONNECTIONS: usize = crate::MAX_QUEUED;

/// What the caller asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Translate and return the result.
    Translate(Request),
    /// Open the translation window with this text; nothing is returned.
    Panel(Request),
}

/// Why a request got no result, in terms both sides know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The experimental translation is switched off.
    Disabled,
    NoModel,
    Unavailable,
    Busy,
    /// Asked again too soon (the `panel` interval, #1230): retry after a moment.
    RateLimited,
    BadInput,
    Cancelled,
    Engine,
    /// The model file is damaged or was replaced (#1205).
    ModelDamaged,
    /// The external translation server is not set up, could not be reached
    /// or refused the request (#1390).
    Server,
}

impl Reason {
    pub const fn code(self) -> &'static str {
        match self {
            Reason::Disabled => "disabled",
            Reason::NoModel => "no-model",
            Reason::Unavailable => "unavailable",
            Reason::Busy => "busy",
            Reason::RateLimited => "rate-limited",
            Reason::BadInput => "bad-input",
            Reason::Cancelled => "cancelled",
            Reason::Engine => "engine",
            Reason::ModelDamaged => "model-damaged",
            Reason::Server => "server",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        [
            Reason::Disabled,
            Reason::NoModel,
            Reason::Unavailable,
            Reason::Busy,
            Reason::RateLimited,
            Reason::BadInput,
            Reason::Cancelled,
            Reason::Engine,
            Reason::ModelDamaged,
            Reason::Server,
        ]
        .into_iter()
        .find(|reason| reason.code() == code)
    }

    /// The sentence a command line shows.
    pub const fn message(self) -> &'static str {
        match self {
            Reason::Disabled => "the experimental translation is switched off in CayenChat",
            Reason::NoModel => "the translation model is not downloaded",
            Reason::Unavailable => "this CayenChat build has no translation engine",
            Reason::Busy => "too many translations are waiting",
            Reason::RateLimited => "requests came too fast; wait a moment and try again",
            Reason::BadInput => "the text is empty or too long to translate",
            Reason::Cancelled => "the translation was cancelled",
            Reason::ModelDamaged => {
                "the translation model file does not match the official file (it is damaged or was replaced) and was not loaded; delete it in the translation settings of CayenChat and download it again"
            }
            Reason::Server => {
                "the translation server is not set up, could not be reached or refused the request; check the translation settings of CayenChat"
            }
            Reason::Engine => {
                "the translation failed (if the model could not be loaded, for example for lack of memory, choose a smaller one)"
            }
        }
    }
}

impl From<&Error> for Reason {
    fn from(error: &Error) -> Self {
        match error {
            Error::Unavailable => Reason::Unavailable,
            Error::NoModel => Reason::NoModel,
            Error::Busy => Reason::Busy,
            Error::BadInput => Reason::BadInput,
            Error::Cancelled => Reason::Cancelled,
            Error::Engine(_) => Reason::Engine,
            Error::GpuContextInit(_) => Reason::Engine,
            Error::ModelMismatch => Reason::Server,
            Error::ModelDamaged => Reason::ModelDamaged,
            Error::Server => Reason::Server,
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

/// Answers the commands of the connections. Called on the connection's own
/// thread, which waits for the answer; the result of a [`Command::Panel`] is
/// the empty string. `peer` tells when the client has gone, so the work for it
/// can be dropped.
pub trait Handler: Send + Sync + 'static {
    fn handle(&self, command: Command, peer: &Peer) -> Result<String, Reason>;
}

/// A running door. Dropping it closes it and removes its socket.
pub struct Server {
    stop: Arc<AtomicBool>,
    listener: Arc<Bound>,
    connections: Arc<Mutex<Connections>>,
    thread: Option<JoinHandle<()>>,
}

/// The listening handle, shared by the server and its accept thread. It is
/// counted in [`Active`] until the last of them lets go (the handle first,
/// then the count), so a waiting [`Server::start`] never sees the endpoint
/// released while a handle is still open.
struct Bound {
    listener: platform::Listener,
    _held: Count,
}

/// What the accept thread works with.
struct Shared {
    stop: Arc<AtomicBool>,
    active: Arc<Active>,
    connections: Arc<Mutex<Connections>>,
    handler: Arc<dyn Handler>,
    limits: Limits,
}

impl Server {
    /// Starts listening at `path` (a socket path, or a pipe name on Windows).
    /// Fails when another process already listens there.
    pub fn start(path: &Path, handler: Arc<dyn Handler>) -> io::Result<Self> {
        Self::start_waiting(path, handler, RELEASE_WAIT)
    }

    fn start_waiting(path: &Path, handler: Arc<dyn Handler>, wait: Duration) -> io::Result<Self> {
        Self::start_unless(path, handler, wait, || false, Limits::DEFAULT)
    }

    /// Like `start`, but does not bind when `cancelled` says so once the
    /// previous server has released the endpoint.
    fn start_unless(
        path: &Path,
        handler: Arc<dyn Handler>,
        wait: Duration,
        cancelled: impl Fn() -> bool,
        limits: Limits,
    ) -> io::Result<Self> {
        let previous = PREVIOUS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .cloned();
        if let Some(previous) = previous
            && !previous.wait_idle(wait)
        {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the previous translation socket is still closing",
            ));
        }
        if cancelled() {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let active = Arc::new(Active::default());
        let listener = Arc::new(Bound {
            listener: platform::bind(path)?,
            _held: active.listen(),
        });
        PREVIOUS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.to_owned(), active.clone());
        let shared = Shared {
            stop: Arc::new(AtomicBool::new(false)),
            active,
            connections: Arc::default(),
            handler,
            limits,
        };
        let (stop, connections) = (shared.stop.clone(), shared.connections.clone());
        let thread = {
            let listener = listener.clone();
            thread::Builder::new()
                .name("translate-ipc".into())
                .spawn(move || {
                    accept_loop(&listener.listener, &shared);
                    drop(listener);
                    drop(shared);
                })?
        };
        Ok(Self {
            stop,
            listener,
            connections,
            thread: Some(thread),
        })
    }
}

/// Opening and closing of the door, done off the caller's thread: the waits
/// for the previous door's accept thread and connections (and the closing's
/// own) happen on a thread of their own, in order, so a window that switches
/// the translation on and off never waits for them. Dropping it only asks the
/// thread to close the door; the endpoint is bound again only after the
/// previous door has released it.
pub struct Listening {
    closed: Arc<(Mutex<bool>, Condvar)>,
}

/// Door changes are made one at a time, so a door that was closed before it
/// opened never binds ahead of the one that replaced it.
static OPENING: Mutex<()> = Mutex::new(());

impl Listening {
    pub fn open(path: &Path, handler: Arc<dyn Handler>) -> Self {
        let closed = Arc::new((Mutex::new(false), Condvar::new()));
        let flag = closed.clone();
        let path = path.to_owned();
        let spawned = thread::Builder::new()
            .name("translate-ipc-door".into())
            .spawn(move || {
                let is_closed = || *flag.0.lock().unwrap_or_else(|e| e.into_inner());
                let server = {
                    let _opening = OPENING.lock().unwrap_or_else(|e| e.into_inner());
                    Server::start_unless(&path, handler, RELEASE_WAIT, is_closed, Limits::DEFAULT)
                };
                let server = match server {
                    Ok(server) => server,
                    Err(error) => {
                        if error.kind() != io::ErrorKind::Interrupted {
                            log::warn!("translation socket: could not listen: {error}");
                        }
                        return;
                    }
                };
                let mut closed = flag.0.lock().unwrap_or_else(|e| e.into_inner());
                while !*closed {
                    closed = flag.1.wait(closed).unwrap_or_else(|e| e.into_inner());
                }
                drop(closed);
                drop(server);
            });
        if let Err(error) = spawned {
            log::warn!("translation socket: could not start a thread: {error}");
        }
        Self { closed }
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        *self.closed.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.closed.1.notify_all();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // End the connections already accepted: a peer that is half way
        // through its request (or slow to read the answer) does not keep the
        // closed door's connection alive.
        {
            let mut connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            connections.closed = true;
            for (_, abort) in connections.aborters.drain() {
                abort();
            }
        }
        if let Some(thread) = self.thread.take() {
            // The connection that wakes `accept` can fail while the pipe has
            // no free instance (a Windows client took the last one), so it
            // is repeated until the thread has ended and released its handle.
            // A thread that cannot be woken stays blocked in `accept` (the
            // next `start` at this path then refuses to open) rather than
            // blocking the caller for good.
            let deadline = std::time::Instant::now() + RELEASE_WAIT;
            while !thread.is_finished() && std::time::Instant::now() < deadline {
                self.listener.listener.wake();
                thread::sleep(Duration::from_millis(5));
            }
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

fn accept_loop(listener: &platform::Listener, shared: &Shared) {
    let Shared {
        stop,
        active,
        connections,
        handler,
        limits,
    } = shared;
    loop {
        let accepted = listener.accept();
        if stop.load(Ordering::SeqCst) {
            return;
        }
        // The receive deadline starts here, before a thread is spawned or a
        // watch is started, so their start-up time counts against it.
        let received_by = Instant::now() + limits.receive;
        let mut stream = match accepted {
            Ok(stream) => stream,
            // A slice of waiting is over (Unix): look at the stop flag again.
            Err(error) if error.kind() == io::ErrorKind::TimedOut => continue,
            Err(error) => {
                log::warn!("translation socket: accept failed: {error}");
                // Do not spin on a failure that repeats.
                thread::sleep(std::time::Duration::from_millis(200));
                continue;
            }
        };
        let Some(count) = active.enter() else {
            // A few bytes into an empty buffer, and under the socket's write
            // timeout on Unix: it does not wait for the peer (#1207).
            let _ = write_err(&mut stream, Reason::Busy);
            continue;
        };
        // From here the slot and the count are given back, whatever happens.
        let aborter = stream.aborter();
        let probe = stream.probe();
        let mut slot = Slot {
            id: 0,
            connections: connections.clone(),
        };
        {
            let mut table = connections.lock().unwrap_or_else(|e| e.into_inner());
            if table.closed {
                return;
            }
            table.next += 1;
            slot.id = table.next;
            if let Some(aborter) = aborter {
                table.aborters.insert(slot.id, aborter);
            }
        }
        let (handler, stop, limits) = (handler.clone(), stop.clone(), *limits);
        let served = Served {
            _slot: slot,
            stream,
            _count: count,
        };
        let spawned = thread::Builder::new()
            .name("translate-ipc-conn".into())
            .spawn(move || {
                // The whole struct moves in (a closure would take only the
                // stream field, and the slot would be given back at once).
                let mut served = served;
                let _ = serve(
                    served.stream.as_mut(),
                    probe,
                    handler.as_ref(),
                    &stop,
                    received_by,
                    limits.send,
                );
            });
        if spawned.is_err() {
            // The closure (and the slot it holds) is gone with the error.
            log::warn!("translation socket: could not start a thread");
        }
    }
}

fn language_field(field: &str) -> Result<Option<Language>, ()> {
    if field == "-" {
        Ok(None)
    } else {
        Language::from_code(field).map(Some).ok_or(())
    }
}

fn model_field(field: &str) -> Result<Option<ModelId>, ()> {
    if field == "-" {
        Ok(None)
    } else {
        ModelId::from_code(field).map(Some).ok_or(())
    }
}

fn read_header(stream: &mut impl Read) -> io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if stream.read(&mut byte)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if byte[0] == b'\n' {
            break;
        }
        if line.len() >= MAX_HEADER {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "header too long",
            ));
        }
        line.push(byte[0]);
    }
    String::from_utf8(line).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "header"))
}

fn write_err(stream: &mut impl Write, reason: Reason) -> io::Result<()> {
    let message = reason.message();
    write!(stream, "err {} {}\n{message}", reason.code(), message.len())?;
    stream.flush()
}

/// Reads the request: the command, or the reason it is refused. The caller
/// bounds the time this takes.
fn read_command(stream: &mut impl Read) -> io::Result<Result<Command, Reason>> {
    let header = read_header(stream)?;
    let fields: Vec<&str> = header.split(' ').collect();
    let [protocol, operation, source, target, model, length] = fields[..] else {
        return Ok(Err(Reason::BadInput));
    };
    let (Ok(source), Ok(target), Ok(model), Ok(length)) = (
        language_field(source),
        language_field(target),
        model_field(model),
        length.parse::<usize>(),
    ) else {
        return Ok(Err(Reason::BadInput));
    };
    if protocol != PROTOCOL || length == 0 || length > MAX_INPUT_BYTES {
        return Ok(Err(Reason::BadInput));
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body)?;
    let Ok(text) = String::from_utf8(body) else {
        return Ok(Err(Reason::BadInput));
    };
    let request = Request {
        text,
        source,
        target,
        model,
    };
    Ok(match operation {
        "translate" => Ok(Command::Translate(request)),
        "panel" => Ok(Command::Panel(request)),
        _ => Err(Reason::BadInput),
    })
}

/// Reads one request, asks the handler and writes the answer. Three phases
/// with limits of their own (#1207): receiving the request (header and body
/// together, one deadline that no single read extends), the handler (no
/// limit here: a large model may take long, and the client going away ends
/// it through the probe) and sending the answer, with the end of the
/// connection. A phase that runs out aborts the connection, which fails its
/// blocked read or write, so the thread returns and gives its slot back.
fn serve(
    stream: &mut dyn Duplex,
    probe: Option<Probe>,
    handler: &dyn Handler,
    stop: &AtomicBool,
    received_by: Instant,
    send_within: Duration,
) -> io::Result<()> {
    let watchdog = Watchdog::start(stream, received_by)?;
    let read = read_command(&mut &mut *stream);
    // Ended before the result is looked at: `expired` is then final. A
    // request that finished after the deadline counts as expired even when
    // the watch did not get to abort it.
    let expired = watchdog.end();
    let command = read?;
    if expired {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let answer = match command {
        // The server was closed while the request came in: it is not served.
        Ok(_) if stop.load(Ordering::SeqCst) => Err(Reason::Disabled),
        Ok(command) => handler.handle(command, &Peer { probe }),
        Err(reason) => Err(reason),
    };
    // Fixed when the answer is ready, before the watch is started.
    let watchdog = Watchdog::start(stream, Instant::now() + send_within)?;
    let sent = match answer {
        Ok(text) => write!(stream, "ok {}\n{text}", text.len()).and_then(|()| stream.flush()),
        Err(reason) => write_err(&mut &mut *stream, reason),
    }
    // Written out, so the peer can read the answer before the close.
    .and_then(|()| stream.finish());
    watchdog.end();
    sent
}

/// Why a call failed on the caller's side.
#[derive(Debug)]
pub enum ClientError {
    /// Nobody listens: CayenChat is not running, or its translation is off.
    NotRunning(io::Error),
    /// CayenChat answered that it will not translate.
    Refused(Reason),
    /// The connection broke or the answer was not understood.
    Io(io::Error),
    /// CayenChat did not answer within the deadline (#1190).
    TimedOut(Duration),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::NotRunning(_) => f.write_str(
                "CayenChat is not running, or its experimental translation is switched off",
            ),
            ClientError::Refused(reason) => reason.fmt(f),
            ClientError::Io(error) => write!(f, "could not talk to CayenChat: {error}"),
            ClientError::TimedOut(limit) => write!(
                f,
                "CayenChat did not answer within {} minutes",
                limit.as_secs().div_ceil(60)
            ),
        }
    }
}

impl std::error::Error for ClientError {}

/// Translates `request` in the running CayenChat.
pub fn translate(path: &Path, request: &Request) -> Result<String, ClientError> {
    call(path, "translate", request)
}

/// Has the running CayenChat open its translation window with `request`.
pub fn open_panel(path: &Path, request: &Request) -> Result<(), ClientError> {
    call(path, "panel", request).map(|_| ())
}

/// The longest a caller waits for the whole call, from the connection to the
/// last byte of the answer. It is one deadline for everything, so an answer
/// that trickles in does not extend it. The worst honest wait is a first
/// load of the model plus the running translation and the [`crate::MAX_QUEUED`]
/// ones ahead, each at most [`crate::MAX_OUTPUT_TOKENS`] tokens: on a slow
/// CPU, assumed to take about 30 seconds each, so some five minutes, and a large model (#1189)
/// loads for a minute or more. Ten minutes covers that with room and still
/// ends a call whose answer never comes.
pub const CALL_DEADLINE: Duration = Duration::from_secs(10 * 60);

/// How often a connection past its deadline is aborted again.
const ABORT_REPEAT: Duration = Duration::from_millis(50);

/// Aborts a connection when the deadline passes, and keeps aborting until
/// it is dropped. Dropping it stops the watch and waits for its thread, so
/// the abort can never reach a handle that is closed (declare it after the
/// stream: it is dropped first).
struct Watchdog {
    stop: Option<std::sync::mpsc::Sender<()>>,
    fired: Arc<AtomicBool>,
    deadline: Instant,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    /// Watches until `deadline`, an absolute time fixed by the caller, so the
    /// time this takes to start is part of it.
    fn start(stream: &dyn Duplex, deadline: Instant) -> io::Result<Self> {
        let abort = stream
            .aborter()
            .ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))?;
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let fired = Arc::new(AtomicBool::new(false));
        let flag = fired.clone();
        let thread = thread::Builder::new()
            .name("translate-ipc-deadline".into())
            .spawn(move || {
                // A message or a closed channel means the call has ended.
                if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    stopped.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                {
                    flag.store(true, Ordering::SeqCst);
                    // An abort reaches only the I/O that is pending (a
                    // pipe's `CancelIoEx`), so a read that starts after it
                    // would wait again: repeat until the call has ended.
                    loop {
                        abort();
                        if !matches!(
                            stopped.recv_timeout(ABORT_REPEAT),
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                        ) {
                            break;
                        }
                    }
                }
            })?;
        Ok(Self {
            stop: Some(stop),
            fired,
            deadline,
            thread: Some(thread),
        })
    }

    fn fired(&self) -> bool {
        self.fired.load(Ordering::SeqCst)
    }

    /// Stops the watch, waits for its thread and tells whether the deadline
    /// had passed: the connection was aborted, or the work finished only
    /// after the deadline, before the watch acted on it.
    fn end(self) -> bool {
        let (fired, deadline) = (self.fired.clone(), self.deadline);
        drop(self);
        fired.load(Ordering::SeqCst) || Instant::now() >= deadline
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn call(path: &Path, operation: &str, request: &Request) -> Result<String, ClientError> {
    call_within(path, operation, request, CALL_DEADLINE)
}

fn call_within(
    path: &Path,
    operation: &str,
    request: &Request,
    limit: Duration,
) -> Result<String, ClientError> {
    // One deadline, fixed before anything is waited for.
    let deadline = Instant::now() + limit;
    let mut stream = platform::connect(path, deadline).map_err(|error| match error.kind() {
        // Nobody listens (a left-over socket refuses). Anything else (no
        // permission, a peer that is not ours) is a failure of its own.
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            ClientError::NotRunning(error)
        }
        // The connection was not made in time (a full backlog).
        io::ErrorKind::TimedOut => ClientError::TimedOut(limit),
        _ => ClientError::Io(error),
    })?;
    // Declared after the stream: dropped (and ended) before it closes.
    let watchdog = Watchdog::start(stream.as_ref(), deadline).map_err(ClientError::Io)?;
    let result = exchange(stream.as_mut(), operation, request);
    // An abort by the deadline shows up as a failed read; say what it was.
    if watchdog.fired() && !matches!(result, Ok(_) | Err(ClientError::Refused(_))) {
        return Err(ClientError::TimedOut(limit));
    }
    result
}

/// Sends the request and reads the answer.
fn exchange(
    mut stream: &mut dyn Duplex,
    operation: &str,
    request: &Request,
) -> Result<String, ClientError> {
    let code = |language: Option<Language>| language.map_or("-", Language::code);
    let mut message = format!(
        "{PROTOCOL} {operation} {} {} {} {}\n",
        code(request.source),
        code(request.target),
        request.model.map_or("-", ModelId::code),
        request.text.len()
    )
    .into_bytes();
    message.extend_from_slice(request.text.as_bytes());
    // A server that refuses at once (`busy`) may close before the request is
    // written: the answer it left is still read, and the write error is the
    // fallback when there is none.
    let sent = stream.write_all(&message).and_then(|()| stream.flush());
    let invalid = |what: &str| ClientError::Io(io::Error::new(io::ErrorKind::InvalidData, what));
    let header = match (read_header(&mut stream), sent) {
        (Ok(header), _) => header,
        (Err(_), Err(error)) | (Err(error), Ok(())) => return Err(ClientError::Io(error)),
    };
    let fields: Vec<&str> = header.split(' ').collect();
    let (reason, length) = match fields[..] {
        ["ok", length] => (None, length),
        ["err", reason, length] => (
            Some(Reason::from_code(reason).unwrap_or(Reason::Engine)),
            length,
        ),
        _ => return Err(invalid("unexpected answer")),
    };
    let length: usize = length.parse().map_err(|_| invalid("answer length"))?;
    if length > MAX_ANSWER {
        return Err(invalid("answer too long"));
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).map_err(ClientError::Io)?;
    if let Some(reason) = reason {
        return Err(ClientError::Refused(reason));
    }
    String::from_utf8(body).map_err(|_| invalid("answer is not UTF-8"))
}

#[cfg(test)]
mod tests;
