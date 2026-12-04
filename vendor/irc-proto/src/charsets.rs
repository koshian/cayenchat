//! Per-target character encodings for the text of `PRIVMSG` and `NOTICE`,
//! and the way Japanese text is written.
//!
//! A connection decodes and encodes whole lines with one encoding. When a
//! [`BodyCharsets`] is given to the codec, the text of a `PRIVMSG` or
//! `NOTICE` whose target it knows is converted with the encoding it names
//! instead, while everything in front of the text (tags, prefix, command and
//! the target itself) keeps the connection's encoding, so a target means the
//! same bytes whatever its text uses.
//!
//! Free text sent in ISO-2022-JP, Shift_JIS or EUC-JP (message text and
//! CTCP ACTION, topics, reasons, the away message, the real name) first has a
//! few characters that `encoding_rs` cannot write replaced with their CP932
//! counterparts, so it goes out as nkf would send it (see [`encode_text`]).
//! Names, messages to credential services, other CTCP texts and anything
//! received are never replaced.

use std::{borrow::Cow, fmt, sync::Arc};

use encoding_rs::Encoding;

/// The former label of the ISO-2022-JP variant that keeps half-width
/// katakana (Perl's `7bit-jis`, #913). It is not a WHATWG label; it is still
/// read, as ISO-2022-JP, so settings saved with it keep working.
pub const LEGACY_KEEP_KANA_LABEL: &str = "7bit-jis";

/// An encoding to write in. ISO-2022-JP text is written with half-width
/// katakana (U+FF61..=U+FF9F) as they are, with `ESC ( I`, where
/// `encoding_rs` turns them into full-width ones. Decoding is the encoding's
/// own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Charset {
    /// The encoding the text is converted with.
    pub encoding: &'static Encoding,
}

impl Charset {
    /// A charset writing in `encoding`.
    pub const fn plain(encoding: &'static Encoding) -> Self {
        Self { encoding }
    }

    /// The charset a label stands for: a WHATWG label whose encoder writes
    /// the same encoding (not UTF-16 or "replacement"), or the former
    /// `7bit-jis`, which is ISO-2022-JP.
    pub fn for_label(label: &str) -> Option<Self> {
        if label.trim().eq_ignore_ascii_case(LEGACY_KEEP_KANA_LABEL) {
            return Some(Self::plain(encoding_rs::ISO_2022_JP));
        }
        Encoding::for_label(label.as_bytes())
            .filter(|encoding| encoding.output_encoding() == *encoding)
            .map(Self::plain)
    }

    /// Whether this writes ISO-2022-JP.
    pub fn is_iso_2022_jp(self) -> bool {
        self.encoding == encoding_rs::ISO_2022_JP
    }
}

/// Chooses the encoding of message text by the message's target.
pub trait BodyCharsets: Send + Sync {
    /// Whether no target has its own encoding. Checked first on every line,
    /// so it must be cheap.
    fn is_empty(&self) -> bool;
    /// The encoding of text received in `target`, if it differs from the
    /// connection's.
    fn decoder(&self, target: &str) -> Option<&'static Encoding>;
    /// The encoding of text sent to `target`, if it differs from the
    /// connection's.
    fn encoder(&self, target: &str) -> Option<Charset>;
    /// Takes the encoding fixed for exactly this `line` when it was queued
    /// (`Some(None)`: the connection's), so a change made while the line
    /// waits does not alter its bytes. Asked once for each line the codec
    /// writes, before [`BodyCharsets::encoder`] is.
    fn take_pin(&self, _line: &str) -> Option<Pin> {
        None
    }
    /// Called when the codec drops a line holding CR, LF or NUL instead of
    /// writing it. The line itself is not passed on: it may hold secrets.
    fn refused_line(&self) {}
}

/// What was fixed for a queued line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pin {
    /// Write the text in this encoding (`None`: the connection's).
    Encoding(Option<Charset>),
    /// The connection no longer allows the encoding the line was checked
    /// for: write nothing rather than bytes that were never checked.
    Skip,
}

/// An encoding fixed in advance for the text of every message to any target;
/// `None` is the connection's.
pub struct Fixed(pub Option<Charset>);

impl BodyCharsets for Fixed {
    fn is_empty(&self) -> bool {
        false
    }
    fn decoder(&self, _target: &str) -> Option<&'static Encoding> {
        None
    }
    fn encoder(&self, _target: &str) -> Option<Charset> {
        self.0
    }
}

/// A shared [`BodyCharsets`], carried by a client configuration.
#[derive(Clone)]
pub struct BodyCharsetsHandle(pub Arc<dyn BodyCharsets>);

impl fmt::Debug for BodyCharsetsHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BodyCharsetsHandle").finish_non_exhaustive()
    }
}

impl PartialEq for BodyCharsetsHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Where the target and the text of a `PRIVMSG` or `NOTICE` lie in a line.
struct TextSpan {
    target: std::ops::Range<usize>,
    /// The first byte of the text, which is where the encoding changes.
    text: usize,
}

fn skip_spaces(line: &[u8], mut at: usize) -> usize {
    while line.get(at) == Some(&b' ') {
        at += 1;
    }
    at
}

fn word_end(line: &[u8], at: usize) -> usize {
    line[at..]
        .iter()
        .position(|byte| matches!(byte, b' ' | b'\r' | b'\n'))
        .map_or(line.len(), |offset| at + offset)
}

/// Where the command of a line lies, after its tags and prefix.
fn command_span(line: &[u8]) -> std::ops::Range<usize> {
    let mut at = 0;
    // Tags, then the prefix, each one word.
    for marker in [b'@', b':'] {
        if line.get(at) == Some(&marker) {
            at = skip_spaces(line, word_end(line, at));
        }
    }
    at..word_end(line, at)
}

/// Finds the target and the text of a `PRIVMSG` or `NOTICE` line by its
/// ASCII structure alone, so it works on encoded bytes. `None` for any other
/// line and for a message with no text.
fn text_span(line: &[u8]) -> Option<TextSpan> {
    let span = command_span(line);
    let command_end = span.end;
    let command = &line[span];
    if !(command.eq_ignore_ascii_case(b"PRIVMSG") || command.eq_ignore_ascii_case(b"NOTICE")) {
        return None;
    }
    let target_start = skip_spaces(line, command_end);
    let target_end = word_end(line, target_start);
    if target_start == target_end || line.get(target_end) != Some(&b' ') {
        return None;
    }
    Some(TextSpan {
        target: target_start..target_end,
        text: skip_spaces(line, target_end),
    })
}

/// Decodes `bytes` with `encoding`. ISO-2022-JP additionally reads a raw
/// JIS X 0201 katakana byte (0xA1-0xDF, "8bit JIS") that stands outside any
/// designation as the half-width katakana it means, as nkf does, instead of
/// U+FFFD; see [`wrap_raw_katakana`].
fn decode_bytes<'a>(encoding: &'static Encoding, bytes: &'a [u8]) -> Cow<'a, str> {
    if encoding == encoding_rs::ISO_2022_JP {
        if let Cow::Owned(wrapped) = wrap_raw_katakana(bytes) {
            return Cow::Owned(
                encoding
                    .decode_without_bom_handling(&wrapped)
                    .0
                    .into_owned(),
            );
        }
    }
    encoding.decode_without_bom_handling(bytes).0
}

