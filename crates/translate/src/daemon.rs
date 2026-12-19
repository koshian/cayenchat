// SPDX-License-Identifier: MPL-2.0
//! The shared translation daemon `cayenslated` (D125): what it serves and how
//! a client reaches it, starting it when it is not there.
//!
//! The daemon listens at one place per user with the transport, the deadlines
//! and the one-request-per-connection framing of [`crate::ipc`]:
//!
//! ```text
//! cayenslated/2 translate <source|-> <target|-> <model|-> <cpu|gpu|gpu-retry|-> <bytes>\n<text>
//! cayenslated/2 release <model>\n
//! cayenslated/2 settings <model|-> <cpu|auto|gpu|->\n
//! cayenslated/2 server <bytes>\n<url=…\nmodel=…\n>
//! cayenslated/2 server-key save <system|local-file> <bytes>\n<url>\n<key>
//! cayenslated/2 server-key delete <bytes>\n<url the client shows>
//! cayenslated/2 translate-server <source|-> <target|-> <bytes>\n<allowed url>\n<text>
//! ok <bytes>[ <cpu|gpu|cpu-fallback>]\n<text>
//! err <reason> <bytes>\n<message>
//! ```
//!
//! The daemon keeps two settings of the user (D131): the default model and
//! the device (CPU, automatic, GPU). A `translate` that gives `-` for the
//! model or the device gets the setting; one that names them is served as
//! named. `settings` changes the items it names (`-` leaves one as it is) and
//! answers all of them as `model=<model>\ndevice=<device>\n`, so `settings - -`
//! only reads. Changes are applied one after another to what the daemon holds,
//! so a client with an older view cannot undo another's change of another item.
//! `gpu-retry` is `gpu` for a model whose GPU load failed before: it is tried
//! again, after the user chose the device.
//!
//! The external server (D131) is the service's too: `server` changes the
//! address (checked as D116/D117 do) and the model, `server-key` saves or
//! deletes the API key in the credential store, bound to the address it was
//! saved for. The store is the one the client that saves names; the daemon
//! notes it beside the settings and reads and deletes there, whoever started
//! it. Both answer `url=…\nmodel=…\nkey=<none|saved|other-url|unavailable>\n`,
//! never the key. `translate-server` carries the address the product allowed; the
//! daemon sends only when it is the address it holds when the request
//! arrives, takes the model and key together then, and keeps them for that
//! request. It never replaces the local model nor is replaced by it.
//!
//! Closing the connection cancels that request only. `release` lets go of a
//! model before its file is deleted, cancelling the requests for it from every
//! client. Nothing here writes a text anywhere.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::ipc::{
    self, Answer, CALL_DEADLINE, ClientError, Duplex, Peer, Reason, Reply, Server, Service,
    Watchdog, platform,
};
use crate::openai::{self, OpenAiBackend};
use crate::{CancelToken, Device, Error, IDLE_UNLOAD, MAX_INPUT_BYTES, MAX_QUEUED};
use crate::{Language, ModelId, Request, Translator};
use cayenchat_storage::{
    CredentialBackendKind, CredentialStore, Secret, SecretKey, bind_translation_key,
    translation_key_for,
};

mod settings;
pub use settings::{
    DeviceChoice, KeyStatus, ServerSettings, ServerState, ServerUpdate, Settings, Update,
};
use settings::{MAX_MODEL_BYTES, MAX_URL_BYTES};

/// The longest body of a `server`, `server-key` or `translate-server`
/// request besides the text to translate: an address, a model or a key.
const MAX_SERVER_BODY: usize = MAX_URL_BYTES + MAX_MODEL_BYTES + 4096;

/// Opens the credential store of a kind, for each use (a store can be locked,
/// or gone, from one use to the next). `cayenslated` serves with
/// [`CredentialStore::open`].
pub type OpenCredentials = Arc<dyn Fn(CredentialBackendKind) -> CredentialStore + Send + Sync>;

/// The name of a store on the wire and in the settings file.
const fn store_code(kind: CredentialBackendKind) -> &'static str {
    match kind {
        CredentialBackendKind::System => "system",
        CredentialBackendKind::LocalFile => "local-file",
    }
}

fn store_from_code(code: &str) -> Option<CredentialBackendKind> {
    [
        CredentialBackendKind::System,
        CredentialBackendKind::LocalFile,
    ]
    .into_iter()
    .find(|kind| store_code(*kind) == code)
}

/// The version is also part of the endpoint's name: another format gets
/// another name, and its daemon runs beside this one.
const PROTOCOL: &str = "cayenslated/2";

/// How long the daemon stays with no connection before it exits.
pub const IDLE_EXIT: Duration = IDLE_UNLOAD;

/// Connections served at once. More than the translator queues, so that a
/// `release` still gets through when translations are refused as busy.
const MAX_CONNECTIONS: usize = 2 * MAX_QUEUED;

/// How often a waiting request looks whether its client has gone.
const PEER_POLL: Duration = Duration::from_millis(20);

/// Detached external exchanges retain a slot until their HTTP work ends.
const MAX_SERVER_REQUESTS: usize = MAX_QUEUED;

/// How long a client waits for a daemon it starts to listen.
const START_WAIT: Duration = Duration::from_secs(10);

/// How long after a started daemon found the endpoint taken (another one is
/// starting or leaving) before a client tries to start one again.
const RESTART_AFTER: Duration = Duration::from_millis(200);

