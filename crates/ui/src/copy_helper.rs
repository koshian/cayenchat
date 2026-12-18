// SPDX-License-Identifier: GPL-3.0-only
//! The copy-twice helper (#1179, experimental; macOS and Windows).
//!
//! `cayenchat copy-helper` is a small process of its own, started by the
//! running app while the translation and the helper's switch are on. It
//! watches the system clipboard for changes (macOS's change count, Windows'
//! clipboard update message). When it sees a double copy, it hands the text
//! then on the clipboard to the running app over the translation socket, which
//! opens the translation window with it. It loads no model and starts no
//! window, and does nothing when the app is not running.
//!
//! A double copy is two copies within [`INTERVAL`]. A change of the clipboard
//! counts only with the keys of a copy down: it also changes without the user
//! (syncing, clipboard managers), and one copy can change it several times.
//!
//! On macOS a copy is a change seen while Cmd is down (`command_copy`), and
//! however far the count moved between two looks, it is one. C is not looked
//! at: its state needs the input-monitoring permission. On Windows it is
//! Ctrl+C twice (`copy_helper/ctrl_c.rs`): Ctrl and C are looked at when the
//! clipboard changes, and until C is let go, for at most [`INTERVAL`].
//!
//! Of the keyboard nothing else is seen, no keyboard hook is set, and no
//! accessibility or input-monitoring permission is asked for on either system.
//! So a copy from a menu does not open the window.
//!
//! What it reads of the clipboard: nothing, until a double copy. A single
//! copy, or two copies further apart, is never looked at. At the second copy
//! the text is read once, and only if it is within the app's limit and not
//! marked secret by the copying program (password managers); it is passed on
//! to the app and nothing else. Nothing is stored, logged or printed.
//!
//! With `--key` the helper does not watch the clipboard at all: it registers
//! the key as a global hotkey (macOS `RegisterEventHotKey`, Windows
//! `RegisterHotKey`; neither needs an input-monitoring or accessibility
//! permission) and, each time the key is pressed, reads the text then on the
//! clipboard once, with the same limits. The text is read only when the key
//! is pressed.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use cayenchat_translate::{MAX_INPUT_BYTES, Request, ipc};

use crate::translate_pair::system_language;

mod hotkey;
pub(crate) use hotkey::Hotkey;
#[cfg(any(target_os = "windows", test))]
mod ctrl_c;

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
    use std::time::Instant;

    use super::Source;

    pub(super) fn source() -> Result<impl Source, String> {
        Err::<Never, _>("the copy helper is only available on macOS and Windows".to_owned())
    }

    pub(super) fn hotkey_source(_: &super::Hotkey) -> Result<impl Source, String> {
        source()
    }

    pub(super) enum Never {}

    impl Source for Never {
        fn next_change(&mut self) -> Option<Instant> {
            match *self {}
        }

        fn read(&mut self) -> Option<String> {
            match *self {}
        }
    }
}

/// How close two copies must be to count as a double copy.
pub const INTERVAL: Duration = Duration::from_millis(500);

/// The argument that makes the helper end when its standard input does, which
/// is when the app that started it goes away.
const EXIT_WITH_STDIN: &str = "--exit-with-stdin";

/// The argument, with the key after it, that makes the helper wait for that
/// key instead of a double copy.
const KEY: &str = "--key";

/// The clipboard as the watcher sees it.
pub(crate) trait Source {
    /// Waits for the next copy [`DoubleCopy`] is to count and says when it was
    /// (macOS); for a hotkey, for its next press. `None` when the watching is
    /// over. Looks at no content.
    fn next_change(&mut self) -> Option<Instant>;

    /// Waits for the next double copy; false when the watching is over. Looks
    /// at no content. Here [`DoubleCopy`] over the copies; Windows has its
    /// own way.
    fn next_double_copy(&mut self) -> bool {
        // A double copy ends the sequence, so each wait starts afresh.
        let mut detector = DoubleCopy::new();
        while let Some(at) = self.next_change() {
            if detector.changed(at) {
                return true;
            }
        }
        false
    }

    /// The text on the clipboard now: `None` when there is none, when the
    /// program that copied it marked it as secret or when it is over the
    /// limit. Called only at a double copy; it may be the text of a copy that
    /// came right after (the interval is a guide, not a promise).
    fn read(&mut self) -> Option<String>;
}

/// One look of macOS's poll, from the change count `seen` at the last look to
/// `count` now. True for a copy: the count moved while Cmd is down. It is one
/// copy however far it moved, as a person does not copy twice between two
/// looks. `command` is asked only when the count moved.
#[cfg(any(target_os = "macos", test))]
fn command_copy(seen: &mut isize, count: isize, command: impl FnOnce() -> bool) -> bool {
    let moved = count.wrapping_sub(std::mem::replace(seen, count)) > 0;
    moved && command()
}

/// Tells a double copy from single ones (macOS): two copies within
/// [`INTERVAL`] (about: a time is when the helper's poll saw the copy).
#[derive(Default)]
pub(crate) struct DoubleCopy {
    previous: Option<Instant>,
}