/// The designation state of an ISO-2022-JP byte stream.
#[derive(Clone, Copy, PartialEq)]
enum JisState {
    Ascii,
    Roman,
    Katakana,
    /// JIS X 0208 (or anything else two-byte).
    Kanji,
}

/// The designation at the start of `rest` (which begins with ESC) and its length.
fn designation(rest: &[u8]) -> Option<(JisState, usize)> {
    match rest {
        [_, b'(', b'B', ..] => Some((JisState::Ascii, 3)),
        [_, b'(', b'J', ..] => Some((JisState::Roman, 3)),
        [_, b'(', b'I', ..] => Some((JisState::Katakana, 3)),
        [_, b'$', b'@' | b'B', ..] => Some((JisState::Kanji, 3)),
        _ => None,
    }
}

/// Rewrites each run of raw 0xA1-0xDF bytes found in the ASCII or Roman state
/// as ESC ( I, the same bytes with the high bit cleared, and the escape that
/// restores the state, so the existing decoder reads them as JIS X 0201
/// katakana. Bytes inside a katakana or two-byte designation are left as they
/// are (U+FFFD, as before), and so is everything else. Borrows the input when
/// there is nothing to rewrite.
fn wrap_raw_katakana(bytes: &[u8]) -> Cow<'_, [u8]> {
    const ESC: u8 = 0x1b;
    const SO: u8 = 0x0e;
    const SI: u8 = 0x0f;
    // Two escapes with nothing between them are an error in the decoder, so a
    // switch to katakana drops a switch back to ASCII or Roman just before it.
    fn open_katakana(out: &mut Vec<u8>) {
        if out.ends_with(b"\x1b(B") || out.ends_with(b"\x1b(J") {
            out.truncate(out.len() - 3);
        }
        out.extend_from_slice(b"\x1b(I");
    }
    if !bytes
        .iter()
        .any(|byte| (0xa1..=0xdf).contains(byte) || matches!(*byte, SO | SI))
    {
        return Cow::Borrowed(bytes);
    }
    let mut out = Vec::with_capacity(bytes.len() + 8);
    let mut state = JisState::Ascii;
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        if byte == ESC {
            if let Some((new_state, len)) = designation(&bytes[at..]) {
                state = new_state;
                out.extend_from_slice(&bytes[at..at + len]);
                at += len;
                continue;
            }
        }
        let restore = if state == JisState::Roman { b'J' } else { b'B' };
        if matches!(state, JisState::Ascii | JisState::Roman) && (0xa1..=0xdf).contains(&byte) {
            open_katakana(&mut out);
            while let Some(&raw) = bytes.get(at).filter(|raw| (0xa1..=0xdf).contains(*raw)) {
                out.push(raw & 0x7f);
                at += 1;
            }
            // Before a designation the restore is left out (two escapes in a
            // row are an error); that designation sets the state anyway.
            if !(bytes.get(at) == Some(&ESC) && designation(&bytes[at..]).is_some()) {
                out.extend_from_slice(&[ESC, b'(', restore]);
            }
            continue;
        }
        if matches!(state, JisState::Ascii | JisState::Roman) && byte == SI {
            at += 1;
            continue;
        }
        if matches!(state, JisState::Ascii | JisState::Roman) && byte == SO {
            // A shifted section: katakana as raw or designated bytes, up to SI,
            // an ESC, or the end. Other bytes pass through, outside ESC ( I.
            at += 1;
            let mut open = false;
            while let Some(&inner) = bytes.get(at) {
                if inner == SI || inner == ESC {
                    break;
                }
                at += 1;
                if (0xa1..=0xdf).contains(&inner) || (0x21..=0x5f).contains(&inner) {
                    if !open {
                        open_katakana(&mut out);
                        open = true;
                    }
                    out.push(inner & 0x7f);
                } else {
                    if open {
                        out.extend_from_slice(&[ESC, b'(', restore]);
                        open = false;
                    }
                    out.push(inner);
                }
            }
            // Before a designation the restore is left out (two escapes in a
            // row are an error); before any other ESC it is written, so the
            // decoder is back in the tracked state when it meets that ESC.
            let before_designation = bytes.get(at) == Some(&ESC) && designation(&bytes[at..]).is_some();
            if open && at < bytes.len() && !before_designation {
                out.extend_from_slice(&[ESC, b'(', restore]);
            }
            if bytes.get(at) == Some(&SI) {
                at += 1;
            }
            continue;
        }
        out.push(byte);
        at += 1;
    }
    Cow::Owned(out)
}

/// Decodes a received line (without malformed bytes failing): the connection's
/// `encoding` for the whole of it, except the text of a `PRIVMSG` or
/// `NOTICE` to a target with its own decoder.
pub fn decode_line(
    line: &[u8],
    encoding: &'static Encoding,
    charsets: Option<&dyn BodyCharsets>,
) -> String {
    if let Some(charsets) = charsets.filter(|charsets| !charsets.is_empty()) {
        if let Some(span) = text_span(line) {
            let target = decode_bytes(encoding, &line[span.target.clone()]);
            if let Some(text_encoding) = charsets.decoder(&target) {
                let head = decode_bytes(encoding, &line[..span.text]);
                let text = decode_bytes(text_encoding, &line[span.text..]);
                return format!("{head}{text}");
            }
        }
    }
    decode_bytes(encoding, line).into_owned()
}

/// Whether `encoding` is one of those whose free text is written with
/// [`compat_text`].
fn is_japanese(encoding: &'static Encoding) -> bool {
    [
        encoding_rs::ISO_2022_JP,
        encoding_rs::SHIFT_JIS,
        encoding_rs::EUC_JP,
    ]
    .contains(&encoding)
}

/// `text` with the characters the WHATWG tables of a Japanese encoding do not
/// write as expected replaced (#1253). `encoding_rs` maps JIS X 0208 as CP932
/// does, so the characters the JIS standard (and Mac and Linux input methods)
/// uses for some codes become the CP932 ones, which gives the bytes nkf
/// writes by default. The yen sign and the overline are the ASCII bytes 0x5C
/// and 0x7E, so ISO-2022-JP does not switch to `ESC ( J` for them. Text in
/// any other encoding is left as it is.
fn compat_text<'a>(text: &'a str, encoding: &'static Encoding) -> Cow<'a, str> {
    fn replacement(ch: char) -> Option<char> {
        Some(match ch {
            '\u{301c}' => '\u{ff5e}',
            '\u{2016}' => '\u{2225}',
            '\u{2014}' => '\u{2015}',
            '\u{a2}' => '\u{ffe0}',
            '\u{a3}' => '\u{ffe1}',
            '\u{ac}' => '\u{ffe2}',
            '\u{a6}' => '\u{ffe4}',
            '\u{a5}' => '\\',
            '\u{203e}' => '~',
            _ => return None,
        })
    }
    if !is_japanese(encoding) || !text.chars().any(|ch| replacement(ch).is_some()) {
        return Cow::Borrowed(text);
    }
    text.chars()
        .map(|ch| replacement(ch).unwrap_or(ch))
        .collect::<String>()
        .into()
}