/// Longest pause between starts of a daemon that keeps failing.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

fn device_code(device: Device) -> &'static str {
    match device {
        Device::Cpu => "cpu",
        Device::Gpu => "gpu",
    }
}

/// [`Device::Gpu`], trying the GPU again for the model of the request.
const GPU_RETRY: &str = "gpu-retry";

/// The device a translation ran on, as [`Translator::device_in_use`] says it:
/// the device and whether it is the CPU because the GPU failed.
pub type Ran = Option<(Device, bool)>;

fn ran_code(ran: Ran) -> Option<&'static str> {
    ran.map(|(device, fell_back)| match (device, fell_back) {
        (Device::Gpu, _) => "gpu",
        (Device::Cpu, false) => "cpu",
        (Device::Cpu, true) => "cpu-fallback",
    })
}

fn ran_from_code(code: &str) -> Ran {
    match code {
        "gpu" => Some((Device::Gpu, false)),
        "cpu" => Some((Device::Cpu, false)),
        "cpu-fallback" => Some((Device::Cpu, true)),
        _ => None,
    }
}

/// What the daemon answers from.
struct Daemon {
    translator: Arc<Translator>,
    /// The settings are in this file, read when they are needed: another
    /// daemon of the same models may have changed them.
    store: settings::Store,
    /// Held while a request is taken up or the settings change, never while
    /// one is waited for: what the settings said last, and the models that
    /// have not yet been asked to try the GPU again since the device changed.
    seen: Mutex<DeviceSeen>,
    /// Opens the store of the server's API key.
    credentials: OpenCredentials,
    /// Held while the server settings and its key change, and while a
    /// request takes up its destination and key, so that a request is sent
    /// with a pair that was set together and a change cannot fall between.
    server: Mutex<()>,
    server_requests: Arc<AtomicUsize>,
}

struct DeviceSeen {
    device: DeviceChoice,
    retry_gpu: Vec<ModelId>,
}

impl Daemon {
    /// The settings as they are now. A change of the device (by any client,
    /// not a save of the same value) lets each model try the GPU again once,
    /// as when the user chooses it (D122).
    fn settings(&self, seen: &mut DeviceSeen) -> Settings {
        let settings = self.store.load();
        if seen.device != settings.device {
            seen.device = settings.device;
            seen.retry_gpu = ModelId::ALL.to_vec();
        }
        settings
    }

    /// Applies `update` to the settings as they are now and saves them. They
    /// stay as they were when they cannot be saved.
    fn update(&self, update: Update) -> Result<Settings, Reason> {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.settings(&mut seen);
        let changed = self.store.update(update).map_err(|_| Reason::Engine)?;
        let _ = self.settings(&mut seen);
        Ok(changed)
    }

    /// Takes up `request`. What it leaves out (`model`, `device`) is the
    /// setting as it is now, and a request on the settings' device retries the
    /// GPU once per change of it, per model. All of that is decided and used
    /// up under one lock with the request being taken up, so that requests at
    /// the same time do not retry twice, and one that is not taken up leaves
    /// the retry to the next.
    fn translate(
        &self,
        mut request: Request,
        model: Option<ModelId>,
        device: Option<(Device, bool)>,
        peer: &Peer,
    ) -> Result<Answer, Reason> {
        let cancel = CancelToken::new();
        let (done, result) = mpsc::channel();
        let translator = Arc::downgrade(&self.translator);
        {
            let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
            let settings = self.settings(&mut seen);
            let model = model.unwrap_or(settings.model);
            request.model = Some(model);
            let (device, retry_gpu, due) = match device {
                Some((device, retry_gpu)) => (device, retry_gpu, false),
                None => {
                    let device = settings.device.device();
                    let due = device == Device::Gpu && seen.retry_gpu.contains(&model);
                    (device, due, due)
                }
            };
            self.translator
                .submit_on(
                    device,
                    retry_gpu,
                    request,
                    cancel.clone(),
                    move |translated| {
                        // On the worker, before it can load another model.
                        let ran = translator.upgrade().and_then(|t| t.device_in_use());
                        let _ = done.send((translated, ran));
                    },
                )
                .map_err(|error| match error {
                    Error::Engine(_) => Reason::WorkerStart,
                    error => Reason::from(&error),
                })?;
            if due {
                seen.retry_gpu.retain(|m| *m != model);
            }
        }
        loop {
            match result.recv_timeout(PEER_POLL) {
                Ok((translated, ran)) => {
                    return translated
                        .map(|text| Answer {
                            tag: ran_code(ran),
                            text,
                        })
                        .map_err(|error| Reason::from(&error));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Reason::Engine),
            }
            if peer.is_gone() {
                // Nobody awaits it: only this request stops.
                cancel.cancel();
                return Err(Reason::Cancelled);
            }
        }
    }

    /// The server and whether a key is saved for it. A store that cannot be
    /// read is said so, not taken for one without a key.
    fn server_state(&self) -> ServerState {
        let server = self.store.load_server();
        let key = match self.saved_key(&server) {
            Ok(Some(secret)) => key_status(&secret, &server.url),
            Ok(None) => KeyStatus::None,
            Err(_) => KeyStatus::Unavailable,
        };
        ServerState { server, key }
    }

