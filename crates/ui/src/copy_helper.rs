// SPDX-License-Identifier: GPL-3.0-only
//! The copy-twice helper (#1179, experimental; macOS and Windows).
//!
//! `cayenchat copy-helper` is a small process of its own, started by the
//! running app while the translation and the helper's switch are on. It
//! watches the system clipboard for changes (macOS's change count, Windows'
//! clipboard update message), never the keyboard, so no accessibility or
//! input-monitoring permission is asked for. When the same text is copied
//! twice within [`INTERVAL`], it hands that text to the running app over the
//! translation socket, which opens the translation window with it. It loads no
//! model and starts no window, and does nothing when the app is not running.
//!
//! What it reads: the text of the clipboard at each change (when it is within
//! the app's limit and not marked secret), to tell a repeated copy from two
//! different ones, and only as a hash held until the next change (the text
//! itself is dropped at once). A copy that may have gone by unseen, or that
//! changed while it was read, is not paired with the next one. The text of a repeated copy is the one
//! thing it passes on. Nothing is stored, logged or printed, and clipboard
//! content that the copying program marks as secret (password managers) is not
//! looked at.

use std::hash::{BuildHasher, RandomState};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use cayenchat_translate::{MAX_INPUT_BYTES, Request, ipc};

use crate::cli::Defaults;

#[cfg(target_os = "macos")]
#[path = "copy_helper/macos.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "copy_helper/windows.rs"]
mod platform;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    //! No clipboard watcher on this system (Linux: Wayland does not let a
    //! program look at another's clipboard; use `cayenslate --panel`).
    use super::{Event, Source};

    pub(super) fn source() -> Result<impl Source, String> {
        Err::<Never, _>("the copy helper is only available on macOS and Windows".to_owned())
    }

    pub(super) enum Never {}

    impl Source for Never {
        fn next_copy(&mut self) -> Option<Event> {
            match *self {}
        }
    }
}

/// How close two copies of the same text must be to count as a double copy.
pub const INTERVAL: Duration = Duration::from_millis(500);

/// The argument that makes the helper end when its standard input does, which
/// is when the app that started it goes away.
const EXIT_WITH_STDIN: &str = "--exit-with-stdin";

/// What the watcher learns about the clipboard.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(crate) enum Event {
    /// Something was copied. `generation` is the clipboard's own count of its
    /// changes at the moment `text` was read (the text belongs to exactly
    /// that one); `at` is when the copy was noticed, not when it was read.
    /// `text` is `None` when there is none, when the program that copied it
    /// marked it as secret, or when it is over the limit (nothing of such a
    /// text is copied over).
    Copied {
        generation: u64,
        at: Instant,
        text: Option<String>,
    },
    /// A copy may have gone by unseen, or what was read is not the copy that
    /// was noticed (it changed meanwhile). No pair can be drawn across this.
    Lost,
}

/// The clipboard as the watcher sees it.
pub(crate) trait Source {
    /// Waits until the clipboard changed and reports it. `None` when the
    /// watching is over.
    fn next_copy(&mut self) -> Option<Event>;
}

/// Tells a double copy from single ones: the same text copied again within
/// [`INTERVAL`] of the previous copy.
pub(crate) struct DoubleCopy {
    hasher: RandomState,
    previous: Option<(Instant, u64)>,
    /// The clipboard generation of the last copy seen.
    generation: Option<u64>,
}

impl DoubleCopy {
    pub(crate) fn new() -> Self {
        Self {
            hasher: RandomState::new(),
            previous: None,
            generation: None,
        }
    }

    /// Something may have been copied unseen: the next copy starts a pair.
    pub(crate) fn lost(&mut self) {
        self.previous = None;
        self.generation = None;
    }

