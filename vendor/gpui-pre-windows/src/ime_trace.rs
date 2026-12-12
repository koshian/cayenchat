//! CayenChat measurement (#1430), test builds only (`ime-trace` feature):
//! one `log` record per key, IME and IME-state event, under [`TARGET`]. The
//! app's test build writes them to a file; this crate only describes them.
//!
//! Never records text: composition and result strings are reported by length
//! and attributes, and printable keys by class, since a password field may be
//! focused.

use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Input::{Ime::*, KeyboardAndMouse::*},
        WindowsAndMessaging::*,
    },
};

pub(crate) const TARGET: &str = "cayenchat_ime_trace";

/// Upper bounds on what one composition line lists.
const MAX_ATTRS: usize = 512;
const MAX_CLAUSES: usize = 128;

fn emit(line: std::fmt::Arguments) {
    // Error passes the app's default `warn` level; the test build's logger
    // routes this target to the trace file, never to stderr.
    log::error!(target: TARGET, "{line}");
}

/// A keydown the message loop offered to the app (`translate_accelerator`).
pub(crate) fn key_down(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, app_handled: bool) {
    emit(format_args!(
        "{} hwnd={:#x} {} app_handled={app_handled}",
        message_name(msg),
        hwnd.0 as usize,
        key_fields(wparam, lparam),
    ));
}

/// Taken before the window procedure handles `msg`: the composition must be
/// read as the IME left it for this message.
pub(crate) fn before(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<String> {
    let detail = match msg {
        WM_KEYUP | WM_SYSKEYUP | WM_KEYDOWN | WM_SYSKEYDOWN => key_fields(wparam, lparam),
        WM_CHAR | WM_IME_CHAR | WM_SYSCHAR => String::new(),
        WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION => String::new(),
        WM_IME_NOTIFY => format!("command={}", notify_name(wparam.0 as u32)),
        WM_IME_SETCONTEXT => format!("active={}", wparam.0 != 0),
        WM_IME_COMPOSITION => composition_fields(hwnd, lparam),
        _ => return None,
    };
    Some(format!(
        "{} hwnd={:#x} {detail}",
        message_name(msg),
        hwnd.0 as usize
    ))
}

/// What the window procedure returned: `Some` is GPUI's own answer, `None`
/// went to `DefWindowProcW`.
pub(crate) fn after(line: Option<String>, handled: Option<isize>, discarding: bool) {
    let Some(line) = line else {
        return;
    };
    let ret = match handled {
        Some(value) => format!("ret={value}"),
        None => "ret=DefWindowProc".to_string(),
    };
    emit(format_args!("{line} {ret} discarding_commit={discarding}"));
}

/// `update_ime_enabled` changed the window's IME state.
pub(crate) fn ime_enabled(hwnd: HWND, enabled: bool, composing: Option<bool>, completed: bool) {
    let composing = match composing {
        Some(composing) => composing.to_string(),
        None => "unknown".to_string(),
    };
    emit(format_args!(
        "IME_ENABLED hwnd={:#x} enabled={enabled} composing={composing} completed_by_1081={completed}",
        hwnd.0 as usize
    ));
}

/// Whether `ctx` holds a composition string now.
pub(crate) fn composing(ctx: HIMC) -> bool {
    unsafe { ImmGetCompositionStringW(ctx, GCS_COMPSTR, None, 0) > 0 }
}

fn key_fields(wparam: WPARAM, lparam: LPARAM) -> String {
    let vk = wparam.0 as u16;
    let lparam = lparam.0 as u32;
    let pressed = |key: VIRTUAL_KEY| unsafe { GetKeyState(key.0 as i32) } < 0;
    let modifiers = format!(
        "shift={} ctrl={} alt={} win={}",
        pressed(VK_SHIFT),
        pressed(VK_CONTROL),
        pressed(VK_MENU),
        pressed(VK_LWIN) || pressed(VK_RWIN)
    );
    let flags = format!(
        "extended={} repeat={} released={}",
        (lparam >> 24) & 1,
        (lparam >> 30) & 1,
        (lparam >> 31) & 1
    );
    match key_name(vk) {
        Some(name) => format!(
            "vk={vk:#04x} name={name} scan={:#04x} {flags} {modifiers}",
            (lparam >> 16) & 0xff
        ),
        // A printable key says what was typed (maybe a password): neither
        // its virtual key nor its scan code is recorded.
        None => format!("vk=printable {flags} {modifiers}"),
    }
}

fn key_name(vk: u16) -> Option<&'static str> {
    Some(match VIRTUAL_KEY(vk) {
        VK_PROCESSKEY => "PROCESSKEY",
        VK_LEFT => "LEFT",
        VK_RIGHT => "RIGHT",
        VK_UP => "UP",
        VK_DOWN => "DOWN",
        VK_HOME => "HOME",
        VK_END => "END",
        VK_PRIOR => "PRIOR",
        VK_NEXT => "NEXT",
        VK_SHIFT => "SHIFT",
        VK_LSHIFT => "LSHIFT",
        VK_RSHIFT => "RSHIFT",
        VK_CONTROL => "CONTROL",
        VK_LCONTROL => "LCONTROL",
        VK_RCONTROL => "RCONTROL",
        VK_MENU => "MENU",
        VK_LMENU => "LMENU",
        VK_RMENU => "RMENU",
        VK_LWIN => "LWIN",
        VK_RWIN => "RWIN",
        VK_RETURN => "RETURN",
        VK_ESCAPE => "ESCAPE",
        VK_BACK => "BACK",
        VK_DELETE => "DELETE",
        VK_INSERT => "INSERT",
        VK_TAB => "TAB",
        VK_SPACE => "SPACE",
        VK_CONVERT => "CONVERT",
        VK_NONCONVERT => "NONCONVERT",
        VK_KANJI => "KANJI",
        VK_KANA => "KANA",
        VK_CAPITAL => "CAPITAL",
        VK_PACKET => "PACKET",
        VK_DBE_ALPHANUMERIC => "DBE_ALPHANUMERIC",
        VK_DBE_KATAKANA => "DBE_KATAKANA",
        VK_DBE_HIRAGANA => "DBE_HIRAGANA",
        VK_DBE_SBCSCHAR => "DBE_SBCSCHAR",
        VK_DBE_DBCSCHAR => "DBE_DBCSCHAR",
        VK_DBE_ROMAN => "DBE_ROMAN",
        VK_DBE_NOROMAN => "DBE_NOROMAN",
        VK_F1 => "F1",
        VK_F2 => "F2",
        VK_F3 => "F3",
        VK_F4 => "F4",
        VK_F5 => "F5",
        VK_F6 => "F6",
        VK_F7 => "F7",
        VK_F8 => "F8",
        VK_F9 => "F9",
        VK_F10 => "F10",
        VK_F11 => "F11",
        VK_F12 => "F12",
        _ if is_printable(vk) => return None,
        _ => "other",
    })
}

