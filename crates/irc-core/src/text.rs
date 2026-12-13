// SPDX-License-Identifier: MPL-2.0
//! IRC message text: formatting codes, CTCP ACTION and nickname mentions.

use cayenchat_model::{
    display::{each_plain_char, is_formatting_code},
    names::NameRule,
};
use std::ops::Range;

pub use cayenchat_model::display::strip_formatting;

/// Runs `find` on `text` without formatting codes (as [`strip_formatting`]
/// removes them) and returns the ranges it found as byte ranges of `text`.
pub fn plain_ranges(text: &str, find: impl FnOnce(&str) -> Vec<Range<usize>>) -> Vec<Range<usize>> {
    // Most lines have no formatting: search them as they are.
    if !text.contains(is_formatting_code) {
        let mut ranges = find(text);
        ranges.retain(|range| !range.is_empty());
        return ranges;
    }
    let mut plain = String::with_capacity(text.len());
    // The offset in `text` of each byte of `plain`.
    let mut offsets = Vec::with_capacity(text.len());
    each_plain_char(text, |offset, ch| {
        plain.push(ch);
        offsets.extend(offset..offset + ch.len_utf8());
    });
    find(&plain)
        .into_iter()
        .filter(|range| !range.is_empty())
        .map(|range| offsets[range.start]..offsets[range.end - 1] + 1)
        .collect()
}

/// The action text of a CTCP ACTION (`/me`) message.
pub fn action_text(text: &str) -> Option<&str> {
    text.strip_prefix("\u{1}ACTION ")
        .map(|action| action.strip_suffix('\u{1}').unwrap_or(action))
}

/// Byte ranges of the whole-word occurrences of `nickname` in `text`.
/// Neighbouring nickname characters (letters, digits and `-_[]\`^{}|`) make
/// it part of another word, so `bob` does not match `bobby`, while `@bob` and
/// `bob:` match.
pub fn mention_ranges(rule: impl Into<NameRule>, text: &str, nickname: &str) -> Vec<Range<usize>> {
    if nickname.is_empty() {
        return Vec::new();
    }
    let rule = rule.into();
    let lower = rule.fold(text);
    let nickname = rule.fold(nickname);
    lower
        .match_indices(&nickname)
        .map(|(start, found)| start..start + found.len())
        .filter(|range| {
            let before = lower[..range.start].chars().next_back();
            let after = lower[range.end..].chars().next();
            !before.is_some_and(is_nick_char) && !after.is_some_and(is_nick_char)
        })
        .collect()
}

/// Nickname equality under the network's name rule.
pub fn same_nickname(rule: impl Into<NameRule>, left: &str, right: &str) -> bool {
    rule.into().same(left, right)
}

fn is_nick_char(ch: char) -> bool {
    ch.is_alphanumeric() || "-_[]\\`^{}|".contains(ch)
}

/// A nickname folded for comparison under the network's name rule, usable
/// as a map key.
pub fn nickname_key(rule: impl Into<NameRule>, nickname: &str) -> String {
    rule.into().fold(nickname)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CaseMapping;

    #[test]
    fn nickname_mentions_need_word_boundaries() {
        let mentions =
            |text, nickname| !mention_ranges(CaseMapping::Rfc1459, text, nickname).is_empty();
        assert!(mentions("bob: hi", "Bob"));
        assert!(mentions("hi, @bob!", "bob"));
        assert!(mentions("おはよう bob さん", "bob"));
        assert!(mentions("{away}", "[away]"));
        assert!(!mentions("bobby: hi", "bob"));
        assert!(!mentions("bob_: hi", "bob"));
        assert!(!mentions("anything", ""));
        assert!(same_nickname(CaseMapping::Rfc1459, "Nick[a]", "nick{A}"));
        assert_eq!(
            mention_ranges(CaseMapping::Rfc1459, "Bob, bobby and @bob", "bob"),
            [0..3, 16..19]
        );
    }

    #[test]
    fn formatting_and_actions_are_removed() {
        assert_eq!(
            strip_formatting("\u{3}04,01red\u{3} \u{2}bold\u{f}"),
            "red bold"
        );
        assert_eq!(strip_formatting("\u{3}12,x"), ",x");
        assert_eq!(action_text("\u{1}ACTION waves\u{1}"), Some("waves"));
        assert_eq!(action_text("waves"), None);
    }

    #[test]
    fn plain_ranges_map_back_past_formatting() {
        // A colored nickname is a mention, and the range covers it in the
        // original text.
        let text = "\u{3}04,01bob\u{3}: héllo \u{2}bob\u{2}";
        let ranges = plain_ranges(text, |plain| {
            mention_ranges(CaseMapping::Rfc1459, plain, "bob")
        });
        assert_eq!(ranges, [6..9, 20..23]);
        assert!(ranges.iter().all(|range| &text[range.clone()] == "bob"));
        // Empty ranges are dropped; a multibyte character maps whole.
        let found = plain_ranges("a\u{2}éb", |_| vec![1..3, 2..2]);
        assert_eq!(
            found.iter().map(|r| (r.start, r.end)).collect::<Vec<_>>(),
            [(2, 4)]
        );
    }
}
