// SPDX-License-Identifier: GPL-3.0-only
//! What the translation window shows while its text is being replaced
//! (#1188): the pure part of the effects, without GPUI.
//!
//! When a new original arrives, the translation field is drawn as a mask (one
//! `*` for each grapheme of the original, white space kept) until the result
//! is there; then the mask is replaced by the translation grapheme by
//! grapheme from the start. The mask and every frame in between are only what
//! is drawn: the field's text, its undo history, the clipboard and the
//! requests never hold them.

use std::time::Duration;

use unicode_segmentation::UnicodeSegmentation;

/// How long the original's highlight stays at full strength.
const HIGHLIGHT_HOLD_MS: u32 = 500;
/// How long it then takes to fade out.
const HIGHLIGHT_FADE_MS: u32 = 500;
/// The shortest the replacement lasts (before the setting caps it).
const REPLACE_MIN_MS: u32 = 200;
/// Milliseconds the replacement takes for each grapheme.
const REPLACE_MS_PER_GRAPHEME: u32 = 4;

/// `text` with every grapheme but white space turned into `*`. A grapheme that
/// is white space only (a space, a tab, a line break) stays, so the mask has
/// the shape of the original.
pub(crate) fn mask(text: &str) -> String {
    text.graphemes(true)
        .map(|grapheme| {
            if grapheme.chars().all(char::is_whitespace) {
                grapheme
            } else {
                "*"
            }
        })
        .collect()
}

/// How long the replacement of `graphemes` graphemes takes, at most
/// `max_ms` (the setting).
pub(crate) fn replace_duration(max_ms: u32, graphemes: usize) -> Duration {
    let wanted = u32::try_from(graphemes)
        .unwrap_or(u32::MAX)
        .saturating_mul(REPLACE_MS_PER_GRAPHEME)
        .max(REPLACE_MIN_MS);
    Duration::from_millis(u64::from(wanted.min(max_ms)))
}

/// How long the original's highlight lasts: held, then faded out. The setting
/// only turns it off (0); it does not shorten it, or it could not be seen.
pub(crate) fn highlight_duration(max_ms: u32) -> Duration {
    if max_ms == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(u64::from(HIGHLIGHT_HOLD_MS + HIGHLIGHT_FADE_MS))
}

/// The highlight's strength at `delta` (0 to 1) of its duration: 1 while held,
/// then falling to 0.
pub(crate) fn highlight_strength(delta: f32) -> f32 {
    let hold = HIGHLIGHT_HOLD_MS as f32 / (HIGHLIGHT_HOLD_MS + HIGHLIGHT_FADE_MS) as f32;
    if delta <= hold {
        return 1.;
    }
    (1. - (delta - hold) / (1. - hold)).clamp(0., 1.)
}

/// How many graphemes are replaced after `elapsed` of `duration`, of `total`.
/// Linear, from the real elapsed time of the frame, so a long text may take
/// several graphemes in one frame.
pub(crate) fn steps(elapsed: Duration, duration: Duration, total: usize) -> usize {
    if duration.is_zero() || elapsed >= duration {
        return total;
    }
    let done = elapsed.as_secs_f64() / duration.as_secs_f64();
    ((done * total as f64) as usize).min(total)
}

/// The frame after `steps` replacements: the first `steps` graphemes of the
/// translation, then what is left of the mask. Past the end of either the
/// other one stands alone, so the last frame is exactly the translation.
pub(crate) fn frame(mask: &str, translation: &str, steps: usize) -> String {
    let mut shown: String = translation.graphemes(true).take(steps).collect();
    shown.extend(mask.graphemes(true).skip(steps));
    shown
}

/// The number of graphemes the replacement of `mask` by `translation` goes
/// through.
pub(crate) fn total(mask: &str, translation: &str) -> usize {
    mask.graphemes(true)
        .count()
        .max(translation.graphemes(true).count())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn the_mask_keeps_white_space_and_hides_the_rest_by_grapheme() {
        assert_eq!(mask("ab c\n\td"), "** *\n\t*");
        assert_eq!(mask("a\r\nb"), "*\r\n*");
        // One grapheme each: a combining mark, a ZWJ emoji, a flag.
        assert_eq!(mask("e\u{301}"), "*");
        assert_eq!(mask("👨‍👩‍👧x🇯🇵"), "***");
        assert_eq!(mask("日本語　です"), "***　**");
        assert_eq!(mask(""), "");
    }

    #[test]
    fn the_duration_follows_the_length_and_never_passes_the_setting() {
        assert_eq!(replace_duration(600, 10), ms(200));
        assert_eq!(replace_duration(600, 100), ms(400));
        assert_eq!(replace_duration(600, 10_000), ms(600));
        assert_eq!(replace_duration(100, 10), ms(100));
        assert_eq!(replace_duration(2000, 1000), ms(2000));
        assert_eq!(replace_duration(0, 10), ms(0));
        assert_eq!(replace_duration(2000, usize::MAX), ms(2000));
        assert_eq!(highlight_duration(600), ms(1000));
        assert_eq!(highlight_duration(100), ms(1000));
        assert_eq!(highlight_duration(0), ms(0));
        assert_eq!(highlight_strength(0.), 1.);
        assert_eq!(highlight_strength(0.5), 1.);
        assert!((highlight_strength(0.75) - 0.5).abs() < 1e-6);
        assert_eq!(highlight_strength(1.), 0.);
    }

    #[test]
    fn steps_are_linear_in_the_elapsed_time() {
        assert_eq!(steps(ms(0), ms(200), 10), 0);
        assert_eq!(steps(ms(100), ms(200), 10), 5);
        assert_eq!(steps(ms(199), ms(200), 10), 9);
        assert_eq!(steps(ms(200), ms(200), 10), 10);
        assert_eq!(steps(ms(5000), ms(200), 10), 10);
        // A slow frame takes several graphemes at once.
        assert_eq!(steps(ms(100), ms(200), 1000), 500);
        assert_eq!(steps(ms(0), ms(0), 7), 7);
    }

    #[test]
    fn the_frames_go_from_the_mask_to_exactly_the_translation() {
        let (mask, translation) = ("*****", "ab");
        assert_eq!(frame(mask, translation, 0), "*****");
        assert_eq!(frame(mask, translation, 1), "a****");
        assert_eq!(frame(mask, translation, 2), "ab***");
        assert_eq!(frame(mask, translation, total(mask, translation)), "ab");
        // A longer translation than the original.
        let (mask, translation) = ("**", "abcd");
        assert_eq!(frame(mask, translation, 1), "a*");
        assert_eq!(frame(mask, translation, 3), "abc");
        assert_eq!(frame(mask, translation, total(mask, translation)), "abcd");
    }

    #[test]
    fn white_space_moves_over_to_the_translations_structure() {
        let (mask, translation) = ("**\n**", "abcde");
        assert_eq!(frame(mask, translation, 2), "ab\n**");
        assert_eq!(frame(mask, translation, 3), "abc**");
        assert_eq!(frame(mask, translation, 5), "abcde");
    }

    #[test]
    fn graphemes_are_never_cut() {
        let translation = "e\u{301}👨‍👩‍👧z";
        assert_eq!(frame("****", translation, 1), "e\u{301}***");
        assert_eq!(frame("****", translation, 2), "e\u{301}👨‍👩‍👧**");
        assert_eq!(frame("****", translation, 4), translation);
    }
}
