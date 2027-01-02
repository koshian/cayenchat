// SPDX-License-Identifier: MPL-2.0
//! The background worker: one thread, one request at a time, a bounded queue.
//!
//! The thread starts with the first request and ends when the [`Translator`]
//! is dropped. It loads the model a request names when it needs it and drops
//! it after [`IDLE_UNLOAD`] without one, so a model nobody uses holds no
//! memory. At most one model is loaded: a request for another model drops the
//! loaded one first, so the memory never holds two (a 31B next to an 8B would
//! be more than most machines have), and requests for the same model, from
//! whichever use, share the one that is loaded (#1189).
//!
//! A model is loaded on the chosen [`Device`] (#1392). A GPU that cannot be
//! used falls back to the CPU; the worker then loads that model on the CPU
//! until the device is chosen again, so each reload does not try the GPU
//! anew. Which device the loaded model runs on is
//! [`Translator::active_device`].

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use crate::model::{ModelId, ModelStore};
use crate::stall::{Stall, Watch};
use crate::{
    CancelToken, Device, Error, GpuUse, IDLE_UNLOAD, MAX_QUEUED, Request, Running, daemon, prompt,
};

/// A loaded model that can translate. Dropped when it has been idle.
pub(crate) trait Backend {
    fn translate(&mut self, request: &Request, cancel: &CancelToken) -> Result<String, Error>;

    /// The answer as it is shown: character references the model wrote become
    /// plain text, once (#1175). The daemon's answers already are.
    fn clean(&self, text: String) -> String {
        crate::entities::decode(&text)
    }

    /// Whether the model runs where [`Backend::translate`] does, so that
    /// loading it says on which device. The daemon's is told by each answer
    /// ([`Backend::ran`]).
    fn runs_here(&self) -> bool {
        true
    }

    /// The GPUs the model was loaded on; `None` on the CPU or when it does
    /// not run here.
    fn gpu(&self) -> Option<GpuUse> {
        None
    }

    /// Where the last answer ran, for a model that does not run here.
    fn ran(&self) -> crate::daemon::Ran {
        None
    }

    /// Whether the next [`Backend::translate`] is to try the GPU again for its
    /// model: for a model that runs elsewhere, whose fallback is remembered
    /// there.
    fn retry_gpu(&mut self, _retry: bool) {}

    /// Whether a retry request still needs to reach a backend after this job.
    fn retry_gpu_pending(&self) -> bool {
        true
    }
}

/// [`Translator::daemon`]'s end of the daemon.
struct Remote {
    client: Arc<daemon::Client>,
    /// Leave the model and the device the request does not name to the
    /// daemon's settings ([`Translator::daemon_defaults`]).
    defaults: bool,
    /// The external server this product allowed (D131): every request goes
    /// there through the daemon, and to nothing else.
    allowed_server: Option<String>,
    device: Device,
    retry_gpu: bool,
    ran: daemon::Ran,
}

impl Backend for Remote {
    fn translate(&mut self, request: &Request, cancel: &CancelToken) -> Result<String, Error> {
        if let Some(allowed) = &self.allowed_server {
            return self.client.translate_server(request, allowed, cancel);
        }
        let translation = if self.defaults {
            self.client.translate_on_default_device(request, cancel)?
        } else if self.retry_gpu && self.device == Device::Gpu {
            let mut consumed = false;
            let result = self
                .client
                .translate_retrying_gpu(request, cancel, &mut consumed);
            if consumed {
                self.retry_gpu = false;
            }
            result?
        } else {
            self.client.translate(request, self.device, cancel)?
        };
        self.ran = translation.device;
        Ok(translation.text)
    }

    fn clean(&self, text: String) -> String {
        text
    }

    fn runs_here(&self) -> bool {
        false
    }

    fn ran(&self) -> daemon::Ran {
        self.ran
    }

    fn retry_gpu(&mut self, retry: bool) {
        self.retry_gpu = retry;
    }

    fn retry_gpu_pending(&self) -> bool {
        self.retry_gpu
    }
}

/// Loads a model on a device and says which one it ended up on.
pub(crate) type Loader =
    Box<dyn Fn(ModelId, Device, &CancelToken) -> Result<(Box<dyn Backend>, Device), Error> + Send>;

/// Loads with `load` on `device`. A GPU that cannot be used (an
/// [`Error::Engine`]) falls back to the CPU; other errors (cancelled, no
/// engine) are not about the device and are returned as they are.
pub(crate) fn load_on(
    device: Device,
    cancel: &CancelToken,
    load: impl Fn(Device) -> Result<Box<dyn Backend>, Error>,
) -> Result<(Box<dyn Backend>, Device), Error> {
    if device == Device::Gpu {
        match load(Device::Gpu) {
            Ok(backend) => return Ok((backend, Device::Gpu)),
            Err(Error::Engine(message)) => {
                log::warn!("translation runs on the CPU, the GPU failed: {message}");
            }
            Err(error) => return Err(error),
        }
    }
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    load(Device::Cpu).map(|backend| (backend, Device::Cpu))
}
type Done = Box<dyn FnOnce(Result<String, Error>) + Send>;

struct Job {
    request: Request,
    cancel: CancelToken,
    done: Done,
    /// The device this request asks for, chosen when the thread takes it up;
    /// `None` keeps the one chosen.
    device: Option<Device>,
    /// Whether it tries the GPU again for its model, also set when the thread
    /// takes it up ([`Translator::retry_gpu`]).
    retry_gpu: bool,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    closed: bool,
    started: bool,
    /// The model and the token of the request the thread is running.
    running: Option<(ModelId, CancelToken)>,
    /// The watch over what the thread was told to let go of
    /// ([`Translator::exit_if_stalled`]), until it has.
    watch: Option<Watch>,
    /// Models whose files are going away: the thread drops them if loaded.
    /// Each with what to call once the thread has let go of it.
    release: Vec<(ModelId, Box<dyn FnOnce() + Send>)>,
    /// The device chosen for the next load.
    device: Device,
    /// Changes on every selection, including selecting the same device again.
    device_revision: u64,
    /// Models whose GPU load failed since `device` was last chosen: they load
    /// on the CPU without trying the GPU again.
    gpu_failed: Vec<ModelId>,
    /// Models whose next request asks the backend to try the GPU again
    /// ([`Translator::retry_gpu`]).
    retry_gpu: Vec<ModelId>,
}

impl Queue {
    /// The device to load `model` on.
    fn device_for(&self, model: ModelId) -> Device {
        if self.gpu_failed.contains(&model) {
            Device::Cpu
        } else {
            self.device
        }
    }
}

/// The one place in memory for a model, for the whole process. A worker that
/// has a model loaded holds it; another worker (the next `Translator`, made
/// after the old one was dropped while its last request still ran) waits for
/// it before it loads, so two models are never in memory together however
/// the translators come and go (#1189). [`list_in`] shares it (#2121).
pub(crate) struct Slot {
    taken: Mutex<bool>,
    freed: Condvar,
}

impl Slot {
    const fn new() -> Self {
        Self {
            taken: Mutex::new(false),
            freed: Condvar::new(),
        }
    }

    fn take(&'static self) -> SlotGuard {
        let mut taken = self.taken.lock().unwrap();
        while *taken {
            taken = self.freed.wait(taken).unwrap();
        }
        *taken = true;
        SlotGuard(self)
    }

    /// [`Slot::take`] that gives up where that would wait.
    fn try_take(&'static self) -> Option<SlotGuard> {
        let mut taken = self.taken.lock().unwrap();
        if *taken {
            return None;
        }
        *taken = true;
        Some(SlotGuard(self))
    }
}