/// Encodes free text of a message in `charset`, and says whether a character
/// was lost. This is both how the text is written and the judgement of what
/// can be written, so the two cannot differ. In the Japanese encodings the
/// compatibility replacements come first; then [`encode_exact`].
pub fn encode_text(text: &str, charset: Charset) -> (Vec<u8>, bool) {
    encode_exact(&compat_text(text, charset.encoding), charset)
}

/// Encodes `text` without replacing anything. In ISO-2022-JP, each run of
/// half-width katakana is written as `ESC ( I`, one byte per character
/// (`c - 0xFF61 + 0x21`), and `ESC ( B`; the rest goes through `encoding_rs`.
fn encode_exact(text: &str, charset: Charset) -> (Vec<u8>, bool) {
    fn is_kana(ch: char) -> bool {
        ('\u{ff61}'..='\u{ff9f}').contains(&ch)
    }
    if !(charset.is_iso_2022_jp() && text.chars().any(is_kana)) {
        let (bytes, _, lost) = charset.encoding.encode(text);
        return (bytes.into_owned(), lost);
    }
    let mut bytes = Vec::with_capacity(text.len());
    let mut lost = false;
    let mut rest = text;
    while !rest.is_empty() {
        let kana = is_kana(rest.chars().next().unwrap_or_default());
        let end = rest.find(|ch| is_kana(ch) != kana).unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        let mut chunk = Vec::new();
        if kana {
            chunk.extend_from_slice(b"\x1b(I");
            chunk.extend(run.chars().map(|ch| (u32::from(ch) - 0xff61 + 0x21) as u8));
            chunk.extend_from_slice(b"\x1b(B");
        } else {
            let (encoded, _, run_lost) = charset.encoding.encode(run);
            chunk.extend_from_slice(&encoded);
            lost |= run_lost;
        }
        // Two escape sequences with nothing between them are an error in the
        // WHATWG decoder, so the switch back to ASCII is left out where the
        // next run switches again.
        if chunk.first() == Some(&0x1b) && bytes.ends_with(b"\x1b(B") {
            bytes.truncate(bytes.len() - 3);
        }
        bytes.extend_from_slice(&chunk);
        rest = tail;
    }
    (bytes, lost)
}

/// Whether `target` is a service that takes passwords, by nickname, also as
/// `nick@server` (`Q@CServe.quakenet.org`, `X@channels.undernet.org`).
pub fn is_credential_service(target: &str) -> bool {
    let name = target.split('@').next().unwrap_or(target);
    ["NICKSERV", "CHANSERV", "USERSERV", "Q", "X", "AUTHSERV"]
        .iter()
        .any(|service| name.eq_ignore_ascii_case(service))
}

/// Whether any recipient in `targets` (a `,` separated list) is a
/// [credential service](is_credential_service).
pub fn is_credential_target(targets: &str) -> bool {
    targets.split(',').any(is_credential_service)
}

/// Encodes the text of a message to `targets`: the parameter itself, without
/// the `:` that may mark it in a line. Only what a person reads is
/// free text, written with [`encode_text`]: a plain message or the
/// description of a CTCP ACTION. What a program reads keeps its characters
/// ([`encode_exact`]): anything sent to a credential service, and every other
/// CTCP request or reply (a `PING` argument must come back as it was).
fn encode_message(targets: &str, text: &str, charset: Charset) -> (Vec<u8>, bool) {
    let ctcp = text.strip_prefix('\u{1}');
    if is_credential_target(targets) || ctcp.is_some_and(|body| !body.starts_with("ACTION ")) {
        encode_exact(text, charset)
    } else {
        encode_text(text, charset)
    }
}

/// What a recipient who reads `charset` gets for the message `text` to
/// `targets`: the form a server's echo of it has.
pub fn as_received<'a>(targets: &str, text: &'a str, charset: Charset) -> Cow<'a, str> {
    if charset.encoding == encoding_rs::UTF_8 {
        return Cow::Borrowed(text);
    }
    let bytes = encode_message(targets, text, charset).0;
    Cow::Owned(decode_bytes(charset.encoding, &bytes).into_owned())
}

/// Where the free text of a line other than a message begins: a topic, a
/// reason, an away message or a real name. `None` for any other command,
/// whose parameters are names, keys or secrets.
fn free_text_start(line: &[u8]) -> Option<usize> {
    let command = command_span(line);
    let mut at = skip_spaces(line, command.end);
    // The parameters in front of the text.
    let names = match line[command].to_ascii_uppercase().as_slice() {
        b"QUIT" | b"AWAY" | b"SETNAME" => 0,
        b"TOPIC" | b"PART" => 1,
        b"KICK" => 2,
        b"USER" => 3,
        _ => return None,
    };
    for _ in 0..names {
        at = skip_spaces(line, word_end(line, at));
    }
    (at < line.len()).then_some(at)
}

/// Encodes a line that is no message with a text, or such a message up to the
/// end of its target. ISO-2022-JP stays in JIS Roman after a yen sign or an
/// overline through the ASCII that follows, so where one is held, each name in front of the trailing parameter (a word, or
/// an item of a `,` list) is encoded on its own: it returns to ASCII at its end
/// and is the same bytes as in a JOIN of it (#1257). The trailing parameter is
/// encoded as one.
fn encode_command(line: &str, connection: Charset) -> (Cow<'_, [u8]>, bool) {
    if !(connection.is_iso_2022_jp() && line.contains(['\u{a5}', '\u{203e}'])) {
        let (bytes, _, lost) = connection.encoding.encode(line);
        return (bytes, lost);
    }
    let mut bytes = Vec::with_capacity(line.len() + 16);
    let mut lost = false;
    let mut append = |text: &str, delimiter: &str| {
        let (encoded, _, text_lost) = connection.encoding.encode(text);
        bytes.extend_from_slice(&encoded);
        bytes.extend_from_slice(delimiter.as_bytes());
        lost |= text_lost;
    };
    let (names, trailing) = line.split_at(line.find(" :").unwrap_or(line.len()));
    for part in names.split_inclusive([' ', ',']) {
        let name = part.strip_suffix([' ', ',']).unwrap_or(part);
        append(name, &part[name.len()..]);
    }
    append(trailing, "");
    (Cow::Owned(bytes), lost)
}

/// Encodes a line to send, in the same split as [`decode_line`]. The second
/// value is the encoding that could not represent a character, if any (it
/// wrote a numeric character reference instead). Half-width katakana are kept
/// only in the text of a `PRIVMSG` or `NOTICE`. The compatibility
/// replacements of [`encode_text`] apply to that text when a person reads it
/// ([`encode_message`]) and to the other free text of a line
/// ([`free_text_start`]), never to names.
pub fn encode_line<'a>(
    line: &'a str,
    connection: Charset,
    charsets: Option<&dyn BodyCharsets>,
) -> (Cow<'a, [u8]>, Option<&'static Encoding>) {
    // The line end is added after encoding: a stateful encoding (ISO-2022-JP
    // after a yen sign) writes the escape that returns to ASCII at the end of
    // its input, which must come before the CR LF, not after it.
    let (body, end) = match line.strip_suffix("\r\n") {
        Some(body) => (body, "\r\n"),
        None => (line, ""),
    };
    let (bytes, failed) = encode_body(body, connection, charsets);
    if end.is_empty() {
        return (bytes, failed);
    }
    let mut bytes = bytes.into_owned();
    bytes.extend_from_slice(end.as_bytes());
    (Cow::Owned(bytes), failed)
}

