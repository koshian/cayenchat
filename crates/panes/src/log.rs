// SPDX-License-Identifier: GPL-3.0-only
//! Message rows shared by desktop and browser. Hosts supply the message,
//! display settings and any interactions, media and overlays.

use crate::compact_urls::Compact;
pub use crate::phrase_wrap::PhraseJoins;
use std::{borrow::Cow, ops::Range};

use cayenchat_model::{Message, TimeOfDay, display};
use gpui::{
    Div, FontWeight, HighlightStyle, Pixels, Rgba, SharedString, Stateful, StyledText,
    UnderlineStyle, div, prelude::*, px,
};

#[derive(Clone, Copy)]
pub struct LogColors {
    pub nickname: Rgba,
    pub log_link: Rgba,
    pub log_link_background: Option<Rgba>,
    pub highlight: Rgba,
    pub selected: Rgba,
    pub event: Rgba,
    pub warning: Rgba,
    pub notice: Rgba,
}

#[derive(Clone)]
pub struct TimeColumn {
    pub font: Option<SharedString>,
    pub size: Option<Pixels>,
    pub color: Rgba,
}

impl TimeColumn {
    pub fn width(&self) -> f32 {
        const WIDTH: f32 = 42.;
        self.size
            .map_or(WIDTH, |size| WIDTH * (f32::from(size) / 13.).max(1.))
    }

    pub fn draw(&self, time: TimeOfDay) -> Div {
        div()
            .w(px(self.width()))
            .flex_shrink_0()
            .whitespace_nowrap()
            .when_some(self.font.clone(), |d, font| d.font_family(font))
            .when_some(self.size, |d, size| d.text_size(size))
            .text_color(self.color)
            .child(time.to_string())
    }
}

/// Only the visible rows are formatted. A bounded display strips IRC codes
/// and limits sender and body. A full display preserves source positions for
/// selection and search, even when a span is drawn as a different string.
#[derive(Clone, Copy)]
pub enum MessageFormat {
    Bounded,
    Full {
        reiwa_mode: bool,
        compact_urls: bool,
        decode_char_refs: bool,
    },
}

pub struct MessageLine<'a> {
    message: &'a Message,
    pub prefix: String,
    pub body: Compact,
    pub urls: Cow<'a, [(Range<usize>, String)]>,
    pub chips: Vec<Range<usize>>,
    pub highlights: Cow<'a, [Range<usize>]>,
    pub reiwa: bool,
}

impl<'a> MessageLine<'a> {
    pub fn new(message: &'a Message, format: MessageFormat) -> Self {
        let urls = message.links.as_slice();
        let highlights = message.highlights.as_slice();
        let (body, urls, highlights, reiwa) = match format {
            MessageFormat::Bounded => {
                let plain = display::strip_formatting(&message.text);
                let text = display::shown_line(&plain, Some(1024));
                // Snapshot spans are byte offsets into the original text.
                let unchanged = text == message.text;
                (
                    Compact::plain(text),
                    Cow::Borrowed(if unchanged { urls } else { &[] }),
                    Cow::Borrowed(if unchanged { highlights } else { &[] }),
                    false,
                )
            }
            MessageFormat::Full {
                reiwa_mode,
                compact_urls,
                decode_char_refs,
            } => {
                let body = crate::compact_urls::prepare(
                    &message.text,
                    urls,
                    compact_urls,
                    decode_char_refs,
                );
                let urls = Cow::Owned(body.shown_urls(urls));
                let highlights = Cow::Owned(
                    highlights
                        .iter()
                        .map(|r| body.shown_range(r.clone()))
                        .collect(),
                );
                (body, urls, highlights, reiwa_mode && !message.activity)
            }
        };
        // A stacked header replaces the normal prefix, but actions always
        // keep their speaker in the text.
        let prefix = if message.activity || (reiwa && !message.action) {
            String::new()
        } else {
            let sender = match format {
                MessageFormat::Bounded => {
                    Cow::Owned(display::shown_line(&message.sender, Some(256)))
                }
                MessageFormat::Full { .. } => Cow::Borrowed(message.sender.as_str()),
            };
            sender_prefix(&sender, message.action)
        };
        let chips = body.linked().collect();
        Self {
            message,
            prefix,
            body,
            urls,
            chips,
            highlights,
            reiwa,
        }
    }

