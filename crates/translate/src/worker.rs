// SPDX-License-Identifier: MPL-2.0
//! The background worker: one thread, one request at a time, a bounded queue.
//!
//! The thread starts with the first request and ends when the [`Translator`]
//! is dropped. It loads the model when a request needs it and drops it after
//! [`IDLE_UNLOAD`] without one, so a model nobody uses holds no memory.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use crate::model::ModelStore;
use crate::{CancelToken, Error, IDLE_UNLOAD, MAX_QUEUED, Request, prompt};

/// A loaded model that can translate. Dropped when it has been idle.
pub(crate) trait Backend {
    fn translate(&mut self, request: &Request, cancel: &CancelToken) -> Result<String, Error>;
}

type Loader = Box<dyn Fn() -> Result<Box<dyn Backend>, Error> + Send>;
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
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}

/// Translates in the background. Cheap to create: nothing runs and nothing is
/// loaded until the first request.
pub struct Translator {
    shared: Arc<Shared>,
    store: Option<ModelStore>,
    // Taken by the thread when it starts.
    loader: Mutex<Option<(Loader, Duration)>>,
}

impl Translator {
    /// A translator for the model in `store`, with the llama.cpp engine when
    /// this build has one.
    pub fn new(store: ModelStore) -> Self {
        let path = store.path();
        let loader: Loader = Box::new(move || crate::engine_loader(&path));
        Self::build(Some(store), loader, IDLE_UNLOAD)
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
        let loader: Loader = Box::new(move || Ok(Box::new(Function(translate.clone()))));
        Self::build(None, loader, IDLE_UNLOAD)
    }

    #[cfg(test)]
    fn with_loader(loader: Loader, idle: Duration) -> Self {
        Self::build(None, loader, idle)
    }

    fn build(store: Option<ModelStore>, loader: Loader, idle: Duration) -> Self {
        Self {
            shared: Arc::new(Shared {
                queue: Mutex::default(),
                wake: Condvar::new(),
            }),
            store,
            loader: Mutex::new(Some((loader, idle))),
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
        if !crate::engine_available() && self.store.is_some() {
            return Err(Error::Unavailable);
        }
        if self
            .store
            .as_ref()
            .is_some_and(|store| !store.is_installed())
        {
            return Err(Error::NoModel);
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
            let (loader, idle) = self.loader.lock().unwrap().take().expect("started once");
            let shared = self.shared.clone();
            let spawned = thread::Builder::new()
                .name("translate".into())
                .spawn(move || run(&shared, loader, idle));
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
        // The requests still waiting are told, so no caller waits for ever.
        let waiting: Vec<_> = queue.jobs.drain(..).collect();
        drop(queue);
        self.shared.wake.notify_one();
        for job in waiting {
            (job.done)(Err(Error::Cancelled));
        }
    }
}

fn run(shared: &Shared, loader: Loader, idle: Duration) {
    let mut backend: Option<Box<dyn Backend>> = None;
    loop {
        let job = {
            let mut queue = shared.queue.lock().unwrap();
            loop {
                if queue.closed {
                    return;
                }
                if let Some(job) = queue.jobs.pop_front() {
                    break job;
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
        let result = if job.cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            translate(&mut backend, &loader, &job)
        };
        (job.done)(result);
    }
}

fn translate(
    backend: &mut Option<Box<dyn Backend>>,
    loader: &Loader,
    job: &Job,
) -> Result<String, Error> {
    if backend.is_none() {
        *backend = Some(loader()?);
    }
    let loaded = backend.as_mut().expect("loaded above");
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
        }
    }

    fn echo(loads: Arc<AtomicUsize>, gate: Option<Arc<(Mutex<bool>, Condvar)>>) -> Loader {
        Box::new(move || {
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
}
