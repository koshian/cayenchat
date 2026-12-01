// SPDX-License-Identifier: GPL-3.0-only
//! The Windows clipboard: `WM_CLIPBOARDUPDATE`, sent to a hidden message-only
//! window after `AddClipboardFormatListener`. The message says only that
//! something was copied; the text is read when it did, unless the copying
//! program excluded it from monitoring (password managers do).
//!
//! Each message carries the clipboard's sequence number as it was when the
//! message came. The text is used only when the clipboard still has that
//! number once it is opened: if another copy happened meanwhile, this one is
//! over and what is there belongs to the message behind it.

use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageTime, GetMessageW, HWND_MESSAGE,
    MSG, RegisterClassW, TranslateMessage, WM_CLIPBOARDUPDATE, WNDCLASSW,
};

use cayenchat_translate::MAX_INPUT_BYTES;

use super::{Event, Source};

const CF_UNICODETEXT: u32 = 13;

/// Messages waiting for the reader. Few: the reader is quick, and one that is
/// not (the app is slow to answer) must not pile them up.
const QUEUE: usize = 4;

/// How long a message may have waited before it is handled, in milliseconds,
/// for its clipboard number to be trusted. The loop does nothing else, so a
/// longer wait means the thread was stalled.
const LATE_MS: u32 = 20;

/// The window procedure has no user data, and there is one watcher per
/// process.
static CHANGES: std::sync::OnceLock<SyncSender<(u32, Instant)>> = std::sync::OnceLock::new();

/// A message was dropped because the queue was full.
static DROPPED: AtomicBool = AtomicBool::new(false);

pub(super) struct Clipboard {
    changes: Receiver<(u32, Instant)>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_CLIPBOARDUPDATE {
        if let Some(sender) = CHANGES.get() {
            // SAFETY: plain queries.
            let (sequence, waited) = unsafe {
                (
                    GetClipboardSequenceNumber(),
                    GetTickCount().wrapping_sub(GetMessageTime() as u32),
                )
            };
            // The number is the clipboard's now, not the one of the copy the
            // message tells of: a message that waited may share it with
            // others behind it (`B`, then `A` again, would both read as the
            // last `A`). No pair is drawn from such a time.
            if waited > LATE_MS {
                DROPPED.store(true, Ordering::SeqCst);
            }
            if let Err(TrySendError::Full(_)) = sender.try_send((sequence, Instant::now())) {
                DROPPED.store(true, Ordering::SeqCst);
            }
        }
        return 0;
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

pub(super) fn source() -> Result<Clipboard, String> {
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
    Ok(Clipboard { changes })
}

impl Source for Clipboard {
    fn next_copy(&mut self) -> Option<Event> {
        let (sequence, at) = self.changes.recv().ok()?;
        if DROPPED.swap(false, Ordering::SeqCst) {
            return Some(Event::Lost);
        }
        Some(match read(sequence) {
            Some(text) => Event::Copied {
                generation: u64::from(sequence),
                at,
                text,
            },
            None => Event::Lost,
        })
    }
}

/// The text of the clipboard, when it is still the copy the message with
/// `sequence` told of. `None` when it is not (or could not be opened);
/// `Some(None)` when there is no usable text.
fn read(sequence: u32) -> Option<Option<String>> {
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
        if GetClipboardSequenceNumber() != sequence {
            None
        } else {
            let exclude = RegisterClipboardFormatW(
                wide("ExcludeClipboardContentFromMonitorProcessing").as_ptr(),
            );
            if (exclude != 0 && IsClipboardFormatAvailable(exclude) != 0)
                || IsClipboardFormatAvailable(CF_UNICODETEXT) == 0
            {
                Some(None)
            } else {
                Some(unicode_text())
            }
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
