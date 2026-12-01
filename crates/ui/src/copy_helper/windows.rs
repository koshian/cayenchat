// SPDX-License-Identifier: GPL-3.0-only
//! The Windows clipboard: `WM_CLIPBOARDUPDATE`, sent to a hidden message-only
//! window after `AddClipboardFormatListener`. The message says only that
//! something was copied; no content is looked at until the app is told of a
//! double copy, and then not if the copying program excluded it from
//! monitoring (password managers do).

use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
    RegisterClassW, TranslateMessage, WM_CLIPBOARDUPDATE, WNDCLASSW,
};

use cayenchat_translate::MAX_INPUT_BYTES;

use super::{Event, Source};

const CF_UNICODETEXT: u32 = 13;

/// Changes waiting for the reader. Few: the reader is quick, and one that is
/// not (the app is slow to answer) must not pile them up. When the queue is
/// full the changes after it are dropped, behind an `Unknown`.
const QUEUE: usize = 16;

/// A change as the window procedure saw it: when, and the clipboard's
/// sequence number then.
enum Message {
    Changed(Instant, u32),
    Unknown,
}

/// The window procedure has no user data, and there is one watcher per
/// process.
static CHANGES: OnceLock<Sender<Message>> = OnceLock::new();

/// Messages sent and not yet taken by the reader.
static PENDING: AtomicUsize = AtomicUsize::new(0);

pub(super) struct Clipboard {
    changes: Receiver<Message>,
    /// The sequence number of the last change reported.
    sequence: u32,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_CLIPBOARDUPDATE {
        if let Some(sender) = CHANGES.get() {
            // Each change on its own, timed when the message is handled (this
            // thread does nothing else); the content is not looked at.
            let queued = PENDING.fetch_add(1, Ordering::SeqCst);
            if queued < QUEUE {
                // SAFETY: a plain call.
                let sequence = unsafe { GetClipboardSequenceNumber() };
                let _ = sender.send(Message::Changed(Instant::now(), sequence));
            } else if queued == QUEUE {
                // Later ones are dropped: no pair across the gap.
                let _ = sender.send(Message::Unknown);
            }
        }
        return 0;
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

pub(super) fn source() -> Result<Clipboard, String> {
    let (sender, changes) = channel();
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
    Ok(Clipboard {
        changes,
        sequence: 0,
    })
}

impl Source for Clipboard {
    fn next_change(&mut self) -> Option<Event> {
        let message = self.changes.recv().ok()?;
        PENDING.fetch_sub(1, Ordering::SeqCst);
        Some(match message {
            Message::Changed(at, sequence) => {
                self.sequence = sequence;
                Event::Changed(at)
            }
            Message::Unknown => Event::Unknown,
        })
    }

    fn read(&mut self) -> Option<String> {
        read(self.sequence)
    }
}

/// The text of the clipboard as it was at `sequence`, unless it is excluded
/// from monitoring or not within the limit. `None` when it could not be
/// opened, or has changed since.
fn read(sequence: u32) -> Option<String> {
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
        // Open, so the number cannot move on from here: a later copy is not
        // the one that was allowed.
        if GetClipboardSequenceNumber() != sequence
            || (exclude != 0 && IsClipboardFormatAvailable(exclude) != 0)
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