/// Letters, digits, the number pad's digits and operators, and the OEM
/// punctuation keys.
fn is_printable(vk: u16) -> bool {
    matches!(vk, 0x30..=0x39 | 0x41..=0x5a | 0x60..=0x6f | 0xba..=0xc0 | 0xdb..=0xdf | 0xe2)
}

fn composition_fields(hwnd: HWND, lparam: LPARAM) -> String {
    let flags = composition_flags(lparam.0 as u32);
    let ctx = unsafe { ImmGetContext(hwnd) };
    if ctx.is_invalid() {
        return format!("flags={flags} context=none");
    }
    let length = |kind| unsafe { ImmGetCompositionStringW(ctx, kind, None, 0) };
    let comp_units = length(GCS_COMPSTR) / 2;
    let result_units = length(GCS_RESULTSTR) / 2;
    let cursor = length(GCS_CURSORPOS);
    let delta = length(GCS_DELTASTART);
    let attrs = read_bytes(ctx, GCS_COMPATTR, MAX_ATTRS);
    let clauses = read_bytes(ctx, GCS_COMPCLAUSE, MAX_CLAUSES * 4);
    unsafe {
        let _ = ImmReleaseContext(hwnd, ctx);
    }
    let attrs = match attrs {
        Some((bytes, total)) => format!(
            "{}{}",
            runs(&bytes),
            if total > bytes.len() {
                "(truncated)"
            } else {
                ""
            }
        ),
        None => "-".to_string(),
    };
    let clauses = match clauses {
        Some((bytes, total)) => {
            let offsets: Vec<String> = bytes
                .chunks_exact(4)
                .map(|chunk| {
                    u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]).to_string()
                })
                .collect();
            format!(
                "[{}]{}",
                offsets.join(","),
                if total > bytes.len() {
                    "(truncated)"
                } else {
                    ""
                }
            )
        }
        None => "-".to_string(),
    };
    format!(
        "flags={flags} comp_len={comp_units} result_len={result_units} cursor={cursor} delta_start={delta} attrs={attrs} clauses={clauses}"
    )
}

