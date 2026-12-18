// SPDX-License-Identifier: GPL-3.0-only
//! This program's end of the translation daemon `cayenslated` (D125): where
//! it is, whether this install has it, and the one client every use shares.
//! The model is loaded there, never in the app or `cayenslate`.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use cayenchat_translate::daemon::Client;
use cayenchat_translate::{ModelId, Translator};

#[cfg(not(test))]
pub(crate) use installed::{available, daemon};
#[cfg(test)]
pub(crate) use testing::{available, daemon, set_available, set_daemon, set_release_results};

/// The daemon's client and the directory of the models it reads.
pub(crate) type Daemon = (Arc<Client>, PathBuf);

/// A translator that asks the daemon; `None` without one.
pub(crate) fn translator() -> Option<Translator> {
    daemon().map(|(client, models)| Translator::daemon(client, models))
}

/// [`translator`] for the command line, whose model and device are the
/// daemon's settings unless the request names them (D131).
pub(crate) fn command_translator() -> Option<Translator> {
    daemon().map(|(client, models)| Translator::daemon_defaults(client, models))
}

/// Makes the daemon let go of `model`, whose file is going away, then calls
/// `done` with whether it has: false when it refused or could not be asked,
/// and may still hold the file. The wait is on a thread of its own; without a
/// daemon `done` runs at once. When the thread cannot be started `done` is
/// dropped uncalled, and the model was not let go.
pub(crate) fn release(model: ModelId, done: impl FnOnce(bool) + Send + 'static) {
    #[cfg(test)]
    if let Some(released) = testing::release_result(model) {
        done(released);
        return;
    }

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

#[cfg(not(test))]
mod installed {
    use std::path::PathBuf;
    use std::sync::{Arc, OnceLock};

    use cayenchat_translate::daemon::Client;

    use super::Daemon;

    /// The daemon's executable: beside this one, wherever a link to this one
    /// is (the `cayenslate` of macOS).
    fn program() -> Option<&'static PathBuf> {
        static PROGRAM: OnceLock<Option<PathBuf>> = OnceLock::new();
        PROGRAM
            .get_or_init(|| {
                let executable = std::env::current_exe().ok()?;
                // Not on Windows, where it would make a `\\?\` path.
                #[cfg(unix)]
                let executable = executable.canonicalize().unwrap_or(executable);
                let program = executable
                    .parent()?
                    .join(format!("cayenslated{}", std::env::consts::EXE_SUFFIX));
                program.is_file().then_some(program)
            })
            .as_ref()
    }

    /// Whether this install can translate with a local model: it has the
    /// daemon.
    pub(crate) fn available() -> bool {
        program().is_some()
    }

    /// This user's daemon; `None` without its executable or the directories it
    /// needs.
    pub(crate) fn daemon() -> Option<Daemon> {
        static DAEMON: OnceLock<Option<Daemon>> = OnceLock::new();
        DAEMON
            .get_or_init(|| {
                let program = program()?;
                let endpoint = cayenchat_storage::translation_daemon_path()
                    .inspect_err(|error| log::warn!("translation daemon: {error}"))
                    .ok()?;
                let models = cayenchat_storage::translation_model_directory().ok()?;
                let client = Client::new(endpoint, program, &models);
                Some((Arc::new(client), models))
            })
            .clone()
    }
}

/// A test never reaches the user's daemon or models: it says whether there is
/// a daemon, and gives its own if it needs one. Per thread, as each test is.
#[cfg(test)]
mod testing {
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, VecDeque};

    use super::Daemon;
    use cayenchat_translate::ModelId;

    thread_local! {
        static AVAILABLE: Cell<bool> = const { Cell::new(true) };
        static DAEMON: RefCell<Option<Daemon>> = const { RefCell::new(None) };
        static RELEASE_RESULTS: RefCell<HashMap<ModelId, VecDeque<bool>>> = RefCell::default();
    }

    pub(crate) fn available() -> bool {
        AVAILABLE.get()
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

    /// Supplies the next results of releasing `model` in a test.
    pub(crate) fn set_release_results(model: ModelId, results: Vec<bool>) {
        RELEASE_RESULTS.with_borrow_mut(|all| {
            if results.is_empty() {
                all.remove(&model);
            } else {
                all.insert(model, results.into());
            }
        });
    }

    pub(super) fn release_result(model: ModelId) -> Option<bool> {
        RELEASE_RESULTS.with_borrow_mut(|all| {
            let results = all.get_mut(&model)?;
            let result = results.pop_front();
            if results.is_empty() {
                all.remove(&model);
            }
            result
        })
    }
}
