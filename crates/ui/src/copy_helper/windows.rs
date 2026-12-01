// SPDX-License-Identifier: GPL-3.0-only
//! The Windows clipboard: `WM_CLIPBOARDUPDATE`, sent to a hidden message-only
//! window after `AddClipboardFormatListener`. The message says only that
//! something was copied; the text is read when it did, unless the copying
//! program excluded it from monitoring (password managers do).

use std::ptr::{null, null_mut};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, GetClipboardData, IsClipboardFormatAvailable,
    OpenClipboard, RegisterClipboardFormatW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
    RegisterClassW, TranslateMessage, WM_CLIPBOARDUPDATE, WNDCLASSW,
};

use super::Source;

const CF_UNICODETEXT: u32 = 13;

/// The window procedure has no user data, and there is one watcher per
/// process.
static CHANGES: std::sync::OnceLock<Sender<()>> = std::sync::OnceLock::new();

pub(super) struct Clipboard {
    changes: Receiver<()>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_CLIPBOARDUPDATE {
        if let Some(sender) = CHANGES.get() {
            let _ = sender.send(());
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
    let (ready, started) = channel();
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
    fn next_change(&mut self) -> bool {
        self.changes.recv().is_ok()
    }

    fn text(&mut self) -> Option<String> {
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
        // SAFETY: the clipboard is open until `CloseClipboard`; the handle
        // is locked only while it is read.
        let text = unsafe {
            let exclude = RegisterClipboardFormatW(
                wide("ExcludeClipboardContentFromMonitorProcessing").as_ptr(),
            );
            if (exclude != 0 && IsClipboardFormatAvailable(exclude) != 0)
                || IsClipboardFormatAvailable(CF_UNICODETEXT) == 0
            {
                None
            } else {
                let handle = GetClipboardData(CF_UNICODETEXT);
                if handle.is_null() {
                    None
                } else {
                    let size = GlobalSize(handle) / 2;
                    let pointer = GlobalLock(handle).cast::<u16>();
                    let text = (!pointer.is_null()).then(|| {
                        let units = std::slice::from_raw_parts(pointer, size);
                        let end = units.iter().position(|&unit| unit == 0).unwrap_or(size);
                        String::from_utf16_lossy(&units[..end])
                    });
                    GlobalUnlock(handle);
                    text
                }
            }
        };
        // SAFETY: opened above.
        unsafe { CloseClipboard() };
        text
    }
}
