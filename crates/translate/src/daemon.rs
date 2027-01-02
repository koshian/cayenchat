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
//! cayenslated/2 server
//! cayenslated/2 server-apply <key revision shown|-> <bytes>\n<url>\n<model>\n<key>
//! cayenslated/2 server-key delete <key revision shown>\n
//! cayenslated/2 server-store
//! cayenslated/2 server-store <system|local-file> <key revision shown>[ leave]\n
//! cayenslated/2 translate-server <source|-> <target|-> <bytes>\n<allowed url>\n<text>
//! cayenslated/2 models\n
//! cayenslated/2 status\n
//! cayenslated/2 <fetch|cancel|remove> <model>\n
//! cayenslated/2 leave\n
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
//! The external server (D131) is the service's too: `server` reads it, and
//! `server-apply` changes the address (checked as D116/D117 do) and the model
//! and, when a key comes with it, saves the API key, bound to that address,
//! all or nothing. Where keys are kept is the service's own setting, the
//! operating system's store until the user chooses another. The daemon notes
//! it beside the settings and reads and deletes there, whoever started it. A
//! client of an earlier version names a store of its own where the revision
//! is; that store is not used. `server-store` with a store moves the saved
//! key there and makes it the one for later keys; a key that cannot be read
//! is left behind only with `leave`. Each saved, moved or deleted key gets
//! the next revision, and saving a key, `server-key delete` and the move are
//! refused unless the one the client was shown is still the current one.
//! `server`, `server-apply` and
//! `server-key` answer
//! `url=…\nmodel=…\nkey=<none|saved|other-url|unavailable>\nrevision=<n>\n`,
//! never the key, and both forms of `server-store` add
//! `store=<system|local-file>\nleft=<system|local-file|->\n`, where `left` is
//! a store that may still hold a copy of a key moved out of it. (Separate
//! requests, because clients of an earlier version take no other line.)
//! `translate-server` carries the address the product allowed; the
//! daemon sends only when it is the address it holds when the request
//! arrives, takes the model and key together then, and keeps them for that
//! request. It never replaces the local model nor is replaced by it.
//!
//! Closing the connection cancels that request only. `release` lets go of a
//! model before its file is deleted, cancelling the requests for it from every
//! client. Nothing here writes a text anywhere.
//!
//! An engine that is stuck cannot be stopped, so the daemon ends its process
//! when the local model's request that nobody waits for any more (its client
//! left, or a release) does not return within [`STALL_EXIT`], when a released
//! or idle model is not dropped within it, or when the models cannot be let go
//! of that long after the idle time (#1977).
//!
//! The daemon also owns the model files (D131, [`models`]). `models` answers
//! one line per model: `<model> <installed 0|1> <partial bytes>
//! <installed by|-> <work>` with
//! `-`, `downloading <done> <total>`, `verifying <done> <total>` or
//! `failed <network|io|mismatch>` as the work. `fetch` starts the download on
//! a thread of the daemon and answers at once; the daemon does not exit while
//! one runs. It answers the number of the download (nothing when the model is
//! there), which `models` names as `installed by` when that one installed it.
//! `cancel` stops it, and `remove` stops it, releases the model and deletes
//! its files, refusing with `in-use` (nothing removed) or `storage`.
//!
//! `status` answers what this daemon is and where its model runs (`status`
//! module). It only reads. A daemon from before it answers `bad-input`.
//!
//! `leave` says that a product has finished (it sends it when it quits). Once
//! no connection is served and no model is being got or checked, the daemon
//! exits as when idle, without waiting for that time. Nothing takes it back. A
//! daemon from before it answers `bad-input`, which a client ignores like any
//! other failure.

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
    self, Answer, Busy, CALL_DEADLINE, ClientError, Duplex, Peer, Reason, Refusal, Reply, Server,
    Service, Watchdog, platform,
};
use crate::openai::{self, OpenAiBackend};
use crate::stall::Stall;
use crate::{CancelToken, Device, Error, IDLE_UNLOAD, MAX_INPUT_BYTES, MAX_QUEUED};
use crate::{Language, ModelId, Request, Translator};
use cayenchat_storage::{
    CredentialBackendKind, CredentialError, CredentialStore, Secret, SecretKey,
    bind_translation_key, translation_key_for,
};

pub mod installed;
mod status;
pub use status::{Memory, RunsOn, Status, StatusReply};
mod models;
mod settings;
pub use settings::{DeviceChoice, KeyStatus, ServerSettings, ServerState, Settings, Update};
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
pub use models::{Failure, ModelError, ModelStatus, Work};
use models::{Models, Source};

/// The version is also part of the endpoint's name: another format gets
/// another name, and its daemon runs beside this one.
const PROTOCOL: &str = "cayenslated/2";