struct SlotGuard(&'static Slot);

impl Drop for SlotGuard {
    fn drop(&mut self) {
        *self.0.taken.lock().unwrap() = false;
        self.0.freed.notify_one();
    }
}

pub(crate) static SLOT: Slot = Slot::new();

/// Runs `list`, which registers and reads ggml devices, while holding `slot`.
/// ggml does not guard its device registry, so this must not overlap a worker
/// (which holds the slot from backend initialization until its model is
/// dropped) or another listing. It does not wait: a model can stay loaded for
/// a long time.
pub(crate) fn list_in<T>(
    slot: &'static Slot,
    list: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Error> {
    let _guard = slot.try_take().ok_or_else(|| {
        Error::Engine(
            "the engine is in use: a model is loaded or its devices are being listed".into(),
        )
    })?;
    list()
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    /// The loaded model, the device it runs on and whether that is the CPU
    /// because the GPU failed; set and cleared by [`Loaded`] itself. Not in
    /// `queue`, so it can be read (every draw of the settings) without
    /// waiting for the worker. Taken after `queue` where both are held.
    active: Mutex<Option<Running>>,
    /// Called (on the worker thread, with no lock held) when a model was
    /// loaded (also the CPU fallback) or dropped.
    changed: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Set for the daemon's translator only.
    stall: OnceLock<Stall>,
}

impl Shared {
    /// Starts watching the thread, unless it is watched already: the time is
    /// from when something was first not wanted any more.
    fn watch(&self, queue: &mut Queue) {
        if queue.watch.is_none() {
            queue.watch = self.stall.get().and_then(Stall::watch);
        }
    }

    fn choose_device(&self, queue: &mut Queue, device: Device) {
        queue.device = device;
        queue.device_revision = queue.device_revision.wrapping_add(1);
        queue.gpu_failed.clear();
        // The failure belonged to the choice before this one.
        if let Some(running) = self.active.lock().unwrap().as_mut() {
            running.fell_back = false;
        }
    }

    fn notify_changed(&self) {
        let hook = self
            .changed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }
}

/// Translates in the background. Cheap to create: nothing runs and nothing is
/// loaded until the first request.
pub struct Translator {
    shared: Arc<Shared>,
    /// The directory the model files are in; `None` for a translator that
    /// has no files (`from_fn`).
    directory: Option<PathBuf>,
    // Taken by the thread when it starts, so a thread that could not be
    // spawned leaves it here for the next request.
    loader: Arc<Mutex<Option<(Loader, Duration)>>>,
    /// The process's place for a model in memory; `None` for a backend that
    /// holds none in this process (the daemon, an external server).
    slot: Option<&'static Slot>,
    /// An external server ([`Translator::external`]): every request goes to it
    /// whatever model it names, and releasing a model touches none of them.
    external: bool,
    /// A request without a model is the daemon's to check and answer.
    service_defaults: bool,
    /// Starts the thread; the system's, except in a test that makes it fail.
    spawn: fn(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
}

fn spawn_thread(body: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
    thread::Builder::new()
        .name("translate".into())
        .spawn(body)
        .map(drop)
}

impl Translator {
    /// A translator for the models in `directory`, with the llama.cpp engine
    /// when this build has one.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        let directory = directory.into();
        let loader: Loader = {
            let directory = directory.clone();
            Box::new(move |model, device, cancel| {
                // Before the file is opened: a model the machine cannot hold
                // is refused without loading anything.
                crate::memory::check(model)?;
                // The size alone is not enough (#1205): the content must be
                // the pinned file's before llama.cpp's GGUF parser sees it.
                let store = ModelStore::for_model(&directory, model);
                store.verify(cancel)?;
                // Check the bytes before opening them on either device.
                let path = store.path();
                load_on(device, cancel, |device| crate::engine_loader(&path, device))
            })
        };
        Self::build(Some(directory), loader, IDLE_UNLOAD, Some(&SLOT))
    }

    /// A translator that answers with `translate` instead of a model, for a
    /// caller's tests: no file, no engine, the same queue and cancellation.
    pub fn from_fn(
        translate: impl Fn(&Request, &CancelToken) -> Result<String, Error> + Send + Sync + 'static,
    ) -> Self {
        struct Function<F>(Arc<F>);
        impl<F: Fn(&Request, &CancelToken) -> Result<String, Error>> Backend for Function<F> {
            fn translate(
                &mut self,
                request: &Request,
                cancel: &CancelToken,
            ) -> Result<String, Error> {
                (self.0)(request, cancel)
            }
        }
        let translate = Arc::new(translate);
        let loader: Loader =
            Box::new(move |_, device, _| Ok((Box::new(Function(translate.clone())), device)));
        Self::build(
            None,
            loader,
            IDLE_UNLOAD,
            Some(Box::leak(Box::new(Slot::new()))),
        )
    }

    /// A translator that sends every request to an external server (#1390):
    /// `connect` makes the backend when the first request needs it, and again
    /// after it was dropped for being idle. It runs on the worker thread, so
    /// it may block (reading the API key from the credential store) and
    /// should return early once its token is cancelled. The same queue,
    /// cancellation and clean-up of the result as the local model; no model
    /// file is needed, the model a request names is ignored (the server has
    /// its own), and no local model is held in memory meanwhile.
    pub fn external(
        connect: impl Fn(&CancelToken) -> Result<crate::openai::OpenAiBackend, Error> + Send + 'static,
    ) -> Self {
        // The device is not the server's concern: whatever was chosen is
        // reported back, so choosing another one reconnects at most once.
        let loader: Loader = Box::new(move |_, device, cancel| {
            connect(cancel).map(|backend| (Box::new(backend) as Box<dyn Backend>, device))
        });
        let mut translator = Self::build(None, loader, IDLE_UNLOAD, None);
        translator.external = true;
        translator
    }

    /// A translator that asks the shared daemon (D125) to translate with the
    /// models in `directory`, so that no model is loaded in this process.
    /// The same queue and cancellation as the others; the device chosen goes
    /// with each request, and [`Translator::device_in_use`] is what the last
    /// answer said. [`Translator::release`] stops this translator's requests
    /// only; the daemon's model is let go by [`daemon::Client::release`].
    pub fn daemon(client: Arc<daemon::Client>, directory: impl Into<PathBuf>) -> Self {
        Self::remote(client, directory, false)
    }

    /// Like [`Translator::daemon`] for a client that keeps no setting of its
    /// own for the device (D131): the model and the device a request does not
    /// name are the daemon's settings, and which model is installed is for
    /// the daemon to say. [`Translator::set_device`] has no effect.
    pub fn daemon_defaults(client: Arc<daemon::Client>, directory: impl Into<PathBuf>) -> Self {
        let mut translator = Self::remote(client, directory, true);
        translator.service_defaults = true;
        translator
    }

    /// A translator that sends every request to the external server through
    /// the daemon (D131), for a product that allowed `allowed`, the address it
    /// saved. The daemon sends only if that is the address the service holds
    /// when the request arrives; the translator never turns to the local
    /// model, and a failed request is an error for the caller to show.
    pub fn daemon_server(client: Arc<daemon::Client>, allowed: impl Into<String>) -> Self {
        let allowed = allowed.into();
        let loader: Loader = Box::new(move |_, device, _| {
            let remote = Remote {
                client: client.clone(),
                defaults: false,
                allowed_server: Some(allowed.clone()),
                device,
                retry_gpu: false,
                ran: None,
            };
            Ok((Box::new(remote) as Box<dyn Backend>, device))
        });
        let mut translator = Self::build(None, loader, IDLE_UNLOAD, None);
        translator.external = true;
        translator
    }

    fn remote(client: Arc<daemon::Client>, directory: impl Into<PathBuf>, defaults: bool) -> Self {
        let loader: Loader = Box::new(move |_, device, _| {
            let remote = Remote {
                client: client.clone(),
                defaults,
                allowed_server: None,
                device,
                retry_gpu: false,
                ran: None,
            };
            Ok((Box::new(remote) as Box<dyn Backend>, device))
        });
        Self::build(Some(directory.into()), loader, IDLE_UNLOAD, None)
    }

    #[cfg(test)]
    pub(crate) fn with_loader(loader: Loader, idle: Duration) -> Self {
        Self::build(None, loader, idle, Some(Box::leak(Box::new(Slot::new()))))
    }

    fn build(
        directory: Option<PathBuf>,
        loader: Loader,
        idle: Duration,
        slot: Option<&'static Slot>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                queue: Mutex::default(),
                wake: Condvar::new(),
                active: Mutex::default(),
                changed: Mutex::default(),
                stall: OnceLock::new(),
            }),
            directory,
            loader: Arc::new(Mutex::new(Some((loader, idle)))),
            slot,
            external: false,
            service_defaults: false,
            spawn: spawn_thread,
        }
    }

    /// Has `stall` act when the thread does not come back from a request that
    /// is cancelled with [`Translator::abandon`] or by a release, or from
    /// dropping a model that was released or has been idle. A request that is
    /// still wanted is never timed.
    pub(crate) fn exit_if_stalled(&self, stall: Stall) {
        let _ = self.shared.stall.set(stall);
    }

    /// Cancels the request of `cancel`, which nobody waits for any more.
    pub(crate) fn abandon(&self, cancel: &CancelToken) {
        cancel.cancel();
        let mut queue = self.shared.queue.lock().unwrap();
        if queue
            .running
            .as_ref()
            .is_some_and(|(_, running)| running.same(cancel))
        {
            self.shared.watch(&mut queue);
        }
    }

    /// Chooses the device models load on; [`Device::Cpu`] until then. A model
    /// loaded on another device is loaded again for the next request; one
    /// whose GPU load failed tries the GPU again. Returns at once.
    pub fn set_device(&self, device: Device) {
        let mut queue = self.shared.queue.lock().unwrap();
        self.shared.choose_device(&mut queue, device);
    }

    /// For a [`Translator::daemon`], where the daemon remembers that a model's
    /// GPU load failed: the next request for each model asks it to try the GPU
    /// again, if a GPU is chosen then. For when the user chooses the device,
    /// not for every translator.
    pub fn retry_gpu(&self) {
        self.shared.queue.lock().unwrap().retry_gpu = ModelId::ALL.to_vec();
    }

    /// The device chosen with [`Translator::set_device`].
    pub fn device(&self) -> Device {
        self.shared.queue.lock().unwrap().device
    }

    /// The model in memory and the device it actually runs on, which is the
    /// CPU after a GPU fell back; `None` while nothing is loaded.
    pub fn active_device(&self) -> Option<(ModelId, Device)> {
        let active = self.shared.active.lock().unwrap();
        active.as_ref().map(|r| (r.model, r.device))
    }

    /// The device the loaded model runs on, and whether that is the CPU
    /// because its GPU load failed since the device was last chosen (not
    /// because the CPU was chosen, or the GPU was not tried yet). Both are
    /// of one moment, and the worker is never waited for: it may be called
    /// while drawing.
    pub fn device_in_use(&self) -> Option<(Device, bool)> {
        let active = self.shared.active.lock().unwrap();
        active.as_ref().map(|r| (r.device, r.fell_back))
    }

    /// The model in memory and all that is known of where it runs. Like
    /// [`Translator::device_in_use`], it never waits for the worker.
    pub fn running(&self) -> Option<Running> {
        self.shared.active.lock().unwrap().clone()
    }

    /// Calls `hook` on the worker thread when a model was loaded (also the
    /// CPU fallback of a GPU) or dropped. It must not block or call back into
    /// this translator. [`Translator::set_device`] does not call it: whoever
    /// chooses knows.
    pub fn on_device_change(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.shared.changed.lock().unwrap() = Some(Arc::new(hook));
    }

    /// The file of `model` is going away: what waits for it or runs with it
    /// is cancelled and the loaded model is dropped, before the file is
    /// removed. Requests for other models are not touched. Returns at once;
    /// the worker drops the model when the running request has stopped.
    pub fn release(&self, model: ModelId) {
        self.release_then(model, || {});
    }

    /// Like [`Translator::release`], and `done` is called on the worker
    /// thread once the model is dropped, which is when its file can be
    /// removed on Windows (#1201). It is called at once when nothing can hold
    /// the model (no thread started, or the translator closed); it is dropped
    /// uncalled if the thread ends first, which also means the model is gone.
    /// An external translator holds no model file: nothing is cancelled and
    /// `done` is called at once.
    pub fn release_then(&self, model: ModelId, done: impl FnOnce() + Send + 'static) {
        if self.external {
            done();
            return;
        }
        let mut queue = self.shared.queue.lock().unwrap();
        let (waiting, kept): (Vec<_>, Vec<_>) = queue
            .jobs
            .drain(..)
            .partition(|job| job.request.model.unwrap_or_default() == model);
        queue.jobs = kept.into();
        if let Some((running, token)) = &queue.running
            && *running == model
        {
            token.cancel();
            self.shared.watch(&mut queue);
        }
        if !queue.started || queue.closed {
            drop(queue);
            done();
        } else {
            queue.release.push((model, Box::new(done)));
            drop(queue);
        }
        self.shared.wake.notify_one();
        for job in waiting {
            (job.done)(Err(Error::Cancelled));
        }
    }

    /// Queues `request`; `done` is called once, on the worker thread, with
    /// the translation or why there is none, including [`Error::Cancelled`]
    /// once `cancel` was set. A refusal is returned instead and `done` is
    /// never called then: no engine in this build, no model file, bad text, or
    /// [`MAX_QUEUED`] requests already waiting.
    pub fn submit(
        &self,
        request: Request,
        cancel: CancelToken,
        done: impl FnOnce(Result<String, Error>) + Send + 'static,
    ) -> Result<(), Error> {
        self.enqueue(request, None, false, cancel, Box::new(done))
    }

    /// Like [`Translator::submit`] for a request with a device of its own (the
    /// daemon's): it is chosen as by [`Translator::set_device`], if it is
    /// another one, when the thread takes the request up, so a refused or
    /// waiting request changes nothing for the running one. With `retry_gpu`,
    /// a model whose GPU load failed tries the GPU again.
    pub(crate) fn submit_on(
        &self,
        device: Device,
        retry_gpu: bool,
        request: Request,
        cancel: CancelToken,
        done: impl FnOnce(Result<String, Error>) + Send + 'static,
    ) -> Result<(), Error> {
        self.enqueue(request, Some(device), retry_gpu, cancel, Box::new(done))
    }

    fn enqueue(
        &self,
        mut request: Request,
        device: Option<Device>,
        retry_gpu: bool,
        cancel: CancelToken,
        done: Done,
    ) -> Result<(), Error> {
        if self.external {
            // One server for every use: a model named by a use must not make
            // the worker drop and connect the backend again.
            request.model = None;
        }
        if let Some(directory) = &self.directory {
            // A model that runs in this process needs the engine here.
            if self.slot.is_some() && !crate::engine_available() {
                return Err(Error::Unavailable);
            }
            let model = request.model.unwrap_or_default();
            if !(self.service_defaults && request.model.is_none())
                && !ModelStore::for_model(directory, model).is_installed()
            {
                return Err(Error::NoModel);
            }
        }
        prompt::segments(&request)?;
        let mut queue = self.shared.queue.lock().unwrap();
        if queue.closed {
            return Err(Error::Cancelled);
        }
        if queue.jobs.len() >= MAX_QUEUED {
            return Err(Error::Busy);
        }
        queue.jobs.push_back(Job {
            request,
            cancel,
            done,
            device,
            retry_gpu,
        });
        if !queue.started {
            queue.started = true;
            let shared = self.shared.clone();
            let loader = self.loader.clone();
            let slot = self.slot;
            let spawned = (self.spawn)(Box::new(move || {
                let (loader, idle) = loader.lock().unwrap().take().expect("started once");
                run(&shared, loader, idle, slot);
            }));
            if spawned.is_err() {
                queue.started = false;
                queue.jobs.pop_back();
                return Err(Error::Engine("could not start the worker thread".into()));
            }
        }
        self.shared.wake.notify_one();
        Ok(())
    }
}

