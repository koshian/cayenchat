// SPDX-License-Identifier: MPL-2.0
//! When the daemon gives up on work that does not return (#1977). The end of
//! the process is replaced by a note; `crates/cayenslated` ends a real one.

use std::sync::mpsc::Receiver;

use super::*;
use crate::worker::{Backend, Loader};

/// Short, but far longer than a request that returns takes.
const LIMIT: Duration = Duration::from_millis(500);

/// A stall that only notes itself.
fn noted() -> (Stall, Receiver<()>) {
    let (note, noted) = mpsc::channel();
    let stall = Stall {
        after: LIMIT,
        stalled: Arc::new(move || {
            let _ = note.send(());
        }),
    };
    (stall, noted)
}

fn watched(translator: Translator, idle: Duration) -> (Running, Receiver<()>) {
    let (stall, noted) = noted();
    let (credentials, opener) = memory();
    let daemon = run_with_source(
        translator,
        idle,
        stall,
        credentials,
        opener,
        Source::official(),
    );
    (daemon, noted)
}

fn expect_stall(noted: &Receiver<()>) {
    noted
        .recv_timeout(Duration::from_secs(20))
        .expect("no stall");
}

fn expect_none(noted: &Receiver<()>) {
    assert!(noted.recv_timeout(LIMIT * 3).is_err(), "stalled");
}

/// A client asking for `wait`, which the engine is running when this returns.
fn waiting(
    daemon: &Running,
    seen: &Seen,
) -> (CancelToken, thread::JoinHandle<Result<Translation, Error>>) {
    let client = daemon.client();
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let asked = thread::spawn(move || client.translate(&request("wait"), Device::Cpu, &token));
    until(|| seen.waiting.load(Ordering::SeqCst) == 1);
    (cancel, asked)
}

#[test]
fn a_request_of_a_client_that_left_and_does_not_return_is_a_stall() {
    let open = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen::default());
    let (daemon, noted) = watched(gated(open.clone(), seen.clone()), KEPT);
    let (cancel, asked) = waiting(&daemon, &seen);
    cancel.cancel();
    assert_eq!(asked.join().unwrap(), Err(Error::Cancelled));
    expect_stall(&noted);
    open.store(true, Ordering::SeqCst);
}

#[test]
fn a_released_request_that_does_not_return_is_a_stall() {
    let open = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen::default());
    let (daemon, noted) = watched(gated(open.clone(), seen.clone()), KEPT);
    let (_cancel, asked) = waiting(&daemon, &seen);
    let client = daemon.client();
    let released = thread::spawn(move || client.release(ModelId::default()));
    // The client still waits, but its request is not wanted any more.
    expect_stall(&noted);
    open.store(true, Ordering::SeqCst);
    released.join().unwrap().unwrap();
    let _ = asked.join().unwrap();
}

#[test]
fn a_request_that_is_waited_for_is_not_timed() {
    let open = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen::default());
    let (daemon, noted) = watched(gated(open.clone(), seen.clone()), KEPT);
    let (_cancel, asked) = waiting(&daemon, &seen);
    // Another client that gives up while queued behind it changes nothing.
    let client = daemon.client();
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let queued = thread::spawn(move || client.translate(&request("a"), Device::Cpu, &token));
    thread::sleep(Duration::from_millis(100));
    cancel.cancel();
    assert_eq!(queued.join().unwrap(), Err(Error::Cancelled));
    expect_none(&noted);
    open.store(true, Ordering::SeqCst);
    assert_eq!(asked.join().unwrap().unwrap().text, "WAIT");
}

#[test]
fn a_cancelled_request_that_returns_in_time_is_not_a_stall() {
    let seen = Arc::new(Seen::default());
    let (daemon, noted) = watched(upper(seen.clone()), KEPT);
    let (cancel, asked) = waiting(&daemon, &seen);
    cancel.cancel();
    assert_eq!(asked.join().unwrap(), Err(Error::Cancelled));
    expect_none(&noted);
}

/// A model that cannot be dropped until `open` is set.
struct Stuck {
    open: Arc<AtomicBool>,
    /// Set when the drop began.
    dropping: Arc<AtomicBool>,
}

impl Backend for Stuck {
    fn translate(&mut self, request: &Request, _: &CancelToken) -> Result<String, Error> {
        Ok(request.text.clone())
    }
}

impl Drop for Stuck {
    fn drop(&mut self) {
        self.dropping.store(true, Ordering::SeqCst);
        while !self.open.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn undroppable(
    open: Arc<AtomicBool>,
    dropping: Arc<AtomicBool>,
    unload_after: Duration,
) -> Translator {
    let loader: Loader = Box::new(move |_, device, _| {
        let stuck = Stuck {
            open: open.clone(),
            dropping: dropping.clone(),
        };
        Ok((Box::new(stuck) as Box<dyn Backend>, device))
    });
    Translator::with_loader(loader, unload_after)
}

#[test]
fn a_released_model_that_cannot_be_dropped_is_a_stall() {
    let open = Arc::new(AtomicBool::new(false));
    let (daemon, noted) = watched(undroppable(open.clone(), Arc::default(), KEPT), KEPT);
    ask(&daemon.client(), "a").unwrap();
    expect_none(&noted);
    let client = daemon.client();
    let released = thread::spawn(move || client.release(ModelId::default()));
    expect_stall(&noted);
    open.store(true, Ordering::SeqCst);
    released.join().unwrap().unwrap();
}

#[test]
fn an_idle_model_that_cannot_be_dropped_is_a_stall_also_when_released() {
    let open = Arc::new(AtomicBool::new(false));
    let dropping = Arc::new(AtomicBool::new(false));
    let translator = undroppable(open.clone(), dropping.clone(), Duration::from_millis(50));
    let (daemon, noted) = watched(translator, KEPT);
    ask(&daemon.client(), "a").unwrap();
    until(|| dropping.load(Ordering::SeqCst));
    // The worker cannot take this up: it only queues.
    let client = daemon.client();
    let released = thread::spawn(move || client.release(ModelId::default()));
    expect_stall(&noted);
    open.store(true, Ordering::SeqCst);
    released.join().unwrap().unwrap();
}

#[test]
fn an_idle_model_that_is_dropped_in_time_is_not_a_stall() {
    let dropping = Arc::new(AtomicBool::new(false));
    let open = Arc::new(AtomicBool::new(true));
    let translator = undroppable(open, dropping.clone(), Duration::from_millis(50));
    let (daemon, noted) = watched(translator, KEPT);
    ask(&daemon.client(), "a").unwrap();
    until(|| dropping.load(Ordering::SeqCst));
    expect_none(&noted);
}

#[test]
fn an_idle_exit_that_cannot_let_go_of_the_model_is_a_stall() {
    let open = Arc::new(AtomicBool::new(false));
    // The engine is stuck unloading, so the release at the idle exit is never
    // taken up.
    let translator = undroppable(open.clone(), Arc::default(), Duration::from_millis(50));
    let (daemon, noted) = watched(translator, SHORT);
    ask(&daemon.client(), "a").unwrap();
    expect_stall(&noted);
    assert!(daemon.ended.try_recv().is_err());
    open.store(true, Ordering::SeqCst);
    daemon
        .ended
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .unwrap();
}
