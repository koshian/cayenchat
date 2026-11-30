// SPDX-License-Identifier: MPL-2.0
//! HTML character references in a translation (#1175).
//!
//! The model sometimes writes `&#8212;` or `&amp;` where the text should read
//! `—` or `&`. [`decode`] turns the standard references back into plain text,
//! once and left to right (what a reference produces is not scanned again, so
//! `&amp;lt;` becomes `&lt;`). It is no HTML parser: tags are not touched.
//!
//! What stays as written: a reference without its `;`, an unknown name, a
//! number that is no character, and a reference to a control or an invisible
//! formatting character (a newline, a bidirectional control, ...). The latter
//! must not turn into a character that the output limits and the display
//! sanitizing would have dealt with had it been typed.

/// The named references the model is likely to write (HTML 4 punctuation and
/// the common symbols). Anything else stays as written.
const NAMED: &[(&str, char)] = &[
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", '\u{a0}'),
    ("mdash", '—'),
    ("ndash", '–'),
    ("hellip", '…'),
    ("lsquo", '‘'),
    ("rsquo", '’'),
    ("ldquo", '“'),
    ("rdquo", '”'),
    ("laquo", '«'),
    ("raquo", '»'),
    ("bull", '•'),
    ("middot", '·'),
    ("copy", '©'),
    ("reg", '®'),
    ("trade", '™'),
    ("times", '×'),
    ("divide", '÷'),
    ("deg", '°'),
    ("euro", '€'),
    ("pound", '£'),
    ("yen", '¥'),
    ("cent", '¢'),
    ("sect", '§'),
    ("para", '¶'),
    ("larr", '←'),
    ("rarr", '→'),
];

/// Longest reference body worth looking at (`#x10FFFF` is 8, `hellip` 6).
const MAX_BODY: usize = 10;

pub fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        match reference(tail) {
            Some((c, used)) => {
                out.push(c);
                rest = &tail[used..];
            }
            None => {
                out.push('&');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The character of the reference after an `&`, and how many bytes of `tail`
/// (the body and its `;`) it used.
fn reference(tail: &str) -> Option<(char, usize)> {
    let end = tail.bytes().take(MAX_BODY + 1).position(|b| b == b';')?;
    let body = &tail[..end];
    let c = if let Some(number) = body.strip_prefix('#') {
        let (digits, radix) = match number.strip_prefix(['x', 'X']) {
            Some(hex) => (hex, 16),
            None => (number, 10),
        };
        if digits.is_empty() || !digits.bytes().all(|b| (b as char).is_digit(radix)) {
            return None;
        }
        char::from_u32(u32::from_str_radix(digits, radix).ok()?)?
    } else {
        NAMED.iter().find(|(name, _)| *name == body)?.1
    };
    (!is_unsafe(c)).then_some((c, end + 1))
}

/// Controls and the invisible characters that reorder or hide text.
fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn decodes_numeric_and_named_references() {
        assert_eq!(
            decode("a &#8212; b &#x2014; c &#X2014; &mdash;"),
            "a — b — c — —"
        );
        assert_eq!(
            decode("&amp; &quot;x&quot; &lt;b&gt; &apos;"),
            "& \"x\" <b> '"
        );
    }

    #[test]
    fn leaves_plain_text_and_bad_references_alone() {
        for s in [
            "Tom & Jerry",
            "a&b",
            "&",
            "&;",
            "&#;",
            "&#x;",
            "&#12",
            "&amp",
            "&unknown;",
            "&#xZZ;",
            "&#-1;",
            "&#1114112;",
            "&#xD800;",
            "&#99999999999;",
            "AT&T;",
            "&&",
            "?a=1&b=2;",
        ] {
            assert_eq!(decode(s), s, "{s}");
        }
        assert_eq!(decode("<b>bold</b>"), "<b>bold</b>");
        assert_eq!(decode("日本語 — そのまま"), "日本語 — そのまま");
    }

    #[test]
    fn decodes_once() {
        assert_eq!(decode("&amp;lt;"), "&lt;");
        assert_eq!(decode("&amp;#8212;"), "&#8212;");
        assert_eq!(decode("&&amp;"), "&&");
    }

    #[test]
    fn keeps_references_to_controls_and_invisibles() {
        for s in [
            "&#10;", "&#13;", "&#0;", "&#x1b;", "&#9;", "&#x7f;", "&#x202e;", "&#8238;",
            "&#x200b;", "&#x85;", "&#x2028;",
        ] {
            assert_eq!(decode(s), s, "{s}");
        }
    }
}
