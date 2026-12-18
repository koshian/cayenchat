// SPDX-License-Identifier: GPL-3.0-only
//! The key that opens the translation window from another app (#1179): a key
//! combination in the form GPUI reports a key (`ctrl-shift-t`), turned into
//! what each system's own hotkey call takes. The tables are plain functions
//! so they are tested on every system, though only one is used on each.

use gpui::{Keystroke, OperatingSystem};

/// The system the keys are written for: GPUI spells the platform key `cmd`,
/// `super` or `win` by it.
const HOST_OS: OperatingSystem = if cfg!(target_os = "macos") {
    OperatingSystem::Mac
} else if cfg!(target_os = "windows") {
    OperatingSystem::Windows
} else {
    OperatingSystem::Linux
};

/// A key combination for a global hotkey.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// Cmd on macOS, the Windows key on Windows.
    pub platform: bool,
    /// The key by its unshifted name: a letter, a digit, a symbol, `f1`,
    /// `space`, `left` and the like.
    pub key: String,
}

/// The shifted character of a US keyboard and the key it is on. GPUI reports
/// Shift with a symbol on macOS as the shifted character (`cmd-}`), but a
/// hotkey is a key and Shift.
const SHIFTED: [(char, char); 21] = [
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
    ('_', '-'),
    ('+', '='),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
    ('~', '`'),
];

/// The keys that are not a character, by GPUI's name.
const NAMED: [&str; 13] = [
    "space",
    "enter",
    "tab",
    "backspace",
    "delete",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
    "right",
];

/// The last function key every system here can register.
const LAST_FUNCTION_KEY: u32 = 20;

impl Hotkey {
    /// The hotkey for a key as kept in settings, or `None` when it is not one
    /// that can be registered (no key, a modifier alone, a key the tables do
    /// not know, Fn).
    pub fn parse(source: &str) -> Option<Self> {
        let keystroke = Keystroke::parse_with_os(source, HOST_OS).ok()?;
        let modifiers = &keystroke.modifiers;
        if modifiers.function {
            return None;
        }
        let mut shift = modifiers.shift;
        let mut key = keystroke.key.clone();
        let mut chars = key.chars();
        if let (Some(only), None) = (chars.next(), chars.next())
            && let Some((_, base)) = SHIFTED.iter().find(|(shifted, _)| *shifted == only)
        {
            shift = true;
            key = base.to_string();
        }
        supported(&key).then_some(Self {
            control: modifiers.control,
            alt: modifiers.alt,
            shift,
            platform: modifiers.platform,
            key,
        })
    }
}

/// The function key's number in `f5`, if it is one.
fn function_key(key: &str) -> Option<u32> {
    let number: u32 = key.strip_prefix('f')?.parse().ok()?;
    (1..=LAST_FUNCTION_KEY).contains(&number).then_some(number)
}

fn supported(key: &str) -> bool {
    let mut chars = key.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        return only.is_ascii_lowercase() || only.is_ascii_digit() || symbol(only);
    }
    NAMED.contains(&key) || function_key(key).is_some()
}

fn symbol(key: char) -> bool {
    "-=[]\\;',./`".contains(key)
}

/// macOS's virtual key code (`kVK_*` of Carbon's Events.h; the position of
/// the key, so it does not depend on the layout).
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn macos_code(key: &str) -> Option<u32> {
    if let Some(number) = function_key(key) {
        // F1..F20.
        return [
            122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80,
            90,
        ]
        .get(number as usize - 1)
        .copied();
    }
    Some(match key {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "o" => 31,
        "u" => 32,
        "[" => 33,
        "i" => 34,
        "p" => 35,
        "enter" => 36,
        "l" => 37,
        "j" => 38,
        "'" => 39,
        "k" => 40,
        ";" => 41,
        "\\" => 42,
        "," => 43,
        "/" => 44,
        "n" => 45,
        "m" => 46,
        "." => 47,
        "tab" => 48,
        "space" => 49,
        "`" => 50,
        "backspace" => 51,
        "delete" => 117,
        "home" => 115,
        "pageup" => 116,
        "end" => 119,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ => return None,
    })
}

/// Windows' virtual key code (`VK_*`). A letter or a digit is its ASCII code;
/// a symbol is the OEM key of a US keyboard.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn windows_code(key: &str) -> Option<u32> {
    if let Some(number) = function_key(key) {
        // VK_F1 is 0x70.
        return Some(0x70 + number - 1);
    }
    let mut chars = key.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        return match only {
            'a'..='z' => Some(u32::from(only.to_ascii_uppercase())),
            '0'..='9' => Some(u32::from(only)),
            ';' => Some(0xBA),
            '=' => Some(0xBB),
            ',' => Some(0xBC),
            '-' => Some(0xBD),
            '.' => Some(0xBE),
            '/' => Some(0xBF),
            '`' => Some(0xC0),
            '[' => Some(0xDB),
            '\\' => Some(0xDC),
            ']' => Some(0xDD),
            '\'' => Some(0xDE),
            _ => None,
        };
    }
    Some(match key {
        "backspace" => 0x08,
        "tab" => 0x09,
        "enter" => 0x0D,
        "space" => 0x20,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "right" => 0x27,
        "up" => 0x26,
        "down" => 0x28,
        "delete" => 0x2E,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Option<Hotkey> {
        Hotkey::parse(source)
    }

    #[test]
    fn a_key_with_modifiers_is_a_hotkey() {
        assert_eq!(
            parse("ctrl-shift-t"),
            Some(Hotkey {
                control: true,
                alt: false,
                shift: true,
                platform: false,
                key: "t".into(),
            })
        );
        assert!(parse("alt-f5").is_some_and(|hotkey| hotkey.alt && hotkey.key == "f5"));
        assert!(parse("ctrl-space").is_some());
    }

    #[test]
    fn a_shifted_symbol_is_its_key_and_shift() {
        let hotkey = parse("ctrl-}").unwrap();
        assert_eq!(hotkey.key, "]");
        assert!(hotkey.shift && hotkey.control);
    }

    #[test]
    fn what_cannot_be_registered_is_not_a_hotkey() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("ctrl-shift"), None);
        assert_eq!(parse("ctrl-escape"), None);
        assert_eq!(parse("ctrl-é"), None);
        assert_eq!(parse("ctrl-f21"), None);
        assert_eq!(parse("fn-t"), None);
    }

    #[test]
    fn every_supported_key_has_a_code_on_both_systems() {
        let mut keys: Vec<String> = ('a'..='z').map(String::from).collect();
        keys.extend(('0'..='9').map(String::from));
        keys.extend("-=[]\\;',./`".chars().map(String::from));
        keys.extend(NAMED.iter().map(|name| (*name).to_owned()));
        keys.extend((1..=LAST_FUNCTION_KEY).map(|number| format!("f{number}")));
        for key in &keys {
            assert!(supported(key), "{key}");
            assert!(macos_code(key).is_some(), "macOS {key}");
            assert!(windows_code(key).is_some(), "Windows {key}");
        }
        // Distinct keys are distinct codes.
        for code in [macos_code, windows_code] {
            let mut codes: Vec<u32> = keys.iter().filter_map(|key| code(key)).collect();
            codes.sort_unstable();
            codes.dedup();
            assert_eq!(codes.len(), keys.len());
        }
        assert_eq!(macos_code("t"), Some(17));
        assert_eq!(windows_code("t"), Some(0x54));
    }
}