    /// The saved key, from the store it was saved in. With none saved no
    /// store is opened, so a server without a key needs no credential store.
    fn saved_key(&self, server: &ServerSettings) -> Result<Option<Secret>, Reason> {
        let Some(kind) = server.key_store else {
            return Ok(None);
        };
        (self.credentials)(kind)
            .get(&SecretKey::TranslationServiceKey)
            .map_err(|_| Reason::Server)
    }

    /// Changes the address or the model. The key stays where it is, bound to
    /// the address it was saved for: it is not sent to another one.
    fn change_server(&self, update: ServerUpdate) -> Result<ServerState, Reason> {
        let _held = self.server.lock().unwrap_or_else(|e| e.into_inner());
        match self.store.update_server(update) {
            Ok(Some(_)) => Ok(self.server_state()),
            Ok(None) => Err(Reason::BadInput),
            Err(_) => Err(Reason::Engine),
        }
    }

    /// Saves `key` for `url`, which must be the address the service holds
    /// now: a client that last saw another one does not bind its key to it.
    /// It goes to the store `kind`, the choice of the user in the client that
    /// saves it, which is noted: whoever starts a later daemon, the key is
    /// read and deleted there.
    fn save_key(
        &self,
        url: &str,
        key: String,
        kind: CredentialBackendKind,
    ) -> Result<ServerState, Reason> {
        let _held = self.server.lock().unwrap_or_else(|e| e.into_inner());
        let server = self.store.load_server();
        let destination = match_destination(url, &server).ok_or(Reason::Server)?;
        if key.is_empty() || key.contains(['\n', '\r']) {
            return Err(Reason::BadInput);
        }
        (self.credentials)(kind)
            .set(
                &SecretKey::TranslationServiceKey,
                &bind_translation_key(&destination, &key),
            )
            .map_err(|_| Reason::Server)?;
        self.store
            .set_key_store(Some(kind))
            .map_err(|_| Reason::Engine)?;
        // The key saved before in the other store is not read again; remove
        // it where that store still answers.
        if let Some(before) = server.key_store.filter(|before| *before != kind) {
            let _ = (self.credentials)(before).delete(&SecretKey::TranslationServiceKey);
        }
        Ok(self.server_state())
    }

    /// Deletes the key, for a client whose view has the address the service
    /// holds now: an out of date screen does not delete the key of a server
    /// it does not show.
    fn delete_key(&self, expected_url: &str) -> Result<ServerState, Reason> {
        let _held = self.server.lock().unwrap_or_else(|e| e.into_inner());
        let server = self.store.load_server();
        if expected_url != server.url {
            return Err(Reason::Server);
        }
        if let Some(kind) = server.key_store {
            (self.credentials)(kind)
                .delete(&SecretKey::TranslationServiceKey)
                .map_err(|_| Reason::Server)?;
            self.store.set_key_store(None).map_err(|_| Reason::Engine)?;
        }
        Ok(self.server_state())
    }

    /// Translates with the external server (D131), if `allowed` is where the
    /// service would send it. The destination, model and key are taken
    /// together now and kept for this request: a change of the settings
    /// while it runs does not redirect it. Nothing falls back to the local
    /// model, and the local model's failures never come here.
    fn translate_server(
        &self,
        request: Request,
        allowed: &str,
        peer: &Peer,
    ) -> Result<Answer, Reason> {
        if !self.take_server_slot() {
            return Err(Reason::Busy);
        }
        let slot = ServerRequestGuard(self.server_requests.clone());
        let (destination, model, key) = {
            let _held = self.server.lock().unwrap_or_else(|e| e.into_inner());
            let server = self.store.load_server();
            if server.model.is_empty() {
                return Err(Reason::Server);
            }
            let destination = match_destination(allowed, &server).ok_or(Reason::Server)?;
            // Read only for the destination the product allowed.
            let key = match self.saved_key(&server)? {
                Some(secret) => translation_key_for(&secret, &destination).map(str::to_owned),
                None => None,
            };
            (destination, server.model, key)
        };
        // HTTP client construction can load system certificates; keep it out
        // of the settings lock so another request can take its own snapshot.
        let backend = OpenAiBackend::new(&destination, model, key);
        let cancel = CancelToken::new();
        let (done, result) = mpsc::channel();
        let token = cancel.clone();
        thread::Builder::new()
            .name("translate-server".into())
            .spawn(move || {
                let result = backend.translate(&request, &token);
                let _ = done.send(result);
                drop(slot);
            })
            .map_err(|_| Reason::WorkerStart)?;
        loop {
            match result.recv_timeout(PEER_POLL) {
                Ok(translated) => {
                    return translated
                        .map(|text| Answer {
                            tag: None,
                            text: crate::entities::decode(&text),
                        })
                        .map_err(|error| Reason::from(&error));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Reason::Engine),
            }
            if peer.is_gone() {
                // Nobody awaits it; the exchange ends within its deadline.
                cancel.cancel();
                return Err(Reason::Cancelled);
            }
        }
    }

    /// Returns once the worker no longer holds `model`.
    fn release(&self, model: ModelId) {
        let (done, released) = mpsc::channel();
        self.translator.release_then(model, move || {
            let _ = done.send(());
        });
        // An error means the worker ended, which also dropped the model.
        let _ = released.recv();
    }

    fn take_server_slot(&self) -> bool {
        let mut active = self.server_requests.load(Ordering::Acquire);
        loop {
            if active >= MAX_SERVER_REQUESTS {
                return false;
            }
            match self.server_requests.compare_exchange_weak(
                active,
                active + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(current) => active = current,
            }
        }
    }
}

