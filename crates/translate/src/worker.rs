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

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use crate::model::{ModelId, ModelStore};
use crate::{CancelToken, Error, IDLE_UNLOAD, MAX_QUEUED, Request, prompt};

/// A loaded model that can translate. Dropped when it has been idle.
pub(crate) trait Backend {
    fn translate(&mut self, request: &Request, cancel: &CancelToken) -> Result<String, Error>;
}

type Loader = Box<dyn Fn(ModelId, &CancelToken) -> Result<Box<dyn Backend>, Error> + Send>;
type Done = Box<dyn FnOnce(Result<String, Error>) + Send>;

struct Job {
    request: Request,
    cancel: CancelToken,
    done: Done,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    closed: bool,
    started: bool,
    /// The model and the token of the request the thread is running.
    running: Option<(ModelId, CancelToken)>,
    /// Models whose files are going away: the thread drops them if loaded.
    /// Each with what to call once the thread has let go of it.
    release: Vec<(ModelId, Box<dyn FnOnce() + Send>)>,
}

/// The one place in memory for a model, for the whole process. A worker that
/// has a model loaded holds it; another worker (the next `Translator`, made
/// after the old one was dropped while its last request still ran) waits for
/// it before it loads, so two models are never in memory together however
/// the translators come and go (#1189).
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
}

struct SlotGuard(&'static Slot);

impl Drop for SlotGuard {
    fn drop(&mut self) {
        *self.0.taken.lock().unwrap() = false;
        self.0.freed.notify_one();
    }
}

static SLOT: Slot = Slot::new();

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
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
    /// holds no model (an external server, [`Translator::external`]): every
    /// request goes to it whatever model it names, and releasing a model
    /// touches none of them.
    slot: Option<&'static Slot>,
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
            Box::new(move |model, cancel| {
                // Before the file is opened: a model the machine cannot hold
                // is refused without loading anything.
                crate::memory::check(model)?;
                // The size alone is not enough (#1205): the content must be
                // the pinned file's before llama.cpp's GGUF parser sees it.
                let store = ModelStore::for_model(&directory, model);
                store.verify(cancel)?;
                crate::engine_loader(&store.path())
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
        let loader: Loader = Box::new(move |_, _| Ok(Box::new(Function(translate.clone()))));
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
        let loader: Loader = Box::new(move |_, cancel| {
            connect(cancel).map(|backend| Box::new(backend) as Box<dyn Backend>)
        });
        Self::build(None, loader, IDLE_UNLOAD, None)
    }

    #[cfg(test)]
    fn with_loader(loader: Loader, idle: Duration) -> Self {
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
            }),
            directory,
            loader: Arc::new(Mutex::new(Some((loader, idle)))),
            slot,
            spawn: spawn_thread,
        }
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
        if self.slot.is_none() {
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
        mut request: Request,
        cancel: CancelToken,
        done: impl FnOnce(Result<String, Error>) + Send + 'static,
    ) -> Result<(), Error> {
        if self.slot.is_none() {
            // One server for every use: a model named by a use must not make
            // the worker drop and connect the backend again.
            request.model = None;
        }
        if let Some(directory) = &self.directory {
            if !crate::engine_available() {
                return Err(Error::Unavailable);
            }
            let model = request.model.unwrap_or_default();
            if !ModelStore::for_model(directory, model).is_installed() {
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
            done: Box::new(done),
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
        let (job, released) = {
            let mut queue = shared.queue.lock().unwrap();
            loop {
                if queue.closed {
                    return;
                }
                if !queue.release.is_empty() {
                    break (None, std::mem::take(&mut queue.release));
                }
                if let Some(job) = queue.jobs.pop_front() {
                    queue.running =
                        Some((job.request.model.unwrap_or_default(), job.cancel.clone()));
                    break (Some(job), Vec::new());
                }
                if backend.is_none() {
                    queue = shared.wake.wait(queue).unwrap();
                } else {
                    let (next, timeout) = shared.wake.wait_timeout(queue, idle).unwrap();
                    queue = next;
                    if timeout.timed_out() && queue.jobs.is_empty() {
                        backend = None;
                    }
                }
            }
        };
        if backend
            .as_ref()
            .is_some_and(|loaded| released.iter().any(|(model, _)| *model == loaded.model))
        {
            backend = None;
        }
        for (_, done) in released {
            done();
        }
        let Some(job) = job else { continue };
        let result = if job.cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            translate(&mut backend, &loader, &job, slot)
        };
        shared.queue.lock().unwrap().running = None;
        (job.done)(result);
    }
}

/// The model in memory and which one it is.
struct Loaded {
    model: ModelId,
    backend: Box<dyn Backend>,
    // Last, so the place is free again only once the model is dropped.
    _slot: Option<SlotGuard>,
}

fn translate(
    backend: &mut Option<Loaded>,
    loader: &Loader,
    job: &Job,
    slot: Option<&'static Slot>,
) -> Result<String, Error> {
    let model = job.request.model.unwrap_or_default();
    if backend.as_ref().is_some_and(|loaded| loaded.model != model) {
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
        let loaded = catch_unwind(AssertUnwindSafe(|| loader(model, &job.cancel)))
            .unwrap_or_else(|_| Err(Error::Engine("the engine stopped unexpectedly".into())))?;
        *backend = Some(Loaded {
            model,
            backend: loaded,
            _slot: slot,
        });
    }
    let loaded = &mut backend.as_mut().expect("loaded above").backend;
    // A panic in the engine must not take the worker, and with it every later
    // request, down; the model is dropped and loaded again next time.
    match catch_unwind(AssertUnwindSafe(|| {
        loaded.translate(&job.request, &job.cancel)
    })) {
        // The one place every translation passes (received messages,
        // translate and send, the window): character references the model
        // wrote become plain text, once (#1175).
        Ok(result) => result.map(|text| crate::entities::decode(&text)),
        Err(_) => {
            *backend = None;
            Err(Error::Engine("the engine stopped unexpectedly".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use super::*;
    use crate::Language;
    use crate::model::ModelId;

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
        Box::new(move |_, _| {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Echo { gate: gate.clone() }))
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
        thread::sleep(Duration::from_millis(150));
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
            Box::new(move |_, _| {
                if loads.fetch_add(1, Ordering::SeqCst) == 0 {
                    panic!("load failed badly");
                }
                Ok(Box::new(Echo { gate: None }))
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
    /// memory at once, and a backend that says which model answered.
    struct Memory {
        loaded: Mutex<Vec<ModelId>>,
        live: AtomicUsize,
        most_live: AtomicUsize,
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
        Box::new(move |model, _| {
            if fail == Some(model) {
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
    }

    fn memory() -> Arc<Memory> {
        Arc::new(Memory {
            loaded: Mutex::default(),
            live: AtomicUsize::new(0),
            most_live: AtomicUsize::new(0),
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
            Box::new(move |model, cancel| {
                let backend = inner(model, cancel)?;
                drop(backend);
                // `named` counted one live model; hand out a gated one that
                // counts the same way.
                memory.live.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(Gated {
                    inner: Named {
                        model,
                        memory: memory.clone(),
                    },
                    gate: gate.clone(),
                }))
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

    #[test]
    fn a_model_that_is_not_downloaded_is_refused_at_once() {
        let directory = tempfile::tempdir().unwrap();
        let translator = Translator::new(directory.path());
        let refused = translator.submit(request("a"), CancelToken::new(), |_| {});
        // No engine in this build, or no file: either way nothing is queued.
        assert!(matches!(refused, Err(Error::Unavailable | Error::NoModel)));
    }
}
