// SPDX-License-Identifier: GPL-3.0-only
//! The copy-twice helper (#1179, experimental; macOS and Windows).
//!
//! `cayenchat copy-helper` is a small process of its own, started by the
//! running app while the translation and the helper's switch are on. It
//! watches the system clipboard for changes (macOS's change count, Windows'
//! clipboard update message), never the keyboard, so no accessibility or
//! input-monitoring permission is asked for. When the clipboard changes twice
//! within [`INTERVAL`], it hands the text then on it to the running app over
//! the translation socket, which opens the translation window with it. It
//! loads no model and starts no window, and does nothing when the app is not
//! running.
//!
//! What it reads: nothing, until the clipboard has changed twice within
//! [`INTERVAL`]. A single copy, or two copies further apart, is never looked
//! at (the detection uses only the count of changes). At the second change the
//! text is read once, and only if it is within the app's limit and not marked
//! secret by the copying program (password managers); it is passed on to the
//! app and nothing else. Nothing is stored, logged or printed.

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
        fn next_change(&mut self) -> Option<Event> {
            match *self {}
        }

        fn read(&mut self) -> Option<String> {
            match *self {}
        }
    }
}

/// How close two changes of the clipboard must be to count as a double copy.
pub const INTERVAL: Duration = Duration::from_millis(500);

/// The argument that makes the helper end when its standard input does, which
/// is when the app that started it goes away.
const EXIT_WITH_STDIN: &str = "--exit-with-stdin";

/// The clipboard as the watcher sees it.
pub(crate) trait Source {
    /// Waits for the next change of the clipboard and says when it was (one
    /// report for each change). `None` when the watching is over. Looks at no
    /// content.
    fn next_change(&mut self) -> Option<Event>;

    /// The text on the clipboard now, if it is still the one of the last
    /// reported change: `None` when there is none, when the program that
    /// copied it marked it as secret, when it is over the limit or when it
    /// changed again. Called only at a double copy.
    fn read(&mut self) -> Option<String>;
}

/// What a [`Source`] reports.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(crate) enum Event {
    /// The clipboard changed once, at some time between these two (a source
    /// that sees the exact time gives it twice; a poll gives its two looks).
    Changed(Instant, Instant),
    /// Changes that cannot be told apart or timed (a backlog, a late look):
    /// no pair is made across it.
    Unknown,
}

/// Tells a double copy from single ones: two changes of the clipboard within
/// [`INTERVAL`]. Holds only the earliest time the last change can have been.
#[derive(Default)]
pub(crate) struct DoubleCopy {
    previous: Option<Instant>,
}

impl DoubleCopy {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The clipboard changed some time between `earliest` and `latest`. True
    /// when this completes a double copy: even the widest gap the times allow
    /// (from the earliest of the one before to the latest of this one) is
    /// within the interval. A double copy ends the sequence, so a third
    /// change right after starts over.
    pub(crate) fn changed(&mut self, earliest: Instant, latest: Instant) -> bool {
        let double = self
            .previous
            .is_some_and(|first| latest.saturating_duration_since(first) <= INTERVAL);
        self.previous = if double { None } else { Some(earliest) };
        double
    }

    /// Changes that were not timed came: the one before is no first half.
    pub(crate) fn unknown(&mut self) {
        self.previous = None;
    }
}

/// Text the app would translate: not blank, and not over its limit.
fn usable(text: &str) -> bool {
    text.len() <= MAX_INPUT_BYTES && !text.trim().is_empty()
}

/// Watches `source` and calls `fire` with the text of each double copy. The
/// text is read only then.
pub(crate) fn watch(source: &mut impl Source, mut fire: impl FnMut(String)) {
    let mut detector = DoubleCopy::new();
    while let Some(event) = source.next_change() {
        match event {
            Event::Unknown => detector.unknown(),
            Event::Changed(earliest, latest) => {
                if detector.changed(earliest, latest)
                    && let Some(text) = source.read().filter(|text| usable(text))
                {
                    fire(text);
                }
            }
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
