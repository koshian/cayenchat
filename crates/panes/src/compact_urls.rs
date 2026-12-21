// SPDX-License-Identifier: GPL-3.0-only
//! Link decoration shared by the desktop and browser log panes.

pub use cayenchat_app::compact_urls::Compact;
use std::ops::Range;

/// Room kept before every URL for the link icon: a pad ([`LEAD`]), two
/// figure spaces and a narrow no-break space. The log paints the icon
/// (`icons/ui/link.svg`) over the
/// figure spaces, which are a little wider than it, so a gap is left before
/// the URL. Never copied.
pub const ICON: &str = "\u{a0}\u{2007}\u{2007}\u{202f}";

/// The pad before the icon (a no-break space); the icon starts after it.
pub const LEAD: &str = "\u{a0}";

/// The pad after every URL, so the link background does not end at the text.
const TRAIL: &str = "\u{a0}";

pub fn prepare(
    text: &str,
    urls: &[(Range<usize>, String)],
    shorten: bool,
    decode: bool,
) -> Compact {
    Compact::with_padding(text, urls, shorten, decode, (ICON, TRAIL))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_urls_are_kept_whole_with_an_icon() {
        let text = "see https://example.com/a now";
        let compact = prepare(text, &cayenchat_app::links::find(text), true, false);
        // Not cut, but marked like the long ones.
        assert_eq!(
            compact.text(),
            "see \u{a0}\u{2007}\u{2007}\u{202f}https://example.com/a\u{a0} now"
        );
        assert_eq!(compact.linked().next(), Some(4..38));
        assert_eq!(compact.original(4), 4);
        assert_eq!(compact.original(38), 25);
        assert_eq!(compact.shown_range(4..25), 4..38);
    }
}
