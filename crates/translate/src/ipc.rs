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
//! cayenchat-translate/1 <translate|panel> <source|-> <target|-> <bytes>\n<text>
//! ok <bytes>\n<text>
//! err <reason> <bytes>\n<message>
//! ```
//!
//! `-` is the model's own omission (detect, Japanese/English switching). The
//! text is UTF-8 and at most [`MAX_INPUT_BYTES`]; a header or length over the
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
use std::time::Duration;

use crate::{Error, Language, MAX_INPUT_BYTES, Request};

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

    pub(super) fn connect(_: &Path) -> io::Result<Box<dyn Duplex>> {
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
}

pub(crate) type Aborter = Box<dyn Fn() + Send + Sync>;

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
    count: Mutex<usize>,
    ended: Condvar,
}

impl Active {
    /// Counts one more unless `MAX_CONNECTIONS` are being served.
    fn enter(self: &Arc<Self>) -> Option<Count> {
        let mut count = self.count.lock().unwrap_or_else(|e| e.into_inner());
        if *count >= MAX_CONNECTIONS {
            return None;
        }
        *count += 1;
        Some(Count(self.clone()))
    }

    /// Waits until no connection is left, for at most `limit`.
    fn wait_idle(&self, limit: Duration) {
        let count = self.count.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self
            .ended
            .wait_timeout_while(count, limit, |count| *count > 0);
    }
}

/// One connection counted in [`Active`]; given back when dropped.
struct Count(Arc<Active>);

impl Drop for Count {
    fn drop(&mut self) {
        *self.0.count.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0.ended.notify_all();
    }
}

/// The connections of the server that last listened at each path. Stopping
/// and opening again happen here, in order: [`Server::start`] first waits
/// for the connections of the previous server of its path to end (they are
/// aborted when it closes, so this is short), so the endpoint is released
/// before the next one is made.
static PREVIOUS: LazyLock<Mutex<HashMap<PathBuf, Arc<Active>>>> = LazyLock::new(Mutex::default);

/// Longest wait for the previous server's connections.
const RELEASE_WAIT: Duration = Duration::from_secs(5);

/// A connection with its slot. The slot is declared first so it is given back
/// (and the aborter can no longer be called) before the stream closes; the
/// count is last, so it is given back only after the stream is closed.
struct Served {
    _slot: Slot,
    stream: Box<dyn Duplex>,
    _count: Count,
}

const PROTOCOL: &str = "cayenchat-translate/1";

/// Longest header line, in bytes.
const MAX_HEADER: usize = 128;

/// Longest answer a client reads: the model's output (768 tokens) fits well
/// within it.
const MAX_ANSWER: usize = 64 * 1024;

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
    BadInput,
    Cancelled,
    Engine,
}