struct ServerRequestGuard(Arc<AtomicUsize>);

impl Drop for ServerRequestGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Service for Daemon {
    fn read<'a>(&'a self, stream: &mut dyn Read) -> io::Result<Result<Reply<'a>, Reason>> {
        let header = ipc::read_header(stream)?;
        let fields: Vec<&str> = header.split(' ').collect();
        match fields[..] {
            [PROTOCOL, "release", model] => Ok(match ModelId::from_code(model) {
                Some(model) => Ok(Box::new(move |_: &Peer| {
                    self.release(model);
                    Ok(Answer {
                        tag: None,
                        text: String::new(),
                    })
                })),
                None => Err(Reason::BadInput),
            }),
            [PROTOCOL, "settings", model, device] => Ok(
                match (
                    optional(model, ModelId::from_code),
                    optional(device, DeviceChoice::from_code),
                ) {
                    (Some(model), Some(device)) => Ok(Box::new(move |_: &Peer| {
                        self.update(Update { model, device })
                            .map(|settings| Answer {
                                tag: None,
                                text: settings.to_text(),
                            })
                    })),
                    _ => Err(Reason::BadInput),
                },
            ),
            [PROTOCOL, "server", length] => {
                let Some(body) = read_body(stream, length, MAX_SERVER_BODY)? else {
                    return Ok(Err(Reason::BadInput));
                };
                Ok(match parse_server_update(&body) {
                    Some(update) => Ok(Box::new(move |_: &Peer| {
                        self.change_server(update).map(server_answer)
                    })),
                    None => Err(Reason::BadInput),
                })
            }
            [PROTOCOL, "server-key", "save", store, length] => {
                let Some(body) = read_body(stream, length, MAX_SERVER_BODY)? else {
                    return Ok(Err(Reason::BadInput));
                };
                // The address the key is for, then the key.
                Ok(match (store_from_code(store), body.split_once('\n')) {
                    (Some(kind), Some((url, key))) => {
                        let (url, key) = (url.to_owned(), key.to_owned());
                        Ok(Box::new(move |_: &Peer| {
                            self.save_key(&url, key, kind).map(server_answer)
                        }))
                    }
                    _ => Err(Reason::BadInput),
                })
            }
            [PROTOCOL, "server-key", "delete", length] => {
                let Some(url) = read_body(stream, length, MAX_URL_BYTES)? else {
                    return Ok(Err(Reason::BadInput));
                };
                Ok(Ok(Box::new(move |_: &Peer| {
                    self.delete_key(&url).map(server_answer)
                })))
            }
            [PROTOCOL, "translate-server", source, target, length] => {
                let (Ok(source), Ok(target)) =
                    (ipc::language_field(source), ipc::language_field(target))
                else {
                    return Ok(Err(Reason::BadInput));
                };
                let Some(body) = read_body(stream, length, MAX_INPUT_BYTES + MAX_URL_BYTES + 1)?
                else {
                    return Ok(Err(Reason::BadInput));
                };
                // The destination the product allowed, then the text.
                let Some((allowed, text)) = body.split_once('\n') else {
                    return Ok(Err(Reason::BadInput));
                };
                if text.is_empty() || text.len() > MAX_INPUT_BYTES || allowed.len() > MAX_URL_BYTES
                {
                    return Ok(Err(Reason::BadInput));
                }
                let allowed = allowed.to_owned();
                let request = Request {
                    text: text.to_owned(),
                    source,
                    target,
                    model: None,
                };
                Ok(Ok(Box::new(move |peer: &Peer| {
                    self.translate_server(request, &allowed, peer)
                })))
            }
            [PROTOCOL, "translate", source, target, model, device, length] => {
                let device = match device {
                    "-" => None,
                    "cpu" => Some((Device::Cpu, false)),
                    "gpu" => Some((Device::Gpu, false)),
                    GPU_RETRY => Some((Device::Gpu, true)),
                    _ => return Ok(Err(Reason::BadInput)),
                };
                let (Ok(source), Ok(target), Some(model), Ok(length)) = (
                    ipc::language_field(source),
                    ipc::language_field(target),
                    optional(model, ModelId::from_code),
                    length.parse::<usize>(),
                ) else {
                    return Ok(Err(Reason::BadInput));
                };
                if length == 0 || length > MAX_INPUT_BYTES {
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
                    model: None,
                };
                Ok(Ok(Box::new(move |peer: &Peer| {
                    self.translate(request, model, device, peer)
                })))
            }
            _ => Ok(Err(Reason::BadInput)),
        }
    }
}

/// The body of a request: `length` bytes of UTF-8 within `max`. `None` is a
/// length or text that is not one; nothing is read for a length over `max`.
fn read_body(stream: &mut dyn Read, length: &str, max: usize) -> io::Result<Option<String>> {
    let Ok(length) = length.parse::<usize>() else {
        return Ok(None);
    };
    if length > max {
        return Ok(None);
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body)?;
    Ok(String::from_utf8(body).ok())
}

/// The change a `server` request asks for: `url=` and `model=` lines, each
/// at most once. An empty body only reads.
fn parse_server_update(body: &str) -> Option<ServerUpdate> {
    let mut update = ServerUpdate::default();
    for line in body.lines() {
        let slot = match line.split_once('=')? {
            ("url", value) => (&mut update.url, value),
            ("model", value) => (&mut update.model, value),
            _ => return None,
        };
        if slot.0.replace(slot.1.to_owned()).is_some() {
            return None;
        }
    }
    Some(update)
}

