// SPDX-License-Identifier: GPL-3.0-only
//! The copy-twice helper (#1179, experimental; macOS and Windows).
//!
//! `copy-helper` is a small process of its own, started by Cayenslate (#1587)
//! while the helper's switch is on. It watches the system clipboard for
//! changes (macOS's change count, Windows' clipboard update message) and loads
//! no model. Only one helper of the user watches at a time
//! ([`take_the_watch`]), so a copy never opens two windows.
//!
//! It runs in one of two ways. Tied to the window ([`Helper::start`]), it ends
//! with the window, hands the text to the window's socket only and does
//! nothing when nobody listens. In the background (#1695,
//! [`spawn_detached`]), it outlives the window: its program decides when it
//! ends and how the text reaches the window ([`run`]). Both may run; the one
//! holding the watch serves, and the other takes over when it goes. The text
//! goes to Cayenslate only, never to another program, whose settings (a server
//! of its own) the user has not allowed for this.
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

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cayenchat_translate::{MAX_INPUT_BYTES, Request, ipc};

use crate::pair::system_language;

mod hotkey;
pub use hotkey::Hotkey;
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

/// The arguments, each with a path after it: the socket of the product that
/// started the helper, and the lock file of the watch.
const DOOR: &str = "--door";
const LOCK: &str = "--lock";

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
/// text is read only then, and only if `allowed` still says so.
pub(crate) fn watch(
    source: &mut (impl Source + ?Sized),
    mut allowed: impl FnMut() -> bool,
    mut fire: impl FnMut(String),
) {
    while source.next_double_copy() {
        if allowed()
            && let Some(text) = source.read().filter(|text| usable(text))
        {
            fire(text);
        }
    }
}

/// Waits for the hotkey and calls `fire` with the text on the clipboard at
/// each press. The text is read only then, and only if `allowed` still says
/// so.
pub(crate) fn watch_key(
    source: &mut (impl Source + ?Sized),
    mut allowed: impl FnMut() -> bool,
    mut fire: impl FnMut(String),
) {
    while source.next_change().is_some() {
        if allowed()
            && let Some(text) = source.read().filter(|text| usable(text))
        {
            fire(text);
        }
    }
}

/// How often a helper that does not hold the watch asks again for it.
const TAKEOVER_POLL: Duration = Duration::from_secs(2);

/// Makes this helper the one that watches the clipboard of the user (#1587).
/// CayenChat and Cayenslate each start a helper while their own switch is
/// on; if both watched, one double copy would open a window in each. So the
/// helpers share one lock file: the one holding it watches, and hands each
/// copy to the product that started it only, as that product's settings
/// allow (never to the other product, which may send text to a server of its
/// own). The others wait here, and the first of them takes over when the
/// holder goes: the lock is the operating system's, so it is released also
/// when the holder is killed. When the file cannot be locked at all, there
/// is no telling whether another helper watches, so this one does not (the
/// error is the caller's to report).
pub(crate) fn take_the_watch(path: &Path, poll: Duration) -> std::io::Result<File> {
    loop {
        if let Some(file) = lock_within(path, poll, Duration::MAX)? {
            return Ok(file);
        }
    }
}

/// Locks `path`, asking again every `poll`; `None` when another process still
/// holds it after `wait`.
pub fn lock_within(path: &Path, poll: Duration, wait: Duration) -> std::io::Result<Option<File>> {
    if let Some(directory) = path.parent() {
        let _ = std::fs::create_dir_all(directory);
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if started.elapsed() < wait => std::thread::sleep(poll),
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// Hands `text` to the product that started this helper, over its `door`.
/// Nothing happens when it is not running, the translation is off or the
/// model is missing: the helper says nothing.
fn open_panel(door: &Path, text: String) {
    let _ = ipc::open_panel(door, &panel_request(text));
}

/// The request that opens the translation window with a copied `text`.
pub fn panel_request(text: String) -> Request {
    // The window's own defaults: the language of the original is detected
    // and the translation is into the user's locale. The same language on
    // both sides is the window's to handle (it shows the original as it is).
    Request {
        text,
        source: None,
        target: Some(system_language()),
        // The app keeps the open translation window's model; a new window
        // starts with the settings'.
        model: None,
    }
}

/// Takes the watch at `lock` (waiting for another helper to end), then calls
/// `fire` with the text of each double copy, or of each press of `key`.
/// `allowed` is asked at each, before the clipboard is read. Must run on the
/// main thread. The result is the exit status.
pub fn run(
    lock: &Path,
    key: Option<&str>,
    allowed: impl FnMut() -> bool,
    fire: impl FnMut(String),
) -> i32 {
    let key = key.and_then(Hotkey::parse);
    let _watch = match take_the_watch(lock, TAKEOVER_POLL) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("copy-helper: the watch cannot be locked: {error}");
            return 1;
        }
    };
    let source: Result<Box<dyn Source>, String> = match &key {
        Some(key) => platform::hotkey_source(key).map(|source| Box::new(source) as _),
        None => platform::source().map(|source| Box::new(source) as _),
    };
    let mut source = match source {
        Ok(source) => source,
        Err(message) => {
            eprintln!("copy-helper: {message}");
            return 1;
        }
    };
    if key.is_some() {
        watch_key(&mut *source, allowed, fire);
    } else {
        watch(&mut *source, allowed, fire);
    }
    0
}