impl DoubleCopy {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// A copy at `at`. True when this completes a double copy. A double copy
    /// ends the sequence, so a third copy right after starts over.
    pub(crate) fn changed(&mut self, at: Instant) -> bool {
        let double = self
            .previous
            .is_some_and(|first| at.saturating_duration_since(first) <= INTERVAL);
        self.previous = if double { None } else { Some(at) };
        double
    }
}

/// Text the app would translate: not blank, and not over its limit.
fn usable(text: &str) -> bool {
    text.len() <= MAX_INPUT_BYTES && !text.trim().is_empty()
}

/// Watches `source` and calls `fire` with the text of each double copy. The
/// text is read only then.
pub(crate) fn watch(source: &mut (impl Source + ?Sized), mut fire: impl FnMut(String)) {
    while source.next_double_copy() {
        if let Some(text) = source.read().filter(|text| usable(text)) {
            fire(text);
        }
    }
}

/// Waits for the hotkey and calls `fire` with the text on the clipboard at
/// each press. The text is read only then.
pub(crate) fn watch_key(source: &mut (impl Source + ?Sized), mut fire: impl FnMut(String)) {
    while source.next_change().is_some() {
        if let Some(text) = source.read().filter(|text| usable(text)) {
            fire(text);
        }
    }
}

/// Which window opens for a double copy (#1587). Cayenslate's window, when
/// one is running, gets it and CayenChat's does not: the program made for
/// translating is the one the user is looking at, and one copy opens one
/// window, never one in each. Only a window that is not there
/// ([`ipc::ClientError::NotRunning`]) passes the text on to CayenChat's; a
/// window that is there and refuses (its rate limit, a model it lacks) has
/// answered, and is not asked for again elsewhere. Cayenslate has no watcher
/// of its own, so CayenChat's helper is the only one that sees the copies.
fn hand_over(
    cayenslate: impl FnOnce() -> Option<Result<(), ipc::ClientError>>,
    cayenchat: impl FnOnce() -> Option<Result<(), ipc::ClientError>>,
) {
    match cayenslate() {
        Some(Err(ipc::ClientError::NotRunning(_))) | None => {
            let _ = cayenchat();
        }
        Some(Ok(())) | Some(Err(_)) => {}
    }
}

/// Hands `text` to the running Cayenslate window, else to the running app.
/// Nothing happens when neither is running, the translation is off or the
/// model is missing: the helper says nothing.
fn open_panel(text: String) {
    // The window's own defaults: the language of the original is detected
    // and the translation is into the user's locale. The same language on
    // both sides is the window's to handle (it shows the original as it is).
    let request = Request {
        text,
        source: None,
        target: Some(system_language()),
        // The app keeps the open translation window's model; a new window
        // starts with the settings'.
        model: None,
    };
    let send = |path: Result<std::path::PathBuf, String>| {
        path.ok().map(|path| ipc::open_panel(&path, &request))
    };
    hand_over(
        || send(cayenchat_storage::cayenslate_ipc_path()),
        || send(cayenchat_storage::translation_ipc_path()),
    );
}

/// The process entry of `cayenchat copy-helper`; the result is the exit
/// status.
pub fn main(args: &[std::ffi::OsString]) -> i32 {
    let mut stdin_ends_it = false;
    let mut key = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == EXIT_WITH_STDIN {
            stdin_ends_it = true;
        } else if arg == KEY {
            let Some(value) = args.next().and_then(|value| value.to_str()) else {
                eprintln!("cayenchat copy-helper: {KEY} needs a key");
                return 2;
            };
            let Some(hotkey) = Hotkey::parse(value) else {
                eprintln!("cayenchat copy-helper: {value:?} cannot be used as a key");
                return 2;
            };
            key = Some(hotkey);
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
    let source: Result<Box<dyn Source>, String> = match &key {
        Some(key) => platform::hotkey_source(key).map(|source| Box::new(source) as _),
        None => platform::source().map(|source| Box::new(source) as _),
    };
    let mut source = match source {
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
    if key.is_some() {
        watch_key(&mut *source, open_panel);
    } else {
        watch(&mut *source, open_panel);
    }
    0
}

/// The key the helper is to wait for: `key` when it can be registered, else
/// `None`, the double copy.
pub(crate) fn effective_key(key: Option<&str>) -> Option<&str> {
    key.filter(|key| Hotkey::parse(key).is_some())
}

/// The running helper, owned by the chat window. Dropping it ends it.
pub(crate) struct Helper {
    child: Child,
    /// The key it waits for (`None`: a double copy), as it was asked for.
    key: Option<String>,
}

impl Helper {
    /// The key this helper waits for, as it was asked for.
    pub(crate) fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// Starts the helper where this system has one. `key` is the hotkey in
    /// the form kept in settings; `None`, or one that cannot be registered,
    /// is the double copy.
    pub(crate) fn start(key: Option<&str>) -> Option<Self> {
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
        let key = effective_key(key);
        command.arg("copy-helper").arg(EXIT_WITH_STDIN);
        if let Some(key) = key {
            command.arg(KEY).arg(key);
        }
        match command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => Some(Self {
                child,
                key: key.map(str::to_owned),
            }),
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
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests;