    /// Offsets are relative to the displayed body. The nickname and body
    /// flow together, so a wrapped line returns to the start of the column.
    pub fn styled(
        &self,
        colors: &LogColors,
        found: &[Range<usize>],
        current: bool,
        selected: Option<Range<usize>>,
        phrases: Option<(&mut PhraseJoins, bool)>,
    ) -> StyledText {
        let styled = styled_log_text(
            &self.prefix,
            self.body.text(),
            &self.urls,
            &self.chips,
            &self.highlights,
            found,
            current,
            selected,
            colors,
        );
        let Some((cache, enabled)) = phrases else {
            return styled;
        };
        // Only phrase-wrap natural language, never the prefix, links or highlights.
        let protected: Vec<_> = self
            .urls
            .iter()
            .map(|(range, _)| range.clone())
            .chain(self.chips.iter().cloned())
            .chain(self.highlights.iter().cloned())
            .collect();
        match cache.joins(
            enabled && !self.message.activity,
            self.prefix.len(),
            self.body.text(),
            &protected,
        ) {
            Some(joins) => styled.with_wrap_joins(joins),
            None => styled,
        }
    }
}

/// A message without interaction or media. The virtual list needs an
/// explicit row width to measure wrapped lines.
pub fn bounded_message_row(
    index: usize,
    message: &Message,
    colors: &LogColors,
    time: &TimeColumn,
    width: Pixels,
) -> Div {
    let line = MessageLine::new(message, MessageFormat::Bounded);
    let styled = line.styled(colors, &[], false, None, None);
    message_row()
        .w(width)
        .child(time.draw(message.time))
        .child(message_text(index, message, styled, colors, false))
}

impl<'a> MessageLine<'a> {
    /// One row of the combined log. The conversation, network and nickname
    /// lead the text, so wrapped lines return to the text column. Links are
    /// drawn as such only when shortened, and are never clickable.
    pub fn combined(
        message: &'a Message,
        format: MessageFormat,
        name: &str,
        network: &str,
    ) -> Self {
        let mut line = Self::new(message, format);
        line.prefix = format!(
            "{} [{network}] {}",
            display::neutralize_bidi(name),
            line.prefix
        );
        if !matches!(
            format,
            MessageFormat::Full {
                compact_urls: true,
                ..
            }
        ) {
            line.urls = Cow::Borrowed(&[]);
        }
        line
    }
}

/// The colored text of a combined log row.
pub fn combined_text(message: &Message, styled: impl IntoElement, colors: &LogColors) -> Div {
    div()
        .when(message.activity, |d| d.text_color(colors.event))
        .when(message.alert, |d| d.text_color(colors.warning))
        .when(message.notice, |d| d.text_color(colors.notice))
        .child(styled)
}

/// The host can place a wallpaper behind the children or an avatar between them.
pub fn message_row() -> Div {
    div()
        .w_full()
        .whitespace_normal()
        .flex()
        .items_start()
        .gap_1()
        .py(px(1.))
}

/// Shown above a log whose values say that lines were lost between it and
/// what was held before ([`ChatState::history_gap`](cayenchat_app::ChatState::history_gap)).
/// Older lines left out of a first sync are not such a loss.
pub fn history_gap_notice(color: Rgba) -> Div {
    div()
        .debug_selector(|| "history-gap".into())
        .flex_none()
        .text_sm()
        .whitespace_normal()
        .text_color(color)
        .child("Some messages that arrived while disconnected are missing from this log.")
}

pub fn message_text(
    index: usize,
    message: &Message,
    styled: impl IntoElement,
    colors: &LogColors,
    has_preview: bool,
) -> Stateful<Div> {
    div()
        .id(("message-text", index))
        .debug_selector(move || format!("message-text-{index}"))
        .when(!has_preview, |d| d.flex_1())
        .min_w_0()
        .when(message.activity, |d| d.text_color(colors.event))
        .when(message.alert, |d| d.text_color(colors.warning))
        .when(message.notice, |d| d.text_color(colors.notice))
        .when(message.delivery_failed, |d| d.text_color(colors.warning))
        .child(styled)
}

/// The sender is supplied separately so the browser can apply its display limit.
pub fn sender_prefix(sender: &str, action: bool) -> String {
    let sender = display::neutralize_bidi(sender);
    if action {
        format!("* {sender} ")
    } else {
        format!("{sender}: ")
    }
}