fn server_answer(state: ServerState) -> Answer {
    Answer {
        tag: None,
        text: state.server.to_text(state.key),
    }
}

/// The destination of `url` if it is where `server` sends: the same address
/// as the settings hold, written one way ([`openai::destination`]).
fn match_destination(url: &str, server: &ServerSettings) -> Option<String> {
    let held = openai::destination(&server.url).ok()?;
    (openai::destination(url).ok()? == held).then_some(held)
}

/// What the key in the store is for, as far as a client may learn it.
fn key_status(secret: &Secret, url: &str) -> KeyStatus {
    let Some((saved_for, key)) = secret.expose().split_once('\n') else {
        return KeyStatus::None;
    };
    if key.is_empty() {
        return KeyStatus::None;
    }
    match openai::destination(url) {
        Ok(held) if saved_for == held => KeyStatus::ForCurrentUrl,
        _ => KeyStatus::ForOtherUrl,
    }
}

/// A settings field of a request: `None` is not one, `Some(None)` is the `-`
/// that leaves the item as it is.
fn optional<T>(field: &str, parse: impl FnOnce(&str) -> Option<T>) -> Option<Option<T>> {
    match field {
        "-" => Some(None),
        field => parse(field).map(Some),
    }
}

/// Serves `translator` at `endpoint` until no client has connected for
/// `idle`, then lets go of its model and returns. The settings are kept in
/// `models`, the directory the translator reads. The endpoint's lock is held
/// all along, so this fails at once when another daemon has it (see
/// [`is_taken`]). The external server's API key is in the store `credentials`
/// opens.
pub fn serve(
    endpoint: &Path,
    translator: Translator,
    models: &Path,
    idle: Duration,
    credentials: OpenCredentials,
) -> io::Result<()> {
    let store = settings::Store::in_directory(models);
    let daemon = Arc::new(Daemon {
        translator: Arc::new(translator),
        seen: Mutex::new(DeviceSeen {
            device: store.load().device,
            retry_gpu: Vec::new(),
        }),
        store,
        credentials,
        server: Mutex::new(()),
        server_requests: Arc::new(AtomicUsize::new(0)),
    });
    let server = Server::start_service(endpoint, daemon.clone(), MAX_CONNECTIONS)?;
    server.run_until_idle(idle, || {
        // A request whose client left may still be loading or running.
        for model in ModelId::ALL {
            daemon.release(model);
        }
    });
    Ok(())
}

/// Whether [`serve`] failed because another process serves the endpoint.
pub fn is_taken(error: &io::Error) -> bool {
    // A pipe that already has its first instance refuses another "first" one.
    error.kind() == io::ErrorKind::AddrInUse
        || (cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied)
}

/// The command line of the daemon: `--endpoint <path> --models <directory>`
/// and optionally `--idle-ms <milliseconds>`. Its client writes it; both paths
/// are absolute.
#[derive(Debug, PartialEq, Eq)]
pub struct Arguments {
    pub endpoint: PathBuf,
    pub models: PathBuf,
    pub idle: Duration,
}

impl Arguments {
    /// Reads the arguments after the program's name; `None` when they are not
    /// that command line.
    pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Option<Self> {
        let mut arguments = arguments.into_iter();
        let (mut endpoint, mut models, mut idle) = (None, None, IDLE_EXIT);
        while let Some(name) = arguments.next() {
            let value = arguments.next()?;
            match name.to_str()? {
                "--endpoint" => endpoint = Some(PathBuf::from(value)),
                "--models" => models = Some(PathBuf::from(value)),
                "--idle-ms" => idle = Duration::from_millis(value.to_str()?.parse().ok()?),
                _ => return None,
            }
        }
        Some(Self {
            endpoint: endpoint?,
            models: models.filter(|models| models.is_absolute())?,
            idle,
        })
    }
}

/// The daemons that failed one after another: one that did not start, or one
/// that stopped before answering. The first costs nothing (the next request
/// starts it again); each further one doubles the pause, up to
/// [`MAX_BACKOFF`].
#[derive(Default)]
struct Starts {
    failures: u32,
    not_before: Option<Instant>,
    /// Advances with each failure counted. A request notes it before it
    /// connects, so that requests that lose the same daemon count it once.
    epoch: u64,
}

impl Starts {
    fn allowed(&self, now: Instant) -> bool {
        self.not_before.is_none_or(|not_before| now >= not_before)
    }

    fn failed(&mut self, epoch: u64, now: Instant) {
        if epoch != self.epoch {
            return;
        }
        self.epoch += 1;
        self.failures = self.failures.saturating_add(1);
        if self.failures > 1 {
            let pause = Duration::from_secs(1 << (self.failures - 1).min(6));
            self.not_before = Some(now + pause.min(MAX_BACKOFF));
        }
    }

    fn succeeded(&mut self) {
        self.failures = 0;
        self.not_before = None;
    }
}

/// A translation from the daemon.
#[derive(Debug, PartialEq, Eq)]
pub struct Translation {
    pub text: String,
    pub device: Ran,
}