fn encode_body<'a>(
    line: &'a str,
    connection: Charset,
    charsets: Option<&dyn BodyCharsets>,
) -> (Cow<'a, [u8]>, Option<&'static Encoding>) {
    let charsets = charsets.filter(|charsets| !charsets.is_empty());
    let japanese = is_japanese(connection.encoding);
    if japanese || charsets.is_some() {
        if let Some(span) = text_span(line.as_bytes()) {
            let target = &line[span.target.clone()];
            let own = charsets.and_then(|charsets| charsets.encoder(target));
            if own.is_some() || japanese {
                let text_charset = own.unwrap_or(connection);
                // The `:` is the line's, not the message's: only here is it
                // taken off, so a text of its own `:` keeps it.
                let start = span.text + usize::from(line[span.text..].starts_with(':'));
                // Encoded up to the end of the target, so that ISO-2022-JP
                // left in JIS Roman by a yen sign returns to ASCII inside
                // the target (inside each item of a `,` list), as in a JOIN
                // of the same name. Encoded with the spaces after it, that
                // escape would follow them and meet the one that begins the
                // text: a decoding error.
                let (head, head_lost) = encode_command(&line[..span.target.end], connection);
                let (text, text_lost) = encode_message(target, &line[start..], text_charset);
                let mut bytes = head.into_owned();
                // Only spaces and that `:`, which every encoding here writes
                // as they are.
                bytes.extend_from_slice(&line.as_bytes()[span.target.end..start]);
                bytes.extend_from_slice(&text);
                let failed = if head_lost {
                    Some(connection.encoding)
                } else {
                    text_lost.then_some(text_charset.encoding)
                };
                return (Cow::Owned(bytes), failed);
            }
        } else if let Some(at) = free_text_start(line.as_bytes()) {
            // Replaced first, then encoded as any other command is, so the
            // names stay the same bytes as in their JOIN.
            if let Cow::Owned(text) = compat_text(&line[at..], connection.encoding) {
                let replaced = [&line[..at], &text].concat();
                let (bytes, lost) = encode_command(&replaced, connection);
                return (
                    Cow::Owned(bytes.into_owned()),
                    lost.then_some(connection.encoding),
                );
            }
        }
    }
    let (bytes, lost) = encode_command(line, connection);
    (bytes, lost.then_some(connection.encoding))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;

    impl BodyCharsets for Fixed {
        fn is_empty(&self) -> bool {
            false
        }
        fn decoder(&self, target: &str) -> Option<&'static Encoding> {
            (target == "#jp").then_some(encoding_rs::ISO_2022_JP)
        }
        fn encoder(&self, target: &str) -> Option<Charset> {
            (target == "#jp").then_some(Charset::plain(encoding_rs::ISO_2022_JP))
        }
    }

    const UTF8: Charset = Charset::plain(encoding_rs::UTF_8);
    const SJIS: Charset = Charset::plain(encoding_rs::SHIFT_JIS);
    const KEEP: Charset = Charset::plain(encoding_rs::ISO_2022_JP);

    struct Keep;

    impl BodyCharsets for Keep {
        fn is_empty(&self) -> bool {
            false
        }
        fn decoder(&self, _target: &str) -> Option<&'static Encoding> {
            None
        }
        fn encoder(&self, target: &str) -> Option<Charset> {
            (target == "#keep").then_some(KEEP)
        }
    }

    fn keep(text: &str) -> Vec<u8> {
        let line = format!("PRIVMSG #a :{text}\r\n");
        let (bytes, lost) = encode_line(&line, KEEP, None);
        assert_eq!(lost, None);
        bytes.into_owned()
    }

    #[test]
    fn labels_resolve_to_one_charset() {
        // The former `7bit-jis` is ISO-2022-JP now.
        assert_eq!(Charset::for_label("7bit-jis"), Some(KEEP));
        assert_eq!(Charset::for_label(" 7BIT-JIS "), Some(KEEP));
        assert_eq!(Charset::for_label("ISO-2022-JP"), Some(KEEP));
        assert_eq!(Charset::for_label("utf-8"), Some(UTF8));
        assert_eq!(Charset::for_label("utf-16le"), None);
        assert_eq!(Charset::for_label("nope"), None);
    }

    #[test]
    fn half_width_katakana_are_kept_in_runs() {
        // ﾉｼ: ESC ( I, 0x49 0x3C, ESC ( B.
        assert_eq!(keep("ﾉｼ"), b"PRIVMSG #a :\x1b(I\x49\x3c\x1b(B\r\n");
        // Mixed: the full-width part is the usual X0208 sequence. The switch
        // back to ASCII between two runs is left out (two escapes in a row
        // are a decoding error).
        assert_eq!(keep("ノｼ"), b"PRIVMSG #a :\x1b$B%N\x1b(I\x3c\x1b(B\r\n");
        assert_eq!(keep("ｼノ"), b"PRIVMSG #a :\x1b(I\x3c\x1b$B%N\x1b(B\r\n");
        // A run at the start and at the end, with ASCII between.
        assert_eq!(
            keep("ｱ b ｲ"),
            b"PRIVMSG #a :\x1b(I\x31\x1b(B b \x1b(I\x32\x1b(B\r\n"
        );
        // The voiced sound mark U+FF9E is 0x5E, and the range ends are kept.
        assert_eq!(keep("ｶﾞ"), b"PRIVMSG #a :\x1b(I\x36\x5e\x1b(B\r\n");
        assert_eq!(keep("\u{ff61}\u{ff9f}"), b"PRIVMSG #a :\x1b(I\x21\x5f\x1b(B\r\n");
    }

    #[test]
    fn text_without_half_width_katakana_matches_encoding_rs() {
        for text in ["", "abc", "こんにちは、世界", "ABC あいう DEF"] {
            let line = format!("PRIVMSG #a :{text}\r\n");
            let (expected, _, _) = encoding_rs::ISO_2022_JP.encode(&line);
            assert_eq!(&*encode_line(&line, KEEP, None).0, &*expected);
        }
    }

    #[test]
    fn kept_katakana_round_trip_through_the_iso_2022_jp_decoder() {
        for text in ["ﾉｼ", "ノｼ", "ｼノ", "ｱ b ｲ", "ｶﾞｷﾞ です", "あｱいｲう"] {
            let wire = keep(text);
            let decoded = decode_line(&wire, encoding_rs::ISO_2022_JP, None);
            assert_eq!(decoded, format!("PRIVMSG #a :{text}\r\n"));
        }
    }

    #[test]
    fn katakana_are_kept_only_in_the_text_and_only_for_that_target() {
        // The target and the command keep the connection's policy.
        let line = "PRIVMSG #keep :ｱ\r\n";
        let (bytes, lost) = encode_line(line, UTF8, Some(&Keep));
        assert_eq!(lost, None);
        assert_eq!(&*bytes, b"PRIVMSG #keep :\x1b(I\x31\x1b(B\r\n");
        // Another target, and a line that is no message: unchanged.
        for line in ["PRIVMSG #other :ｱ\r\n", "TOPIC #keep :ｱ\r\n"] {
            let (bytes, _) = encode_line(line, UTF8, Some(&Keep));
            assert_eq!(&*bytes, line.as_bytes());
        }
        // Half-width katakana in a connection's non-message line are folded.
        let (bytes, _) = encode_line("TOPIC #a :ｱ\r\n", KEEP, None);
        assert_eq!(&*bytes, b"TOPIC #a :\x1b$B%\x22\x1b(B\r\n");
    }

    #[test]
    fn unrepresentable_text_is_reported_with_kept_katakana() {
        let (_, lost) = encode_line("PRIVMSG #a :ｱ\u{1f352}\r\n", KEEP, None);
        assert_eq!(lost, Some(encoding_rs::ISO_2022_JP));
    }

    const EUC: Charset = Charset::plain(encoding_rs::EUC_JP);

    /// The bytes nkf 2.1.5 writes for each character (#1253): `nkf -W -j`
    /// (the two bytes inside `ESC $ B`), `-W -s` and `-W -e`. For the yen
    /// sign and the overline the ASCII bytes of `nkf -W -j --ms-ucs-map` and
    /// `-s --ms-ucs-map` are used in all three encodings.
    #[test]
    fn japanese_text_is_written_as_nkf_writes_it() {
        type Row = (&'static str, &'static [u8], &'static [u8], &'static [u8]);
        let two_byte: &[Row] = &[
            // The pairs nkf writes with one code: the character that is
            // replaced first, then the CP932 one.
            ("\u{301c}\u{ff5e}", b"\x21\x41", b"\x81\x60", b"\xa1\xc1"),
            ("\u{2016}\u{2225}", b"\x21\x42", b"\x81\x61", b"\xa1\xc2"),
            ("\u{2014}\u{2015}", b"\x21\x3d", b"\x81\x5c", b"\xa1\xbd"),
            ("\u{2212}\u{ff0d}", b"\x21\x5d", b"\x81\x7c", b"\xa1\xdd"),
            ("\u{a2}\u{ffe0}", b"\x21\x71", b"\x81\x91", b"\xa1\xf1"),
            ("\u{a3}\u{ffe1}", b"\x21\x72", b"\x81\x92", b"\xa1\xf2"),
            ("\u{ac}\u{ffe2}", b"\x22\x4c", b"\x81\xca", b"\xa2\xcc"),
            ("\u{a6}\u{ffe4}", b"\x7c\x7c", b"\xfa\x55", b"\xfc\xfc"),
            // NEC special characters and IBM extensions.
            ("\u{2460}", b"\x2d\x21", b"\x87\x40", b"\xad\xa1"),
            ("\u{2116}", b"\x2d\x62", b"\x87\x82", b"\xad\xe2"),
            ("\u{2170}", b"\x7c\x71", b"\xfa\x40", b"\xfc\xf1"),
            ("\u{9ad9}", b"\x7c\x62", b"\xfb\xfc", b"\xfc\xe2"),
            ("\u{5f45}", b"\x79\x2c", b"\xfa\x67", b"\xf9\xac"),
        ];
        for &(chars, jis, sjis, euc) in two_byte {
            for ch in chars.chars() {
                let text = ch.to_string();
                let jis = [&b"\x1b$B"[..], jis, b"\x1b(B"].concat();
                for (charset, want) in [(KEEP, &jis[..]), (SJIS, sjis), (EUC, euc)] {
                    assert_eq!(
                        encode_text(&text, charset),
                        (want.to_vec(), false),
                        "{ch:?} {charset:?}"
                    );
                }
            }
        }
        for (text, want) in [("\u{a5}", b"\\"), ("\u{203e}", b"~")] {
            for charset in [KEEP, SJIS, EUC] {
                assert_eq!(
                    encode_text(text, charset),
                    (want.to_vec(), false),
                    "{text:?} {charset:?}"
                );
            }
        }
        // Mixed with half-width katakana, which stay as they are.
        assert_eq!(
            encode_text("\u{ff71}\u{301c}\u{a5}", KEEP),
            (b"\x1b(I\x31\x1b$B\x21\x41\x1b(B\\".to_vec(), false)
        );
        // Other encodings are not touched.
        assert_eq!(encode_text("\u{301c}\u{a5}", UTF8).0, "\u{301c}\u{a5}".as_bytes());
        assert!(encode_text("\u{301c}", Charset::plain(encoding_rs::BIG5)).1);
    }

    #[test]
    fn replacements_apply_to_free_text_on_every_path_but_never_to_names() {
        // A message, by the connection's encoding or the target's own.
        for (connection, charsets, line, want) in [
            (SJIS, None, "PRIVMSG #a :\u{301c}\r\n", &b"PRIVMSG #a :\x81\x60\r\n"[..]),
            (EUC, None, "NOTICE #a \u{301c}\r\n", b"NOTICE #a \xa1\xc1\r\n"),
            (UTF8, Some(&Fixed as &dyn BodyCharsets), "PRIVMSG #jp :\u{301c}\r\n", b"PRIVMSG #jp :\x1b$B\x21\x41\x1b(B\r\n"),
            (SJIS, None, "TOPIC #a :\u{301c}\r\n", b"TOPIC #a :\x81\x60\r\n"),
            (SJIS, None, "PART #a \u{301c}\r\n", b"PART #a \x81\x60\r\n"),
            (SJIS, None, "KICK #a bob :\u{301c}\r\n", b"KICK #a bob :\x81\x60\r\n"),
            (SJIS, None, "QUIT :\u{301c}\r\n", b"QUIT :\x81\x60\r\n"),
            (SJIS, None, "AWAY :\u{301c}\r\n", b"AWAY :\x81\x60\r\n"),
            (SJIS, None, "SETNAME :\u{301c}\r\n", b"SETNAME :\x81\x60\r\n"),
            (SJIS, None, "USER u 0 * :\u{301c}\r\n", b"USER u 0 * :\x81\x60\r\n"),
            (KEEP, None, "TOPIC #a :\u{a5}\r\n", b"TOPIC #a :\\\r\n"),
        ] {
            let (bytes, lost) = encode_line(line, connection, charsets);
            assert_eq!((&*bytes, lost), (want, None), "{line:?}");
        }
        // Names, and lines with no free text, are not replaced.
        for line in [
            "JOIN #\u{301c}\r\n",
            "PART #\u{301c}\r\n",
            "TOPIC #\u{301c} :x\r\n",
            "KICK #a \u{301c}\r\n",
            "PRIVMSG #\u{301c} :x\r\n",
            "USER \u{301c} 0 * :x\r\n",
        ] {
            for connection in [KEEP, SJIS, EUC] {
                let (_, lost) = encode_line(line, connection, None);
                assert_eq!(lost, Some(connection.encoding), "{line:?}");
            }
        }
        // A UTF-8 line is left as typed.
        let line = "TOPIC #a :\u{301c}\u{a5}\r\n";
        assert_eq!(&*encode_line(line, UTF8, None).0, line.as_bytes());
    }

    #[test]
    fn service_secrets_and_other_ctcp_texts_keep_their_characters() {
        // The yen sign and the overline stay JIS Roman, as encoding_rs
        // writes them.
        for line in [
            "PRIVMSG NickServ :IDENTIFY a\u{a5}\u{203e}\r\n",
            "PRIVMSG bob,q@host.example :AUTH a\u{a5}\u{203e}\r\n",
            "NOTICE NickServ a\u{a5}\u{203e}\r\n",
            "PRIVMSG bob :\u{1}PING a\u{a5}\u{203e}\u{1}\r\n",
            "NOTICE bob :\u{1}PING a\u{a5}\u{203e}\u{1}\r\n",
        ] {
            let (bytes, lost) = encode_line(line, KEEP, None);
            assert_eq!(lost, None, "{line:?}");
            let roman = &b"a\x1b(J\\~"[..];
            assert!(
                bytes.windows(roman.len()).any(|w| w == roman),
                "{}",
                line
            );
            assert_eq!(decode_line(&bytes, KEEP.encoding, None), line, "{line:?}");
        }
        // What cannot be written without a replacement is still refused.
        for line in [
            "PRIVMSG NickServ :IDENTIFY \u{301c}\r\n",
            "PRIVMSG bob :\u{1}PING \u{301c}\u{1}\r\n",
        ] {
            for connection in [KEEP, SJIS, EUC] {
                let (_, lost) = encode_line(line, connection, None);
                assert_eq!(lost, Some(connection.encoding), "{line:?}");
            }
        }
        // The description of an action is read by a person.
        let (bytes, lost) = encode_line("PRIVMSG #a :\u{1}ACTION \u{301c}\u{1}\r\n", SJIS, None);
        assert_eq!(
            (&*bytes, lost),
            (&b"PRIVMSG #a :\x01ACTION \x81\x60\x01\r\n"[..], None)
        );
    }

    #[test]
    fn a_name_in_roman_before_japanese_free_text_decodes_cleanly() {
        for line in [
            "TOPIC #\u{a5} \u{65e5}\u{672c}\u{8a9e}\r\n",
            "TOPIC #\u{a5} \u{301c}\r\n",
            "PART #\u{203e} \u{65e5}\r\n",
            "KICK #a \u{a5} \u{65e5}\r\n",
        ] {
            let (bytes, lost) = encode_line(line, KEEP, None);
            assert_eq!(lost, None, "{line:?}");
            let want = line.replace('\u{301c}', "\u{ff5e}");
            assert_eq!(decode_line(&bytes, KEEP.encoding, None), want, "{line:?}");
        }
    }

    #[test]
    fn a_sent_line_and_its_echo_judge_the_same_text() {
        // With and without the `:` of the line, and texts that begin with
        // one of their own in front of what would otherwise be a CTCP.
        for text in [
            "a\u{a5}\u{203e}",
            "a \u{a5}",
            ":\u{1}PING a\u{a5}\u{203e}\u{1}",
            "::\u{a5}",
            "\u{1}PING a\u{a5}\u{203e}\u{1}",
            "\u{1}ACTION \u{301c}\u{a5}\u{1}",
        ] {
            let message = crate::Message::from(crate::Command::PRIVMSG("#a".into(), text.into()));
            let line = message.to_string();
            for charset in [KEEP, SJIS, EUC] {
                let (bytes, _) = encode_line(&line, charset, None);
                let echoed = as_received("#a", text, charset);
                let sent = decode_line(&bytes, charset.encoding, None);
                let want = line.replace(text, &echoed);
                assert_eq!(sent, want, "{text:?}");
            }
        }
        let plain = ":\u{1}PING \u{a5}\u{1}";
        assert_eq!(as_received("#a", plain, KEEP), ":\u{1}PING \\\u{1}");
        let ctcp = "\u{1}PING \u{a5}\u{1}";
        assert_eq!(as_received("#a", ctcp, KEEP), ctcp);
    }

    #[test]
    fn what_a_recipient_gets_is_the_cp932_side() {
        let text = "\u{301c}\u{a5}\u{203e}";
        for charset in [KEEP, SJIS, EUC] {
            assert_eq!(as_received("#a", text, charset), "\u{ff5e}\\~");
        }
        assert_eq!(as_received("#a", text, UTF8), text);
        assert_eq!(as_received("NickServ", "\u{a5}", KEEP), "\u{a5}");
    }

    const JIS: &[u8] = b"\x1b$B$3$s$K$A$O\x1b(B";

    #[test]
    fn only_the_text_of_a_message_to_a_known_target_changes_encoding() {
        let mut wire = b":nick!u@h PRIVMSG #jp :".to_vec();
        wire.extend_from_slice(JIS);
        wire.extend_from_slice(b"\r\n");
        let decoded = decode_line(&wire, encoding_rs::UTF_8, Some(&Fixed));
        assert_eq!(decoded, ":nick!u@h PRIVMSG #jp :こんにちは\r\n");
        // Another target, or no override at all: the connection's encoding.
        let other = wire.clone();
        assert_ne!(
            decode_line(&other, encoding_rs::UTF_8, None),
            ":nick!u@h PRIVMSG #jp :こんにちは\r\n"
        );
        let (encoded, lost) = encode_line(&decoded, UTF8, Some(&Fixed));
        assert_eq!(lost, None);
        assert_eq!(&*encoded, &wire[..]);
    }

    #[test]
    fn the_escape_back_to_ascii_comes_before_the_line_end() {
        // Lines with no free text: the yen sign and the overline are not
        // replaced there, so they leave the encoder in the Roman state.
        for (line, want) in [
            ("ISON abc \u{a5}\r\n", &b"ISON abc \x1b(J\\\x1b(B\r\n"[..]),
            ("WALLOPS :\u{203e} x\r\n", b"WALLOPS :\x1b(J~ x\x1b(B\r\n"),
        ] {
            let (bytes, lost) = encode_line(line, KEEP, None);
            assert_eq!((&*bytes, lost), (want, None), "{line:?}");
        }
        // In a message they are ASCII.
        let (bytes, _) = encode_line("PRIVMSG #jp :a\u{a5}\r\n", UTF8, Some(&Fixed));
        assert_eq!(&*bytes, b"PRIVMSG #jp :a\\\r\n");
    }

    #[test]
    fn a_line_ending_in_kanji_returns_to_ascii_before_the_line_end() {
        let (bytes, lost) = encode_line(
            "PRIVMSG #a :abc \u{6f22}\r\n",
            Charset::plain(encoding_rs::ISO_2022_JP),
            None,
        );
        assert_eq!(
            (&*bytes, lost),
            (&b"PRIVMSG #a :abc \x1b$B4A\x1b(B\r\n"[..], None)
        );
    }

    #[test]
    fn a_name_in_roman_is_the_same_bytes_in_every_command_as_in_its_join() {
        // `#¥` as a JOIN writes it.
        const NAME: &[u8] = b"#\x1b(J\\\x1b(B";
        let join = encode_line("JOIN #\u{a5}\r\n", KEEP, None).0;
        assert_eq!(&*join, [b"JOIN ", NAME, b"\r\n"].concat());
        for (head, tail) in [
            ("TOPIC ", " :text"),
            ("TOPIC ", " text"),
            ("MODE ", " +m"),
            ("PART ", " :bye now"),
            ("KICK ", " bob :reason"),
            ("INVITE bob ", ""),
            ("JOIN ", ",#a key"),
            ("JOIN #a,", " key"),
            ("@label=1 CHATHISTORY LATEST ", " * 50"),
        ] {
            let line = format!("{head}#\u{a5}{tail}\r\n");
            let (bytes, lost) = encode_line(&line, KEEP, None);
            assert_eq!(lost, None, "{line:?}");
            let want = [head.as_bytes(), NAME, tail.as_bytes(), b"\r\n"].concat();
            assert_eq!(&*bytes, want, "{line:?}");
        }
        // An overline, repeated spaces, and Japanese text after the name.
        let line = "TOPIC  #\u{203e}a  :\u{65e5}\r\n";
        let (bytes, _) = encode_line(line, KEEP, None);
        assert_eq!(&*bytes, b"TOPIC  #\x1b(J~a\x1b(B  :\x1b$BF|\x1b(B\r\n");
        // Free text that is replaced leaves the name as in its JOIN.
        let (bytes, _) = encode_line("TOPIC #\u{a5} :\u{301c}\r\n", KEEP, None);
        let want = [&b"TOPIC "[..], NAME, b" :\x1b$B!A\x1b(B\r\n"].concat();
        assert_eq!(&*bytes, want);
        // The trailing parameter is not split.
        let (bytes, _) = encode_line("WALLOPS :\u{a5} b,c \r\n", KEEP, None);
        assert_eq!(&*bytes, b"WALLOPS :\x1b(J\\ b,c \x1b(B\r\n");
        // A character that cannot be written is still reported.
        for line in ["TOPIC #\u{a5} :\u{1f352}\r\n", "MODE #\u{1f352} +k \u{a5}\r\n"] {
            let (_, lost) = encode_line(line, KEEP, None);
            assert_eq!(lost, Some(encoding_rs::ISO_2022_JP), "{line:?}");
        }
    }

    #[test]
    fn each_target_of_a_message_to_a_list_is_the_same_bytes_as_in_its_join() {
        // `#¥` as a JOIN writes it.
        const NAME: &[u8] = b"#\x1b(J\\\x1b(B";
        for command in ["PRIVMSG", "NOTICE", "@label=1 PRIVMSG"] {
            for (before, after) in [("", ",#a"), ("#a,", ""), ("", ",#b,#a")] {
                let line = format!("{command} {before}#\u{a5}{after} :\u{65e5}\r\n");
                for charsets in [None, Some(&Fixed as &dyn BodyCharsets)] {
                    let (bytes, lost) = encode_line(&line, KEEP, charsets);
                    assert_eq!(lost, None, "{line:?}");
                    let head = [
                        format!("{command} {before}").as_bytes(),
                        NAME,
                        format!("{after} :").as_bytes(),
                    ]
                    .concat();
                    assert_eq!(&*bytes, [&head[..], b"\x1b$BF|\x1b(B\r\n"].concat());
                }
            }
        }
        // Both items in Roman.
        let (bytes, _) = encode_line("PRIVMSG #\u{a5},#\u{a5} :hi\r\n", KEEP, None);
        assert_eq!(
            &*bytes,
            [b"PRIVMSG ", NAME, b",", NAME, b" :hi\r\n"].concat()
        );
        // A target that cannot be written is still reported.
        let (_, lost) = encode_line("PRIVMSG #\u{a5},#\u{1f352} :hi\r\n", KEEP, None);
        assert_eq!(lost, Some(encoding_rs::ISO_2022_JP));
    }

    #[test]
    fn a_target_in_roman_closes_before_the_space_after_it() {
        // `#¥` as a JOIN writes it.
        const TARGET: &[u8] = b"#\x1b(J\\\x1b(B";
        let join = encode_line("JOIN #\u{a5}\r\n", KEEP, None).0;
        assert_eq!(&*join, [b"JOIN ", TARGET, b"\r\n"].concat());
        // Texts that begin with each escape sequence, and with none.
        for text in [
            "\u{65e5}\u{672c}\u{8a9e}",
            "\u{ff71}",
            ":hello world",
            ":\u{65e5}",
        ] {
            for spaces in [" ", "  "] {
                let line = format!("PRIVMSG #\u{a5}{spaces}{text}\r\n");
                let (bytes, lost) = encode_line(&line, KEEP, None);
                assert_eq!(lost, None, "{line:?}");
                let head = [b"PRIVMSG ", TARGET, spaces.as_bytes()].concat();
                assert!(bytes.starts_with(&head), "{:?}: {:?}", line, bytes);
                assert_eq!(decode_line(&bytes, KEEP.encoding, None), line);
            }
        }
        // Still in Roman through the ASCII that follows the yen sign, and
        // with the text in the target's own encoding.
        let line = "NOTICE #\u{203e}a \u{65e5}\r\n";
        for charsets in [None, Some(&Fixed as &dyn BodyCharsets)] {
            let (bytes, _) = encode_line(line, KEEP, charsets);
            assert!(bytes.starts_with(b"NOTICE #\x1b(J~a\x1b(B \x1b$B"));
            assert_eq!(decode_line(&bytes, KEEP.encoding, None), line);
        }
    }

    #[test]
    fn a_trailing_text_after_a_target_in_roman_is_not_damaged() {
        let text = "\u{65e5}\u{672c} \u{8a9e}";
        for command in ["PRIVMSG", "NOTICE"] {
            let line = format!("{command} #\u{a5} :{text}\r\n");
            let (bytes, lost) = encode_line(&line, KEEP, None);
            assert_eq!(lost, None, "{line:?}");
            let head = format!("{command} #\x1b(J\\\x1b(B :\x1b$B");
            assert!(bytes.starts_with(head.as_bytes()), "{:?}: {:?}", line, bytes);
            assert_eq!(decode_line(&bytes, KEEP.encoding, None), line);
        }
    }

    #[test]
    fn the_target_keeps_the_connection_encoding_and_tags_are_left_alone() {
        let wire = "@time=2026-01-01T00:00:00.000Z;+x=\u{3053} :n!u@h NOTICE #jp :\u{3053}\r\n";
        let (encoded, lost) = encode_line(wire, UTF8, Some(&Fixed));
        assert_eq!(lost, None);
        let tag_end = wire.find(" :n!").unwrap();
        assert_eq!(&encoded[..tag_end], wire[..tag_end].as_bytes());
        assert!(encoded.ends_with(b"\x1b$B$3\x1b(B\r\n"));
        assert_eq!(
            decode_line(&encoded, encoding_rs::UTF_8, Some(&Fixed)),
            wire
        );
    }

    #[test]
    fn other_lines_and_commands_are_not_split() {
        for line in [
            "PING :#jp\r\n",
            "JOIN #jp\r\n",
            "PRIVMSG #jp\r\n",
            "PRIVMSG\r\n",
            ":s 332 me #jp :\u{3053}\r\n",
            "PRIVMSG #other :\u{3053}\r\n",
        ] {
            let (encoded, _) = encode_line(line, UTF8, Some(&Fixed));
            assert_eq!(&*encoded, line.as_bytes(), "{line:?}");
        }
    }

    fn jis(bytes: &[u8]) -> String {
        decode_line(bytes, encoding_rs::ISO_2022_JP, None)
    }

    fn plain(bytes: &[u8]) -> String {
        encoding_rs::ISO_2022_JP
            .decode_without_bom_handling(bytes)
            .0
            .into_owned()
    }

    #[test]
    fn raw_katakana_outside_a_designation_is_half_width() {
        assert_eq!(jis(b"\xc9\xbc"), "\u{ff89}\u{ff7c}");
        assert_eq!(jis(b"a\xc9\xbcb c"), "a\u{ff89}\u{ff7c}b c");
        assert_eq!(jis(b"\xa1\xdf\xa0\xe0"), "\u{ff61}\u{ff9f}\u{fffd}\u{fffd}");
        // The Roman state is kept around the run.
        assert_eq!(jis(b"\x1b(J~\xc9~"), "\u{203e}\u{ff89}\u{203e}");
        // Also as the text of a message with its own decoder.
        let mut wire = b"PRIVMSG #jp :".to_vec();
        wire.extend_from_slice(b"\xc9\xbc");
        assert_eq!(
            decode_line(&wire, encoding_rs::UTF_8, Some(&Fixed)),
            "PRIVMSG #jp :\u{ff89}\u{ff7c}"
        );
    }

    #[test]
    fn raw_katakana_before_a_designation_gives_no_replacement_character() {
        let ino = "\u{ff89}\u{ff7c}";
        // LimeChat's form: Roman state, closed by ESC ( B.
        assert_eq!(jis(b"\x1b(J\xc9\xbc\x1b(B"), ino);
        // Ascii state, then a designation.
        assert_eq!(jis(b"\xc9\xbc\x1b(J~"), format!("{ino}\u{203e}"));
        assert_eq!(jis(b"\xc9\xbc\x1b(B~"), format!("{ino}~"));
        assert_eq!(jis(b"\x1b(J\xc9\xbc\x1b(J~"), format!("{ino}\u{203e}"));
        // Kanji and katakana designations after the run.
        assert_eq!(jis(b"\xc9\xbc\x1b$B$3\x1b(B"), format!("{ino}\u{3053}"));
        assert_eq!(jis(b"\x1b(J\xc9\xbc\x1b$B$3\x1b(B"), format!("{ino}\u{3053}"));
        assert_eq!(jis(b"\xc9\x1b(I\x3c\x1b(B"), "\u{ff89}\u{ff7c}");
        // An ESC that is no designation still gets the restore first.
        assert_eq!(jis(b"\x1b(J\xc9\x1b[1m~").matches('\u{fffd}').count(), 1);
    }

    #[test]
    fn shifted_katakana_between_so_and_si() {
        let ino = "\u{ff89}\u{ff7c}";
        // LimeChat's wire form, raw bytes; and the designated form.
        let mut wire = b"PRIVMSG #a :".to_vec();
        wire.extend_from_slice(b"\x0e\xc9\xbc\x0f");
        assert_eq!(jis(&wire), format!("PRIVMSG #a :{ino}"));
        assert_eq!(decode_line(&wire, encoding_rs::ISO_2022_JP, Some(&Fixed)), format!("PRIVMSG #a :{ino}"));
        assert_eq!(jis(b"\x0e\x49\x3c\x0f"), ino);
        assert_eq!(jis(b"a\x0e\x49\x3c\x0fb"), format!("a{ino}b"));
        // No SI: up to the end of the line.
        assert_eq!(jis(b"\x0e\xc9\xbc"), ino);
        assert_eq!(jis(b"\x0e\xc9\xbc\r\n"), format!("{ino}\r\n"));
        // An SI alone is consumed.
        assert_eq!(jis(b"a\x0fb"), "ab");
        // Bytes outside the katakana range pass through.
        assert_eq!(jis(b"\x0e\xc9 \xbc\x0f"), "\u{ff89} \u{ff7c}");
        // Roman state before and after.
        assert_eq!(jis(b"\x1b(J~\x0e\xc9\xbc\x0f~"), format!("\u{203e}{ino}\u{203e}"));
        // An ESC ends the section and is handled as usual.
        assert_eq!(jis(b"\x0e\xc9\x1b$B$3\x1b(B"), "\u{ff89}\u{3053}");
        // An ESC that is no designation ends the section too, and what
        // follows it (and the CR LF) is not read as katakana.
        for tail in [&b"\x1b[1mhi\r\n"[..], b"\x1b\r\n", b"\x1b$(Dhi\r\n"] {
            let mut wire = b"\x0e\xc9".to_vec();
            wire.extend_from_slice(tail);
            let decoded = jis(&wire);
            assert!(decoded.starts_with('\u{ff89}'), "{wire:?}: {decoded:?}");
            assert!(decoded.ends_with("\r\n"), "{wire:?}: {decoded:?}");
            assert_eq!(decoded.matches('\u{fffd}').count(), 1, "{wire:?}: {decoded:?}");
        }
        // Raw runs and shifted sections on one line.
        assert_eq!(jis(b"\xc9\x0e\xbc\x0f\xc9"), "\u{ff89}\u{ff7c}\u{ff89}");
    }

    #[test]
    fn so_and_si_inside_a_designation_are_unchanged() {
        for bytes in [&b"\x1b$B\x0e$3\x0f\x1b(B"[..], b"\x1b(I\x0e1\x0f\x1b(B"] {
            assert_eq!(jis(bytes), plain(bytes), "{bytes:?}");
        }
    }

    #[test]
    fn other_encodings_keep_so_and_si() {
        for encoding in [encoding_rs::UTF_8, encoding_rs::SHIFT_JIS] {
            let bytes = b"\x0e\x49\x3c\x0f";
            assert_eq!(
                decode_line(bytes, encoding, None),
                encoding.decode_without_bom_handling(bytes).0
            );
        }
    }

    #[test]
    fn designated_input_decodes_as_before() {
        for bytes in [
            &b"\x1b(I\x49\x3c\x1b(B"[..],
            JIS,
            b"\x1b$@$3\x1b(B",
            b"\x1b$(B$3\x1b(B",
            b"a\x1b(Jb\x1b(Bc",
            // Raw bytes in a two-byte or katakana designation, and unclosed.
            b"\x1b$B\xc9\xbc$3",
            b"\x1b(I\xc9\xbc\x1b(B",
            b"\x1b$B$3",
            b"\x1b(I1",
            b"\x1b(",
            b"\x1b",
            b"\xff\xa0\xe0",
        ] {
            assert_eq!(jis(bytes), plain(bytes), "{bytes:?}");
        }
        assert_eq!(jis(b"\x1b$B\xc9\xbc\x1b(B"), "\u{fffd}\u{fffd}");
    }

    #[test]
    fn other_encodings_keep_raw_katakana_bytes_as_they_were() {
        assert_eq!(
            decode_line(b"\xc9\xbc", encoding_rs::SHIFT_JIS, None),
            "\u{ff89}\u{ff7c}"
        );
        assert_eq!(decode_line(b"\xc9 ", encoding_rs::UTF_8, None), "\u{fffd} ");
    }

    #[test]
    fn unrepresentable_text_is_reported() {
        let (_, lost) = encode_line("PRIVMSG #jp :\u{1f352}\r\n", UTF8, Some(&Fixed));
        assert_eq!(lost, Some(encoding_rs::ISO_2022_JP));
        let (_, lost) = encode_line("PRIVMSG #other :\u{1f352}\r\n", SJIS, Some(&Fixed));
        assert_eq!(lost, Some(encoding_rs::SHIFT_JIS));
    }
}