impl Drop for Translator {
    fn drop(&mut self) {
        let mut queue = self.shared.queue.lock().unwrap();
        queue.closed = true;
        // What runs is not waited for (its result has nobody), but it is told
        // to stop, so the old worker lets go of its model soon.
        if let Some((_, token)) = &queue.running {
            token.cancel();
        }
        // The requests still waiting are told, so no caller waits for ever.
        let waiting: Vec<_> = queue.jobs.drain(..).collect();
        drop(queue);
        self.shared.wake.notify_one();
        for job in waiting {
            (job.done)(Err(Error::Cancelled));
        }
    }
}

/// Dropped when the worker thread ends, also by an unwind that got past the
/// recovery in [`translate`]: the queue is closed and the waiting requests are
/// told, so none is accepted or kept waiting with nobody to run it.
struct Exit<'a>(&'a Shared);

impl Drop for Exit<'_> {
    fn drop(&mut self) {
        let mut queue = self.0.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.closed = true;
        queue.running = None;
        queue.watch = None;
        let waiting: Vec<_> = queue.jobs.drain(..).collect();
        // The model is already dropped (`run` declares it after this guard), so
        // the callbacks of `release_then` are let go: their receivers see the
        // end instead of waiting for ever.
        let released = std::mem::take(&mut queue.release);
        drop(queue);
        // This may run during an unwind: a callback that panics must not
        // panic again (which aborts) or keep the others from being told.
        for job in waiting {
            isolate(|| (job.done)(Err(Error::Engine("the engine stopped unexpectedly".into()))));
        }
        isolate(|| drop(released));
    }
}

/// Runs `f` so that neither its panic nor the `Drop` of the panic value can
/// unwind out: during an unwind that would abort the process.
fn isolate(f: impl FnOnce()) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(f))
        && let Err(again) = catch_unwind(AssertUnwindSafe(|| drop(payload)))
    {
        // Dropping it again could panic once more; leaking it is safe.
        std::mem::forget(again);
    }
}

