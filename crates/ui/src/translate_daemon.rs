// SPDX-License-Identifier: GPL-3.0-only
//! This program's end of the translation daemon `cayenslated` (D125): where
//! it is, whether this install has it, and the one client every use shares.
//! The model is loaded there, never in the app or `cayenslate`.

use std::thread;

use cayenchat_translate::{ModelId, Translator};

#[cfg(not(test))]
pub(crate) use cayenchat_translate::daemon::installed::{available, daemon, missing_report};
#[cfg(test)]
pub(crate) use testing::{
    available, daemon, missing_report, models, set_available, set_daemon, set_models,
};

/// The daemon's end of the model files (D131): it gets, checks and removes
/// them. `None` without a daemon.
#[cfg(not(test))]
pub(crate) fn models() -> Option<std::sync::Arc<dyn cayenchat_translate_ui::models::Service>> {
    daemon().map(|(client, _)| client as _)
}

/// A translator that asks the daemon; `None` without one. The device, and
/// the model a request does not name, are the daemon's settings, which both
/// products change (D131).
pub(crate) fn translator() -> Option<Translator> {
    daemon().map(|(client, models)| Translator::daemon_defaults(client, models))
}

/// Tells the daemon that the app is quitting, so that one with nothing else to
/// do exits now (`Client::leave`: it starts none and returns quickly).
pub(crate) fn leave() {
    if let Some((client, _)) = daemon() {
        client.leave();
    }
}

/// Makes the daemon let go of `model`, whose file is going away, then calls
/// `done` with whether it has: false when it refused or could not be asked,
/// and may still hold the file. The wait is on a thread of its own; without a
/// daemon `done` runs at once. When the thread cannot be started `done` is
/// dropped uncalled, and the model was not let go.
pub(crate) fn release(model: ModelId, done: impl FnOnce(bool) + Send + 'static) {
    let Some((client, _)) = daemon() else {
        done(true);
        return;
    };
    let spawned = thread::Builder::new()
        .name("translate-release".into())
        .spawn(move || {
            let released = client.release(model);
            if let Err(error) = &released {
                log::warn!("translation daemon: {error}");
            }
            done(released.is_ok());
        });
    if let Err(error) = spawned {
        log::warn!("could not release the translation model: {error}");
    }
}

/// A test never reaches the user's daemon or models: it says whether there is
/// a daemon, and gives its own if it needs one. Per thread, as each test is.
#[cfg(test)]
mod testing {
    use std::cell::{Cell, RefCell};
    use std::sync::Arc;

    use cayenchat_translate::daemon::installed::Daemon;
    use cayenchat_translate_ui::models::Service;

    thread_local! {
        static MODELS: RefCell<Option<Arc<dyn Service>>> = const { RefCell::new(None) };
        static AVAILABLE: Cell<bool> = const { Cell::new(true) };
        static DAEMON: RefCell<Option<Daemon>> = const { RefCell::new(None) };
    }

    pub(crate) fn available() -> bool {
        AVAILABLE.get()
    }

    pub(crate) fn missing_report() -> Option<String> {
        (!AVAILABLE.get()).then(|| "cayenslated not found".to_owned())
    }

    /// The stand-in for the daemon's model files in the running test.
    pub(crate) fn models() -> Option<Arc<dyn Service>> {
        MODELS.with_borrow(Clone::clone)
    }

    pub(crate) fn set_models(models: Option<Arc<dyn Service>>) {
        MODELS.set(models);
    }

    pub(crate) fn set_available(available: bool) {
        AVAILABLE.set(available);
    }

    pub(crate) fn daemon() -> Option<Daemon> {
        DAEMON.with_borrow(Clone::clone)
    }

    pub(crate) fn set_daemon(daemon: Option<Daemon>) {
        DAEMON.set(daemon);
    }
}