/// How long the daemon stays with no connection before it exits.
pub const IDLE_EXIT: Duration = IDLE_UNLOAD;

/// How long the daemon waits for what was to end before it ends its process.
pub const STALL_EXIT: Duration = Duration::from_secs(60);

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

/// How long a client waits for an answer that needs no inference (the
/// settings, the models, starting or stopping a download) before it says the
/// daemon is not responding (#1736). A translation waits far longer
/// ([`CALL_DEADLINE`]), so it asks for the settings first and fails on a
/// daemon that answers nothing. Generous for a machine that is swapping.
const ANSWER_DEADLINE: Duration = Duration::from_secs(30);

/// How long [`Client::status`] waits for the daemon.
const STATUS_DEADLINE: Duration = Duration::from_secs(3);

/// How long [`Client::leave`] may hold up the quit of its product.
const LEAVE_DEADLINE: Duration = Duration::from_millis(500);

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
    /// The model files: getting, checking and removing them (D131).
    models: Arc<Models>,
    /// The server's connections and work, for `leave`.
    busy: Busy,
}

struct DeviceSeen {
    device: DeviceChoice,
    retry_gpu: Vec<ModelId>,
}

impl Daemon {
    /// What `status` answers. Only read: nothing is loaded for it, and the
    /// settings are not taken up as a translation would.
    fn status(&self) -> Status {
        let settings = self.store.load();
        Status {
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            commit: cayenchat_build_info::COMMIT.map(str::to_owned),
            setting_model: Some(settings.model),
            setting_device: Some(settings.device),
            memory: self.translator.running().into(),
        }
    }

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
            // Not while the model's files are being removed: the worker must
            // not load it again between its release and the deletion.
            self.models.unless_removing(model, || {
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
                    })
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
                self.translator.abandon(&cancel);
                return Err(Reason::Cancelled);
            }
        }
    }

    /// Held while the external server's settings and key are read or
    /// changed: the two are in two places, and belong together.
    fn hold_server(&self) -> MutexGuard<'_, ()> {
        self.server.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The server and whether a key is saved for it. A store that cannot be
    /// read is said so, not taken for one without a key.
    fn server_state(&self, _held: &MutexGuard<'_, ()>) -> ServerState {
        let server = self.store.load_server();
        let key = match self.saved_key(&server) {
            Ok(Some(secret)) => key_status(&secret, &server.url),
            Ok(None) => KeyStatus::None,
            Err(_) => KeyStatus::Unavailable,
        };
        // A copy noted as left behind that is gone needs no warning.
        let mut left = server.left_store;
        if let Some(kind) = left
            && matches!(
                (self.credentials)(kind).get(&SecretKey::TranslationServiceKey),
                Ok(None)
            )
            && self.store.forget_left_store().is_ok()
        {
            left = None;
        }
        ServerState {
            store: Some(server.store()),
            left,
            server,
            key,
        }
    }

    /// Saves `secret` in the store of `kind` and returns what puts back what
    /// that store held.
    fn put_key(&self, kind: CredentialBackendKind, secret: &Secret) -> Result<PutKey, Refusal> {
        let store = (self.credentials)(kind);
        // An unreadable entry can still be replaced, but not put back.
        let previous = store.get(&SecretKey::TranslationServiceKey);
        store
            .set(&SecretKey::TranslationServiceKey, secret)
            .map_err(store_failed)?;
        Ok(PutKey { store, previous })
    }

    /// Makes `to` where the key is kept, for a client that was shown the key
    /// as it is now (`key_revision`). The key is saved there and read back
    /// from the store itself before the settings name it, and only then is
    /// the original deleted; any failure before that leaves the key where it
    /// was. A key that cannot be read is not moved, unless the user chose to
    /// `leave` it and type it again. An original that cannot be deleted, or
    /// is left, is noted.
    fn move_key(
        &self,
        to: CredentialBackendKind,
        shown: u64,
        leave: bool,
    ) -> Result<ServerState, Refusal> {
        let held = self.hold_server();
        let server = self.store.load_server();
        if shown != server.key_revision {
            return Err(Reason::KeyChanged.into());
        }
        let from = server.store();
        if to == from {
            return Ok(self.server_state(&held));
        }
        let mut copied = None;
        let mut left_unread = false;
        if server.key_store.is_some() {
            match (self.credentials)(from).get(&SecretKey::TranslationServiceKey) {
                Ok(Some(secret)) => {
                    let put = self.put_key(to, &secret)?;
                    let read = put.store.read_back(&SecretKey::TranslationServiceKey);
                    let failed = match read {
                        Ok(Some(read)) if read == secret => None,
                        Ok(_) => Some(Refusal {
                            reason: Reason::KeyStore,
                            detail: Some("the store did not keep the key".into()),
                        }),
                        Err(error) => Some(store_failed(error)),
                    };
                    if let Some(failed) = failed {
                        put.undo();
                        return Err(failed);
                    }
                    copied = Some(put);
                }
                Ok(None) => {}
                Err(_) if leave => left_unread = true,
                Err(error) => return Err(store_failed(error)),
            }
        }
        let has_copy = copied.is_some();
        // The original is noted with the switch, so that a daemon that ends
        // before deleting it does not forget it.
        let left = (has_copy || left_unread).then_some(from);
        if let Err(error) = self.store.move_store(to, has_copy, left) {
            if let Some(put) = copied {
                put.undo();
            }
            return Err(not_written(error));
        }
        if has_copy
            && (self.credentials)(from)
                .delete(&SecretKey::TranslationServiceKey)
                .is_ok()
        {
            // If this is not written, the next read finds nothing there.
            let _ = self.store.forget_left_store();
        }
        Ok(self.server_state(&held))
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

    /// Makes `url` and `model` the server's and saves `key`, if one came with
    /// them, for that address, as one change: when the key or the settings
    /// cannot be saved, both stay as they were (a key already stored is put
    /// back). A key saved earlier stays bound to its own address and is not
    /// sent to another one. The key goes to the service's store, whichever
    /// client saves it. It comes with the revision the client was shown
    /// (`None` from a client of an earlier version) and is refused once that
    /// is out of date, so that it is not saved in a place the screen does not
    /// show.
    fn apply_server(
        &self,
        url: &str,
        model: &str,
        key: Option<(&str, Option<u64>)>,
    ) -> Result<ServerState, Refusal> {
        let (url, model) = settings::checked_server(url, model).ok_or(Reason::BadInput)?;
        let held = self.hold_server();
        let server = self.store.load_server();
        let kind = server.store();
        let mut put = None;
        if let Some((key, shown)) = key {
            if shown.is_some_and(|shown| shown != server.key_revision) {
                return Err(Reason::KeyChanged.into());
            }
            if key.is_empty() || key.contains(['\n', '\r']) {
                return Err(Reason::BadInput.into());
            }
            let destination = openai::destination(&url).map_err(|_| Reason::BadInput)?;
            put = Some(self.put_key(kind, &bind_translation_key(&destination, key))?);
        }
        if let Err(error) = self.store.set_server(url, model, key.map(|_| kind)) {
            if let Some(put) = put {
                put.undo();
            }
            return Err(not_written(error));
        }
        Ok(self.server_state(&held))
    }

    /// Deletes the key, for a client that was shown the one saved now
    /// (`key_revision`): an out of date screen does not delete a key saved
    /// since it was read, whichever address either is for.
    fn delete_key(&self, shown: u64) -> Result<ServerState, Refusal> {
        let held = self.hold_server();
        let server = self.store.load_server();
        if shown != server.key_revision {
            return Err(Reason::KeyChanged.into());
        }
        if let Some(kind) = server.key_store {
            (self.credentials)(kind)
                .delete(&SecretKey::TranslationServiceKey)
                .map_err(store_failed)?;
            self.store.forget_key_store().map_err(not_written)?;
        }
        // A copy left in the other store goes too; while it cannot, the
        // key has not been deleted, though the current one is gone.
        if let Some(kind) = server.left_store {
            (self.credentials)(kind)
                .delete(&SecretKey::TranslationServiceKey)
                .map_err(store_failed)?;
            // If this is not written, the next read finds nothing there.
            let _ = self.store.forget_left_store();
        }
        Ok(self.server_state(&held))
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
            let _held = self.hold_server();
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

    /// A request about one model's files, answered with the text of `act`.
    fn on_model<'a>(
        &'a self,
        model: &str,
        act: impl FnOnce(&'a Self, ModelId) -> Result<String, Reason> + 'a,
    ) -> Result<Reply<'a>, Reason> {
        let model = ModelId::from_code(model).ok_or(Reason::BadInput)?;
        Ok(Box::new(move |_: &Peer| {
            act(self, model)
                .map(|text| Answer { tag: None, text })
                .map_err(Refusal::from)
        }))
    }

    /// Returns once the worker no longer holds `model`.
    fn release(&self, model: ModelId) {
        self.release_within(model, None);
    }

    /// Returns whether the worker no longer holds `model`, waiting at most
    /// `limit` for it (for ever without one).
    fn release_within(&self, model: ModelId, limit: Option<Duration>) -> bool {
        let (done, released) = mpsc::channel();
        self.translator.release_then(model, move || {
            let _ = done.send(());
        });
        // A disconnected channel means the worker ended, which also dropped
        // the model.
        match limit {
            Some(limit) => !matches!(released.recv_timeout(limit), Err(RecvTimeoutError::Timeout)),
            None => {
                let _ = released.recv();
                true
            }
        }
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

/// A key just saved and what its store held before.
struct PutKey {
    store: CredentialStore,
    previous: Result<Option<Secret>, CredentialError>,
}

impl PutKey {
    /// Puts the store back. A store that now refuses leaves nothing more to
    /// do; the request is reported as failed either way.
    fn undo(self) {
        let _ = match self.previous {
            Ok(Some(secret)) => self.store.set(&SecretKey::TranslationServiceKey, &secret),
            Ok(None) => self.store.delete(&SecretKey::TranslationServiceKey),
            Err(_) => Ok(()),
        };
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
            [PROTOCOL, "leave"] => Ok(Ok(Box::new(move |_: &Peer| {
                self.busy.leave();
                Ok(Answer {
                    tag: None,
                    text: String::new(),
                })
            }))),
            [PROTOCOL, "status"] => Ok(Ok(Box::new(move |_: &Peer| {
                Ok(Answer {
                    tag: None,
                    text: status::to_text(&self.status()),
                })
            }))),
            [PROTOCOL, "models"] => Ok(Ok(Box::new(move |_: &Peer| {
                Ok(Answer {
                    tag: None,
                    text: models::statuses_to_text(&self.models.statuses()),
                })
            }))),
            [PROTOCOL, "fetch", model] => Ok(self.on_model(model, |this, model| {
                let job = this.models.fetch(model)?;
                Ok(job.map_or_else(String::new, |job| job.to_string()))
            })),
            [PROTOCOL, "cancel", model] => Ok(self.on_model(model, |this, model| {
                this.models.cancel(model);
                Ok(String::new())
            })),
            [PROTOCOL, "remove", model] => Ok(self.on_model(model, |this, model| {
                this.models
                    .remove(model, |limit| this.release_within(model, Some(limit)))?;
                Ok(String::new())
            })),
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
                            .map_err(Refusal::from)
                    })),
                    _ => Err(Reason::BadInput),
                },
            ),
            [PROTOCOL, "server"] => Ok(Ok(Box::new(move |_: &Peer| {
                Ok(server_answer(self.server_state(&self.hold_server())))
            }))),
            [PROTOCOL, "server-apply", store, length] => {
                let Some(body) = read_body(stream, length, MAX_SERVER_BODY)? else {
                    return Ok(Err(Reason::BadInput));
                };
                // The address, the model and the key, which is empty when
                // none comes (`-`).
                let mut parts = body.splitn(3, '\n').map(str::to_owned);
                let (Some(url), Some(model), Some(key)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    return Ok(Err(Reason::BadInput));
                };
                // With a key, the revision shown; clients of an earlier
                // version name their own store there instead, which is not
                // used.
                let shown = match store {
                    "-" if key.is_empty() => None,
                    "-" => return Ok(Err(Reason::BadInput)),
                    store if store_from_code(store).is_some() => Some(None),
                    revision => match revision.parse() {
                        Ok(revision) => Some(Some(revision)),
                        Err(_) => return Ok(Err(Reason::BadInput)),
                    },
                };
                Ok(Ok(Box::new(move |_: &Peer| {
                    let key = shown.map(|shown| (key.as_str(), shown));
                    self.apply_server(&url, &model, key).map(server_answer)
                })))
            }
            [PROTOCOL, "server-store"] => Ok(Ok(Box::new(move |_: &Peer| {
                Ok(stores_answer(self.server_state(&self.hold_server())))
            }))),
            [PROTOCOL, "server-store", store, revision, ref rest @ ..]
                if matches!(rest, [] | ["leave"]) =>
            {
                let leave = !rest.is_empty();
                Ok(match (store_from_code(store), revision.parse()) {
                    (Some(store), Ok(revision)) => Ok(Box::new(move |_: &Peer| {
                        self.move_key(store, revision, leave).map(stores_answer)
                    })),
                    _ => Err(Reason::BadInput),
                })
            }
            [PROTOCOL, "server-key", "delete", revision] => Ok(match revision.parse() {
                Ok(revision) => Ok(Box::new(move |_: &Peer| {
                    self.delete_key(revision).map(server_answer)
                })),
                Err(_) => Err(Reason::BadInput),
            }),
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
                        .map_err(Refusal::from)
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
                        .map_err(Refusal::from)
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

