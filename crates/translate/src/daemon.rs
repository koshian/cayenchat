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
//! Closing the connection cancels that request only. `release` lets go of a
//! model before its file is deleted, cancelling the requests for it from every
//! client. Nothing here writes a text anywhere.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::ipc::{
    self, Answer, CALL_DEADLINE, ClientError, Duplex, Peer, Reason, Reply, Server, Service,
    Watchdog, platform,
};
use crate::{CancelToken, Device, Error, IDLE_UNLOAD, MAX_INPUT_BYTES, MAX_QUEUED};
use crate::{Language, ModelId, Request, Translator};

mod settings;
pub use settings::{DeviceChoice, Settings, Update};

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
    /// The device the settings were last seen to say, and the models that
    /// have not yet been asked to try the GPU again since it changed.
    seen: Mutex<Seen>,
}

struct Seen {
    device: DeviceChoice,
    /// Counts the changes of the device, so that a request that was taken up
    /// for an older one does not use up the retry of a newer one.
    changes: u64,
    retry_gpu: Vec<ModelId>,
}

impl Daemon {
    /// The settings as they are now. A change of the device (by any client,
    /// not a save of the same value) lets each model try the GPU again once,
    /// as when the user chooses it (D122).
    fn settings(&self) -> Settings {
        let settings = self.store.load();
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.device != settings.device {
            seen.device = settings.device;
            seen.changes += 1;
            seen.retry_gpu = ModelId::ALL.to_vec();
        }
        settings
    }

    /// The change of the device that `model`'s request on the device of the
    /// settings is to retry the GPU for: once after a change, and only when
    /// it asks the GPU. It is used up by [`Self::retried`], when the request
    /// is taken up.
    fn gpu_retry_due(&self, model: ModelId, device: Device) -> Option<u64> {
        let seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        (device == Device::Gpu && seen.retry_gpu.contains(&model)).then_some(seen.changes)
    }

    /// Uses up `model`'s retry of the change `changes`, unless the device has
    /// changed again since.
    fn retried(&self, model: ModelId, changes: u64) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.changes == changes {
            seen.retry_gpu.retain(|m| *m != model);
        }
    }

    /// Applies `update` to the settings as they are now and saves them. They
    /// stay as they were when they cannot be saved.
    fn update(&self, update: Update) -> Result<Settings, Reason> {
        let _ = self.settings();
        let changed = self.store.update(update).map_err(|_| Reason::Engine)?;
        let _ = self.settings();
        Ok(changed)
    }

    fn translate(
        &self,
        request: Request,
        device: Device,
        retry_gpu: bool,
        due: Option<(ModelId, u64)>,
        peer: &Peer,
    ) -> Result<Answer, Reason> {
        let cancel = CancelToken::new();
        let (done, result) = mpsc::channel();
        let translator = Arc::downgrade(&self.translator);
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
        // A request that was not taken up leaves the retry to the next one.
        if let Some((model, changes)) = due {
            self.retried(model, changes);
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

    /// Returns once the worker no longer holds `model`.
    fn release(&self, model: ModelId) {
        let (done, released) = mpsc::channel();
        self.translator.release_then(model, move || {
            let _ = done.send(());
        });
        // An error means the worker ended, which also dropped the model.
        let _ = released.recv();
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
            [PROTOCOL, "translate", source, target, model, device, length] => {
                // What is left out is the setting, as it is now.
                let settings = self.settings();
                let (device, retry_gpu) = match device {
                    "-" => (settings.device.device(), None),
                    "cpu" => (Device::Cpu, Some(false)),
                    "gpu" => (Device::Gpu, Some(false)),
                    GPU_RETRY => (Device::Gpu, Some(true)),
                    _ => return Ok(Err(Reason::BadInput)),
                };
                let model = match model {
                    "-" => Some(settings.model),
                    model => ModelId::from_code(model),
                };
                let (Ok(source), Ok(target), Some(model), Ok(length)) = (
                    ipc::language_field(source),
                    ipc::language_field(target),
                    model,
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
                // A request of the settings' device retries once per change.
                let due = match retry_gpu {
                    Some(_) => None,
                    None => self.gpu_retry_due(model, device).map(|c| (model, c)),
                };
                let retry_gpu = retry_gpu.unwrap_or(due.is_some());
                let request = Request {
                    text,
                    source,
                    target,
                    model: Some(model),
                };
                Ok(Ok(Box::new(move |peer: &Peer| {
                    self.translate(request, device, retry_gpu, due, peer)
                })))
            }
            _ => Ok(Err(Reason::BadInput)),
        }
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
/// [`is_taken`]).
pub fn serve(
    endpoint: &Path,
    translator: Translator,
    models: &Path,
    idle: Duration,
) -> io::Result<()> {
    let store = settings::Store::in_directory(models);
    let daemon = Arc::new(Daemon {
        translator: Arc::new(translator),
        seen: Mutex::new(Seen {
            device: store.load().device,
            changes: 0,
            retry_gpu: Vec::new(),
        }),
        store,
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
/// and optionally `--idle-ms <milliseconds>`. Its client writes it; both
/// paths are absolute.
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
