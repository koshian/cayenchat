// SPDX-License-Identifier: GPL-3.0-only
//! The Windows clipboard: `WM_CLIPBOARDUPDATE`, sent to a hidden message-only
//! window after `AddClipboardFormatListener`. The message says only that
//! something was copied; no content is looked at until the clipboard has
//! changed twice within the interval, and then not if the copying program excluded it from
//! monitoring (password managers do).

use std::cell::Cell;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
#[cfg(feature = "test-build")]
use std::sync::mpsc::TrySendError;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, GetClipboardData, IsClipboardFormatAvailable,
    OpenClipboard, RegisterClipboardFormatW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageTime, GetMessageW, HWND_MESSAGE,
    MSG, RegisterClassW, TranslateMessage, WM_CLIPBOARDUPDATE, WM_HOTKEY, WNDCLASSW,
};

use cayenchat_translate::MAX_INPUT_BYTES;

#[cfg(feature = "test-build")]
use super::measure;
use super::{Hotkey, Source, hotkey::windows_code, stamped_time};

const CF_UNICODETEXT: u32 = 13;

/// Changes waiting for the reader. Few: the reader is quick, and one that is
/// not (the app is slow to answer) must not pile them up; a change that does
/// not fit is dropped.
const QUEUE: usize = 16;

/// The window procedure has no user data, and there is one watcher per
/// process.
static CHANGES: OnceLock<SyncSender<Change>> = OnceLock::new();

/// One report to the reader.
struct Change {
    at: Instant,
    /// What the measurement saw at an update message (#1269); `None` for a
    /// key's press.
    #[cfg(feature = "test-build")]
    seen: Option<measure::Update>,
}

thread_local! {
    /// The stamp (`GetMessageTime`) and time of the last change seen, which
    /// the next stamp is measured from.
    static LAST: Cell<Option<(u32, Instant)>> = const { Cell::new(None) };
}

pub(super) struct Clipboard {
    changes: Receiver<Change>,
    /// The measurement of the change last handed out, until it is judged.
    #[cfg(feature = "test-build")]
    seen: Option<measure::Update>,
}

impl Clipboard {
    fn new(changes: Receiver<Change>) -> Self {
        Self {
            changes,
            #[cfg(feature = "test-build")]
            seen: None,
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_CLIPBOARDUPDATE {
        if let Some(sender) = CHANGES.get() {
            // Each change at the time it was posted (a thread held up still
            // gets the gaps right); the content is not looked at.
            // SAFETY: a plain call on the message being handled.
            let posted = unsafe { GetMessageTime() } as u32;
            let at = match LAST.get() {
                Some(before) => stamped_time(before, posted),
                None => Instant::now(),
            };
            LAST.set(Some((posted, at)));
            let change = Change {
                at,
                #[cfg(feature = "test-build")]
                seen: Some(measure::win32::update()),
            };
            let _sent = sender.try_send(change);
            // A dropped change is measured too: the reader never judges it.
            #[cfg(feature = "test-build")]
            if let Err(TrySendError::Full(Change {
                seen: Some(seen), ..
            })) = _sent
            {
                measure::win32::record(&seen, None);
            }
        }
        return 0;
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

pub(super) fn source() -> Result<Clipboard, String> {
    #[cfg(feature = "test-build")]
    measure::win32::start();
    let (sender, changes) = sync_channel(QUEUE);
    CHANGES
        .set(sender)
        .map_err(|_| "the clipboard is already being watched".to_owned())?;
    let (ready, started) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let name = wide("CayenChatCopyHelper");
        // SAFETY: plain Win32 calls on this thread; the window and its
        // messages belong to it for the life of the process.
        let result = unsafe {
            let instance = GetModuleHandleW(null());
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: name.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                0,
                name.as_ptr(),
                name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                instance,
                null(),
            );
            if window.is_null() || AddClipboardFormatListener(window) == 0 {
                Err("could not watch the clipboard".to_owned())
            } else {
                Ok(window)
            }
        };
        let failed = result.is_err();
        let _ = ready.send(result.map(|_| ()));
        if failed {
            return;
        }
        // SAFETY: the message loop of the thread that made the window.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    });
    started
        .recv()
        .map_err(|_| "could not watch the clipboard".to_owned())??;
    Ok(Clipboard::new(changes))
}

/// Waits for `key` pressed, anywhere: `RegisterHotKey` on a thread of its own
/// that has the message loop the press is posted to. It takes no permission,
/// and sees no other key. The reports are the presses.
pub(super) fn hotkey_source(key: &Hotkey) -> Result<Clipboard, String> {
    let code = windows_code(&key.key).ok_or_else(|| "that key cannot be used".to_owned())?;
    let mut modifiers = MOD_NOREPEAT;
    for (held, flag) in [
        (key.control, MOD_CONTROL),
        (key.alt, MOD_ALT),
        (key.shift, MOD_SHIFT),
        (key.platform, MOD_WIN),
    ] {
        if held {
            modifiers |= flag;
        }
    }
    let (sender, changes) = sync_channel(QUEUE);
    let (ready, started) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // SAFETY: plain Win32 calls on this thread, whose queue receives the
        // hotkey's message.
        unsafe {
            if RegisterHotKey(null_mut(), 1, modifiers, code) == 0 {
                let _ = ready.send(Err(
                    "could not register the key (another program may have it)".to_owned(),
                ));
                return;
            }
            let _ = ready.send(Ok(()));
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                if message.message == WM_HOTKEY {
                    let _ = sender.try_send(Change {
                        at: Instant::now(),
                        #[cfg(feature = "test-build")]
                        seen: None,
                    });
                }
            }
        }
    });
    started
        .recv()
        .map_err(|_| "could not register the key".to_owned())??;
    Ok(Clipboard::new(changes))
}