    /// A copy of clipboard `generation` happened at `now`. True when it is the
    /// second of a double copy. A copy with no usable text (`None`) breaks
    /// the sequence; so does a double copy, so a third copy right after
    /// starts over. A generation seen already is the same copy told twice
    /// (programs make more than one notification), and is not a new one.
    pub(crate) fn copied(&mut self, now: Instant, generation: u64, text: Option<&str>) -> bool {
        if self.generation == Some(generation) {
            return false;
        }
        self.generation = Some(generation);
        let Some(text) = text.filter(|text| usable(text)) else {
            self.previous = None;
            return false;
        };
        // Only the hash is kept; the key is random for this process.
        let hash = self.hasher.hash_one(text);
        let double = self
            .previous
            .is_some_and(|(at, before)| before == hash && now.duration_since(at) <= INTERVAL);
        self.previous = if double { None } else { Some((now, hash)) };
        double
    }
}

/// Text the app would translate: not blank, and not over its limit.
fn usable(text: &str) -> bool {
    text.len() <= MAX_INPUT_BYTES && !text.trim().is_empty()
}

/// Watches `source` and calls `fire` with the text of each double copy.
pub(crate) fn watch(source: &mut impl Source, mut fire: impl FnMut(String)) {
    let mut detector = DoubleCopy::new();
    while let Some(event) = source.next_copy() {
        match event {
            Event::Copied {
                generation,
                at,
                text,
            } => {
                if detector.copied(at, generation, text.as_deref())
                    && let Some(text) = text
                {
                    fire(text);
                }
            }
            Event::Lost => detector.lost(),
        }
    }
}

/// Hands `text` to the running app. Nothing happens when it is not running,
/// the translation is off or the model is missing: the helper says nothing.
fn open_panel(text: String) {
    let Ok(path) = cayenchat_storage::translation_ipc_path() else {
        return;
    };
    // The same language on both sides is the window's to handle (it shows
    // the original as it is).
    let defaults = Defaults::from_settings();
    let request = Request {
        text,
        source: Some(defaults.from),
        target: Some(defaults.to),
    };
    let _ = ipc::open_panel(&path, &request);
}

/// The process entry of `cayenchat copy-helper`; the result is the exit
/// status.
pub fn main(args: &[std::ffi::OsString]) -> i32 {
    let mut stdin_ends_it = false;
    for arg in args {
        if arg == EXIT_WITH_STDIN {
            stdin_ends_it = true;
        } else {
            eprintln!("cayenchat copy-helper: unknown argument {arg:?}");
            return 2;
        }
    }
    // The clipboard is watched only for the app that started the helper and
    // only while it lives: run by hand, the helper would read copies with no
    // setting allowing it.
    if !stdin_ends_it {
        eprintln!("cayenchat copy-helper: only the app starts it ({EXIT_WITH_STDIN})");
        return 2;
    }
    let mut source = match platform::source() {
        Ok(source) => source,
        Err(message) => {
            eprintln!("cayenchat copy-helper: {message}");
            return 1;
        }
    };
    std::thread::spawn(|| {
        let mut sink = [0u8; 64];
        let mut stdin = std::io::stdin();
        while stdin.read(&mut sink).is_ok_and(|read| read > 0) {}
        std::process::exit(0);
    });
    watch(&mut source, open_panel);
    0
}

/// The running helper, owned by the chat window. Dropping it ends it.
pub(crate) struct Helper(Child);

impl Helper {
    /// Starts the helper where this system has one.
    pub(crate) fn start() -> Option<Self> {
        if !cfg!(any(target_os = "macos", target_os = "windows")) || cfg!(test) {
            return None;
        }
        let executable = std::env::current_exe().ok()?;
        let mut command = Command::new(executable);
        // A test build keeps its settings and socket in a directory of its
        // own: the helper must look in the same one.
        #[cfg(feature = "test-build")]
        if let Ok(directory) = cayenchat_storage::test_build_directory() {
            command.env("CAYENCHAT_TEST_DIR", directory);
        }
        match command
            .arg("copy-helper")
            .arg(EXIT_WITH_STDIN)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => Some(Self(child)),
            Err(error) => {
                log::warn!("could not start the copy helper: {error}");
                None
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        // Its standard input closes with the child handle, which also ends it;
        // the kill is for a helper that is not reading it.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests;
