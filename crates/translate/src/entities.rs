// SPDX-License-Identifier: MPL-2.0
//! HTML character references in a translation (#1175).
//!
//! The model sometimes writes `&#8212;` or `&amp;` where the text should read
//! `—` or `&`. [`decode`] turns the standard references back into plain text,
//! once and left to right (what a reference produces is not scanned again, so
//! `&amp;lt;` becomes `&lt;`). It is no HTML parser: tags are not touched.
//!
//! Names come from the HTML standard's table (`markup5ever`, already in the
//! lockfile); numbers may carry leading zeros. What stays as written: a
//! reference without its `;`, an unknown name, a number that is no character,
//! and a reference to a control, a noncharacter or an invisible formatting
//! character (a newline, a bidirectional control, a soft hyphen, ...). The latter
//! must not turn into a character that the output limits and the display
//! sanitizing would have dealt with had it been typed.

/// Longest name worth looking at (`CounterClockwiseContourIntegral` is 31).
const MAX_NAME: usize = 40;

pub fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        match reference(tail) {
            Some((chars, used)) => {
                out.extend(chars.iter().flatten());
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

/// The characters of the reference after an `&` (one or two), and how many
/// bytes of `tail` (the body and its `;`) it used.
fn reference(tail: &str) -> Option<([Option<char>; 2], usize)> {
    let end = tail
        .bytes()
        .position(|b| !b.is_ascii_alphanumeric() && b != b'#')?;
    if tail.as_bytes()[end] != b';' {
        return None;
    }
    let body = &tail[..end];
    let (first, second) = if let Some(number) = body.strip_prefix('#') {
        let (digits, radix) = match number.strip_prefix(['x', 'X']) {
            Some(hex) => (hex, 16),
            None => (number, 10),
        };
        if digits.is_empty() {
            return None;
        }
        // The value is computed in one pass over the digits; leading zeros cost nothing and a value
        // past the last code point stops the scan.
        let mut value: u32 = 0;
        for b in digits.bytes() {
            let d = (b as char).to_digit(radix)?;
            value = value.checked_mul(radix)?.checked_add(d)?;
            if value > 0x10FFFF {
                return None;
            }
        }
        (value, 0)
    } else {
        if body.len() > MAX_NAME {
            return None;
        }
        // The table keys carry the `;`; only whole names count.
        let key = &tail[..=end];
        *markup5ever::data::NAMED_ENTITIES.get(key)?
    };
    let first = char::from_u32(first)?;
    let second = match second {
        0 => None,
        n => Some(char::from_u32(n)?),
    };
    if is_unsafe(first) || second.is_some_and(is_unsafe) {
        return None;
    }
    Some(([Some(first), second], end + 1))
}

/// Controls, noncharacters and the invisible characters that reorder or hide
/// text; a reference to one stays as written. Beyond the BMP ranges, the
/// supplementary ones are the Unicode `Cf` characters that are also
/// `Default_Ignorable_Code_Point` (U+1BCA0..1BCA3, U+1D173..1D17A, tags).
fn is_unsafe(c: char) -> bool {
    let n = c as u32;
    c.is_control()
        || (n & 0xFFFE) == 0xFFFE
        || (0xFDD0..=0xFDEF).contains(&n)
        || matches!(c,
            '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e007f}')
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
    fn decodes_standard_names_and_leading_zeros() {
        assert_eq!(
            decode("caf&eacute; &AMP; &NotEqualTilde;"),
            "café & \u{2242}\u{338}"
        );
        assert_eq!(decode("&#0000008212; &#x000002014;"), "— —");
        assert_eq!(decode("?a=1&amp;b=2"), "?a=1&b=2");
    }

    #[test]
    fn keeps_references_to_controls_and_invisibles() {
        for s in [
            "&#xFFFF;",
            "&#xFDD0;",
            "&#x1FFFE;",
            "&#x61c;",
            "&#x00ad;",
            "&#x000000;",
            "&shy;",
            "&NewLine;",
            "&Tab;",
            "&#10;",
            "&#13;",
            "&#0;",
            "&#x1b;",
            "&#9;",
            "&#x7f;",
            "&#x202e;",
            "&#8238;",
            "&#x200b;",
            "&#x85;",
            "&#x2028;",
            "&#x1BCA0;",
            "&#x1BCA3;",
            "&#x1D173;",
            "&#x1D17A;",
        ] {
            assert_eq!(decode(s), s, "{s}");
        }
    }
}