impl Source for Clipboard {
    fn next_change(&mut self) -> Option<Instant> {
        let change = self.changes.recv().ok()?;
        #[cfg(feature = "test-build")]
        {
            self.seen = change.seen;
        }
        Some(change.at)
    }

    #[cfg(feature = "test-build")]
    fn judged(&mut self, double: bool) {
        if let Some(seen) = self.seen.take() {
            measure::win32::record(&seen, Some(double));
        }
    }

    fn read(&mut self) -> Option<String> {
        read()
    }
}

/// The text of the clipboard now, unless it is excluded from monitoring or
/// not within the limit. `None` when it could not be opened.
fn read() -> Option<String> {
    // Another program may hold the clipboard open for a moment.
    let mut opened = false;
    for _ in 0..10 {
        // SAFETY: the clipboard is closed again below.
        if unsafe { OpenClipboard(null_mut()) } != 0 {
            opened = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if !opened {
        return None;
    }
    // SAFETY: the clipboard is open until `CloseClipboard`, so nothing can
    // change it meanwhile; the handle is locked only while it is read.
    let text = unsafe {
        let exclude =
            RegisterClipboardFormatW(wide("ExcludeClipboardContentFromMonitorProcessing").as_ptr());
        if (exclude != 0 && IsClipboardFormatAvailable(exclude) != 0)
            || IsClipboardFormatAvailable(CF_UNICODETEXT) == 0
        {
            None
        } else {
            unicode_text()
        }
    };
    // SAFETY: opened above.
    unsafe { CloseClipboard() };
    text
}

/// The text in `CF_UNICODETEXT`, if it is valid, ends with a NUL within the
/// limit, and so is not copied over before its size is known. The clipboard
/// must be open.
unsafe fn unicode_text() -> Option<String> {
    // SAFETY: the caller has the clipboard open.
    let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: locked only while it is read, and not read past its size.
    unsafe {
        let size = GlobalSize(handle) / 2;
        let pointer = GlobalLock(handle).cast::<u16>();
        let text = if pointer.is_null() {
            None
        } else {
            // The text and its NUL are within the limit, wherever the block
            // ends.
            let scan = size.min(MAX_INPUT_BYTES + 1);
            let units = std::slice::from_raw_parts(pointer, scan);
            units
                .iter()
                .position(|&unit| unit == 0)
                .and_then(|end| String::from_utf16(&units[..end]).ok())
        };
        GlobalUnlock(handle);
        text
    }
}