/// A client of the daemon. One is meant to be kept and shared: it remembers
/// failed starts. Its calls block; make them off the UI thread.
pub struct Client {
    endpoint: PathBuf,
    program: PathBuf,
    models: PathBuf,
    idle: Duration,
    starts: Mutex<Starts>,
    /// [`START_WAIT`], shorter in a test.
    start_wait: Duration,
}

impl Client {
    /// A client of the daemon at `endpoint`, started when needed as `program`
    /// reading the models in `models`. All three are absolute paths.
    pub fn new(
        endpoint: impl Into<PathBuf>,
        program: impl Into<PathBuf>,
        models: impl Into<PathBuf>,
    ) -> Self {
        Self {
            endpoint: endpoint.into(),
            program: program.into(),
            models: models.into(),
            idle: IDLE_EXIT,
            starts: Mutex::default(),
            start_wait: START_WAIT,
        }
    }

    /// The idle time of a daemon this client starts, for tests.
    pub fn with_idle(mut self, idle: Duration) -> Self {
        self.idle = idle;
        self
    }

    /// Translates `request` (its `model` of `None` is the daemon's default
    /// model) on `device`, starting the daemon when there is none. `cancel`
    /// closes the connection, which stops this request only. A request that
    /// fails is not sent again; the next one starts a daemon that has gone.
    pub fn translate(
        &self,
        request: &Request,
        device: Device,
        cancel: &CancelToken,
    ) -> Result<Translation, Error> {
        self.ask(request, device_code(device), cancel, None)
    }

    /// [`Client::translate`] on the device of the daemon's settings.
    pub fn translate_on_default_device(
        &self,
        request: &Request,
        cancel: &CancelToken,
    ) -> Result<Translation, Error> {
        self.ask(request, "-", cancel, None)
    }

    /// [`Client::translate`] on a GPU, asking the daemon to try it again for
    /// the model even if its GPU load failed before.
    pub(crate) fn translate_retrying_gpu(
        &self,
        request: &Request,
        cancel: &CancelToken,
        consumed: &mut bool,
    ) -> Result<Translation, Error> {
        self.ask(request, GPU_RETRY, cancel, Some(consumed))
    }

    fn ask(
        &self,
        request: &Request,
        device: &str,
        cancel: &CancelToken,
        consumed: Option<&mut bool>,
    ) -> Result<Translation, Error> {
        // Refused here rather than by a daemon started for it.
        if request.text.is_empty() || request.text.len() > MAX_INPUT_BYTES {
            return Err(Error::BadInput);
        }
        let code = |language: Option<Language>| language.map_or("-", Language::code);
        let mut message = format!(
            "{PROTOCOL} translate {} {} {} {} {}\n",
            code(request.source),
            code(request.target),
            request.model.map_or("-", ModelId::code),
            device,
            request.text.len()
        )
        .into_bytes();
        message.extend_from_slice(request.text.as_bytes());
        let received = self.exchange(&message, cancel, consumed)?;
        Ok(Translation {
            device: received.tag.as_deref().and_then(ran_from_code),
            text: received.text,
        })
    }

    /// Sends `message` to the daemon, starting it when there is none.
    fn exchange(
        &self,
        message: &[u8],
        cancel: &CancelToken,
        consumed: Option<&mut bool>,
    ) -> Result<ipc::Received, Error> {
        let epoch = self.starts().epoch;
        let stream = match self.connect() {
            Ok(stream) => stream,
            Err(error) if not_running(&error) => self.start(epoch, cancel)?,
            Err(error) => return Err(unreachable_daemon(&error)),
        };
        self.call(stream, message, epoch, cancel, consumed)
    }

    /// The settings the daemon holds, starting it when there is none.
    pub fn settings(&self) -> Result<Settings, Error> {
        self.change_settings(Update::default())
    }

    /// Changes the settings `update` names and leaves the others as the
    /// daemon has them now, whatever this client saw last. Returns all of
    /// them as they are after it.
    pub fn change_settings(&self, update: Update) -> Result<Settings, Error> {
        let message = format!(
            "{PROTOCOL} settings {} {}\n",
            update.model.map_or("-", ModelId::code),
            update.device.map_or("-", DeviceChoice::code),
        );
        let received = self.exchange(message.as_bytes(), &CancelToken::new(), None)?;
        Settings::from_text(&received.text).ok_or_else(|| {
            Error::Engine("the translation daemon's settings were not understood".into())
        })
    }

    /// The external server the service holds, and whether a key is saved for
    /// its address (never the key). Starts the daemon when there is none.
    pub fn server(&self) -> Result<ServerState, Error> {
        self.change_server(ServerUpdate::default())
    }

    /// Changes the address or the model of the server and leaves what the
    /// update does not name as the daemon has it now. An address the backend
    /// refuses (D116, D117) is [`Error::BadInput`]. Nothing is sent anywhere
    /// by this, and the saved key stays bound to the address it was saved
    /// for, so a new address has none until one is saved for it.
    pub fn change_server(&self, update: ServerUpdate) -> Result<ServerState, Error> {
        let mut body = String::new();
        for (name, value) in [("url", &update.url), ("model", &update.model)] {
            if let Some(value) = value {
                if value.contains(['\n', '\r']) {
                    return Err(Error::BadInput);
                }
                body.push_str(&format!("{name}={value}\n"));
            }
        }
        let mut message = format!("{PROTOCOL} server {}\n", body.len()).into_bytes();
        message.extend_from_slice(body.as_bytes());
        self.server_exchange(&message)
    }

