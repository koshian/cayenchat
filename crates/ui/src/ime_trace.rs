// SPDX-License-Identifier: GPL-3.0-only
//! Test builds only, measurement for #1430 (not to be merged): appends the
//! Windows backend's key and IME records (`log` target [`TARGET`]) and input
//! field focus changes to `ime-trace.log` in the test build's directory.
//!
//! Lines are stamped on the calling thread and written by a thread of their
//! own, so recording adds no file I/O to the event being recorded. Nothing
//! records text: the backend gives lengths and attributes, and focus lines
//! give the kind of field.

use gpui::{EntityId, Window, WindowId};
use std::{
    cell::RefCell,
    collections::HashMap,
    fmt::Arguments,
    fs::OpenOptions,
    io::Write,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    time::Instant,
};

/// The target the Windows backend logs under (`gpui_windows::ime_trace`).
pub const TARGET: &str = "cayenchat_ime_trace";
/// The file stops growing here.
const LIMIT: u64 = 2 * 1024 * 1024;
/// Lines waiting for the writer; more are counted as lost.
const QUEUE: usize = 1024;

static START: OnceLock<Instant> = OnceLock::new();
static SENDER: OnceLock<Option<SyncSender<String>>> = OnceLock::new();
static LOST: AtomicU64 = AtomicU64::new(0);

/// Starts the clock the lines are stamped with.
pub fn start() {
    START.get_or_init(Instant::now);
}

pub fn record(args: &Arguments) {
    let ms = START.get_or_init(Instant::now).elapsed().as_millis();
    let Some(sender) = SENDER.get_or_init(spawn_writer) else {
        return;
    };
    let lost = LOST.swap(0, Ordering::Relaxed);
    if lost > 0 && sender.try_send(format!("ms={ms} lost={lost}\n")).is_err() {
        LOST.fetch_add(lost, Ordering::Relaxed);
    }
    if sender.try_send(format!("ms={ms} {args}\n")).is_err() {
        LOST.fetch_add(1, Ordering::Relaxed);
    }
}

fn spawn_writer() -> Option<SyncSender<String>> {
    let path = cayenchat_storage::test_build_directory()
        .ok()?
        .join("ime-trace.log");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|error| eprintln!("IME trace: {}: {error}", path.display()))
        .ok()?;
    let mut written = file.metadata().map(|data| data.len()).unwrap_or_default();
    let (sender, receiver) = mpsc::sync_channel::<String>(QUEUE);
    std::thread::Builder::new()
        .name("ime-trace".into())
        .spawn(move || {
            for line in receiver {
                if written >= LIMIT {
                    continue;
                }
                let line = if written + line.len() as u64 >= LIMIT {
                    "limit reached, recording stopped\n".to_string()
                } else {
                    line
                };
                if file.write_all(line.as_bytes()).is_err() {
                    written = LIMIT;
                    continue;
                }
                written += line.len() as u64;
                if line.starts_with("limit") {
                    written = LIMIT;
                }
            }
        })
        .ok()?;
    eprintln!("IME trace: {}", path.display());
    Some(sender)
}

thread_local! {
    /// The field last recorded as focused in each window.
    static FOCUSED: RefCell<HashMap<WindowId, EntityId>> = RefCell::new(HashMap::new());
}

/// Records `field` taking text input in `window`, once per change. Called
/// when a focused field registers as the window's input handler.
pub fn focus(window: &Window, field: &str, entity: EntityId) {
    let id = window.window_handle().window_id();
    let changed = FOCUSED.with(|focused| focused.borrow_mut().insert(id, entity) != Some(entity));
    if !changed {
        return;
    }
    let kind = if window.root::<crate::ChatWindow>().flatten().is_some() {
        "main"
    } else if window
        .root::<crate::settings_window::SettingsWindow>()
        .flatten()
        .is_some()
    {
        "settings"
    } else {
        "other"
    };
    record(&format_args!(
        "FOCUS window={kind}{} field={field} entity={entity:?}",
        native_handle(window)
    ));
}

/// ` hwnd=0x...`, matching the backend's lines; empty elsewhere.
#[cfg(target_os = "windows")]
fn native_handle(window: &Window) -> String {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(native)) => format!(" hwnd={:#x}", native.hwnd.get()),
        _ => String::new(),
    }
}

#[cfg(not(target_os = "windows"))]
fn native_handle(_window: &Window) -> String {
    String::new()
}
