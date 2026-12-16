// SPDX-License-Identifier: GPL-3.0-only
//! Small grapheme-aware text reveal helpers used by shared text fields.

use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;

const MIN_MS: u32 = 200;
const MS_PER_GRAPHEME: u32 = 4;

pub fn replace_duration(max_ms: u32, graphemes: usize) -> Duration {
    let wanted = u32::try_from(graphemes)
        .unwrap_or(u32::MAX)
        .saturating_mul(MS_PER_GRAPHEME)
        .max(MIN_MS);
    Duration::from_millis(u64::from(wanted.min(max_ms)))
}

pub fn steps(elapsed: Duration, duration: Duration, total: usize) -> usize {
    if duration.is_zero() || elapsed >= duration {
        return total;
    }
    ((elapsed.as_secs_f64() / duration.as_secs_f64() * total as f64) as usize).min(total)
}

pub fn frame(mask: &str, text: &str, steps: usize) -> String {
    let mut shown: String = text.graphemes(true).take(steps).collect();
    shown.extend(mask.graphemes(true).skip(steps));
    shown
}

pub fn total(mask: &str, text: &str) -> usize {
    mask.graphemes(true)
        .count()
        .max(text.graphemes(true).count())
}