impl Reason {
    pub const fn code(self) -> &'static str {
        match self {
            Reason::Disabled => "disabled",
            Reason::NoModel => "no-model",
            Reason::Unavailable => "unavailable",
            Reason::Busy => "busy",
            Reason::BadInput => "bad-input",
            Reason::Cancelled => "cancelled",
            Reason::Engine => "engine",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        [
            Reason::Disabled,
            Reason::NoModel,
            Reason::Unavailable,
            Reason::Busy,
            Reason::BadInput,
            Reason::Cancelled,
            Reason::Engine,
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
            Reason::BadInput => "the text is empty or too long to translate",
            Reason::Cancelled => "the translation was cancelled",
            Reason::Engine => "the translation failed",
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
/// the empty string.
pub trait Handler: Send + Sync + 'static {
    fn handle(&self, command: Command) -> Result<String, Reason>;
}

/// A running door. Dropping it closes it and removes its socket.
pub struct Server {
    stop: Arc<AtomicBool>,
    listener: Arc<platform::Listener>,
    connections: Arc<Mutex<Connections>>,
    thread: Option<JoinHandle<()>>,
}

/// What the accept thread works with.
struct Shared {
    stop: Arc<AtomicBool>,
    active: Arc<Active>,
    connections: Arc<Mutex<Connections>>,
    handler: Arc<dyn Handler>,
}

impl Server {
    /// Starts listening at `path` (a socket path, or a pipe name on Windows).
    /// Fails when another process already listens there.
    pub fn start(path: &Path, handler: Arc<dyn Handler>) -> io::Result<Self> {
        let previous = PREVIOUS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .cloned();
        if let Some(previous) = previous {
            previous.wait_idle(RELEASE_WAIT);
        }
        let listener = Arc::new(platform::bind(path)?);
        let active = Arc::new(Active::default());
        PREVIOUS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.to_owned(), active.clone());
        let shared = Shared {
            stop: Arc::new(AtomicBool::new(false)),
            active,
            connections: Arc::default(),
            handler,
        };
        let (stop, connections) = (shared.stop.clone(), shared.connections.clone());
        let thread = {
            let listener = listener.clone();
            thread::Builder::new()
                .name("translate-ipc".into())
                .spawn(move || accept_loop(&listener, &shared))?
        };
        Ok(Self {
            stop,
            listener,
            connections,
            thread: Some(thread),
        })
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
        let woken = self.listener.wake();
        if let Some(thread) = self.thread.take() {
            // A thread that could not be woken stays blocked in `accept`
            // (until the process ends) rather than blocking the caller.
            if woken {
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
    } = shared;
    loop {
        let accepted = listener.accept();
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let mut stream = match accepted {
            Ok(stream) => stream,
            Err(error) => {
                log::warn!("translation socket: accept failed: {error}");
                // Do not spin on a failure that repeats.
                thread::sleep(std::time::Duration::from_millis(200));
                continue;
            }
        };
        let Some(count) = active.enter() else {
            let _ = write_err(&mut stream, Reason::Busy);
            continue;
        };
        // From here the slot and the count are given back, whatever happens.
        let aborter = stream.aborter();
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
        let (handler, stop) = (handler.clone(), stop.clone());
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
                let _ = serve(&mut served.stream, handler.as_ref(), &stop);
                let _ = served.stream.finish();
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

/// Reads one request, asks the handler and writes the answer.
fn serve(
    stream: &mut (impl Read + Write),
    handler: &dyn Handler,
    stop: &AtomicBool,
) -> io::Result<()> {
    let header = read_header(stream)?;
    let fields: Vec<&str> = header.split(' ').collect();
    let [protocol, operation, source, target, length] = fields[..] else {
        return write_err(stream, Reason::BadInput);
    };
    let (Ok(source), Ok(target), Ok(length)) = (
        language_field(source),
        language_field(target),
        length.parse::<usize>(),
    ) else {
        return write_err(stream, Reason::BadInput);
    };
    if protocol != PROTOCOL || length == 0 || length > MAX_INPUT_BYTES {
        return write_err(stream, Reason::BadInput);
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body)?;
    let Ok(text) = String::from_utf8(body) else {
        return write_err(stream, Reason::BadInput);
    };
    let request = Request {
        text,
        source,
        target,
    };
    let command = match operation {
        "translate" => Command::Translate(request),
        "panel" => Command::Panel(request),
        _ => return write_err(stream, Reason::BadInput),
    };
    // The server was closed while the request came in: it is not served.
    if stop.load(Ordering::SeqCst) {
        return write_err(stream, Reason::Disabled);
    }
    match handler.handle(command) {
        Ok(text) => {
            write!(stream, "ok {}\n{text}", text.len())?;
            stream.flush()
        }
        Err(reason) => write_err(stream, reason),
    }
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
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::NotRunning(_) => f.write_str(
                "CayenChat is not running, or its experimental translation is switched off",
            ),
            ClientError::Refused(reason) => reason.fmt(f),
            ClientError::Io(error) => write!(f, "could not talk to CayenChat: {error}"),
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

fn call(path: &Path, operation: &str, request: &Request) -> Result<String, ClientError> {
    let mut stream = platform::connect(path).map_err(|error| match error.kind() {
        // Nobody listens (a left-over socket refuses). Anything else (no
        // permission, a peer that is not ours) is a failure of its own.
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            ClientError::NotRunning(error)
        }
        _ => ClientError::Io(error),
    })?;
    let code = |language: Option<Language>| language.map_or("-", Language::code);
    let mut message = format!(
        "{PROTOCOL} {operation} {} {} {}\n",
        code(request.source),
        code(request.target),
        request.text.len()
    )
    .into_bytes();
    message.extend_from_slice(request.text.as_bytes());
    stream
        .write_all(&message)
        .and_then(|()| stream.flush())
        .map_err(ClientError::Io)?;
    let invalid = |what: &str| ClientError::Io(io::Error::new(io::ErrorKind::InvalidData, what));
    let header = read_header(&mut stream).map_err(ClientError::Io)?;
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