fn run(shared: &Shared, loader: Loader, idle: Duration, slot: Option<&'static Slot>) {
    let _exit = Exit(shared);
    let mut backend: Option<Loaded> = None;
    loop {
        let (job, device, device_revision, released) = {
            let mut queue = shared.queue.lock().unwrap();
            loop {
                if queue.closed {
                    return;
                }
                if !queue.release.is_empty() {
                    break (
                        None,
                        Device::Cpu,
                        queue.device_revision,
                        std::mem::take(&mut queue.release),
                    );
                }
                if let Some(job) = queue.jobs.pop_front() {
                    let model = job.request.model.unwrap_or_default();
                    if let Some(chosen) = job.device
                        && !job.cancel.is_cancelled()
                    {
                        if chosen != queue.device {
                            shared.choose_device(&mut queue, chosen);
                        } else if job.retry_gpu {
                            // This model only: the others keep what is known.
                            queue.gpu_failed.retain(|failed| *failed != model);
                        }
                    }
                    let device = queue.device_for(model);
                    let device_revision = queue.device_revision;
                    queue.running = Some((model, job.cancel.clone()));
                    break (Some(job), device, device_revision, Vec::new());
                }
                if backend.is_none() {
                    queue = shared.wake.wait(queue).unwrap();
                } else {
                    let (next, timeout) = shared.wake.wait_timeout(queue, idle).unwrap();
                    queue = next;
                    if timeout.timed_out() && queue.jobs.is_empty() {
                        // Nobody wants the model any more, and dropping it
                        // may not return; a release would then only queue.
                        shared.watch(&mut queue);
                        // Freeing a model takes time, and tells the hook:
                        // neither under the lock the callers need.
                        drop(queue);
                        backend = None;
                        queue = shared.queue.lock().unwrap();
                        queue.watch = None;
                    }
                }
            }
        };
        if backend
            .as_ref()
            .is_some_and(|loaded| released.iter().any(|(model, _)| *model == loaded.model))
        {
            // Dropping it may not return either.
            shared.watch(&mut shared.queue.lock().unwrap());
            backend = None;
        }
        for (_, done) in released {
            done();
        }
        let Some(mut job) = job else {
            shared.queue.lock().unwrap().watch = None;
            continue;
        };
        let result = if job.cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            translate(
                &mut backend,
                &loader,
                &mut job,
                device,
                device_revision,
                shared,
                slot,
            )
        };
        {
            let mut queue = shared.queue.lock().unwrap();
            queue.running = None;
            // Kept for a release that is still to be carried out.
            if queue.release.is_empty() {
                queue.watch = None;
            }
            // A request that failed may never have reached the backend: the
            // next one asks again.
            let model = job.request.model.unwrap_or_default();
            if job.retry_gpu
                && result.is_err()
                && backend
                    .as_ref()
                    .is_none_or(|loaded| loaded.backend.retry_gpu_pending())
                && !queue.retry_gpu.contains(&model)
            {
                queue.retry_gpu.push(model);
            }
        }
        (job.done)(result);
    }
}

/// Removes `model` from `models`; whether it was there.
fn take(models: &mut Vec<ModelId>, model: ModelId) -> bool {
    let before = models.len();
    models.retain(|other| *other != model);
    models.len() != before
}

/// The model in memory, which one it is and the device it runs on.
struct Loaded<'a> {
    model: ModelId,
    /// The device it runs on.
    device: Device,
    backend: Box<dyn Backend>,
    // After the model, so `Translator::active_device` says it is gone only
    // once it is.
    _active: Active<'a>,
    // Last, so the place is free again only once the model is dropped.
    _slot: Option<SlotGuard>,
}

/// What [`Translator::active_device`] reads, for as long as this lives.
struct Active<'a>(&'a Shared);

impl<'a> Active<'a> {
    fn new(shared: &'a Shared, model: ModelId, device: Device, gpu: Option<GpuUse>) -> Self {
        {
            let queue = shared.queue.lock().unwrap();
            let fell_back = device == Device::Cpu && queue.gpu_failed.contains(&model);
            *shared.active.lock().unwrap() = Some(Running {
                model,
                device,
                fell_back,
                gpu,
            });
        }
        shared.notify_changed();
        Self(shared)
    }

    /// For a model that runs elsewhere: nothing is known until it says.
    fn elsewhere(shared: &'a Shared) -> Self {
        Self(shared)
    }

    /// Notes what an answer said about where `model` ran.
    fn told(&self, model: ModelId, ran: daemon::Ran) {
        let Some((device, fell_back)) = ran else {
            return;
        };
        let now = Some(Running {
            model,
            device,
            fell_back,
            gpu: None,
        });
        let before = std::mem::replace(&mut *self.0.active.lock().unwrap(), now.clone());
        if before != now {
            self.0.notify_changed();
        }
    }
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        *self.0.active.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.0.notify_changed();
    }
}