    /// What a product's "apply" of its server form does: the address and
    /// model become the service's, then `key`, if one was typed, is saved for
    /// that address in its store.
    pub fn apply_server(
        &self,
        url: &str,
        model: &str,
        key: Option<(&str, CredentialBackendKind)>,
    ) -> Result<ServerState, Error> {
        let state = self.change_server(ServerUpdate {
            url: Some(url.to_owned()),
            model: Some(model.to_owned()),
        })?;
        match key {
            Some((key, store)) => self.save_server_key(url, key, store),
            None => Ok(state),
        }
    }

    /// Saves `key` for `url`, which must be the address the service holds
    /// now (otherwise [`Error::Server`] and nothing is saved), in the
    /// credential store `store`. The daemon sends it only to this address.
    pub fn save_server_key(
        &self,
        url: &str,
        key: &str,
        store: CredentialBackendKind,
    ) -> Result<ServerState, Error> {
        if url.contains(['\n', '\r']) || key.is_empty() || key.contains(['\n', '\r']) {
            return Err(Error::BadInput);
        }
        let body = format!("{url}\n{key}");
        let mut message = format!(
            "{PROTOCOL} server-key save {} {}\n",
            store_code(store),
            body.len()
        )
        .into_bytes();
        message.extend_from_slice(body.as_bytes());
        self.server_exchange(&message)
    }

    /// Deletes the saved key, if `url` is still the address the service holds
    /// (otherwise [`Error::Server`]).
    pub fn delete_server_key(&self, url: &str) -> Result<ServerState, Error> {
        if url.contains(['\n', '\r']) || url.len() > MAX_URL_BYTES {
            return Err(Error::BadInput);
        }
        let body = url.as_bytes();
        let mut message = format!("{PROTOCOL} server-key delete {}\n", body.len()).into_bytes();
        message.extend_from_slice(body);
        self.server_exchange(&message)
    }

    fn server_exchange(&self, message: &[u8]) -> Result<ServerState, Error> {
        let received = self.exchange(message, &CancelToken::new(), None)?;
        ServerState::from_text(&received.text).ok_or_else(|| {
            Error::Engine("the translation daemon's server settings were not understood".into())
        })
    }

    /// Translates `request` with the external server, for a product that
    /// allowed sending to `allowed` (the address it saved). The daemon sends
    /// nothing unless that is the address it holds now ([`Error::Server`]
    /// otherwise), and never turns to the local model. The model the request
    /// names is not used: the server's model is the service's setting.
    pub fn translate_server(
        &self,
        request: &Request,
        allowed: &str,
        cancel: &CancelToken,
    ) -> Result<String, Error> {
        if request.text.is_empty()
            || request.text.len() > MAX_INPUT_BYTES
            || allowed.contains(['\n', '\r'])
        {
            return Err(Error::BadInput);
        }
        let code = |language: Option<Language>| language.map_or("-", Language::code);
        let body_length = allowed.len() + 1 + request.text.len();
        let mut message = format!(
            "{PROTOCOL} translate-server {} {} {body_length}\n{allowed}\n",
            code(request.source),
            code(request.target),
        )
        .into_bytes();
        message.extend_from_slice(request.text.as_bytes());
        self.exchange(&message, cancel, None).map(|r| r.text)
    }

    /// Makes the daemon let go of `model` before its file is deleted, and
    /// returns once it has. No daemon is started: one that is not there holds
    /// nothing. One that takes no clients but holds the endpoint's lock is
    /// still letting go of its model, and is waited for. A daemon of another
    /// version is not reached (D125).
    pub fn release(&self, model: ModelId) -> Result<(), Error> {
        let epoch = self.starts().epoch;
        let give_up = Instant::now() + CALL_DEADLINE;
        let stream = loop {
            match self.connect() {
                Ok(stream) => break stream,
                Err(error) if not_running(&error) => {
                    if !platform::is_held(&self.endpoint).map_err(|e| unreachable_daemon(&e))? {
                        return Ok(());
                    }
                }
                Err(error) => return Err(unreachable_daemon(&error)),
            }
            if Instant::now() >= give_up {
                return Err(Error::Engine(
                    "the translation daemon did not let go of the model in time".into(),
                ));
            }
            thread::sleep(PEER_POLL);
        };
        let message = format!("{PROTOCOL} release {}\n", model.code());
        self.call(stream, message.as_bytes(), epoch, &CancelToken::new(), None)
            .map(drop)
    }

    fn connect(&self) -> io::Result<Box<dyn Duplex>> {
        platform::connect_own_user(&self.endpoint, Instant::now() + START_WAIT)
    }