/// One log row's text with its styling: links underlined in the link color,
/// shortened links on a tinted background, mentions and keywords bold in the
/// highlight color, search matches on a yellow background and the selection
/// shaded.
///
/// `prefix` (the sender and colon in the flowing layout) is drawn in the
/// nickname color before `text`; every other range, and `selected`, is a
/// byte offset into `text`. `found` are the search matches, `found_current`
/// says this row is the one the search stands on.
#[allow(clippy::too_many_arguments)] // Each is one independent set of ranges.
pub fn styled_log_text(
    prefix: &str,
    text: &str,
    urls: &[(std::ops::Range<usize>, String)],
    chips: &[std::ops::Range<usize>],
    highlights: &[std::ops::Range<usize>],
    found: &[std::ops::Range<usize>],
    found_current: bool,
    selected: Option<std::ops::Range<usize>>,
    theme: &LogColors,
) -> StyledText {
    let shift = prefix.len();
    let moved = |range: &std::ops::Range<usize>| range.start + shift..range.end + shift;
    let found: Vec<_> = found.iter().map(moved).collect();
    let urls: Vec<_> = urls.iter().map(|(range, _)| moved(range)).collect();
    let chips: Vec<_> = chips.iter().map(moved).collect();
    let highlights: Vec<_> = highlights.iter().map(moved).collect();
    let selected = selected.as_ref().map(moved);
    let mut boundaries = vec![0, shift, shift + text.len()];
    for range in urls.iter().chain(&highlights).chain(&chips).chain(&found) {
        boundaries.extend([range.start, range.end]);
    }
    if let Some(range) = &selected {
        boundaries.extend([range.start, range.end]);
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut next_found = 0;
    let highlights = boundaries.windows(2).filter_map(|pair| {
        let range = pair[0]..pair[1];
        let is_prefix = range.end <= shift;
        let is_url = urls
            .iter()
            .any(|url| url.start <= range.start && range.end <= url.end);
        let is_chip = chips
            .iter()
            .any(|chip| chip.start <= range.start && range.end <= chip.end);
        let is_selected = selected
            .as_ref()
            .is_some_and(|selection| selection.start <= range.start && range.end <= selection.end);
        let is_highlight = highlights
            .iter()
            .any(|word| word.start <= range.start && range.end <= word.end);
        // Matches ascend and do not overlap, as do the segments: step past
        // the ones already behind instead of testing them all each time.
        while found
            .get(next_found)
            .is_some_and(|span| span.end <= range.start)
        {
            next_found += 1;
        }
        let is_found = found
            .get(next_found)
            .is_some_and(|span| span.start <= range.start && range.end <= span.end);
        (is_prefix || is_url || is_chip || is_selected || is_highlight || is_found).then_some((
            range,
            HighlightStyle {
                color: if is_prefix {
                    Some(theme.nickname.into())
                } else if is_url {
                    Some(theme.log_link.into())
                } else {
                    is_highlight.then_some(theme.highlight.into())
                },
                font_weight: is_highlight.then_some(FontWeight::BOLD),
                underline: is_url.then_some(UnderlineStyle {
                    color: Some(theme.log_link.into()),
                    thickness: px(1.),
                    wavy: false,
                }),
                background_color: if is_selected {
                    Some(theme.selected.into())
                } else if is_found {
                    Some(search_match_color(found_current).into())
                } else {
                    link_background(theme, is_url, is_chip).map(Into::into)
                },
                ..Default::default()
            },
        ))
    });
    StyledText::new(format!("{prefix}{text}")).with_highlights(highlights)
}

/// The background of a search match: yellow, orange on the line the search
/// stands on. Translucent, so the text stays readable in light and dark.
fn search_match_color(current: bool) -> Rgba {
    if current {
        Rgba {
            r: 1.,
            g: 0.55,
            b: 0.,
            a: 0.6,
        }
    } else {
        Rgba {
            r: 1.,
            g: 0.85,
            b: 0.,
            a: 0.4,
        }
    }
}

/// The background behind a URL in a log: the configured color for any URL,
/// otherwise none, or a faint tint of the link color for a shortened one.
pub fn link_background(theme: &LogColors, is_url: bool, is_chip: bool) -> Option<Rgba> {
    let tint = || Rgba {
        a: 0.14,
        ..theme.log_link
    };
    match theme.log_link_background {
        Some(background) if is_url || is_chip => Some(background),
        _ => is_chip.then(tint),
    }
}