fn server_answer(state: ServerState) -> Answer {
    Answer {
        tag: None,
        text: state.server.to_text(state.key),
    }
}

fn stores_answer(state: ServerState) -> Answer {
    Answer {
        tag: None,
        text: state.to_text_with_stores(),
    }
}

/// A failure of the store of the server's key, with what the system said of
/// it. An error of unreadable contents may quote them, so it is not passed on.
fn store_failed(error: CredentialError) -> Refusal {
    let detail = match error {
        CredentialError::Format(_) => "Stored credentials are unreadable".to_owned(),
        error => error.to_string(),
    };
    Refusal {
        reason: Reason::KeyStore,
        detail: Some(detail),
    }
}

/// A failure to write the settings file (an I/O error names no path).
fn not_written(error: io::Error) -> Refusal {
    Refusal {
        reason: Reason::SettingsWrite,
        detail: Some(error.to_string()),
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
/// `idle` (after a `leave`, until it has nothing to do), then lets go of its
/// model and returns. The settings are kept in
/// `models`, the directory the translator reads. The endpoint's lock is held
/// all along, so this fails at once when another daemon has it (see
/// [`is_taken`]). The external server's API key is in the store `credentials`
/// opens. **Ends the process** when work that was to end has not ended within
/// [`STALL_EXIT`] (see the module).
pub fn serve(
    endpoint: &Path,
    translator: Translator,
    models: &Path,
    idle: Duration,
    credentials: OpenCredentials,
) -> io::Result<()> {
    serve_stalling_after(STALL_EXIT, endpoint, translator, models, idle, credentials)
}

/// [`serve`] with a shorter wait for what was to end, for a test.
#[doc(hidden)]
pub fn serve_stalling_after(
    stall: Duration,
    endpoint: &Path,
    translator: Translator,
    models: &Path,
    idle: Duration,
    credentials: OpenCredentials,
) -> io::Result<()> {
    serve_from(
        endpoint,
        translator,
        models,
        idle,
        Stall::exiting(stall),
        Source::official(),
        credentials,
    )
}

/// [`serve`] with what a stall does, getting the models from `source`.
fn serve_from(
    endpoint: &Path,
    translator: Translator,
    models: &Path,
    idle: Duration,
    stall: Stall,
    source: Source,
    credentials: OpenCredentials,
) -> io::Result<()> {
    translator.exit_if_stalled(stall.clone());
    let store = settings::Store::in_directory(models);
    let busy = Busy::default();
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
        models: Arc::new(Models::new(models.to_owned(), source, busy.clone())),
        busy: busy.clone(),
    });
    let server = Server::start_service(endpoint, daemon.clone(), MAX_CONNECTIONS, busy)?;
    server.run_until_idle(idle, || {
        // A request whose client left may still be loading or running.
        let _watch = stall.watch();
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
    /// The executable to start, asked for each time one is needed.
    program: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    models: PathBuf,
    idle: Duration,
    starts: Mutex<Starts>,
    /// [`START_WAIT`], shorter in a test.
    start_wait: Duration,
    /// [`ANSWER_DEADLINE`], shorter in a test.
    answer_within: Duration,
}

impl Client {
    /// A client of the daemon at `endpoint`, started when needed as `program`
    /// reading the models in `models`. All three are absolute paths.
    pub fn new(
        endpoint: impl Into<PathBuf>,
        program: impl Into<PathBuf>,
        models: impl Into<PathBuf>,
    ) -> Self {
        let program = program.into();
        Self::locating(endpoint, move || Some(program.clone()), models)
    }

    /// [`Client::new`] for a program that can come, move and go while this
    /// client lives: `program` is asked when a daemon is to be started, and
    /// `None` is [`Error::Unavailable`].
    pub fn locating(
        endpoint: impl Into<PathBuf>,
        program: impl Fn() -> Option<PathBuf> + Send + Sync + 'static,
        models: impl Into<PathBuf>,
    ) -> Self {
        Self {
            endpoint: endpoint.into(),
            program: Box::new(program),
            models: models.into(),
            idle: IDLE_EXIT,
            starts: Mutex::default(),
            start_wait: START_WAIT,
            answer_within: ANSWER_DEADLINE,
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
        self.check_answers(cancel)?;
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
        self.exchange_within(CALL_DEADLINE, message, cancel, consumed)
            .map_err(Called::into_error)
    }

    /// [`Client::exchange`] for a request that needs no inference. It carries
    /// only codes of this program, so a daemon that does not take it speaks
    /// another version.
    fn ask_now(&self, message: &str) -> Result<ipc::Received, Error> {
        let cancel = CancelToken::new();
        self.exchange_within(self.answer_within, message.as_bytes(), &cancel, None)
            .map_err(Called::into_fixed_error)
    }

    /// [`Client::exchange`] that waits at most `within` and says which
    /// refusal it was.
    fn exchange_within(
        &self,
        within: Duration,
        message: &[u8],
        cancel: &CancelToken,
        consumed: Option<&mut bool>,
    ) -> Result<ipc::Received, Called> {
        let epoch = self.starts().epoch;
        let stream = self.open(epoch, cancel)?;
        self.call(stream, within, message, epoch, cancel, consumed)
    }

    /// Connects to the daemon, starting it when there is none.
    fn open(&self, epoch: u64, cancel: &CancelToken) -> Result<Box<dyn Duplex>, Error> {
        match self.connect() {
            Ok(stream) => Ok(stream),
            Err(error) if not_running(&error) => self.start(epoch, cancel),
            Err(error) => Err(unreachable_daemon(&error)),
        }
    }

    /// Fails when the daemon does not answer even for its settings, so a
    /// translation, which may rightly take minutes, does not wait that long
    /// for a daemon that is stuck (#1736), or when it does not take that
    /// request, which only one of another version refuses. Any other failure
    /// is left to the request itself, which counts it.
    fn check_answers(&self, cancel: &CancelToken) -> Result<(), Error> {
        let epoch = self.starts().epoch;
        let mut stream = self.open(epoch, cancel)?;
        let deadline = Instant::now() + self.answer_within;
        // Declared after the stream: dropped (and ended) before it closes.
        let watchdog = Watchdog::start_cancellable(stream.as_ref(), deadline, Some(cancel.clone()))
            .map_err(|error| unreachable_daemon(&error))?;
        let message = format!("{PROTOCOL} settings - -\n");
        let answer = ipc::send(stream.as_mut(), message.as_bytes());
        if cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else if answer.is_err() && watchdog.fired() {
            Err(Error::NotResponding)
        } else if matches!(answer, Err(ClientError::Refused(Reason::BadInput))) {
            Err(Error::Incompatible)
        } else {
            Ok(())
        }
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
        let received = self.ask_now(&message)?;
        Settings::from_text(&received.text).ok_or_else(|| {
            Error::Engine("the translation daemon's settings were not understood".into())
        })
    }

    /// The external server the service holds, whether a key is saved for its
    /// address (never the key) and where. Starts the daemon when there is
    /// none. A daemon of an earlier version does not say where.
    pub fn server(&self) -> Result<ServerState, Error> {
        match self.server_answer("server-store") {
            Err(Error::Incompatible) => self.server_answer("server"),
            answer => answer,
        }
    }

    /// One of [`Client::server`]'s requests. Fixed like `ask_now`'s, but the
    /// key's store may wait for the user to unlock it, so it keeps the long
    /// deadline.
    fn server_answer(&self, request: &str) -> Result<ServerState, Error> {
        let message = format!("{PROTOCOL} {request}\n");
        let cancel = CancelToken::new();
        let received = self
            .exchange_within(CALL_DEADLINE, message.as_bytes(), &cancel, None)
            .map_err(Called::into_fixed_error)?;
        server_state(&received)
    }

    /// Moves the service's key, and where it keeps one from now on, to `to`,
    /// if the key is still the one of `revision`; otherwise
    /// [`Error::KeyChanged`]. When it cannot be moved
    /// ([`Error::KeyStore`], [`Error::SettingsNotSaved`]) nothing changes.
    /// With `leave`, a key that cannot be read stays where it is, to be typed
    /// again.
    pub fn move_server_key(
        &self,
        to: CredentialBackendKind,
        revision: u64,
        leave: bool,
    ) -> Result<ServerState, Error> {
        let leave = if leave { " leave" } else { "" };
        let message = format!(
            "{PROTOCOL} server-store {} {revision}{leave}\n",
            store_code(to)
        );
        self.server_exchange(message.as_bytes())
    }

    /// What a product's "apply" of its server form does: the address and
    /// model become the service's and `key`, if one was typed, is saved for
    /// that address in the service's store, all or nothing. The key comes
    /// with the revision of the state shown
    /// ([`ServerSettings::key_revision`]); once a key was saved, moved or
    /// deleted since, nothing is changed ([`Error::KeyChanged`]). A daemon of an
    /// earlier version takes no key this way ([`Error::BadInput`]): it would
    /// need this client to name a store. An incomplete server, or an
    /// address the backend refuses (D116, D117), is [`Error::BadInput`]; a key
    /// that cannot be stored is [`Error::KeyStore`], and settings that cannot
    /// be written [`Error::SettingsNotSaved`]. Nothing is sent anywhere, and a
    /// key saved earlier stays bound to its own address.
    pub fn apply_server(
        &self,
        url: &str,
        model: &str,
        key: Option<(&str, u64)>,
    ) -> Result<ServerState, Error> {
        let line_break = |value: &str| value.contains(['\n', '\r']);
        if line_break(url)
            || line_break(model)
            || key.is_some_and(|(key, _)| key.is_empty() || line_break(key))
        {
            return Err(Error::BadInput);
        }
        let (shown, key) = key.map_or(("-".to_owned(), ""), |(key, revision)| {
            (revision.to_string(), key)
        });
        let body = format!("{url}\n{model}\n{key}");
        let mut message = format!("{PROTOCOL} server-apply {shown} {}\n", body.len()).into_bytes();
        message.extend_from_slice(body.as_bytes());
        let applied = self.server_exchange(&message)?;
        // That answer does not say where the key is kept.
        Ok(self.server().unwrap_or(applied))
    }

    /// Deletes the saved key, if it is still the one of `revision`
    /// ([`ServerSettings::key_revision`] of the state shown); otherwise
    /// [`Error::KeyChanged`]. A key that cannot be deleted is
    /// [`Error::KeyStore`].
    pub fn delete_server_key(&self, revision: u64) -> Result<ServerState, Error> {
        let deleted =
            self.server_exchange(format!("{PROTOCOL} server-key delete {revision}\n").as_bytes())?;
        Ok(self.server().unwrap_or(deleted))
    }

    fn server_exchange(&self, message: &[u8]) -> Result<ServerState, Error> {
        server_state(&self.exchange(message, &CancelToken::new(), None)?)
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
        self.check_answers(cancel)?;
        self.exchange(&message, cancel, None).map(|r| r.text)
    }

    /// Every model as the daemon sees it now: the files in the model
    /// directory (also those another process made or removed) and what the
    /// daemon is doing for each. Starts the daemon when there is none.
    pub fn models(&self) -> Result<Vec<ModelStatus>, Error> {
        let message = format!("{PROTOCOL} models\n");
        let received = self.ask_now(&message)?;
        models::statuses_from_text(&received.text).ok_or_else(|| {
            Error::Engine("the translation daemon's model list was not understood".into())
        })
    }

    /// Has the daemon get `model` (the user has agreed to its license): it
    /// downloads, verifies and installs it on its own, and stays until it is
    /// done. Returns as soon as the work has begun; [`Client::models`] shows
    /// its progress. A model that is being got is not got twice, and an
    /// interrupted or failed download is continued.
    /// Returns the number of the download (the running one when it joined
    /// it), which [`ModelStatus::installed_by`] names once it installed the
    /// model; `None` when the model is there already.
    pub fn fetch_model(&self, model: ModelId) -> Result<Option<u64>, ModelError> {
        let answer = self.on_model("fetch", model)?;
        if answer.is_empty() {
            return Ok(None);
        }
        answer.parse().map(Some).map_err(|_| {
            ModelError::Daemon(Error::Engine(
                "the translation daemon's answer was not understood".into(),
            ))
        })
    }

    /// Stops the download of `model`. What was fetched stays.
    pub fn cancel_model(&self, model: ModelId) -> Result<(), ModelError> {
        self.on_model("cancel", model).map(drop)
    }

    /// Deletes the files of `model` (a partial one too) once the daemon has
    /// let go of it. [`ModelError::InUse`] says that nothing was removed.
    pub fn remove_model(&self, model: ModelId) -> Result<(), ModelError> {
        self.on_model("remove", model).map(drop)
    }

    fn on_model(&self, operation: &str, model: ModelId) -> Result<String, ModelError> {
        let message = format!("{PROTOCOL} {operation} {}\n", model.code());
        // A removal waits for the engine to let go of the model.
        let within = if operation == "remove" {
            CALL_DEADLINE
        } else {
            self.answer_within
        };
        self.exchange_within(within, message.as_bytes(), &CancelToken::new(), None)
            .map(|received| received.text)
            .map_err(Called::into_model_error)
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
        let cancel = CancelToken::new();
        self.call(
            stream,
            CALL_DEADLINE,
            message.as_bytes(),
            epoch,
            &cancel,
            None,
        )
        .map(drop)
        .map_err(Called::into_error)
    }

    /// What the running daemon says about itself. No daemon is started, and it
    /// returns within [`STATUS_DEADLINE`].
    pub fn status(&self) -> StatusReply {
        let deadline = Instant::now() + STATUS_DEADLINE;
        let mut stream = match platform::connect_own_user(&self.endpoint, deadline) {
            Ok(stream) => stream,
            Err(error) if not_running(&error) => {
                // One that holds the endpoint is starting or leaving.
                return match platform::is_held(&self.endpoint) {
                    Ok(false) => StatusReply::NotRunning,
                    _ => StatusReply::Unavailable,
                };
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                return StatusReply::NoResponse;
            }
            Err(_) => return StatusReply::Unavailable,
        };
        // Declared after the stream: dropped (and ended) before it closes.
        let Ok(watchdog) = Watchdog::start_cancellable(stream.as_ref(), deadline, None) else {
            return StatusReply::Unavailable;
        };
        match ipc::send(stream.as_mut(), format!("{PROTOCOL} status\n").as_bytes()) {
            Ok(received) => StatusReply::Answered(Box::new(status::from_text(&received.text))),
            Err(ClientError::Refused(Reason::BadInput)) => StatusReply::Unsupported,
            Err(_) if watchdog.fired() => StatusReply::NoResponse,
            Err(_) => StatusReply::Unavailable,
        }
    }

    /// Tells the daemon that this product has finished, so that one with
    /// nothing else to do exits now rather than after its idle time. No daemon
    /// is started, every failure is ignored, and it returns within
    /// [`LEAVE_DEADLINE`].
    pub fn leave(&self) {
        let deadline = Instant::now() + LEAVE_DEADLINE;
        let Ok(mut stream) = platform::connect_own_user(&self.endpoint, deadline) else {
            return;
        };
        // Declared after the stream: dropped (and ended) before it closes.
        let Ok(_watchdog) = Watchdog::start_cancellable(stream.as_ref(), deadline, None) else {
            return;
        };
        let _ = ipc::send(stream.as_mut(), format!("{PROTOCOL} leave\n").as_bytes());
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
        within: Duration,
        message: &[u8],
        epoch: u64,
        cancel: &CancelToken,
        mut consumed: Option<&mut bool>,
    ) -> Result<ipc::Received, Called> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled.into());
        }
        let deadline = Instant::now() + within;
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
            Err(ClientError::Explained(reason, detail)) => {
                starts.succeeded();
                Err(match reason {
                    Reason::KeyStore => Error::KeyStore(detail).into(),
                    Reason::SettingsWrite => Error::SettingsNotSaved(detail).into(),
                    reason => Called::Refused(reason),
                })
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
                Err(Called::Refused(reason))
            }
            Err(_) if cancel.is_cancelled() => Err(Error::Cancelled.into()),
            Err(_) if watchdog.fired() => Err(Error::NotResponding.into()),
            Err(error) => {
                starts.failed(epoch, Instant::now());
                Err(Error::Engine(format!(
                    "the translation daemon stopped before answering: {error}"
                ))
                .into())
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
                // Not a failed start: the next request may find one.
                let Some(program) = (self.program)() else {
                    break Err(Error::Unavailable);
                };
                match self.spawn(&program) {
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

    fn spawn(&self, program: &Path) -> io::Result<Child> {
        let mut command = Command::new(program);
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
        // A test build's daemon keeps its settings and the server's key with
        // the program that started it.
        cayenchat_storage::share_test_build_directory(&mut command);
        // Not this process's directory, which it would keep busy.
        if let Some(directory) = program.parent()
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
    // A daemon that accepts nobody fills its backlog.
    if error.kind() == io::ErrorKind::TimedOut {
        return Error::NotResponding;
    }
    Error::Engine(format!("could not reach the translation daemon: {error}"))
}

/// Why a call got no answer: the daemon refused it, or it never got one.
enum Called {
    Refused(Reason),
    Failed(Error),
}

impl From<Error> for Called {
    fn from(error: Error) -> Self {
        Called::Failed(error)
    }
}

impl Called {
    fn into_error(self) -> Error {
        match self {
            Called::Refused(reason) => refusal(reason),
            Called::Failed(error) => error,
        }
    }

    /// For a request that carries only codes of this program: a daemon that
    /// does not take it speaks another version.
    fn into_fixed_error(self) -> Error {
        match self {
            Called::Refused(Reason::BadInput) => Error::Incompatible,
            other => other.into_error(),
        }
    }

    /// For a request about a model's files.
    fn into_model_error(self) -> ModelError {
        match self {
            Called::Refused(Reason::InUse) => ModelError::InUse,
            Called::Refused(Reason::Storage) => ModelError::Storage,
            other => ModelError::Daemon(other.into_error()),
        }
    }
}

fn server_state(received: &ipc::Received) -> Result<ServerState, Error> {
    ServerState::from_text(&received.text).ok_or_else(|| {
        Error::Engine("the translation daemon's server settings were not understood".into())
    })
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
        Reason::KeyChanged => Error::KeyChanged,
        Reason::KeyStore => Error::KeyStore(String::new()),
        Reason::SettingsWrite => Error::SettingsNotSaved(String::new()),
        Reason::Engine
        | Reason::Disabled
        | Reason::WorkerStart
        | Reason::InUse
        | Reason::Storage => Error::Engine("the translation daemon could not translate".into()),
    }
}

#[cfg(test)]
mod tests;