/// The value of `kind` (attributes or clause offsets, never text), up to
/// `limit` bytes, with the full size. `None` when the IME has none.
fn read_bytes(ctx: HIMC, kind: IME_COMPOSITION_STRING, limit: usize) -> Option<(Vec<u8>, usize)> {
    let total = unsafe { ImmGetCompositionStringW(ctx, kind, None, 0) };
    if total <= 0 {
        return None;
    }
    let total = total as usize;
    let mut buffer = vec![0u8; total];
    let read = unsafe {
        ImmGetCompositionStringW(ctx, kind, Some(buffer.as_mut_ptr().cast()), total as u32)
    };
    if read <= 0 {
        return None;
    }
    buffer.truncate((read as usize).min(limit));
    Some((buffer, total))
}

/// Attribute bytes as runs, e.g. `1x3,2x4` for three target-converted and
/// four converted characters.
fn runs(bytes: &[u8]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut iter = bytes.iter().peekable();
    while let Some(&value) = iter.next() {
        let mut count = 1;
        while iter.peek() == Some(&&value) {
            iter.next();
            count += 1;
        }
        out.push(format!("{value}x{count}"));
    }
    format!("[{}]", out.join(","))
}

fn composition_flags(value: u32) -> String {
    const NAMES: [(u32, &str); 14] = [
        (0x0001, "COMPREADSTR"),
        (0x0002, "COMPREADATTR"),
        (0x0004, "COMPREADCLAUSE"),
        (0x0008, "COMPSTR"),
        (0x0010, "COMPATTR"),
        (0x0020, "COMPCLAUSE"),
        (0x0080, "CURSORPOS"),
        (0x0100, "DELTASTART"),
        (0x0200, "RESULTREADSTR"),
        (0x0400, "RESULTREADCLAUSE"),
        (0x0800, "RESULTSTR"),
        (0x1000, "RESULTCLAUSE"),
        (0x2000, "CS_INSERTCHAR"),
        (0x4000, "CS_NOMOVECARET"),
    ];
    let mut names: Vec<String> = NAMES
        .iter()
        .filter(|(bit, _)| value & bit != 0)
        .map(|(_, name)| (*name).to_string())
        .collect();
    let known = NAMES.iter().fold(0, |all, (bit, _)| all | bit);
    if value & !known != 0 {
        names.push(format!("{:#x}", value & !known));
    }
    if names.is_empty() {
        "0".to_string()
    } else {
        names.join("|")
    }
}

fn notify_name(command: u32) -> String {
    match command {
        0x1 => "CLOSESTATUSWINDOW".into(),
        0x2 => "OPENSTATUSWINDOW".into(),
        0x3 => "CHANGECANDIDATE".into(),
        0x4 => "CLOSECANDIDATE".into(),
        0x5 => "OPENCANDIDATE".into(),
        0x6 => "SETCONVERSIONMODE".into(),
        0x7 => "SETSENTENCEMODE".into(),
        0x8 => "SETOPENSTATUS".into(),
        0x9 => "SETCANDIDATEPOS".into(),
        0xa => "SETCOMPOSITIONFONT".into(),
        0xb => "SETCOMPOSITIONWINDOW".into(),
        0xc => "SETSTATUSWINDOWPOS".into(),
        0xd => "GUIDELINE".into(),
        0xe => "PRIVATE".into(),
        other => format!("{other:#x}"),
    }
}

fn message_name(msg: u32) -> &'static str {
    match msg {
        WM_KEYDOWN => "WM_KEYDOWN",
        WM_KEYUP => "WM_KEYUP",
        WM_SYSKEYDOWN => "WM_SYSKEYDOWN",
        WM_SYSKEYUP => "WM_SYSKEYUP",
        WM_CHAR => "WM_CHAR",
        WM_SYSCHAR => "WM_SYSCHAR",
        WM_IME_CHAR => "WM_IME_CHAR",
        WM_IME_STARTCOMPOSITION => "WM_IME_STARTCOMPOSITION",
        WM_IME_ENDCOMPOSITION => "WM_IME_ENDCOMPOSITION",
        WM_IME_COMPOSITION => "WM_IME_COMPOSITION",
        WM_IME_NOTIFY => "WM_IME_NOTIFY",
        WM_IME_SETCONTEXT => "WM_IME_SETCONTEXT",
        _ => "WM_OTHER",
    }
}