fn translate<'a>(
    backend: &mut Option<Loaded<'a>>,
    loader: &Loader,
    job: &mut Job,
    device: Device,
    device_revision: u64,
    shared: &'a Shared,
    slot: Option<&'static Slot>,
) -> Result<String, Error> {
    let model = job.request.model.unwrap_or_default();
    if backend
        .as_ref()
        .is_some_and(|loaded| loaded.model != model || loaded.device != device)
    {
        // Freed before the next one is read, so the two are never in memory
        // together, and a failed load leaves nothing half loaded.
        *backend = None;
    }
    if backend.is_none() {
        let slot = slot.map(Slot::take);
        // The wait for another worker's model may have been long.
        if job.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        // A panic while loading is an error for this request too. `slot` is
        // outside the caught closure: the `?` below returns early and drops
        // it, so the place is free and nothing is kept.
        let (loaded, active) =
            catch_unwind(AssertUnwindSafe(|| loader(model, device, &job.cancel)))
                .unwrap_or_else(|_| Err(Error::Engine("the engine stopped unexpectedly".into())))?;
        if active != device {
            // The GPU fell back: this model stays on the CPU until the device
            // is chosen again, unless it was chosen while this one loaded.
            let mut queue = shared.queue.lock().unwrap();
            if queue.device == device
                && queue.device_revision == device_revision
                && !job.cancel.is_cancelled()
            {
                queue.gpu_failed.push(model);
            }
        }
        let activity = if loaded.runs_here() {
            Active::new(shared, model, active, loaded.gpu())
        } else {
            Active::elsewhere(shared)
        };
        *backend = Some(Loaded {
            model,
            device: active,
            backend: loaded,
            _active: activity,
            _slot: slot,
        });
    }
    // Taken only now that the request reaches the backend: one cancelled while
    // it waited, or whose model did not load, leaves it for the next (#1549).
    // A device chosen since this one was taken up keeps its retry for a request
    // that runs with that choice.
    {
        let mut queue = shared.queue.lock().unwrap();
        if queue.device_revision == device_revision {
            job.retry_gpu |= take(&mut queue.retry_gpu, model);
        }
    }
    // A panic in the engine must not take the worker, and with it every later
    // request, down; the model is dropped and loaded again next time.
    let mut result = {
        let loaded = &mut backend.as_mut().expect("loaded above").backend;
        loaded.retry_gpu(job.retry_gpu);
        catch_unwind(AssertUnwindSafe(|| {
            loaded.translate(&job.request, &job.cancel)
        }))
    };
    if let Ok(Err(Error::GpuContextInit(message))) = &result
        && backend
            .as_ref()
            .is_some_and(|loaded| loaded.device == Device::Gpu)
    {
        *backend = None;
        if job.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        log::warn!("translation runs on the CPU, the GPU context failed: {message}");
        let slot_guard = slot.map(Slot::take);
        let (cpu_backend, active) =
            catch_unwind(AssertUnwindSafe(|| loader(model, Device::Cpu, &job.cancel)))
                .unwrap_or_else(|_| Err(Error::Engine("the engine stopped unexpectedly".into())))?;
        if job.cancel.is_cancelled() {
            drop(cpu_backend);
            return Err(Error::Cancelled);
        }
        if active != Device::Cpu {
            return Err(Error::Engine(
                "CPU fallback returned a non-CPU backend".into(),
            ));
        }
        {
            let mut queue = shared.queue.lock().unwrap();
            if queue.device == Device::Gpu
                && queue.device_revision == device_revision
                && !job.cancel.is_cancelled()
            {
                queue.gpu_failed.push(model);
            }
        }
        *backend = Some(Loaded {
            model,
            device: Device::Cpu,
            backend: cpu_backend,
            _active: Active::new(shared, model, Device::Cpu, None),
            _slot: slot_guard,
        });
        let cpu_backend = &mut backend.as_mut().expect("CPU fallback loaded").backend;
        result = catch_unwind(AssertUnwindSafe(|| {
            cpu_backend.translate(&job.request, &job.cancel)
        }));
    }
    match result {
        // The one place every translation passes (received messages,
        // translate and send, the window).
        Ok(result) => {
            let loaded = backend.as_ref().expect("loaded above");
            loaded._active.told(model, loaded.backend.ran());
            result.map(|text| loaded.backend.clean(text))
        }
        Err(_) => {
            *backend = None;
            Err(Error::Engine("the engine stopped unexpectedly".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;

    use super::*;
    use crate::Language;
    use crate::model::ModelId;
    use crate::openai::tests::{CAPTURED, capture_logs};

    struct Echo {
        gate: Option<Arc<(Mutex<bool>, Condvar)>>,
    }

    impl Backend for Echo {
        fn translate(&mut self, request: &Request, cancel: &CancelToken) -> Result<String, Error> {
            if let Some(gate) = &self.gate {
                let (open, signal) = &**gate;
                let mut open = open.lock().unwrap();
                while !*open && !cancel.is_cancelled() {
                    open = signal
                        .wait_timeout(open, Duration::from_millis(5))
                        .unwrap()
                        .0;
                }
            }
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if request.text == "panic" {
                panic!("boom");
            }
            let target = request.target.map_or("auto", Language::code);
            Ok(format!("{target}>{}", request.text))
        }
    }

    fn request(text: &str) -> Request {
        Request {
            text: text.into(),
            source: None,
            target: Some(Language::English),
            model: None,
        }
    }

    fn echo(loads: Arc<AtomicUsize>, gate: Option<Arc<(Mutex<bool>, Condvar)>>) -> Loader {
        Box::new(move |_, device, _| {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok((Box::new(Echo { gate: gate.clone() }), device))
        })
    }

    fn ask(translator: &Translator, text: &str) -> mpsc::Receiver<Result<String, Error>> {
        let (tx, rx) = mpsc::channel();
        translator
            .submit(request(text), CancelToken::new(), move |result| {
                let _ = tx.send(result);
            })
            .unwrap();
        rx
    }

    #[test]
    fn a_failed_thread_start_is_an_error_and_can_be_retried() {
        let mut translator = Translator::with_loader(echo(Arc::default(), None), IDLE_UNLOAD);
        translator.spawn = |_| Err(std::io::Error::other("no thread"));
        for _ in 0..2 {
            let result = translator.submit(request("a"), CancelToken::default(), |_| {});
            assert!(matches!(result, Err(Error::Engine(_))));
        }
        translator.spawn = spawn_thread;
        assert_eq!(ask(&translator, "b").recv().unwrap(), Ok("en>b".into()));
    }

    #[test]
    fn translates_and_reuses_the_loaded_model() {
        let loads = Arc::new(AtomicUsize::new(0));
        let translator = Translator::with_loader(echo(loads.clone(), None), IDLE_UNLOAD);
        assert_eq!(ask(&translator, "a").recv().unwrap(), Ok("en>a".into()));
        assert_eq!(ask(&translator, "b").recv().unwrap(), Ok("en>b".into()));
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn decodes_character_references_in_the_result() {
        let translator = Translator::with_loader(echo(Arc::default(), None), IDLE_UNLOAD);
        assert_eq!(
            ask(&translator, "a &#8212; b &amp;lt; &#10;")
                .recv()
                .unwrap(),
            Ok("en>a — b &lt; &#10;".into())
        );
    }

    #[test]
    fn unloads_after_idling_and_loads_again() {
        let loads = Arc::new(AtomicUsize::new(0));
        let translator =
            Translator::with_loader(echo(loads.clone(), None), Duration::from_millis(20));
        ask(&translator, "a").recv().unwrap().unwrap();
        // Waits for the release itself: a fixed sleep was too short on a
        // loaded CI runner (#1459).
        wait_unloaded(&translator);
        ask(&translator, "b").recv().unwrap().unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn refuses_bad_text_and_a_full_queue() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let translator =
            Translator::with_loader(echo(Arc::default(), Some(gate.clone())), IDLE_UNLOAD);
        assert_eq!(
            translator.submit(request(" "), CancelToken::new(), |_| {}),
            Err(Error::BadInput)
        );
        // The first request is taken by the thread and blocks on the gate, so
        // MAX_QUEUED more fit and one more does not.
        let first = ask(&translator, "first");
        thread::sleep(Duration::from_millis(100));
        let waiting: Vec<_> = (0..MAX_QUEUED).map(|_| ask(&translator, "w")).collect();
        assert_eq!(
            translator.submit(request("x"), CancelToken::new(), |_| {}),
            Err(Error::Busy)
        );
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        assert!(first.recv().unwrap().is_ok());
        for rx in waiting {
            assert!(rx.recv().unwrap().is_ok());
        }
    }

    #[test]
    fn a_cancelled_request_stops_and_the_next_one_runs() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let translator =
            Translator::with_loader(echo(Arc::default(), Some(gate.clone())), IDLE_UNLOAD);
        let (tx, rx) = mpsc::channel();
        let cancel = CancelToken::new();
        translator
            .submit(request("slow"), cancel.clone(), move |result| {
                let _ = tx.send(result);
            })
            .unwrap();
        cancel.cancel();
        assert_eq!(rx.recv().unwrap(), Err(Error::Cancelled));
        *gate.0.lock().unwrap() = true;
        assert_eq!(
            ask(&translator, "next").recv().unwrap(),
            Ok("en>next".into())
        );
    }

    #[test]
    fn a_request_cancelled_while_waiting_leaves_the_gpu_retry_for_the_next() {
        /// Like the daemon's: a retry is consumed by the request it goes with.
        struct Retrying {
            retry: bool,
            seen: mpsc::Sender<(String, bool)>,
            gate: Arc<Mutex<mpsc::Receiver<()>>>,
        }
        impl Backend for Retrying {
            fn translate(&mut self, request: &Request, _: &CancelToken) -> Result<String, Error> {
                let retry = std::mem::take(&mut self.retry);
                self.seen.send((request.text.clone(), retry)).unwrap();
                if request.text == "slow" {
                    self.gate.lock().unwrap().recv().unwrap();
                }
                Ok(request.text.clone())
            }
            fn retry_gpu(&mut self, retry: bool) {
                self.retry = retry;
            }
            fn retry_gpu_pending(&self) -> bool {
                self.retry
            }
        }
        let (seen, sent) = mpsc::channel();
        let (open, gate) = mpsc::channel();
        let gate = Arc::new(Mutex::new(gate));
        let loader: Loader = Box::new(move |_, device, _| {
            let backend = Retrying {
                retry: false,
                seen: seen.clone(),
                gate: gate.clone(),
            };
            Ok((Box::new(backend), device))
        });
        let translator = Translator::with_loader(loader, IDLE_UNLOAD);
        let slow = ask(&translator, "slow");
        assert_eq!(sent.recv().unwrap(), ("slow".into(), false));
        translator.retry_gpu();
        let cancel = CancelToken::new();
        translator
            .submit(request("cancelled"), cancel.clone(), |_| {})
            .unwrap();
        cancel.cancel();
        let next = ask(&translator, "next");
        open.send(()).unwrap();
        slow.recv().unwrap().unwrap();
        next.recv().unwrap().unwrap();
        assert_eq!(sent.recv().unwrap(), ("next".into(), true));
    }

    #[test]
    fn a_panic_is_an_error_and_the_model_loads_again() {
        let loads = Arc::new(AtomicUsize::new(0));
        let translator = Translator::with_loader(echo(loads.clone(), None), IDLE_UNLOAD);
        assert!(matches!(
            ask(&translator, "panic").recv().unwrap(),
            Err(Error::Engine(_))
        ));
        assert_eq!(ask(&translator, "ok").recv().unwrap(), Ok("en>ok".into()));
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_panic_while_loading_is_an_error_and_the_next_request_loads() {
        let loads = Arc::new(AtomicUsize::new(0));
        let loader: Loader = {
            let loads = loads.clone();
            Box::new(move |_, device, _| {
                if loads.fetch_add(1, Ordering::SeqCst) == 0 {
                    panic!("load failed badly");
                }
                Ok((Box::new(Echo { gate: None }), device))
            })
        };
        let translator = Translator::with_loader(loader, IDLE_UNLOAD);
        assert!(matches!(
            ask(&translator, "first").recv().unwrap(),
            Err(Error::Engine(_))
        ));
        // The single place was given back, or this would wait for ever.
        assert_eq!(ask(&translator, "ok").recv().unwrap(), Ok("en>ok".into()));
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }

    /// For waits that cross a panic: printing a backtrace can take many
    /// seconds on Windows, where symbol lookup is slow and serialized across
    /// the whole test process. Only a failing test waits this long.
    const PANIC_WAIT: Duration = Duration::from_secs(60);

    #[test]
    fn a_worker_that_dies_tells_the_waiting_requests_and_refuses_new_ones() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let translator =
            Translator::with_loader(echo(Arc::default(), Some(gate.clone())), IDLE_UNLOAD);
        // Its notification panics, which ends the worker thread.
        let (started_tx, started_rx) = mpsc::channel();
        translator
            .submit(request("die"), CancelToken::new(), move |_| {
                let _ = started_tx.send(());
                panic!("done callback failed");
            })
            .unwrap();
        let waiting = ask(&translator, "wait");
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        started_rx.recv_timeout(PANIC_WAIT).unwrap();
        assert!(matches!(waiting.recv().unwrap(), Err(Error::Engine(_))));
        let refused = translator.submit(request("late"), CancelToken::new(), |_| {});
        assert!(refused.is_err());
    }

    /// A panic value whose own drop panics.
    struct Bomb;

    impl Drop for Bomb {
        fn drop(&mut self) {
            panic!("panic value dropped");
        }
    }

    #[test]
    fn a_dying_worker_survives_panicking_callbacks_and_ends_release_waits() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let translator =
            Translator::with_loader(echo(Arc::default(), Some(gate.clone())), IDLE_UNLOAD);
        let (started_tx, started_rx) = mpsc::channel();
        translator
            .submit(request("die"), CancelToken::new(), move |_| {
                let _ = started_tx.send(());
                panic!("done callback failed");
            })
            .unwrap();
        // The first waiting callback panics too; the last must still be told.
        translator
            .submit(request("bad"), CancelToken::new(), |_| {
                std::panic::panic_any(Bomb)
            })
            .unwrap();
        let last = ask(&translator, "last");
        let (released_tx, released_rx) = mpsc::channel::<()>();
        // Another model than the requests', so none of them is cancelled.
        translator.release_then(ModelId::Plamo8b, move || {
            let _keep = released_tx;
        });
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        started_rx.recv_timeout(PANIC_WAIT).unwrap();
        assert!(matches!(
            last.recv_timeout(PANIC_WAIT).unwrap(),
            Err(Error::Engine(_))
        ));
        // The sender is dropped uncalled: disconnected, not a timeout.
        assert_eq!(
            released_rx.recv_timeout(PANIC_WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn dropping_tells_the_waiting_requests() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let translator =
            Translator::with_loader(echo(Arc::default(), Some(gate.clone())), IDLE_UNLOAD);
        let _running = ask(&translator, "run");
        thread::sleep(Duration::from_millis(100));
        let waiting = ask(&translator, "wait");
        drop(translator);
        assert_eq!(waiting.recv().unwrap(), Err(Error::Cancelled));
        *gate.0.lock().unwrap() = true;
    }

    /// A loader that records which models were loaded and how many are in
    /// memory at once, and a backend that says which model answered. Each
    /// load on a device, failed or not, is an attempt.
    struct Memory {
        loaded: Mutex<Vec<ModelId>>,
        live: AtomicUsize,
        most_live: AtomicUsize,
        attempts: Mutex<Vec<(ModelId, Device)>>,
        no_gpu: AtomicBool,
    }

    struct Named {
        model: ModelId,
        memory: Arc<Memory>,
    }

    impl Drop for Named {
        fn drop(&mut self) {
            self.memory.live.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl Backend for Named {
        fn translate(&mut self, request: &Request, _: &CancelToken) -> Result<String, Error> {
            Ok(format!("{}>{}", self.model.code(), request.text))
        }
    }

    fn named(memory: Arc<Memory>, fail: Option<ModelId>) -> Loader {
        Box::new(move |model, device, _| {
            // The fallback of the real loader, on a GPU that works unless
            // `no_gpu` is set.
            load_on(device, &CancelToken::new(), |device| {
                memory.attempts.lock().unwrap().push((model, device));
                if fail == Some(model)
                    || device == Device::Gpu && memory.no_gpu.load(Ordering::SeqCst)
                {
                    return Err(Error::Engine("out of memory".into()));
                }
                memory.loaded.lock().unwrap().push(model);
                let live = memory.live.fetch_add(1, Ordering::SeqCst) + 1;
                memory.most_live.fetch_max(live, Ordering::SeqCst);
                Ok(Box::new(Named {
                    model,
                    memory: memory.clone(),
                }))
            })
        })
    }

    fn memory() -> Arc<Memory> {
        Arc::new(Memory {
            loaded: Mutex::default(),
            live: AtomicUsize::new(0),
            most_live: AtomicUsize::new(0),
            attempts: Mutex::default(),
            no_gpu: AtomicBool::new(false),
        })
    }

    fn ask_model(
        translator: &Translator,
        text: &str,
        model: Option<ModelId>,
    ) -> Result<String, Error> {
        let (tx, rx) = mpsc::channel();
        let mut request = request(text);
        request.model = model;
        translator
            .submit(request, CancelToken::new(), move |result| {
                let _ = tx.send(result);
            })
            .unwrap();
        rx.recv().unwrap()
    }

    #[test]
    fn requests_for_the_same_model_share_it_and_none_is_the_default() {
        let memory = memory();
        let translator = Translator::with_loader(named(memory.clone(), None), IDLE_UNLOAD);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        assert_eq!(
            ask_model(&translator, "b", Some(ModelId::Plamo0_8b)),
            Ok("0.8b>b".into())
        );
        assert_eq!(*memory.loaded.lock().unwrap(), [ModelId::Plamo0_8b]);
    }

    #[test]
    fn another_model_replaces_the_loaded_one_and_never_sits_beside_it() {
        let memory = memory();
        let translator = Translator::with_loader(named(memory.clone(), None), IDLE_UNLOAD);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        assert_eq!(
            ask_model(&translator, "b", Some(ModelId::Plamo8b)),
            Ok("8b>b".into())
        );
        assert_eq!(ask_model(&translator, "c", None), Ok("0.8b>c".into()));
        assert_eq!(
            *memory.loaded.lock().unwrap(),
            [ModelId::Plamo0_8b, ModelId::Plamo8b, ModelId::Plamo0_8b]
        );
        assert_eq!(memory.most_live.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_model_that_fails_to_load_leaves_the_others_usable() {
        let memory = memory();
        let translator =
            Translator::with_loader(named(memory.clone(), Some(ModelId::Plamo31b)), IDLE_UNLOAD);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        assert!(matches!(
            ask_model(&translator, "b", Some(ModelId::Plamo31b)),
            Err(Error::Engine(_))
        ));
        assert_eq!(ask_model(&translator, "c", None), Ok("0.8b>c".into()));
    }

    /// A backend of `Named` that blocks until `gate` opens or it is cancelled.
    struct Gated {
        inner: Named,
        gate: Arc<(Mutex<bool>, Condvar)>,
    }

    impl Backend for Gated {
        fn translate(&mut self, request: &Request, cancel: &CancelToken) -> Result<String, Error> {
            let (open, signal) = &*self.gate;
            let mut open = open.lock().unwrap();
            while !*open && !cancel.is_cancelled() {
                open = signal
                    .wait_timeout(open, Duration::from_millis(5))
                    .unwrap()
                    .0;
            }
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            self.inner.translate(request, cancel)
        }
    }

    fn submit_model(
        translator: &Translator,
        text: &str,
        model: ModelId,
        cancel: CancelToken,
    ) -> mpsc::Receiver<Result<String, Error>> {
        let (tx, rx) = mpsc::channel();
        let mut request = request(text);
        request.model = Some(model);
        translator
            .submit(request, cancel, move |result| {
                let _ = tx.send(result);
            })
            .unwrap();
        rx
    }

    #[test]
    fn releasing_a_model_stops_only_its_requests_and_frees_it() {
        let memory = memory();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let loader: Loader = {
            let (memory, gate) = (memory.clone(), gate.clone());
            let inner = named(memory.clone(), None);
            Box::new(move |model, device, cancel| {
                let (backend, device) = inner(model, device, cancel)?;
                drop(backend);
                // `named` counted one live model; hand out a gated one that
                // counts the same way.
                memory.live.fetch_add(1, Ordering::SeqCst);
                Ok((
                    Box::new(Gated {
                        inner: Named {
                            model,
                            memory: memory.clone(),
                        },
                        gate: gate.clone(),
                    }),
                    device,
                ))
            })
        };
        let translator = Translator::with_loader(loader, IDLE_UNLOAD);
        // 8B runs (blocked), a 2B and another 8B wait.
        let door = CancelToken::new();
        let running = submit_model(&translator, "r", ModelId::Plamo8b, door.child());
        thread::sleep(Duration::from_millis(100));
        let other = submit_model(&translator, "o", ModelId::Plamo2b, CancelToken::new());
        let same = submit_model(&translator, "s", ModelId::Plamo8b, CancelToken::new());
        translator.release(ModelId::Plamo8b);
        assert_eq!(running.recv().unwrap(), Err(Error::Cancelled));
        assert_eq!(same.recv().unwrap(), Err(Error::Cancelled));
        // The parent (the connection's door) is not closed by it.
        assert!(!door.is_cancelled());
        // The request of the other model is still answered, after the 8B went.
        *gate.0.lock().unwrap() = true;
        assert_eq!(other.recv().unwrap(), Ok("2b>o".into()));
        assert_eq!(memory.most_live.load(Ordering::SeqCst), 1);
        assert_eq!(
            memory.loaded.lock().unwrap().as_slice(),
            [ModelId::Plamo8b, ModelId::Plamo2b]
        );
    }

    #[test]
    fn releasing_the_loaded_model_drops_it_and_a_new_request_loads_again() {
        let memory = memory();
        let translator = Translator::with_loader(named(memory.clone(), None), IDLE_UNLOAD);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        assert_eq!(memory.live.load(Ordering::SeqCst), 1);
        translator.release(ModelId::Plamo0_8b);
        // The thread drops it on its own; a request made right after waits
        // for that, so the load never overlaps the old model.
        assert_eq!(ask_model(&translator, "b", None), Ok("0.8b>b".into()));
        assert_eq!(memory.loaded.lock().unwrap().len(), 2);
        assert_eq!(memory.most_live.load(Ordering::SeqCst), 1);
        // Releasing a model that is not loaded changes nothing.
        translator.release(ModelId::Plamo31b);
        assert_eq!(ask_model(&translator, "c", None), Ok("0.8b>c".into()));
        assert_eq!(memory.loaded.lock().unwrap().len(), 2);
    }

    #[test]
    fn release_then_calls_back_after_the_model_is_dropped() {
        let memory = memory();
        let translator = Translator::with_loader(named(memory.clone(), None), IDLE_UNLOAD);
        // Nothing started: nothing to wait for.
        let (tx, rx) = mpsc::channel();
        let first = tx.clone();
        translator.release_then(ModelId::Plamo0_8b, move || first.send(0).unwrap());
        assert_eq!(rx.recv().unwrap(), 0);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        assert_eq!(memory.live.load(Ordering::SeqCst), 1);
        let live = memory.clone();
        translator.release_then(ModelId::Plamo0_8b, move || {
            tx.send(live.live.load(Ordering::SeqCst)).unwrap();
        });
        assert_eq!(rx.recv().unwrap(), 0);
    }

    #[test]
    fn a_child_token_is_cancelled_by_its_parent_but_not_the_other_way() {
        let parent = CancelToken::new();
        let child = parent.child();
        child.cancel();
        assert!(child.is_cancelled() && !parent.is_cancelled());
        let child = parent.child();
        parent.cancel();
        assert!(child.is_cancelled());
        assert!(!child.same(&parent));
    }

    #[test]
    fn a_dropped_translator_and_the_next_one_never_hold_two_models() {
        let memory = memory();
        let slot: &'static Slot = Box::leak(Box::new(Slot::new()));
        let make = || Translator::build(None, named(memory.clone(), None), IDLE_UNLOAD, Some(slot));
        let first = make();
        assert_eq!(ask_model(&first, "a", None), Ok("0.8b>a".into()));
        drop(first);
        let second = make();
        assert_eq!(
            ask_model(&second, "b", Some(ModelId::Plamo2b)),
            Ok("2b>b".into())
        );
        assert_eq!(memory.most_live.load(Ordering::SeqCst), 1);
    }

    fn in_use(result: Result<(), Error>) -> bool {
        matches!(result, Err(Error::Engine(message)) if message.starts_with("the engine is in use"))
    }

    #[test]
    fn a_listing_does_not_overlap_another_listing_or_a_loaded_model() {
        let slot: &'static Slot = Box::leak(Box::new(Slot::new()));
        let list = || list_in(slot, || Ok(()));
        // Another listing is refused; an error frees the place like a success.
        let failed: Result<(), Error> = list_in(slot, || {
            assert!(in_use(list()));
            Err(Error::Unavailable)
        });
        assert_eq!(failed, Err(Error::Unavailable));
        assert_eq!(list(), Ok(()));

        let translator = Translator::build(None, named(memory(), None), IDLE_UNLOAD, Some(slot));
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        assert!(in_use(list()));
        let (tx, rx) = mpsc::channel();
        translator.release_then(M, move || tx.send(()).unwrap());
        rx.recv().unwrap();
        assert_eq!(list(), Ok(()));
    }

    #[test]
    fn a_worker_waits_for_a_listing_and_resumes_after_it() {
        let memory = memory();
        let slot: &'static Slot = Box::leak(Box::new(Slot::new()));
        let translator =
            Translator::build(None, named(memory.clone(), None), IDLE_UNLOAD, Some(slot));
        let (tx, rx) = mpsc::channel();
        let listed = list_in(slot, || {
            translator
                .submit(request("a"), CancelToken::new(), move |result| {
                    tx.send(result).unwrap();
                })
                .unwrap();
            assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
            assert!(attempts(&memory).is_empty());
            Ok(())
        });
        assert_eq!(listed, Ok(()));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)),
            Ok(Ok("0.8b>a".into()))
        );
    }

    fn attempts(memory: &Memory) -> Vec<(ModelId, Device)> {
        memory.attempts.lock().unwrap().clone()
    }

    const M: ModelId = ModelId::Plamo0_8b;

    #[test]
    fn the_cpu_is_the_default_and_the_running_device_is_reported() {
        let memory = memory();
        let translator = Translator::with_loader(named(memory.clone(), None), IDLE_UNLOAD);
        assert_eq!(translator.device(), Device::Cpu);
        assert_eq!(translator.active_device(), None);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        assert_eq!(attempts(&memory), [(M, Device::Cpu)]);
        assert_eq!(translator.active_device(), Some((M, Device::Cpu)));
        // Released: nothing runs any more once the model is dropped.
        let (tx, rx) = mpsc::channel();
        translator.release_then(M, move || tx.send(()).unwrap());
        rx.recv().unwrap();
        assert_eq!(translator.active_device(), None);
    }

    /// What the hook finds at each call: the device in use, and whether the
    /// queue's lock was free.
    type Notice = (Option<(Device, bool)>, bool);

    fn notices(translator: &Translator) -> mpsc::Receiver<Notice> {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::downgrade(&translator.shared);
        translator.on_device_change(move || {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let active = shared.active.lock().unwrap().clone();
            let free = shared.queue.try_lock().is_ok();
            let _ = tx.send((active.map(|r| (r.device, r.fell_back)), free));
        });
        rx
    }

    #[test]
    fn a_failed_gpu_is_told_apart_from_a_cpu_that_was_chosen_and_changes_are_announced() {
        let memory = memory();
        memory.no_gpu.store(true, Ordering::SeqCst);
        let translator = Translator::with_loader(named(memory.clone(), None), IDLE_UNLOAD);
        let rx = notices(&translator);
        // The CPU chosen: nothing failed.
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        assert_eq!(translator.device_in_use(), Some((Device::Cpu, false)));
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [(Some((Device::Cpu, false)), true)]
        );
        // The GPU chosen while the CPU runs: not tried yet, so no fallback.
        translator.set_device(Device::Gpu);
        assert_eq!(translator.device_in_use(), Some((Device::Cpu, false)));
        // Tried at the next request, failed, and remembered.
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [(None, true), (Some((Device::Cpu, true)), true)]
        );
        // Read while the queue is locked: the settings never wait for the
        // worker when they draw.
        let queue = translator.shared.queue.lock().unwrap();
        assert_eq!(translator.device_in_use(), Some((Device::Cpu, true)));
        drop(queue);
        // Choosing again forgets the failure, of the loaded model too.
        translator.set_device(Device::Gpu);
        assert_eq!(translator.device_in_use(), Some((Device::Cpu, false)));
    }

    #[test]
    fn an_idle_release_is_announced_without_the_queue_lock() {
        let memory = memory();
        let translator =
            Translator::with_loader(named(memory.clone(), None), Duration::from_millis(20));
        let rx = notices(&translator);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        let next = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(next(), (Some((Device::Cpu, false)), true));
        assert_eq!(next(), (None, true));
    }

    #[test]
    fn a_working_gpu_runs_the_model() {
        let memory = memory();
        let translator = Translator::with_loader(named(memory.clone(), None), IDLE_UNLOAD);
        translator.set_device(Device::Gpu);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        assert_eq!(attempts(&memory), [(M, Device::Gpu)]);
        assert_eq!(translator.active_device(), Some((M, Device::Gpu)));
    }

    struct ContextFailure(Device);

    impl Backend for ContextFailure {
        fn translate(&mut self, _: &Request, _: &CancelToken) -> Result<String, Error> {
            if self.0 == Device::Gpu {
                Err(Error::GpuContextInit("synthetic context failure".into()))
            } else {
                Ok("cpu fallback".into())
            }
        }
    }

    struct FailsContextOnSecondRequest {
        calls: Arc<AtomicUsize>,
    }

    impl Backend for FailsContextOnSecondRequest {
        fn translate(&mut self, _: &Request, _: &CancelToken) -> Result<String, Error> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok("gpu first request".into())
            } else {
                Err(Error::GpuContextInit("context unavailable".into()))
            }
        }
    }

    #[test]
    fn context_fallback_reverifies_the_model_before_loading_cpu() {
        use crate::model::{ModelSpec, ModelStore};
        use sha2::{Digest, Sha256};

        const BODY: &[u8] = b"synthetic model";
        let directory = tempfile::tempdir().unwrap();
        let digest = Sha256::digest(BODY)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let spec = ModelSpec {
            bytes: BODY.len() as u64,
            sha256: Box::leak(digest.into_boxed_str()),
            ..ModelId::Plamo0_8b.spec()
        };
        let store = ModelStore::with_spec(directory.path(), spec);
        std::fs::write(store.path(), BODY).unwrap();
        let path = store.path();
        let model_directory = directory.path().to_path_buf();
        let backend_calls = Arc::new(AtomicUsize::new(0));
        let engine_loads = Arc::new(Mutex::new(Vec::new()));
        let loader: Loader = {
            let (backend_calls, engine_loads) = (backend_calls.clone(), engine_loads.clone());
            Box::new(move |_, device, cancel| {
                ModelStore::with_spec(&model_directory, spec).verify(cancel)?;
                load_on(device, cancel, |attempt| {
                    engine_loads.lock().unwrap().push(attempt);
                    if attempt == Device::Gpu {
                        Ok(Box::new(FailsContextOnSecondRequest {
                            calls: backend_calls.clone(),
                        }) as Box<dyn Backend>)
                    } else {
                        Ok(Box::new(ContextFailure(Device::Cpu)) as Box<dyn Backend>)
                    }
                })
            })
        };
        let translator = Translator::with_loader(loader, IDLE_UNLOAD);
        translator.set_device(Device::Gpu);
        assert_eq!(
            ask_model(&translator, "first", None),
            Ok("gpu first request".into())
        );
        assert_eq!(translator.active_device(), Some((M, Device::Gpu)));

        let mut damaged = BODY.to_vec();
        damaged[0] ^= 1;
        std::fs::write(path, damaged).unwrap();
        assert_eq!(
            ask_model(&translator, "second", None),
            Err(Error::ModelDamaged)
        );
        assert_eq!(*engine_loads.lock().unwrap(), [Device::Gpu]);
        assert_eq!(translator.active_device(), None);
    }

    #[test]
    fn a_request_context_failure_retries_the_same_request_on_cpu() {
        let attempts = Arc::new(Mutex::new(Vec::new()));
        let loader: Loader = {
            let attempts = attempts.clone();
            Box::new(move |_, device, _| {
                attempts.lock().unwrap().push(device);
                Ok((Box::new(ContextFailure(device)), device))
            })
        };
        let translator = Translator::with_loader(loader, IDLE_UNLOAD);
        translator.set_device(Device::Gpu);
        capture_logs();
        let text = "text that stays out of the log";
        assert_eq!(
            ask_model(&translator, text, None),
            Ok("cpu fallback".into())
        );
        assert_eq!(*attempts.lock().unwrap(), [Device::Gpu, Device::Cpu]);
        assert_eq!(translator.active_device(), Some((M, Device::Cpu)));
        let logged = CAPTURED.lock().unwrap();
        assert!(logged.contains(
            "translation runs on the CPU, the GPU context failed: synthetic context failure"
        ));
        assert!(!logged.contains(text));
    }

    struct InferenceFailure;

    impl Backend for InferenceFailure {
        fn translate(&mut self, _: &Request, _: &CancelToken) -> Result<String, Error> {
            Err(Error::Engine("inference failed".into()))
        }
    }

    #[test]
    fn a_gpu_inference_error_does_not_retry_on_cpu() {
        let attempts = Arc::new(Mutex::new(Vec::new()));
        let loader: Loader = {
            let attempts = attempts.clone();
            Box::new(move |_, device, _| {
                attempts.lock().unwrap().push(device);
                Ok((Box::new(InferenceFailure), device))
            })
        };
        let translator = Translator::with_loader(loader, IDLE_UNLOAD);
        translator.set_device(Device::Gpu);
        assert!(matches!(
            ask_model(&translator, "a", None),
            Err(Error::Engine(_))
        ));
        assert_eq!(*attempts.lock().unwrap(), [Device::Gpu]);
    }

    #[test]
    fn cancellation_during_gpu_load_skips_the_cpu_fallback() {
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let resume = Arc::new((Mutex::new(false), Condvar::new()));
        let attempts = Arc::new(Mutex::new(Vec::new()));
        let gpu_attempts = Arc::new(AtomicUsize::new(0));
        let loader: Loader = {
            let (entered, resume, attempts, gpu_attempts) = (
                entered.clone(),
                resume.clone(),
                attempts.clone(),
                gpu_attempts.clone(),
            );
            Box::new(move |_, device, cancel| {
                load_on(device, cancel, |attempt| {
                    attempts.lock().unwrap().push(attempt);
                    if attempt == Device::Gpu {
                        if gpu_attempts.fetch_add(1, Ordering::SeqCst) > 0 {
                            return Ok(Box::new(Echo { gate: None }));
                        }
                        *entered.0.lock().unwrap() = true;
                        entered.1.notify_all();
                        let mut open = resume.0.lock().unwrap();
                        while !*open {
                            open = resume.1.wait(open).unwrap();
                        }
                        Err(Error::Engine("GPU unavailable".into()))
                    } else {
                        Ok(Box::new(Echo { gate: None }))
                    }
                })
            })
        };
        let translator = Translator::with_loader(loader, IDLE_UNLOAD);
        translator.set_device(Device::Gpu);
        let cancel = CancelToken::new();
        let result = submit_model(&translator, "a", M, cancel.clone());
        let mut started = entered.0.lock().unwrap();
        while !*started {
            started = entered.1.wait(started).unwrap();
        }
        translator.set_device(Device::Gpu);
        cancel.cancel();
        *resume.0.lock().unwrap() = true;
        resume.1.notify_all();
        assert_eq!(result.recv().unwrap(), Err(Error::Cancelled));
        assert_eq!(*attempts.lock().unwrap(), [Device::Gpu]);
        assert_eq!(ask_model(&translator, "next", None), Ok("en>next".into()));
        assert_eq!(*attempts.lock().unwrap(), [Device::Gpu, Device::Gpu]);
    }

    #[test]
    fn choosing_another_device_loads_the_model_again() {
        let memory = memory();
        let translator = Translator::with_loader(named(memory.clone(), None), IDLE_UNLOAD);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        translator.set_device(Device::Gpu);
        // Nothing happens until the next request needs the model.
        assert_eq!(translator.active_device(), Some((M, Device::Cpu)));
        assert_eq!(ask_model(&translator, "b", None), Ok("0.8b>b".into()));
        assert_eq!(translator.active_device(), Some((M, Device::Gpu)));
        translator.set_device(Device::Cpu);
        assert_eq!(ask_model(&translator, "c", None), Ok("0.8b>c".into()));
        assert_eq!(
            attempts(&memory),
            [(M, Device::Cpu), (M, Device::Gpu), (M, Device::Cpu)]
        );
        assert_eq!(memory.most_live.load(Ordering::SeqCst), 1);
    }

    /// Waits for the idle release of the model.
    fn wait_unloaded(translator: &Translator) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while translator.active_device().is_some() {
            assert!(std::time::Instant::now() < deadline, "never unloaded");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_failing_gpu_falls_back_to_the_cpu_also_after_a_reload() {
        let memory = memory();
        memory.no_gpu.store(true, Ordering::SeqCst);
        let translator =
            Translator::with_loader(named(memory.clone(), None), Duration::from_millis(20));
        translator.set_device(Device::Gpu);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        // Chosen and running are told apart.
        assert_eq!(translator.device(), Device::Gpu);
        assert_eq!(attempts(&memory), [(M, Device::Gpu), (M, Device::Cpu)]);
        // Released when idle and loaded again on the CPU, without trying the
        // GPU anew.
        wait_unloaded(&translator);
        assert_eq!(ask_model(&translator, "b", None), Ok("0.8b>b".into()));
        assert_eq!(
            attempts(&memory),
            [(M, Device::Gpu), (M, Device::Cpu), (M, Device::Cpu)]
        );
        // Choosing the GPU again tries it again, here with success.
        memory.no_gpu.store(false, Ordering::SeqCst);
        translator.set_device(Device::Gpu);
        assert_eq!(ask_model(&translator, "c", None), Ok("0.8b>c".into()));
        assert_eq!(translator.active_device(), Some((M, Device::Gpu)));
        assert_eq!(memory.most_live.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_gpu_fallback_is_kept_per_model() {
        let memory = memory();
        memory.no_gpu.store(true, Ordering::SeqCst);
        let translator = Translator::with_loader(named(memory.clone(), None), IDLE_UNLOAD);
        translator.set_device(Device::Gpu);
        assert_eq!(ask_model(&translator, "a", None), Ok("0.8b>a".into()));
        // Another model may fit the GPU where this one did not.
        memory.no_gpu.store(false, Ordering::SeqCst);
        let two = Some(ModelId::Plamo2b);
        assert_eq!(ask_model(&translator, "b", two), Ok("2b>b".into()));
        assert_eq!(
            translator.active_device(),
            Some((ModelId::Plamo2b, Device::Gpu))
        );
    }

    #[test]
    fn only_engine_errors_fall_back() {
        let tried = Mutex::new(Vec::new());
        let result = load_on(Device::Gpu, &CancelToken::new(), |device| {
            tried.lock().unwrap().push(device);
            Err(Error::Cancelled)
        });
        assert!(matches!(result, Err(Error::Cancelled)));
        assert_eq!(*tried.lock().unwrap(), [Device::Gpu]);
        // A CPU that fails has nothing to fall back to.
        let result = load_on(Device::Cpu, &CancelToken::new(), |device| {
            tried.lock().unwrap().push(device);
            Err(Error::Engine("broken".into()))
        });
        assert!(matches!(result, Err(Error::Engine(_))));
        assert_eq!(*tried.lock().unwrap(), [Device::Gpu, Device::Cpu]);
    }

    #[test]
    fn a_model_that_is_not_downloaded_is_refused_at_once() {
        let directory = tempfile::tempdir().unwrap();
        let translator = Translator::new(directory.path());
        let refused = translator.submit(request("a"), CancelToken::new(), |_| {});
        // No engine in this build, or no file: either way nothing is queued.
        assert!(matches!(refused, Err(Error::Unavailable | Error::NoModel)));
    }
}
