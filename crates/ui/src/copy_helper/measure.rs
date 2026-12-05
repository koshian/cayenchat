// SPDX-License-Identifier: GPL-3.0-only
//! The measurement of Windows' clipboard update messages (#1269), in test
//! builds only: one line for each message, appended to [`FILE`] in the test
//! build's directory. It says when the message arrived, what the system says
//! about the clipboard (sequence number, owning program, format numbers and
//! names) and what the double-copy detection made of it. No content of the
//! clipboard is in it.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

/// The file's name.
pub(super) const FILE: &str = "clipboard-updates.log";

/// No line is added to a file of this size or more: a test build left running
/// does not grow it without end.
const MAX_BYTES: u64 = 1 << 20;

/// What was seen at one update message.
pub(super) struct Update {
    /// Since the helper started.
    pub(super) elapsed: Duration,
    pub(super) sequence: u32,
    /// The file name of the owning program; empty when it is not known.
    pub(super) owner: String,
    /// Each format's number and, for a registered one, its name; `None` when
    /// the clipboard could not be opened to list them.
    pub(super) formats: Option<Vec<(u32, Option<String>)>>,
}

/// The line of `update`. `double` is the detection's answer, `None` for a
/// message the full queue dropped before it got there. The names are other
/// programs' to choose: they are written escaped, so none can break the line
/// or reorder it.
fn line(update: &Update, double: Option<bool>) -> String {
    let double = match double {
        Some(true) => "true",
        Some(false) => "false",
        None => "dropped",
    };
    let formats = match &update.formats {
        Some(formats) => {
            let formats: Vec<String> = formats
                .iter()
                .map(|(number, name)| match name {
                    Some(name) => format!("{number} {name:?}"),
                    None => number.to_string(),
                })
                .collect();
            format!("[{}]", formats.join(", "))
        }
        None => "[] (not opened)".to_owned(),
    };
    format!(
        "ms={} seq={} owner={:?} double={double} formats={formats}\n",
        update.elapsed.as_millis(),
        update.sequence,
        update.owner,
    )
}

/// Appends the line of `update` to the file at `path`. A failure is silent:
/// the helper has nowhere to say it.
pub(super) fn append(path: &Path, update: &Update, double: Option<bool>) {
    if std::fs::metadata(path).is_ok_and(|file| file.len() >= MAX_BYTES) {
        return;
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line(update, double).as_bytes());
    }
}

/// What Windows says at an update message.
#[cfg(all(target_os = "windows", feature = "test-build"))]
pub(super) mod win32 {
    use std::ptr::null_mut;
    use std::sync::OnceLock;
    use std::time::Instant;

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EnumClipboardFormats, GetClipboardFormatNameW, GetClipboardOwner,
        GetClipboardSequenceNumber, OpenClipboard,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    use super::{FILE, Update, append};

    /// The most formats listed in one line.
    const MAX_FORMATS: usize = 128;

    /// The first registered format's number; those below have no name to ask.
    const FIRST_REGISTERED: u32 = 0xC000;

    static STARTED: OnceLock<Instant> = OnceLock::new();

    /// Starts the clock the lines are timed by.
    pub(in crate::copy_helper) fn start() {
        STARTED.get_or_init(Instant::now);
    }

    /// The clipboard as it is at the message just received. No content is
    /// asked for.
    pub(in crate::copy_helper) fn update() -> Update {
        let elapsed = STARTED.get_or_init(Instant::now).elapsed();
        // SAFETY: a plain call.
        let sequence = unsafe { GetClipboardSequenceNumber() };
        Update {
            elapsed,
            sequence,
            owner: owner(),
            formats: formats(),
        }
    }

    pub(in crate::copy_helper) fn record(update: &Update, double: Option<bool>) {
        if let Ok(directory) = cayenchat_storage::test_build_directory() {
            append(&directory.join(FILE), update, double);
        }
    }

    /// The file name (not the path, which may name the user) of the program
    /// whose window owns the clipboard.
    fn owner() -> String {
        let mut path = [0u16; 1024];
        let mut length = path.len() as u32;
        // SAFETY: plain calls; the process handle is closed here, and the
        // path is written within the length given.
        let found = unsafe {
            let window = GetClipboardOwner();
            let mut id = 0;
            if window.is_null() || GetWindowThreadProcessId(window, &mut id) == 0 {
                return String::new();
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
            if process.is_null() {
                return String::new();
            }
            let found = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length);
            CloseHandle(process);
            found != 0
        };
        if !found {
            return String::new();
        }
        let path = String::from_utf16_lossy(&path[..path.len().min(length as usize)]);
        path.rsplit('\\').next().unwrap_or_default().to_owned()
    }

    /// The formats on the clipboard. It is tried once: a retry would hold up
    /// the messages that follow.
    fn formats() -> Option<Vec<(u32, Option<String>)>> {
        let mut numbers = Vec::new();
        // SAFETY: the clipboard is listed only while open and closed here.
        unsafe {
            if OpenClipboard(null_mut()) == 0 {
                return None;
            }
            let mut format = 0;
            while numbers.len() < MAX_FORMATS {
                format = EnumClipboardFormats(format);
                if format == 0 {
                    break;
                }
                numbers.push(format);
            }
            CloseClipboard();
        }
        Some(
            numbers
                .into_iter()
                .map(|number| (number, name(number)))
                .collect(),
        )
    }

    fn name(format: u32) -> Option<String> {
        if format < FIRST_REGISTERED {
            return None;
        }
        let mut name = [0u16; 256];
        // SAFETY: written within the length given.
        let length =
            unsafe { GetClipboardFormatNameW(format, name.as_mut_ptr(), name.len() as i32) };
        let length = usize::try_from(length).ok().filter(|&length| length > 0)?;
        Some(String::from_utf16_lossy(&name[..length.min(name.len())]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(formats: Option<Vec<(u32, Option<String>)>>) -> Update {
        Update {
            elapsed: Duration::from_millis(1234),
            sequence: 57,
            owner: "notepad.exe".to_owned(),
            formats,
        }
    }

    #[test]
    fn a_line_has_every_item() {
        let formats = vec![(13, None), (49161, Some("DataObject".to_owned()))];
        assert_eq!(
            line(&update(Some(formats)), Some(true)),
            "ms=1234 seq=57 owner=\"notepad.exe\" double=true \
             formats=[13, 49161 \"DataObject\"]\n"
        );
    }

    #[test]
    fn a_closed_clipboard_and_a_dropped_message_are_said() {
        assert_eq!(
            line(&update(None), None),
            "ms=1234 seq=57 owner=\"notepad.exe\" double=dropped formats=[] (not opened)\n"
        );
    }

    #[test]
    fn names_cannot_break_or_reorder_the_line() {
        let mut seen = update(Some(vec![(49152, Some("a\r\nb\u{202e}c".to_owned()))]));
        seen.owner = "x\n\u{2066}.exe".to_owned();
        let line = line(&seen, Some(false));
        assert_eq!(line.matches('\n').count(), 1);
        assert!(!line.contains(['\r', '\u{202e}', '\u{2066}']));
    }

    #[test]
    fn lines_are_appended_until_the_file_is_full() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE);
        append(&path, &update(None), Some(false));
        append(&path, &update(None), Some(true));
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2);
        std::fs::write(&path, vec![b'x'; MAX_BYTES as usize]).unwrap();
        append(&path, &update(None), Some(false));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), MAX_BYTES);
    }
}