    fn starts(&self) -> MutexGuard<'_, Starts> {
        self.starts.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn call(
        &self,
        mut stream: Box<dyn Duplex>,
        message: &[u8],
        epoch: u64,
        cancel: &CancelToken,
        mut consumed: Option<&mut bool>,
    ) -> Result<ipc::Received, Error> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let deadline = Instant::now() + CALL_DEADLINE;
        // Declared after the stream: dropped (and ended) before it closes.
        let watchdog = Watchdog::start_cancellable(stream.as_ref(), deadline, Some(cancel.clone()))
            .map_err(|error| unreachable_daemon(&error))?;
        let result = ipc::send(stream.as_mut(), message);
        let mut starts = self.starts();
        match result {
            Ok(received) => {
                if let Some(consumed) = consumed.as_deref_mut() {
                    *consumed = true;
                }
                starts.succeeded();
                Ok(received)
            }
            Err(ClientError::Refused(reason)) => {
                if matches!(
                    reason,
                    Reason::Engine | Reason::Cancelled | Reason::ModelDamaged | Reason::Server
                ) && let Some(consumed) = consumed
                {
                    *consumed = true;
                }
                starts.succeeded();
                Err(refusal(reason))
            }
            Err(_) if cancel.is_cancelled() => Err(Error::Cancelled),
            Err(_) if watchdog.fired() => Err(Error::Engine(
                "the translation daemon did not answer in time".into(),
            )),
            Err(error) => {
                starts.failed(epoch, Instant::now());
                Err(Error::Engine(format!(
                    "the translation daemon stopped before answering: {error}"
                )))
            }
        }
    }

    /// Starts the daemon and connects to it. While another one holds the
    /// endpoint's lock (it is about to listen, or is letting go of its model)
    /// none is started, and waiting for it in vain is not a failed start.
    fn start(&self, epoch: u64, cancel: &CancelToken) -> Result<Box<dyn Duplex>, Error> {
        let now = Instant::now();
        let failed = |error: Error| {
            self.starts().failed(epoch, Instant::now());
            Err(error)
        };
        if !self.starts().allowed(now) {
            return Err(Error::Engine(
                "the translation daemon keeps failing; it is not started again yet".into(),
            ));
        }
        let give_up = now + self.start_wait;
        let mut child: Option<Child> = None;
        let mut start_at = now;
        let result = loop {
            match self.connect() {
                Ok(stream) => break Ok(stream),
                Err(error) if not_running(&error) => {}
                Err(error) => break Err(unreachable_daemon(&error)),
            }
            if cancel.is_cancelled() {
                break Err(Error::Cancelled);
            }
            if child.is_none()
                && Instant::now() >= start_at
                && !platform::is_held(&self.endpoint).map_err(|e| unreachable_daemon(&e))?
            {
                match self.spawn() {
                    Ok(started) => child = Some(started),
                    Err(error) => {
                        return failed(Error::Engine(format!(
                            "could not start the translation daemon: {error}"
                        )));
                    }
                }
            }
            if let Some(running) = &mut child
                && let Ok(Some(status)) = running.try_wait()
            {
                child = None;
                if !status.success() {
                    return failed(Error::Engine(format!(
                        "the translation daemon did not start: {status}"
                    )));
                }
                // It left the endpoint to another one.
                start_at = Instant::now() + RESTART_AFTER;
            }
            if Instant::now() >= give_up {
                if child.is_none() {
                    break Err(Error::Engine(
                        "another translation daemon is still starting or leaving".into(),
                    ));
                }
                reap(child);
                return failed(Error::Engine(
                    "the translation daemon did not start listening".into(),
                ));
            }
            thread::sleep(PEER_POLL);
        };
        reap(child);
        result
    }

    fn spawn(&self) -> io::Result<Child> {
        let mut command = Command::new(&self.program);
        command
            .arg("--endpoint")
            .arg(&self.endpoint)
            .arg("--models")
            .arg(&self.models)
            .arg("--idle-ms")
            .arg(self.idle.as_millis().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Not this process's directory, which it would keep busy.
        if let Some(directory) = self.program.parent()
            && directory.is_absolute()
        {
            command.current_dir(directory);
        }
        // Windows hands every inheritable handle to the daemon, also this
        // process's own output: a pipe it is read through would stay open
        // until the daemon exits (`cayenslate` in a pipeline).
        #[cfg(windows)]
        keep_standard_handles();
        // The daemon serves other clients too: what ends or interrupts this
        // one's process group or console must not reach it.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::{
                CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
            };
            command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }
        command.spawn()
    }
}

/// Stops children from inheriting this process's standard handles. A child
/// that is to use them is given duplicates by the standard library.
#[cfg(windows)]
fn keep_standard_handles() {
    use windows_sys::Win32::Foundation::{
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: the flag of a handle this process owns is changed; a
        // missing or closed one is refused by the call.
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

/// Waits for a started daemon on a thread of its own, so that its exit leaves
/// no zombie in a long running client.
fn reap(child: Option<Child>) {
    if let Some(mut child) = child {
        let _ = thread::Builder::new()
            .name("translate-daemon-wait".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

/// Whether a failed connection means that no daemon takes clients.
fn not_running(error: &io::Error) -> bool {
    // ERROR_PIPE_BUSY: the pipe of a daemon that is leaving has no free
    // instance, and it makes none.
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    ) || (cfg!(windows) && error.raw_os_error() == Some(231))
}

fn unreachable_daemon(error: &io::Error) -> Error {
    Error::Engine(format!("could not reach the translation daemon: {error}"))
}

fn refusal(reason: Reason) -> Error {
    match reason {
        Reason::NoModel => Error::NoModel,
        Reason::Unavailable => Error::Unavailable,
        Reason::Busy | Reason::RateLimited => Error::Busy,
        Reason::BadInput => Error::BadInput,
        Reason::Cancelled => Error::Cancelled,
        Reason::ModelDamaged => Error::ModelDamaged,
        Reason::Server => Error::Server,
        Reason::Engine | Reason::Disabled | Reason::WorkerStart => {
            Error::Engine("the translation daemon could not translate".into())
        }
    }
}

#[cfg(test)]
mod tests;