/// The process entry of a `copy-helper` tied to the program that starts it;
/// the result is the exit status.
pub fn main(args: &[std::ffi::OsString]) -> i32 {
    let mut stdin_ends_it = false;
    let mut key = None;
    let mut door = None;
    let mut lock = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == EXIT_WITH_STDIN {
            stdin_ends_it = true;
        } else if arg == KEY {
            let Some(value) = args.next().and_then(|value| value.to_str()) else {
                eprintln!("copy-helper: {KEY} needs a key");
                return 2;
            };
            if Hotkey::parse(value).is_none() {
                eprintln!("copy-helper: {value:?} cannot be used as a key");
                return 2;
            }
            key = Some(value.to_owned());
        } else if arg == DOOR || arg == LOCK {
            let Some(value) = args.next() else {
                eprintln!("copy-helper: {arg:?} needs a path");
                return 2;
            };
            *(if arg == DOOR { &mut door } else { &mut lock }) = Some(PathBuf::from(value));
        } else {
            eprintln!("copy-helper: unknown argument {arg:?}");
            return 2;
        }
    }
    // The clipboard is watched only for the app that started the helper and
    // only while it lives: run by hand, the helper would read copies with no
    // setting allowing it.
    if !stdin_ends_it {
        eprintln!("copy-helper: only the app starts it ({EXIT_WITH_STDIN})");
        return 2;
    }
    let (Some(door), Some(lock)) = (door, lock) else {
        eprintln!("copy-helper: {DOOR} and {LOCK} are needed");
        return 2;
    };
    std::thread::spawn(|| {
        let mut sink = [0u8; 64];
        let mut stdin = std::io::stdin();
        while stdin.read(&mut sink).is_ok_and(|read| read > 0) {}
        std::process::exit(0);
    });
    // Only now: a helper that waits for the watch ends with its app too.
    // Its app ends it as soon as the settings no longer ask for it.
    run(
        &lock,
        key.as_deref(),
        || true,
        |text| open_panel(&door, text),
    )
}

/// The key the helper is to wait for: `key` when it can be registered, else
/// `None`, the double copy.
pub fn effective_key(key: Option<&str>) -> Option<&str> {
    key.filter(|key| Hotkey::parse(key).is_some())
}

/// Starts `command` as a helper that outlives this program. It is collected
/// when it ends, so none is left as a zombie; the answered thread is finished
/// from then on. `None` when it could not be started.
pub fn spawn_detached(mut command: Command) -> Option<JoinHandle<()>> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // A group of its own: a signal to the window's terminal is not for it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    match command.spawn() {
        Ok(mut child) => Some(std::thread::spawn(move || {
            let _ = child.wait();
        })),
        Err(error) => {
            log::warn!("could not start the background copy helper: {error}");
            None
        }
    }
}

/// A helper tied to the program that started it. Dropping it ends it.
pub struct Helper {
    child: Child,
}

impl Helper {
    /// Whether the helper has ended by itself: it could not take the key or
    /// the clipboard (another program has the key) and says nothing else. A
    /// helper waiting for the watch of another one is still running.
    pub fn has_ended(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Starts the helper where this system has one, to hand the text of a
    /// double copy to the program whose socket is `door`; `lock` is the file
    /// the helpers of all the products share ([`take_the_watch`]). `key` is
    /// the hotkey in the form kept in settings; `None`, or one that cannot be
    /// registered, is the double copy. The program that starts it answers
    /// `copy-helper` with [`main`].
    pub fn start(door: &Path, lock: &Path, key: Option<&str>) -> Option<Self> {
        if !cfg!(any(target_os = "macos", target_os = "windows")) || cfg!(test) {
            return None;
        }
        let executable = std::env::current_exe().ok()?;
        let mut command = Command::new(executable);
        let key = effective_key(key);
        command.arg("copy-helper").arg(EXIT_WITH_STDIN);
        command.arg(DOOR).arg(door).arg(LOCK).arg(lock);
        if let Some(key) = key {
            command.arg(KEY).arg(key);
        }
        match command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => Some(Self { child }),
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
