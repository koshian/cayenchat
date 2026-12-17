// SPDX-License-Identifier: GPL-3.0-only
// Adapted from gpui 0.2.2 examples/input.rs, Copyright Zed Industries.
// Licensed under Apache-2.0; see THIRD_PARTY_NOTICES.md and licenses/GPUI-APACHE-2.0.txt.
// Changes: compact styling, scoped shortcuts, focus, single-line input and IME fixes.
use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, DispatchPhase, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId, Hsla,
    KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    Pixels, Point, Rgba, ShapedLine, SharedString, Style, Task, TextRun, UTF16Selection,
    UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::*;

#[cfg(target_os = "macos")]
macro_rules! secondary {
    ($key:literal) => {
        concat!("cmd-", $key)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! secondary {
    ($key:literal) => {
        concat!("ctrl-", $key)
    };
}

use super::{
    multiline::WrappedText,
    select_unit::{self, SelectUnit},
};

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        DeleteWordBackward,
        DeleteWordForward,
        DeleteToBeginning,
        DeleteToEnd,
        DeleteLine,
        DeleteWhitespace,
        CollapseWhitespace,
        Undo,
        Redo,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        UploadImage,
        // Only bound in a multi-line input (key context `MultilineInput`).
        Up,
        Down,
        SelectUp,
        SelectDown,
        InsertNewline,
        DocumentStart,
        DocumentEnd,
        SelectDocumentStart,
        SelectDocumentEnd,
    ]
);

/// The right-click menu's labels, in the interface language. Set by the
/// windows that own a `Localizer`; English until then.
#[derive(Clone)]
pub struct MenuLabels {
    undo: String,
    redo: String,
    cut: String,
    copy: String,
    paste: String,
    delete: String,
    select_all: String,
    upload: String,
    clear: String,
}

impl MenuLabels {
    pub fn new(labels: [String; 9]) -> Self {
        let [
            undo,
            redo,
            cut,
            copy,
            paste,
            delete,
            select_all,
            upload,
            clear,
        ] = labels;
        Self {
            undo,
            redo,
            cut,
            copy,
            paste,
            delete,
            select_all,
            upload,
            clear,
        }
    }
}

impl gpui::Global for MenuLabels {}

/// An open right-click menu: where it was opened. The clipboard is not read
/// to open it; Paste is always offered and reads it when chosen.
struct InputMenu {
    position: Point<Pixels>,
}

#[derive(Clone, Copy)]
enum MenuChoice {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
    Upload,
    Clear,
}

/// Host decisions for paste behavior, supplied as callbacks so the shared
/// input does not know product settings, shortening rules, or attachments.
#[derive(Clone, Copy)]
pub struct PasteHooks {
    /// A host-approved replacement for a pasted draft link, when applicable.
    pub shorten_link: fn(&App, &str) -> Option<String>,
    /// Whether the host asks before inserting a multiline draft paste.
    pub confirm_multiline: fn(&App, &str) -> bool,
    /// The text to insert for a link between two characters of a draft.
    pub link_insertion: fn(Option<char>, Option<char>, &str) -> String,
    /// Whether the host takes this clipboard item as an attachment for this
    /// input; the shared editor does not inspect file or image entries.
    pub takes_attachment: fn(&App, bool, bool, &ClipboardItem) -> bool,
}

impl gpui::Global for PasteHooks {}

/// Native settings-input metrics resolved by the host at render time.
#[derive(Clone)]
pub struct SettingsInputAppearance {
    pub font_family: SharedString,
    pub font_size: f32,
    pub min_height: f32,
    pub corner_radius: f32,
    pub border_width: f32,
    pub border_color: Rgba,
    pub focus_border_color: Rgba,
    pub caret_color: Hsla,
}

/// A multi-line text pasted into a draft that confirms such pastes. Nothing
/// was inserted; the enclosing window asks, or calls
/// [`TextInput::insert_pasted`] when it cannot.
pub struct MultilinePaste(pub String);
pub struct ClipboardImagePaste(pub ClipboardItem);

/// Pasted text has just been inserted (after the change it made was
/// announced), by the Paste key or the context menu alike.
pub struct Pasted;

impl gpui::EventEmitter<Pasted> for TextInput {}
impl gpui::EventEmitter<MultilinePaste> for TextInput {}
impl gpui::EventEmitter<ClipboardImagePaste> for TextInput {}

/// Pasted text as one line: every line break (a CRLF counts once) becomes a
/// single space.
pub fn join_pasted_lines(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

#[derive(Clone)]
struct EditSnapshot {
    content: SharedString,
    selection: Range<usize>,
    reversed: bool,
}

/// How much taller than the standard 20px line a text of `font_size` px
/// makes the field (the line is 1.4 times the size, 20px at least).
pub fn extra_line_height(font_size: f32) -> f32 {
    (font_size * 1.4).max(20.) - 20.
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    // Distinguish a moved selection from text changed since an IME key press.
    revision: u64,
    // The selection a preedit was typed at while this field was unfocused and
    // could not draw it. The commit that follows uses it; a new key press
    // (`input_target`) or any text change drops it.
    ignored_preedit_origin: Option<(u64, Range<usize>)>,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    /// How far the text is shifted left so the cursor stays visible.
    scroll_x: Pixels,
    is_selecting: bool,
    /// Set by a double or triple click: a drag that follows widens the
    /// selection by this unit, from the range that click selected.
    drag_unit: Option<(SelectUnit, Range<usize>)>,
    undo: Vec<EditSnapshot>,
    redo: Vec<EditSnapshot>,
    completion: Option<Completion>,
    secret: bool,
    /// Draft inputs let an image-only paste bubble up to the chat window's
    /// attachment flow instead of ignoring it.
    attachments: bool,
    /// The host has an upload action for this input and handles `UploadImage`.
    upload_action: bool,
    /// A message draft, the only input that shortens pasted Amazon links.
    draft: bool,
    double_click_selects_all: bool,
    prefers_direct_input: bool,
    native_settings_style: bool,
    palette: Option<crate::theme::UiTheme>,
    palette_resolver: Option<fn(&App) -> crate::theme::UiTheme>,
    settings_appearance: Option<fn(&App) -> Option<SettingsInputAppearance>>,
    /// Draws a frame around the field (the dialog's fields).
    bordered: bool,
    /// The text size the pane asks for (px); `None` keeps the standard 13.
    font_size: Option<f32>,
    /// A wrapped, vertically scrolling text of several lines; Enter is
    /// bound to a line break by the window that hosts it.
    multiline: bool,
    /// A quote mark that a new line repeats (with a space) when the line the
    /// caret is on starts with it (multi-line only).
    line_quote: Option<String>,
    /// How many lines the box shows (multi-line only); with `fill` the least.
    rows: usize,
    /// The box takes the height its parent gives it (multi-line only).
    fill: bool,
    wrapped: Option<WrappedText>,
    /// How far the text is shifted up (multi-line only).
    scroll_y: Pixels,
    /// The cursor the view last followed, so a wheel scroll is not undone.
    followed: Option<(usize, usize)>,
    /// The x Up and Down aim for while the caret moves between lines.
    goal_x: Option<Pixels>,
    menu: Option<InputMenu>,
    /// The pending system clipboard read. A later Paste cancels this one.
    clipboard_read: Option<Task<()>>,
    /// Links that arrived while composing; inserted once the composition ends,
    /// because inserting would end it.
    pending_links: Vec<String>,
    /// What is drawn instead of the text for a moment (#1188). Never the
    /// text: it is not in `content`, the undo history or the clipboard.
    overlay: Option<Overlay>,
    /// Copy and cut do nothing: the text is the answer to an older original
    /// (the translation window sets it while a translation is awaited).
    copy_locked: bool,
}

#[derive(Clone)]
struct Completion {
    start: usize,
    end: usize,
    matches: Vec<String>,
    index: usize,
}

/// A text drawn in place of the field's own, for the translation window's
/// update effect. It is tied to the text and selection the field had when it
/// began: when either is changed by anything (typing, a click, a new text),
/// the effect is over and the field's own text shows.
struct Overlay {
    /// The field's text when the effect began. A changed text ends it.
    content: SharedString,
    /// The selection then; a changed selection ends a replacement (a mask
    /// keeps showing until the result comes).
    selection: Range<usize>,
    phase: OverlayPhase,
}

enum OverlayPhase {
    /// The mask of the original, until the result is known.
    Masked(SharedString),
    /// The mask giving way to the field's text, from `started`.
    Replacing {
        mask: SharedString,
        started: Instant,
        duration: Duration,
        total: usize,
    },
}

impl TextInput {
    /// Draws `mask` instead of the text until it is replaced or the text
    /// changes. The text itself stays as it is.
    pub fn show_mask(&mut self, mask: &str, cx: &mut Context<Self>) {
        self.overlay = Some(Overlay {
            content: self.content.clone(),
            selection: self.selected_range.clone(),
            phase: OverlayPhase::Masked(mask.to_owned().into()),
        });
        cx.notify();
    }

    /// The text was just set to the translation: draws the mask giving way
    /// to it over `duration_ms` at the most. Ends the effect when there is no
    /// mask (it was ended by an edit, or never began).
    pub fn replace_mask(&mut self, max_ms: u32, cx: &mut Context<Self>) {
        let Some(Overlay {
            phase: OverlayPhase::Masked(mask),
            ..
        }) = self.overlay.take()
        else {
            return;
        };
        let total = super::text_reveal::total(&mask, &self.content);
        let duration = super::text_reveal::replace_duration(max_ms, total);
        if !duration.is_zero() {
            self.overlay = Some(Overlay {
                content: self.content.clone(),
                selection: self.selected_range.clone(),
                phase: OverlayPhase::Replacing {
                    mask,
                    started: Instant::now(),
                    duration,
                    total,
                },
            });
        }
        cx.notify();
    }

    /// Ends the effect: the field draws its own text.
    pub fn clear_overlay(&mut self, cx: &mut Context<Self>) {
        if self.overlay.take().is_some() {
            cx.notify();
        }
    }

    /// Whether the text is the answer to an older original, so copy and cut
    /// must not take it (whatever is drawn over it).
    #[doc(hidden)]
    pub fn copy_locked(&self) -> bool {
        self.copy_locked
    }

    pub fn set_copy_locked(&mut self, locked: bool) {
        self.copy_locked = locked;
    }

    /// What an effect draws now, if one is on.
    #[doc(hidden)]
    pub fn overlay_text_for_test(&mut self) -> Option<String> {
        self.overlay_frame(false).map(|(text, _)| text.to_string())
    }

    /// The text to draw in place of the field's own, and whether more frames
    /// are due; `None` when there is none (and an effect that is over or was
    /// ended by a change is dropped).
    fn overlay_frame(&mut self, reduce_motion: bool) -> Option<(SharedString, bool)> {
        let overlay = self.overlay.as_ref()?;
        let changed = overlay.content != self.content
            || (matches!(overlay.phase, OverlayPhase::Replacing { .. })
                && overlay.selection != self.selected_range);
        let frame = match &overlay.phase {
            _ if changed => None,
            OverlayPhase::Masked(mask) => Some((mask.clone(), false)),
            OverlayPhase::Replacing {
                mask,
                started,
                duration,
                total,
            } => {
                let steps = if reduce_motion {
                    *total
                } else {
                    super::text_reveal::steps(started.elapsed(), *duration, *total)
                };
                (steps < *total).then(|| {
                    (
                        super::text_reveal::frame(mask, &self.content, steps).into(),
                        true,
                    )
                })
            }
        };
        if frame.is_none() {
            self.overlay = None;
        }
        // Nothing to draw (an empty mask) is the field's own text.
        frame.filter(|(text, _)| !text.is_empty())
    }

    pub fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    /// Pastes the clipboard at the caret, replacing the selection, exactly as
    /// the Paste shortcut does. Nothing is sent.
    pub fn paste_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.paste(&Paste, window, cx);
    }

    /// Completes the word before the caret from host-provided candidates.
    /// Candidate lookup belongs to the product; cycling and replacement are
    /// generic editor behavior. `replacement_range` uses UTF-8 byte offsets
    /// into this input's current text.
    pub fn complete_candidates(
        &mut self,
        matches: Vec<String>,
        replacement_range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marked_range.is_some() || !self.selected_range.is_empty() {
            return;
        }
        let cursor = self.cursor_offset();
        if let Some(previous) = self.completion.clone()
            && cursor == previous.end
            && self
                .content
                .get(previous.start..previous.end)
                .zip(previous.matches.get(previous.index))
                .is_some_and(|(text, candidate)| text == candidate)
        {
            let index = (previous.index + 1) % previous.matches.len();
            let replacement = previous.matches[index].clone();
            self.selected_range = previous.start..previous.end;
            self.replace_text_in_range(None, &replacement, window, cx);
            self.completion = Some(Completion {
                start: previous.start,
                end: previous.start + replacement.len(),
                matches: previous.matches,
                index,
            });
            return;
        }

        if matches.is_empty() {
            return;
        }
        // Validate the host boundary before changing selection or editor
        // state. The host may have converted an offset from another encoding.
        if self.content.get(replacement_range.clone()).is_none() {
            return;
        }
        if replacement_range.end != cursor {
            return;
        }
        let start = replacement_range.start;
        let replacement_range_end = replacement_range.end;
        let matches: Vec<String> = matches
            .into_iter()
            .map(|candidate| self.single_line_or_normalized(&candidate))
            .collect();
        let replacement = matches[0].clone();
        self.selected_range = start..replacement_range_end;
        self.replace_text_in_range(None, &replacement, window, cx);
        let end = start + replacement.len();
        self.completion = Some(Completion {
            start,
            end,
            matches,
            index: 0,
        });
    }

    /// Whether the host can cycle the current completion without looking up
    /// candidates again.
    pub fn is_cycling_completion(&self) -> bool {
        let cursor = self.cursor_offset();
        self.completion.as_ref().is_some_and(|previous| {
            cursor == previous.end
                && self
                    .content
                    .get(previous.start..previous.end)
                    .zip(previous.matches.get(previous.index))
                    .is_some_and(|(text, candidate)| text == candidate)
        })
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Whether an edit can be undone.
    #[doc(hidden)]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn selection(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    /// Where the input was last painted.
    pub fn last_bounds(&self) -> Option<Bounds<Pixels>> {
        self.last_bounds
    }

    /// Lets an image-only paste reach the enclosing view's attachment
    /// handler instead of being ignored.
    pub fn accept_pasted_images(&mut self) {
        self.attachments = true;
    }

    /// A double click selects the whole text. Meant for short codes such as
    /// `#RRGGBB`; other inputs keep the plain click behavior.
    pub fn select_all_on_double_click(&mut self) {
        self.double_click_selects_all = true;
    }

    /// Detaches the platform IME while this input has focus, for fields that
    /// mostly take ASCII (nicknames, hosts, color codes). It only helps typing:
    /// pasted or existing text is never restricted. Off by default.
    pub fn prefer_direct_input(&mut self) {
        self.prefers_direct_input = true;
    }

    pub fn set_placeholder(&mut self, placeholder: &str, cx: &mut Context<Self>) {
        self.placeholder = placeholder.to_owned().into();
        cx.notify();
    }

    pub fn set_palette(&mut self, palette: crate::theme::UiTheme) {
        self.palette = Some(palette);
    }

    /// Resolves a product palette on every render, so appearance changes
    /// reach retained inputs that were created before the change.
    pub fn set_palette_resolver(&mut self, resolve: fn(&App) -> crate::theme::UiTheme) {
        self.palette_resolver = Some(resolve);
    }

    /// Supplies native settings metrics without making the shared input
    /// depend on a product's settings-theme crate.
    pub fn set_settings_appearance(
        &mut self,
        resolve: fn(&App) -> Option<SettingsInputAppearance>,
    ) {
        self.settings_appearance = Some(resolve);
    }

    pub fn clear_after_send(&mut self, cx: &mut Context<Self>) {
        self.clipboard_read = None;
        self.set_content("".into());
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.completion = None;
        self.undo.clear();
        self.redo.clear();
        cx.notify();
        self.flush_pending_links(cx);
    }

    /// Inserts `link` at the cursor without replacing any selection (which is
    /// dropped), keeping one space between it and neighbouring text. The cursor
    /// stays where it was, before the inserted text. Undo restores the
    /// previous text.
    ///
    /// While the input is composing (IME), the link is held back and inserted
    /// when the composition ends, so the unconfirmed text is not committed.
    pub fn insert_link(&mut self, link: &str, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            self.pending_links.push(link.to_owned());
            return;
        }
        self.insert_link_now(link, cx);
    }

    /// Inserts the links held back during a composition, once it has ended.
    fn flush_pending_links(&mut self, cx: &mut Context<Self>) {
        if self.marked_range.is_some() || self.pending_links.is_empty() {
            return;
        }
        for link in std::mem::take(&mut self.pending_links) {
            self.insert_link_now(&link, cx);
        }
    }

    fn insert_link_now(&mut self, link: &str, cx: &mut Context<Self>) {
        self.record_edit();
        let at = self.cursor_offset();
        let before = self.content[..at].chars().next_back();
        let after = self.content[at..].chars().next();
        let text = match cx.try_global::<PasteHooks>() {
            Some(hooks) => (hooks.link_insertion)(before, after, link),
            None => link.to_owned(),
        };
        self.set_content((self.content[..at].to_owned() + &text + &self.content[at..]).into());
        self.selected_range = at..at;
        self.selection_reversed = false;
        self.marked_range = None;
        self.completion = None;
        cx.notify();
    }

    fn set_content(&mut self, content: SharedString) {
        self.content = content;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn set_text(&mut self, value: &str, cx: &mut Context<Self>) {
        self.clipboard_read = None;
        self.set_content(value.to_owned().into());
        self.selected_range = value.len()..value.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.completion = None;
        self.goal_x = None;
        self.undo.clear();
        self.redo.clear();
        cx.notify();
        self.flush_pending_links(cx);
    }

    /// Replaces the whole text as one edit that can be undone. The caret stays
    /// at its offset, or at the end of a shorter text.
    pub fn replace_text(&mut self, value: &str, cx: &mut Context<Self>) {
        if self.content != value {
            self.record_edit();
        }
        let mut cursor = self.cursor_offset().min(value.len());
        while !value.is_char_boundary(cursor) {
            cursor -= 1;
        }
        self.set_content(value.to_owned().into());
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        self.completion = None;
        self.goal_x = None;
        cx.notify();
        self.flush_pending_links(cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_everything(cx);
    }

    /// Selects the whole text, so typing replaces it.
    pub fn select_everything(&mut self, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    /// Where Home goes: the start of the text, or of the line (up to a line
    /// break, not of the wrapped row) the caret is on in a multi-line input.
    /// A wrapped row's end has the same offset as the next row's start, so
    /// stopping there would draw the caret on the wrong row.
    fn home_offset(&self) -> usize {
        if !self.multiline {
            return 0;
        }
        let before = &self.content[..self.cursor_offset()];
        before.rfind('\n').map_or(0, |at| at + 1)
    }

    /// Where End goes (see [`Self::home_offset`]).
    fn end_offset(&self) -> usize {
        if !self.multiline {
            return self.content.len();
        }
        let cursor = self.cursor_offset();
        self.content[cursor..]
            .find('\n')
            .map_or(self.content.len(), |at| cursor + at)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.home_offset(), cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.end_offset(), cx);
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.home_offset(), cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.end_offset(), cx);
    }

    fn document_start(&mut self, _: &DocumentStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn document_end(&mut self, _: &DocumentEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn select_document_start(
        &mut self,
        _: &SelectDocumentStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(0, cx);
    }

    fn select_document_end(
        &mut self,
        _: &SelectDocumentEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.content.len(), cx);
    }

    /// Moves the caret `rows` rows down (up when negative), keeping to the
    /// same x; past the first or last row it goes to the start or end of the
    /// text. Selects up to there when `select`.
    fn move_rows(&mut self, rows: isize, select: bool, cx: &mut Context<Self>) {
        let Some(wrapped) = self.wrapped.as_ref() else {
            return;
        };
        let here = wrapped.point_for_offset(self.cursor_offset());
        let x = self.goal_x.unwrap_or(here.x);
        let y = here.y + wrapped.line_height() * rows as f32 + wrapped.line_height() / 2.;
        let target = if y < px(0.) {
            0
        } else if y >= wrapped.height() {
            self.content.len()
        } else {
            wrapped.offset_in_row(point(x, y))
        };
        if select {
            self.select_to(target, cx);
        } else {
            self.move_to(target, cx);
        }
        self.goal_x = Some(x);
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rows(-1, false, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rows(1, false, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rows(-1, true, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rows(1, true, cx);
    }

    fn insert_newline(&mut self, _: &InsertNewline, window: &mut Window, cx: &mut Context<Self>) {
        let mut line = String::from("\n");
        if let Some(quote) = self.line_quote.as_deref() {
            let cursor = self.selected_range.start;
            let start = self.content[..cursor].rfind('\n').map_or(0, |at| at + 1);
            let prefix = quote.len() + 1;
            // Only after the quote and its space; inside them a break just
            // splits the line.
            if cursor >= start + prefix
                && self.content[start..cursor]
                    .strip_prefix(quote)
                    .is_some_and(|rest| rest.starts_with(' '))
            {
                line.push_str(quote);
                line.push(' ');
            }
        }
        self.replace_text_in_range(None, &line, window, cx);
    }

    /// The hard line (up to its line break) around `offset` in a multi-line
    /// input; in a single-line input the whole text.
    fn hard_line(&self, offset: usize) -> Range<usize> {
        if !self.multiline {
            return 0..self.content.len();
        }
        let start = self.content[..offset].rfind('\n').map_or(0, |at| at + 1);
        let end = self.content[offset..]
            .find('\n')
            .map_or(self.content.len(), |at| offset + at);
        start..end
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let offset = if self.selected_range.is_empty() {
            word_boundary_left(&self.content, self.cursor_offset())
        } else {
            self.selected_range.start
        };
        self.move_to(offset, cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        let offset = if self.selected_range.is_empty() {
            word_boundary_right(&self.content, self.cursor_offset())
        } else {
            self.selected_range.end
        };
        self.move_to(offset, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(word_boundary_left(&self.content, self.cursor_offset()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(word_boundary_right(&self.content, self.cursor_offset()), cx);
    }

    fn delete_word_backward(
        &mut self,
        _: &DeleteWordBackward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            self.select_to(word_boundary_left(&self.content, self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_word_forward(
        &mut self,
        _: &DeleteWordForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            self.select_to(word_boundary_right(&self.content, self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_to_beginning(
        &mut self,
        _: &DeleteToBeginning,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            self.select_to(self.hard_line(self.cursor_offset()).start, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    /// Deletes to the end of the line; at the end of a line of a multi-line
    /// input it deletes the line break instead, as Emacs does.
    fn delete_to_end(&mut self, _: &DeleteToEnd, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let end = self.hard_line(cursor).end;
            let end = if end == cursor && cursor < self.content.len() {
                self.next_boundary(cursor)
            } else {
                end
            };
            self.select_to(end, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_line(&mut self, _: &DeleteLine, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.hard_line(self.cursor_offset());
        self.move_to(line.start, cx);
        self.select_to(line.end, cx);
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_whitespace(
        &mut self,
        _: &DeleteWhitespace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_whitespace("", window, cx);
    }

    fn collapse_whitespace(
        &mut self,
        _: &CollapseWhitespace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_whitespace(" ", window, cx);
    }

    /// Replaces the whitespace run around the cursor, like GTK's
    /// `delete-from-cursor (whitespace)` used by the Emacs key theme.
    fn replace_whitespace(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let range = whitespace_around(&self.content, self.cursor_offset());
        if self.content[range.clone()] == *text {
            return;
        }
        self.move_to(range.start, cx);
        self.select_to(range.end, cx);
        self.replace_text_in_range(None, text, window, cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.undo.pop() {
            self.redo.push(self.snapshot());
            self.restore(snapshot, cx);
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.redo.pop() {
            self.undo.push(self.snapshot());
            self.restore(snapshot, cx);
        }
    }

    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            content: self.content.clone(),
            selection: self.selected_range.clone(),
            reversed: self.selection_reversed,
        }
    }

    fn record_edit(&mut self) {
        if self.marked_range.is_none() {
            if self.undo.len() == 100 {
                self.undo.remove(0);
            }
            self.undo.push(self.snapshot());
            self.redo.clear();
        }
    }

    fn restore(&mut self, snapshot: EditSnapshot, cx: &mut Context<Self>) {
        self.set_content(snapshot.content);
        self.selected_range = snapshot.selection;
        self.selection_reversed = snapshot.reversed;
        self.marked_range = None;
        self.completion = None;
        self.goal_x = None;
        cx.notify();
        self.flush_pending_links(cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    pub fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        if self.double_click_selects_all && event.click_count >= 2 && !event.modifiers.shift {
            // Not a drag start, so moving the mouse keeps the selection.
            self.is_selecting = false;
            self.select_everything(cx);
            return;
        }
        self.is_selecting = true;
        self.drag_unit = None;

        let offset = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(offset, cx);
        } else if let Some(unit) = select_unit::of_click(event.click_count)
            && self.marked_range.is_none()
        {
            // A composition in progress keeps the plain click.
            let range = select_unit::range(&self.content, offset, unit);
            self.move_to(range.start, cx);
            self.select_to(range.end, cx);
            self.drag_unit = Some((unit, range));
        } else {
            self.move_to(offset, cx)
        }
    }

    /// Moves the selection's moving end to `offset`; after a double or
    /// triple click by whole units, keeping the clicked one selected.
    fn drag_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let Some((unit, anchor)) = self.drag_unit.clone() else {
            self.select_to(offset, cx);
            return;
        };
        let range = select_unit::range(&self.content, offset, unit);
        self.completion = None;
        self.goal_x = None;
        if range.start < anchor.start {
            self.selected_range = range.start..anchor.end;
            self.selection_reversed = true;
        } else {
            self.selected_range = anchor.start..range.end;
            self.selection_reversed = false;
        }
        cx.notify();
    }

    /// Opens the edit menu at the pointer. The field takes the focus, the
    /// selection stays, so a selected text can be cut or copied from it.
    fn open_menu(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.menu = Some(InputMenu {
            position: event.position,
        });
        cx.notify();
    }

    /// Runs a menu entry as the matching action on the focused field, so it
    /// does exactly what the shortcut does.
    fn choose(&mut self, choice: MenuChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        window.focus(&self.focus_handle, cx);
        let action: Box<dyn gpui::Action> = match choice {
            MenuChoice::Undo => Box::new(Undo),
            MenuChoice::Redo => Box::new(Redo),
            MenuChoice::Cut => Box::new(Cut),
            MenuChoice::Copy => Box::new(Copy),
            MenuChoice::Paste => Box::new(Paste),
            MenuChoice::Delete => Box::new(Delete),
            MenuChoice::SelectAll => Box::new(SelectAll),
            MenuChoice::Upload => Box::new(UploadImage),
            MenuChoice::Clear => Box::new(DeleteLine),
        };
        window.dispatch_action(action, cx);
    }

    /// The menu's entries in groups, each with whether it can be used now.
    fn menu_entries(&self, labels: &MenuLabels) -> Vec<Vec<(MenuChoice, String, bool)>> {
        let selected = !self.selected_range.is_empty();
        // The IME's clause selection is not an editing selection: text edits
        // replace the complete marked range, not just the highlighted clause.
        let editable_selection = selected && self.marked_range.is_none();
        // A secret never reaches the clipboard (see `copy`).
        let may_copy = selected && !self.secret && !self.copy_locked;
        let may_cut = editable_selection && !self.secret && !self.copy_locked;
        let mut groups = vec![
            vec![
                (MenuChoice::Undo, labels.undo.clone(), !self.undo.is_empty()),
                (MenuChoice::Redo, labels.redo.clone(), !self.redo.is_empty()),
            ],
            vec![
                (MenuChoice::Cut, labels.cut.clone(), may_cut),
                (MenuChoice::Copy, labels.copy.clone(), may_copy),
                (MenuChoice::Paste, labels.paste.clone(), true),
                (
                    MenuChoice::Delete,
                    labels.delete.clone(),
                    editable_selection,
                ),
            ],
            vec![(
                MenuChoice::SelectAll,
                labels.select_all.clone(),
                !self.content.is_empty(),
            )],
        ];
        if self.upload_action {
            groups.push(vec![
                (MenuChoice::Upload, labels.upload.clone(), true),
                (
                    MenuChoice::Clear,
                    labels.clear.clone(),
                    !self.content.is_empty(),
                ),
            ]);
        }
        groups
    }

    fn render_menu(&self, menu: &InputMenu, cx: &mut Context<Self>) -> gpui::AnyElement {
        let labels = cx.try_global::<MenuLabels>().cloned().unwrap_or_else(|| {
            MenuLabels::new([
                "Undo".into(),
                "Redo".into(),
                "Cut".into(),
                "Copy".into(),
                "Paste".into(),
                "Delete".into(),
                "Select All".into(),
                "Upload Image".into(),
                "Clear".into(),
            ])
        });
        let theme = crate::theme::current(cx);
        let mut popup = div()
            .id("input-context-menu")
            .occlude()
            .w(px(200.))
            .p_1()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .text_size(px(13.))
            .line_height(px(20.))
            .text_color(theme.text)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }));
        for (group, entries) in self.menu_entries(&labels).into_iter().enumerate() {
            if group > 0 {
                popup = popup.child(div().my_1().border_t_1().border_color(theme.separator));
            }
            for (index, (choice, label, enabled)) in entries.into_iter().enumerate() {
                popup = popup.child(
                    div()
                        .id(("input-menu-item", group * 8 + index))
                        .px_2()
                        .py_1()
                        .child(label)
                        .when(enabled, |d| {
                            d.cursor_pointer()
                                .hover(|d| d.bg(theme.hover_strong))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.choose(choice, window, cx)
                                }))
                        })
                        .when(!enabled, |d| d.text_color(theme.text_muted)),
                );
            }
        }
        gpui::deferred(
            gpui::anchored()
                .position(menu.position)
                .snap_to_window_with_margin(px(4.))
                .child(popup),
        )
        .with_priority(1)
        .into_any_element()
    }

    /// Scrolls a multi-line input by `dy` (down when positive), within the
    /// text.
    fn scroll_by(&mut self, dy: Pixels, cx: &mut Context<Self>) {
        let (Some(wrapped), Some(bounds)) = (self.wrapped.as_ref(), self.last_bounds) else {
            return;
        };
        let most = (wrapped.height() - bounds.size.height).max(px(0.));
        let scroll_y = (self.scroll_y + dy).clamp(px(0.), most);
        if scroll_y != self.scroll_y {
            self.scroll_y = scroll_y;
            cx.notify();
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.is_selecting {
            if let Some(bounds) = self.last_bounds.filter(|_| self.multiline) {
                // A drag past the top or bottom scrolls on.
                let beyond =
                    event.position.y - event.position.y.clamp(bounds.top(), bounds.bottom());
                self.scroll_by(beyond, cx);
            }
            self.drag_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    /// Inserts pasted text at the caret as one line, applying a host-provided
    /// draft-link replacement when one is configured.
    pub fn insert_pasted(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let short = self
            .draft
            .then(|| cx.try_global::<PasteHooks>())
            .flatten()
            .and_then(|hooks| (hooks.shorten_link)(cx, text));
        let start = self.selected_range.start;
        if self.multiline {
            self.replace_text_in_range(None, text, window, cx);
        } else {
            self.replace_text_in_range(None, &join_pasted_lines(text), window, cx);
        }
        if let Some(short) = short {
            // A separate edit, so one undo gives back the long link.
            self.selected_range = start..self.selected_range.end;
            self.replace_text_in_range(None, &short, window, cx);
        }
        cx.emit(Pasted);
    }

    /// In an input that takes attachments an image wins over any text that
    /// comes with it (a screenshot can carry its file path), then a single
    /// image file from the system's file list (in a draft, any single file);
    /// the chat window's attachment flow gets it by an event after the read.
    /// Otherwise, and in other inputs, the text is pasted.
    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let read = cx.read_from_clipboard_async();
        self.clipboard_read = Some(cx.spawn_in(window, async move |this, cx| {
            let item = read.await.ok().flatten();
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(item) = item else {
                    return;
                };
                // A draft also hands over any other single file: the chat
                // window sends it to FILEHOST where there is one, and pastes
                // its text otherwise.
                let attachment = cx.try_global::<PasteHooks>().is_some_and(|hooks| {
                    (hooks.takes_attachment)(cx, this.attachments, this.draft, &item)
                });
                if attachment {
                    cx.emit(ClipboardImagePaste(item));
                } else if let Some(text) = item.text() {
                    this.paste_text(text, window, cx);
                }
            });
        }));
    }

    /// Pastes `text`, first asking about several lines in a draft when
    /// the host's paste policy requests confirmation.
    pub fn paste_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft
            && text.trim().contains(['\r', '\n'])
            && cx
                .try_global::<PasteHooks>()
                .is_some_and(|hooks| (hooks.confirm_multiline)(cx, &text))
        {
            cx.emit(MultilinePaste(text));
        } else {
            self.insert_pasted(&text, window, cx);
        }
    }

    // A secret never reaches the clipboard, where clipboard history and other
    // applications could read it; copy and cut do nothing, like the system
    // password fields.
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.secret && !self.copy_locked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_none()
            && !self.secret
            && !self.copy_locked
            && !self.selected_range.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.completion = None;
        self.goal_x = None;
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        if self.multiline {
            let (Some(bounds), Some(wrapped)) = (self.last_bounds.as_ref(), self.wrapped.as_ref())
            else {
                return 0;
            };
            let y = position.y.clamp(bounds.top(), bounds.bottom());
            return wrapped.offset_for_point(point(
                position.x - bounds.left(),
                y - bounds.top() + self.scroll_y,
            ));
        }

        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        // Past either edge a drag selects to that end of the text. The text
        // scrolls only when painted, so a pointer held still outside the box
        // would otherwise stop at the first visible character.
        if position.x < bounds.left() {
            return 0;
        }
        if position.x > bounds.right() {
            return self.content.len();
        }
        line.closest_index_for_x(position.x - bounds.left() + self.scroll_x)
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.completion = None;
        self.goal_x = None;
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify()
    }

    /// Inserted text as the input keeps it: line breaks become spaces, or in
    /// a multi-line input all become `\n`.
    fn single_line_or_normalized(&self, text: &str) -> String {
        if self.multiline {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.replace(['\r', '\n'], " ")
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

fn word_boundary_left(text: &str, offset: usize) -> usize {
    text.unicode_word_indices()
        .take_while(|(start, _)| *start < offset)
        .last()
        .map(|(start, _)| start)
        .unwrap_or(0)
}

fn word_boundary_right(text: &str, offset: usize) -> usize {
    text.unicode_word_indices()
        .find(|(start, word)| start + word.len() > offset)
        .map(|(start, word)| start + word.len())
        .unwrap_or(text.len())
}

fn whitespace_around(text: &str, offset: usize) -> Range<usize> {
    let start = text[..offset].trim_end_matches(char::is_whitespace).len();
    let end = text.len() - text[offset..].trim_start_matches(char::is_whitespace).len();
    start..end
}

impl EntityInputHandler for TextInput {
    fn input_target(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::InputTarget> {
        let weak = cx.weak_entity();
        let revision = self.revision;
        let selection = self.selected_range.clone();
        self.ignored_preedit_origin = None;
        Some(gpui::InputTarget::new(
            cx.entity_id(),
            window,
            cx,
            move |edit, window, cx| {
                let Some(input) = weak.upgrade() else { return };
                input.update(cx, |input, cx| {
                    // Use the original byte range only for the first edit and only
                    // while valid. Subsequent draws use the editor's live mark.
                    let original_range = |input: &Self| {
                        // A preedit this field ignored while unfocused keeps
                        // its own original selection for the commit.
                        let (revision, selection) = match &input.ignored_preedit_origin {
                            Some((r, s)) => (*r, s.clone()),
                            None => (revision, selection.clone()),
                        };
                        (input.revision == revision
                            && input.marked_range.is_none()
                            && input.selected_range != selection)
                            .then(|| input.range_to_utf16(&selection))
                    };
                    match edit {
                        gpui::InputEdit::Commit(text) => {
                            let range = original_range(input);
                            input.ignored_preedit_origin = None;
                            input.replace_text_in_range(range, &text, window, cx)
                        }
                        // Rendering an unfocused field clears its mark. Drawing
                        // late preedit there would insert the same text twice
                        // when the commit follows on a later frame.
                        gpui::InputEdit::Preedit(text, _)
                            if !input.focus_handle.is_focused(window) =>
                        {
                            if !text.is_empty() && input.ignored_preedit_origin.is_none() {
                                input.ignored_preedit_origin = Some((revision, selection.clone()));
                            }
                        }
                        gpui::InputEdit::Preedit(text, _) if text.is_empty() => {
                            if input.marked_range.is_some() {
                                input.replace_text_in_range(None, "", window, cx);
                            }
                        }
                        gpui::InputEdit::Preedit(text, selected) => {
                            input.replace_and_mark_text_in_range(
                                original_range(input),
                                &text,
                                selected,
                                window,
                                cx,
                            );
                        }
                        gpui::InputEdit::Unmark => input.unmark_text(window, cx),
                    }
                });
            },
        ))
    }

    /// The platform IME is detached while this input has focus (vendored
    /// GPUI patch, `vendor/gpui-pre/PATCHES.md`).
    fn prefers_direct_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.prefers_direct_input
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        let range_utf16 = self.range_to_utf16(&range);
        // The input method sees a secret only as masks of the same length.
        let text = if self.secret {
            "*".repeat(range_utf16.len())
        } else {
            self.content[range].to_string()
        };
        actual_range.replace(range_utf16);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        // Observers (the log search) hold back while composing, so ending the
        // composition without a text change must still tell them.
        if let Some(marked) = self.marked_range.take() {
            // XIM may leave a clause selected when it disconnects. Once the
            // mark is gone, that selection would become an ordinary edit
            // selection and the next typed character would replace the clause.
            self.selected_range = marked.end..marked.end;
            self.selection_reversed = false;
            cx.notify();
            self.flush_pending_links(cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Return is handled by an action and must not insert a stray space.
        if !self.multiline && (new_text == "\n" || new_text == "\r") {
            return;
        }
        self.completion = None;
        self.goal_x = None;
        let new_text = self.single_line_or_normalized(new_text);
        let new_text = new_text.as_str();
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        if &self.content[range.clone()] != new_text {
            self.record_edit();
        }
        self.set_content(
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into(),
        );
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        cx.notify();
        self.flush_pending_links(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.completion = None;
        self.goal_x = None;
        let new_text = self.single_line_or_normalized(new_text);
        let new_text = new_text.as_str();
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.record_edit();
        self.set_content(
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into(),
        );
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|selection| {
                let offset = |count| {
                    new_text
                        .chars()
                        .scan(0, |units, ch| {
                            let start = *units;
                            *units += ch.len_utf16();
                            Some((start, ch.len_utf8()))
                        })
                        .take_while(|(units, _)| *units < count)
                        .map(|(_, bytes)| bytes)
                        .sum::<usize>()
                };
                range.start + offset(selection.start)..range.start + offset(selection.end)
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());

        self.selection_reversed = false;
        cx.notify();
        self.flush_pending_links(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Another pane may stand in for this input (the log forwards its
        // input method here), so `bounds` can be that pane's; the painted
        // bounds are always this input's.
        let bounds = self.last_bounds.unwrap_or(bounds);
        let range = self.range_from_utf16(&range_utf16);
        if let Some(wrapped) = self.wrapped.as_ref().filter(|_| self.multiline) {
            // The candidate window goes under the range's first row.
            let origin = bounds.origin - point(px(0.), self.scroll_y);
            let start = origin + wrapped.point_for_offset(range.start);
            let end = origin + wrapped.point_for_offset(range.end);
            let right = if end.y == start.y { end.x } else { start.x };
            return Some(Bounds::from_corners(
                start,
                point(right, start.y + wrapped.line_height()),
            ));
        }
        let last_layout = self.last_layout.as_ref()?;
        Some(Bounds::from_corners(
            point(
                bounds.left() + last_layout.x_for_index(range.start) - self.scroll_x,
                bounds.top(),
            ),
            point(
                bounds.left() + last_layout.x_for_index(range.end) - self.scroll_x,
                bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        if self.content.is_empty() {
            return Some(0);
        }
        if let Some(wrapped) = self.wrapped.as_ref().filter(|_| self.multiline) {
            let at =
                wrapped.offset_for_point(gpui::point(line_point.x, line_point.y + self.scroll_y));
            return Some(self.offset_to_utf16(at));
        }
        let last_layout = self.last_layout.as_ref()?;
        let mut utf8_index = last_layout
            .index_for_x(line_point.x + self.scroll_x)?
            .min(self.content.len());
        while !self.content.is_char_boundary(utf8_index) {
            utf8_index -= 1;
        }
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    scroll_x: Pixels,
    /// A multi-line input's layout, the selection's rectangles and the
    /// vertical scroll it was drawn with.
    wrapped: Option<WrappedText>,
    rects: Vec<PaintQuad>,
    scroll_y: Pixels,
    followed: Option<(usize, usize)>,
    /// An effect's text is drawn: its layout is not the text's, so it is not
    /// kept for mapping a position to an offset, and there is no caret.
    overlay: bool,
    /// With an effect, the layout of the field's own text: a click or a key
    /// is handled against it, as the effect ends with that very event.
    mapping: Option<WrappedText>,
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl TextElement {
    /// The multi-line input: shapes the wrapped text, scrolls it to keep the
    /// caret in view, and prepares the caret and the selection.
    fn prepaint_multiline(
        &self,
        display_text: SharedString,
        runs: &[TextRun],
        font_size: Pixels,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> PrepaintState {
        let input = self.input.read(cx);
        let cursor = input.cursor_offset();
        let followed = (cursor, input.content.len());
        let line_height = window.line_height();
        // Room for the caret after the last character of a row.
        let caret_width = px(2.);
        let wrap_width = (bounds.size.width - caret_width).max(px(1.));
        let lines = window
            .text_system()
            .shape_text(display_text, font_size, runs, Some(wrap_width), None)
            .unwrap_or_default();
        let wrapped = WrappedText::new(lines, line_height);

        // The view follows the caret when it or the text changed; otherwise a
        // scroll by the wheel stays.
        let mut scroll_y = input.scroll_y;
        let caret = wrapped.point_for_offset(cursor);
        if input.followed != Some(followed) {
            if caret.y < scroll_y {
                scroll_y = caret.y;
            }
            if caret.y + line_height > scroll_y + bounds.size.height {
                scroll_y = caret.y + line_height - bounds.size.height;
            }
        }
        let scroll_y = scroll_y
            .min((wrapped.height() - bounds.size.height).max(px(0.)))
            .max(px(0.));

        let origin = bounds.origin - point(px(0.), scroll_y);
        let (caret, rects) = if input.selected_range.is_empty() {
            let quad = fill(
                Bounds::new(origin + caret, size(caret_width, line_height)),
                input.caret_color(cx, window.text_style().color),
            );
            (Some(quad), Vec::new())
        } else {
            let rects = wrapped
                .rects_for_range(&input.selected_range)
                .into_iter()
                .map(|rect| {
                    fill(
                        Bounds::new(origin + rect.origin, rect.size),
                        input.palette(cx).text_selection,
                    )
                })
                .collect();
            (None, rects)
        };
        PrepaintState {
            line: None,
            cursor: caret,
            selection: None,
            scroll_x: px(0.),
            wrapped: Some(wrapped),
            rects,
            scroll_y,
            followed: Some(followed),
            overlay: false,
            mapping: None,
        }
    }

    /// The text of an effect (#1188) in place of the field's own: no caret and
    /// no selection, and the view stays where it is.
    fn prepaint_overlay(
        &self,
        text: SharedString,
        run: TextRun,
        font_size: Pixels,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> PrepaintState {
        let input = self.input.read(cx);
        let mut mapping = None;
        let (wrapped, line, scroll_y) = if input.multiline {
            let wrap_width = (bounds.size.width - px(2.)).max(px(1.));
            let lines = window
                .text_system()
                .shape_text(
                    text,
                    font_size,
                    std::slice::from_ref(&run),
                    Some(wrap_width),
                    None,
                )
                .unwrap_or_default();
            let wrapped = WrappedText::new(lines, window.line_height());
            let scroll_y = input
                .scroll_y
                .min((wrapped.height() - bounds.size.height).max(px(0.)))
                .max(px(0.));
            let own = window
                .text_system()
                .shape_text(
                    input.content.clone(),
                    font_size,
                    &[TextRun {
                        len: input.content.len(),
                        ..run.clone()
                    }],
                    Some(wrap_width),
                    None,
                )
                .unwrap_or_default();
            mapping = Some(WrappedText::new(own, window.line_height()));
            (Some(wrapped), None, scroll_y)
        } else {
            let line = window
                .text_system()
                .shape_line(text, font_size, &[run], None);
            (None, Some(line), px(0.))
        };
        PrepaintState {
            line,
            cursor: None,
            selection: None,
            scroll_x: px(0.),
            wrapped,
            rects: Vec::new(),
            scroll_y,
            followed: input.followed,
            overlay: true,
            mapping,
        }
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = if self.input.read(cx).multiline {
            relative(1.).into()
        } else {
            window.line_height().into()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let reduce_motion = cx.reduce_motion();
        let overlay = self
            .input
            .update(cx, |input, _| input.overlay_frame(reduce_motion));
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();

        if let Some((text, running)) = overlay {
            if running {
                window.request_animation_frame();
            }
            let run = TextRun {
                len: text.len(),
                font: style.font(),
                color: style.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let font_size = style.font_size.to_pixels(window.rem_size());
            return self.prepaint_overlay(text, run, font_size, bounds, window, cx);
        }

        let (display_text, text_color) = if content.is_empty() {
            (input.placeholder.clone(), input.palette(cx).placeholder)
        } else if input.secret {
            // Keep the display byte length aligned with the UTF-8 editing offsets.
            ("*".repeat(content.len()).into(), style.color)
        } else {
            (content, style.color)
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(marked_range) = input.marked_range.as_ref() {
            vec![
                TextRun {
                    len: marked_range.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len() - marked_range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        if input.multiline {
            return self.prepaint_multiline(display_text, &runs, font_size, bounds, window, cx);
        }
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let cursor_pos = line.x_for_index(cursor);
        // Keep the cursor inside the box; the text scrolls only when it is
        // longer than the box.
        let caret_width = px(2.);
        let visible = (bounds.size.width - caret_width).max(px(0.));
        let mut scroll_x = input.scroll_x;
        if cursor_pos - scroll_x > visible {
            scroll_x = cursor_pos - visible;
        }
        if cursor_pos < scroll_x {
            scroll_x = cursor_pos;
        }
        let scroll_x = scroll_x.min((line.width - visible).max(px(0.))).max(px(0.));
        let origin_x = bounds.left() - scroll_x;
        let (selection, cursor) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(origin_x + cursor_pos, bounds.top()),
                        size(px(2.), bounds.bottom() - bounds.top()),
                    ),
                    input.caret_color(cx, style.color),
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(
                            origin_x + line.x_for_index(selected_range.start),
                            bounds.top(),
                        ),
                        point(
                            origin_x + line.x_for_index(selected_range.end),
                            bounds.bottom(),
                        ),
                    ),
                    input.palette(cx).text_selection,
                )),
                None,
            )
        };
        PrepaintState {
            line: Some(line),
            cursor,
            selection,
            scroll_x,
            wrapped: None,
            rects: Vec::new(),
            scroll_y: px(0.),
            followed: None,
            overlay: false,
            mapping: None,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        crate::focus_reveal::note(&focus_handle, bounds, window, cx);
        if let Some(wrapped) = prepaint.wrapped.take() {
            self.paint_multiline(bounds, wrapped, prepaint, window, cx);
            return;
        }
        let scroll_x = prepaint.scroll_x;
        let line = prepaint.line.take().unwrap();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(selection) = prepaint.selection.take() {
                window.paint_quad(selection)
            }
            let origin = point(bounds.left() - scroll_x, bounds.top());
            line.paint(
                origin,
                window.line_height(),
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            )
            .unwrap();

            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });

        let overlay = prepaint.overlay;
        self.input.update(cx, |input, _cx| {
            input.last_layout = (!overlay).then_some(line);
            input.last_bounds = Some(bounds);
            input.scroll_x = scroll_x;
        });

        self.track_drag(window);
    }
}

impl TextElement {
    fn paint_multiline(
        &self,
        bounds: Bounds<Pixels>,
        wrapped: WrappedText,
        prepaint: &mut PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for rect in prepaint.rects.drain(..) {
                window.paint_quad(rect);
            }
            wrapped.paint(bounds.origin - point(px(0.), prepaint.scroll_y), window, cx);
            if focus_handle.is_focused(window)
                && let Some(caret) = prepaint.cursor.take()
            {
                window.paint_quad(caret);
            }
        });
        let (scroll_y, followed, mapping) = (
            prepaint.scroll_y,
            prepaint.followed,
            prepaint.mapping.take(),
        );
        let overlay = prepaint.overlay;
        self.input.update(cx, |input, _cx| {
            input.wrapped = if overlay { mapping } else { Some(wrapped) };
            input.last_bounds = Some(bounds);
            input.scroll_y = scroll_y;
            input.followed = followed;
        });
        self.track_drag(window);
    }

    /// A drag keeps selecting after the pointer leaves the field (a div's
    /// own move handler only fires while hovered, which dropped the first
    /// characters when the pointer overshot the left edge) and ends on a
    /// release anywhere in the window. The release position is applied
    /// too: a fast drag coalesces move events, so the last one can stop
    /// short of where the button came up.
    fn track_drag(&self, window: &mut Window) {
        let input = self.input.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                input.update(cx, |input, cx| input.on_mouse_move(event, cx));
            }
        });
        let input = self.input.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                input.update(cx, |input, cx| {
                    if input.is_selecting {
                        input.drag_to(input.index_for_mouse_position(event.position), cx);
                    }
                    input.is_selecting = false;
                });
            }
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Keep visible text when leaving the field. Deferred input targets
        // suppress further preedit draws while this field is unfocused.
        if !self.focus_handle.is_focused(window)
            && let Some(marked) = self.marked_range.take()
        {
            // The IME's selected clause (#1430) must not stay selected, or
            // the next typing here would replace it.
            if !self.selected_range.is_empty() {
                self.selected_range = marked.end..marked.end;
                self.selection_reversed = false;
            }
            self.flush_pending_links(cx);
            cx.notify();
        }
        let menu = self.menu.as_ref().map(|menu| self.render_menu(menu, cx));
        let theme = self.palette(cx);
        let native = self.settings_appearance.and_then(|resolve| resolve(cx));
        let font_size = native
            .as_ref()
            .map_or(self.font_size.unwrap_or(13.), |style| style.font_size);
        let line_height = (font_size * 1.4).max(20.);
        // The menu is outside the field, which clips what it draws.
        let fill = self.multiline && self.fill;
        div()
            .w_full()
            .when(fill, |d| d.h_full())
            .child(
                div()
                    .flex()
                    .when(fill, |d| d.h_full())
                    .key_context(if self.multiline {
                        "TextInput MultilineInput"
                    } else {
                        "TextInput"
                    })
                    .track_focus(&self.focus_handle(cx))
                    // Escape closes the menu before anything else sees the key.
                    .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" && this.menu.take().is_some() {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::open_menu))
                    .cursor(CursorStyle::IBeam)
                    .on_action(cx.listener(Self::backspace))
                    .on_action(cx.listener(Self::delete))
                    .on_action(cx.listener(Self::left))
                    .on_action(cx.listener(Self::right))
                    .on_action(cx.listener(Self::select_left))
                    .on_action(cx.listener(Self::select_right))
                    .on_action(cx.listener(Self::select_all))
                    .on_action(cx.listener(Self::home))
                    .on_action(cx.listener(Self::end))
                    .on_action(cx.listener(Self::select_home))
                    .on_action(cx.listener(Self::select_end))
                    .on_action(cx.listener(Self::word_left))
                    .on_action(cx.listener(Self::word_right))
                    .on_action(cx.listener(Self::select_word_left))
                    .on_action(cx.listener(Self::select_word_right))
                    .on_action(cx.listener(Self::delete_word_backward))
                    .on_action(cx.listener(Self::delete_word_forward))
                    .on_action(cx.listener(Self::delete_to_beginning))
                    .on_action(cx.listener(Self::delete_to_end))
                    .on_action(cx.listener(Self::delete_line))
                    .on_action(cx.listener(Self::delete_whitespace))
                    .on_action(cx.listener(Self::collapse_whitespace))
                    .on_action(cx.listener(Self::undo))
                    .on_action(cx.listener(Self::redo))
                    .on_action(cx.listener(Self::show_character_palette))
                    .on_action(cx.listener(Self::up))
                    .on_action(cx.listener(Self::down))
                    .on_action(cx.listener(Self::select_up))
                    .on_action(cx.listener(Self::select_down))
                    .on_action(cx.listener(Self::insert_newline))
                    .on_action(cx.listener(Self::document_start))
                    .on_action(cx.listener(Self::document_end))
                    .on_action(cx.listener(Self::select_document_start))
                    .on_action(cx.listener(Self::select_document_end))
                    .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, window, cx| {
                        if this.multiline {
                            let delta = event.delta.pixel_delta(window.line_height());
                            this.scroll_by(-delta.y, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_action(cx.listener(Self::paste))
                    .on_action(cx.listener(Self::cut))
                    .on_action(cx.listener(Self::copy))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .bg(theme.window)
                    .w_full()
                    .overflow_hidden()
                    .line_height(px(line_height))
                    .text_size(px(font_size))
                    .when(self.native_settings_style, |d| d.text_color(theme.text))
                    .when_some(native.as_ref(), |d, style| {
                        d.font_family(style.font_family.clone())
                    })
                    .child(
                        div()
                            .when(!fill, |d| {
                                d.h(px(if self.multiline {
                                    line_height * self.rows as f32 + 10.
                                } else {
                                    native
                                        .as_ref()
                                        .map_or(28. + extra_line_height(font_size), |style| {
                                            style.min_height.max(line_height + 10.)
                                        })
                                }))
                            })
                            .when(fill, |d| {
                                d.h_full().min_h(px(line_height * self.rows as f32 + 10.))
                            })
                            .w_full()
                            .p(px(4.))
                            .bg(theme.surface)
                            .when(self.bordered, |d| d.border_1().border_color(theme.border))
                            .when_some(native.as_ref(), |d, style| {
                                d.rounded(px(style.corner_radius))
                                    .border(px(style.border_width.max(1.)))
                                    .border_color(if self.focus_handle.is_focused(window) {
                                        style.focus_border_color
                                    } else {
                                        style.border_color
                                    })
                            })
                            .child(TextElement { input: cx.entity() }),
                    ),
            )
            .children(menu)
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            revision: 0,
            ignored_preedit_origin: None,
            placeholder: "Message draft — offline mock, sending disabled".into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_x: px(0.),
            is_selecting: false,
            drag_unit: None,
            undo: Vec::new(),
            redo: Vec::new(),
            completion: None,
            secret: false,
            attachments: false,
            upload_action: false,
            draft: false,
            double_click_selects_all: false,
            prefers_direct_input: false,
            native_settings_style: false,
            palette: None,
            palette_resolver: None,
            settings_appearance: None,
            bordered: false,
            font_size: None,
            multiline: false,
            line_quote: None,
            rows: 1,
            fill: false,
            wrapped: None,
            scroll_y: px(0.),
            followed: None,
            goal_x: None,
            menu: None,
            clipboard_read: None,
            pending_links: Vec::new(),
            overlay: None,
            copy_locked: false,
        }
    }

    /// A message draft, which also accepts pasted images.
    pub fn new_live(placeholder: &str, cx: &mut Context<Self>) -> Self {
        let mut input = Self::new(cx);
        input.placeholder = placeholder.to_owned().into();
        input.attachments = true;
        input.draft = true;
        input
    }

    /// Adds the host's upload action to this input's context menu.
    pub fn enable_upload_action(&mut self) {
        self.upload_action = true;
    }

    fn palette(&self, cx: &App) -> crate::theme::UiTheme {
        self.palette_resolver
            .map(|resolve| resolve(cx))
            .or(self.palette)
            .unwrap_or_else(|| crate::theme::current(cx))
    }

    fn caret_color(&self, cx: &App, text: Hsla) -> Hsla {
        let native = self
            .settings_appearance
            .and_then(|resolve| resolve(cx).map(|style| style.caret_color));
        caret_color(self.palette(cx).dark, native, text)
    }

    pub fn new_settings_field(
        placeholder: &str,
        value: &str,
        secret: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = Self::new_field(placeholder, value, secret, cx);
        input.native_settings_style = true;
        // Tab order follows paint order within the settings window.
        input.focus_handle = cx.focus_handle().tab_stop(true);
        input
    }

    pub fn new_field(placeholder: &str, value: &str, secret: bool, cx: &mut Context<Self>) -> Self {
        let mut input = Self::new(cx);
        input.placeholder = placeholder.to_owned().into();
        input.content = value.to_owned().into();
        input.selected_range = value.len()..value.len();
        input.secret = secret;
        input
    }

    /// A field with a frame, so that it reads as an input.
    /// Sets the text size (px) the pane asks for; `None` is the standard.
    pub fn set_font_size(&mut self, size: Option<f32>) {
        self.font_size = size;
    }

    pub fn bordered(mut self) -> Self {
        self.bordered = true;
        self
    }

    /// A framed text of several lines that wraps and scrolls inside a box of
    /// `rows` lines.
    pub fn new_multiline(value: &str, rows: usize, cx: &mut Context<Self>) -> Self {
        let mut input = Self::new_field("", value, false, cx).bordered();
        input.multiline = true;
        input.rows = rows.max(1);
        input
    }

    /// Lets a multi-line box grow and shrink with the space its parent gives
    /// it, at least the `rows` it was made with.
    pub fn fill_height(mut self) -> Self {
        self.fill = true;
        self
    }

    /// Makes Enter continue a quoted line with `quote` and a space.
    pub fn set_line_quote(&mut self, quote: Option<String>) {
        self.line_quote = quote;
    }
}

/// Binds draft editing keys. `emacs` adds the GTK Emacs key theme on Linux and FreeBSD;
/// macOS always has its Emacs-style Control bindings.
#[cfg_attr(not(unix_desktop), allow(unused_variables))]
pub fn bind_keys(emacs: bool, cx: &mut App) {
    // GPUI 0.2.2 does not forward macOS text command selectors to this editor.
    // Keep editing bindings local to the focused input and reserve app shortcuts.
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("TextInput")),
        KeyBinding::new("delete", Delete, Some("TextInput")),
        KeyBinding::new("left", Left, Some("TextInput")),
        KeyBinding::new("right", Right, Some("TextInput")),
        KeyBinding::new("shift-left", SelectLeft, Some("TextInput")),
        KeyBinding::new("shift-right", SelectRight, Some("TextInput")),
        KeyBinding::new(secondary!("a"), SelectAll, Some("TextInput")),
        KeyBinding::new(secondary!("v"), Paste, Some("TextInput")),
        KeyBinding::new(secondary!("c"), Copy, Some("TextInput")),
        KeyBinding::new(secondary!("x"), Cut, Some("TextInput")),
        KeyBinding::new(secondary!("z"), Undo, Some("TextInput")),
        KeyBinding::new(secondary!("shift-z"), Redo, Some("TextInput")),
    ]);
    #[cfg(target_os = "macos")]
    bind_edit_table(MACOS_KEYS, "TextInput", text_input_action, cx);
    #[cfg(any(target_os = "windows", unix_desktop))]
    cx.bind_keys([
        KeyBinding::new("home", Home, Some("TextInput")),
        KeyBinding::new("end", End, Some("TextInput")),
        KeyBinding::new("shift-home", SelectHome, Some("TextInput")),
        KeyBinding::new("shift-end", SelectEnd, Some("TextInput")),
        KeyBinding::new("ctrl-left", WordLeft, Some("TextInput")),
        KeyBinding::new("ctrl-right", WordRight, Some("TextInput")),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, Some("TextInput")),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, Some("TextInput")),
        KeyBinding::new("ctrl-backspace", DeleteWordBackward, Some("TextInput")),
        KeyBinding::new("ctrl-delete", DeleteWordForward, Some("TextInput")),
        KeyBinding::new("ctrl-y", Redo, Some("TextInput")),
    ]);
    // Mirrors GTK 3's gtk-keys.css.emacs for GtkEntry. Bound last so these
    // win over Select All (Ctrl+A) and Redo (Ctrl+Y); GTK likewise moves
    // Select All to Ctrl+/ under this theme.
    #[cfg(unix_desktop)]
    if emacs {
        bind_edit_table(GTK_EMACS_KEYS, "TextInput", text_input_action, cx);
    }
}

/// An editing operation the Emacs-style key tables bind. The tables name the
/// operation once; [`text_input_action`] and [`kit_input_action`] map it to the
/// action of `TextInput` and of the Kit's `Input`, so the keys are written in
/// one place for both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Home,
    End,
    Left,
    Right,
    SelectLeft,
    SelectRight,
    SelectHome,
    SelectEnd,
    WordLeft,
    WordRight,
    SelectWordLeft,
    SelectWordRight,
    Backspace,
    Delete,
    DeleteToEnd,
    DeleteToBeginning,
    DeleteWordBackward,
    DeleteWordForward,
    DeleteLine,
    DeleteWhitespace,
    CollapseWhitespace,
    Cut,
    Paste,
    SelectAll,
}

/// The macOS keys: Emacs-style Control keys, plus the Option and Command ones.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MACOS_KEYS: &[(&str, Edit)] = &[
    ("ctrl-a", Edit::Home),
    ("ctrl-e", Edit::End),
    ("ctrl-b", Edit::Left),
    ("ctrl-f", Edit::Right),
    ("ctrl-h", Edit::Backspace),
    ("ctrl-d", Edit::Delete),
    ("ctrl-k", Edit::DeleteToEnd),
    ("ctrl-w", Edit::DeleteWordBackward),
    ("alt-left", Edit::WordLeft),
    ("alt-right", Edit::WordRight),
    ("alt-shift-left", Edit::SelectWordLeft),
    ("alt-shift-right", Edit::SelectWordRight),
    ("alt-backspace", Edit::DeleteWordBackward),
    ("alt-delete", Edit::DeleteWordForward),
    ("cmd-left", Edit::Home),
    ("cmd-right", Edit::End),
    ("cmd-shift-left", Edit::SelectHome),
    ("cmd-shift-right", Edit::SelectEnd),
    ("cmd-shift-up", Edit::SelectHome),
    ("cmd-shift-down", Edit::SelectEnd),
    ("cmd-backspace", Edit::DeleteToBeginning),
    ("alt-up", Edit::Home),
    ("alt-down", Edit::End),
];

/// Mirrors GTK 3's gtk-keys.css.emacs for GtkEntry (the Emacs key theme on
/// Linux and FreeBSD). Bound after the standard keys so these win over Select
/// All (Ctrl+A) and Redo (Ctrl+Y); GTK likewise moves Select All to Ctrl+/.
#[cfg_attr(not(unix_desktop), allow(dead_code))]
const GTK_EMACS_KEYS: &[(&str, Edit)] = &[
    ("ctrl-b", Edit::Left),
    ("ctrl-shift-b", Edit::SelectLeft),
    ("ctrl-f", Edit::Right),
    ("ctrl-shift-f", Edit::SelectRight),
    ("alt-b", Edit::WordLeft),
    ("alt-shift-b", Edit::SelectWordLeft),
    ("alt-f", Edit::WordRight),
    ("alt-shift-f", Edit::SelectWordRight),
    ("ctrl-a", Edit::Home),
    ("ctrl-shift-a", Edit::SelectHome),
    ("ctrl-e", Edit::End),
    ("ctrl-shift-e", Edit::SelectEnd),
    ("ctrl-w", Edit::Cut),
    ("ctrl-y", Edit::Paste),
    ("ctrl-d", Edit::Delete),
    ("alt-d", Edit::DeleteWordForward),
    ("ctrl-k", Edit::DeleteToEnd),
    ("ctrl-u", Edit::DeleteLine),
    ("ctrl-h", Edit::Backspace),
    ("alt-\\", Edit::DeleteWhitespace),
    ("alt-space", Edit::CollapseWhitespace),
    ("ctrl-/", Edit::SelectAll),
];

/// The keys that apply on this platform: macOS always, the GTK Emacs theme
/// only where it exists and `emacs` is set.
#[cfg_attr(not(unix_desktop), allow(unused_variables))]
pub fn platform_edit_keys(emacs: bool) -> &'static [(&'static str, Edit)] {
    #[cfg(target_os = "macos")]
    return MACOS_KEYS;
    #[cfg(unix_desktop)]
    return if emacs { GTK_EMACS_KEYS } else { &[] };
    #[cfg(not(any(target_os = "macos", unix_desktop)))]
    &[]
}

#[cfg_attr(not(any(target_os = "macos", unix_desktop)), allow(dead_code))]
fn text_input_action(edit: Edit) -> Option<Box<dyn gpui::Action>> {
    Some(match edit {
        Edit::Home => Box::new(Home),
        Edit::End => Box::new(End),
        Edit::Left => Box::new(Left),
        Edit::Right => Box::new(Right),
        Edit::SelectLeft => Box::new(SelectLeft),
        Edit::SelectRight => Box::new(SelectRight),
        Edit::SelectHome => Box::new(SelectHome),
        Edit::SelectEnd => Box::new(SelectEnd),
        Edit::WordLeft => Box::new(WordLeft),
        Edit::WordRight => Box::new(WordRight),
        Edit::SelectWordLeft => Box::new(SelectWordLeft),
        Edit::SelectWordRight => Box::new(SelectWordRight),
        Edit::Backspace => Box::new(Backspace),
        Edit::Delete => Box::new(Delete),
        Edit::DeleteToEnd => Box::new(DeleteToEnd),
        Edit::DeleteToBeginning => Box::new(DeleteToBeginning),
        Edit::DeleteWordBackward => Box::new(DeleteWordBackward),
        Edit::DeleteWordForward => Box::new(DeleteWordForward),
        Edit::DeleteLine => Box::new(DeleteLine),
        Edit::DeleteWhitespace => Box::new(DeleteWhitespace),
        Edit::CollapseWhitespace => Box::new(CollapseWhitespace),
        Edit::Cut => Box::new(Cut),
        Edit::Paste => Box::new(Paste),
        Edit::SelectAll => Box::new(SelectAll),
    })
}

pub fn bind_edit_table(
    table: &[(&'static str, Edit)],
    context: &str,
    action: fn(Edit) -> Option<Box<dyn gpui::Action>>,
    cx: &mut App,
) {
    let predicate = std::rc::Rc::new(
        gpui::KeyBindingContextPredicate::parse(context).expect("a valid key context"),
    );
    let bindings: Vec<KeyBinding> = table
        .iter()
        .filter_map(|&(keys, edit)| {
            KeyBinding::load(
                keys,
                action(edit)?,
                Some(predicate.clone()),
                false,
                None,
                cx,
            )
            .ok()
        })
        .collect();
    cx.bind_keys(bindings);
}

/// Binds the keys of a multi-line input. Called after every other binding, so
/// that Enter, Up and Down win over the chat draft's (same depth, later wins).
#[cfg_attr(not(unix_desktop), allow(unused_variables))]
pub fn bind_multiline_keys(emacs: bool, cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", InsertNewline, Some("MultilineInput")),
        KeyBinding::new("shift-enter", InsertNewline, Some("MultilineInput")),
        KeyBinding::new("up", Up, Some("MultilineInput")),
        KeyBinding::new("down", Down, Some("MultilineInput")),
        KeyBinding::new("shift-up", SelectUp, Some("MultilineInput")),
        KeyBinding::new("shift-down", SelectDown, Some("MultilineInput")),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("ctrl-p", Up, Some("MultilineInput")),
        KeyBinding::new("ctrl-n", Down, Some("MultilineInput")),
        KeyBinding::new("ctrl-shift-p", SelectUp, Some("MultilineInput")),
        KeyBinding::new("ctrl-shift-n", SelectDown, Some("MultilineInput")),
        KeyBinding::new("cmd-up", DocumentStart, Some("MultilineInput")),
        KeyBinding::new("cmd-down", DocumentEnd, Some("MultilineInput")),
        KeyBinding::new("cmd-shift-up", SelectDocumentStart, Some("MultilineInput")),
        KeyBinding::new("cmd-shift-down", SelectDocumentEnd, Some("MultilineInput")),
    ]);
    #[cfg(any(target_os = "windows", unix_desktop))]
    cx.bind_keys([
        KeyBinding::new("ctrl-home", DocumentStart, Some("MultilineInput")),
        KeyBinding::new("ctrl-end", DocumentEnd, Some("MultilineInput")),
        KeyBinding::new(
            "ctrl-shift-home",
            SelectDocumentStart,
            Some("MultilineInput"),
        ),
        KeyBinding::new("ctrl-shift-end", SelectDocumentEnd, Some("MultilineInput")),
    ]);
    #[cfg(unix_desktop)]
    if emacs {
        cx.bind_keys([
            KeyBinding::new("ctrl-p", Up, Some("MultilineInput")),
            KeyBinding::new("ctrl-n", Down, Some("MultilineInput")),
            KeyBinding::new("ctrl-shift-p", SelectUp, Some("MultilineInput")),
            KeyBinding::new("ctrl-shift-n", SelectDown, Some("MultilineInput")),
        ]);
    }
}

/// Caret color: the text color on dark backgrounds, where blue and the OS
/// theme's caret color are hard to see; otherwise the OS color or blue.
fn caret_color(dark: bool, native: Option<gpui::Hsla>, text: gpui::Hsla) -> gpui::Hsla {
    if dark {
        text
    } else {
        native.unwrap_or_else(gpui::blue)
    }
}

#[cfg(test)]
mod shared_input_tests {
    use super::*;

    #[test]
    fn pasted_lines_are_joined_as_one_line() {
        assert_eq!(
            join_pasted_lines("first\r\nsecond\nthird\rfourth"),
            "first second third fourth"
        );
    }

    #[gpui::test]
    fn completion_replaces_the_host_range_and_cycles_without_new_candidates(
        cx: &mut gpui::TestAppContext,
    ) {
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new(cx));
        input.update_in(cx, |input, window, cx| {
            input.set_text("hi, al", cx);
            input.complete_candidates(vec!["alice".into(), "alex".into()], 4..6, window, cx);
            assert_eq!(input.text(), "hi, alice");
            assert!(input.is_cycling_completion());
            input.complete_candidates(Vec::new(), 0..0, window, cx);
            assert_eq!(input.text(), "hi, alex");
        });
    }

    #[gpui::test]
    fn completion_ignores_invalid_utf8_ranges_without_changing_the_input(
        cx: &mut gpui::TestAppContext,
    ) {
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new(cx));
        input.update_in(cx, |input, window, cx| {
            input.set_text("あa", cx);
            input.complete_candidates(vec!["candidate".into()], 0..1, window, cx);
            assert_eq!(input.text(), "あa");
            assert_eq!(input.selection(), 4..4);
            assert!(!input.is_cycling_completion());

            input.complete_candidates(
                vec!["candidate".into()],
                Range { start: 4, end: 3 },
                window,
                cx,
            );
            assert_eq!(input.text(), "あa");
            assert_eq!(input.selection(), 4..4);

            input.complete_candidates(vec!["candidate".into()], 0..8, window, cx);
            assert_eq!(input.text(), "あa");
            assert_eq!(input.selection(), 4..4);
        });
    }

    #[gpui::test]
    fn completion_cycles_with_the_normalized_candidate_and_range(cx: &mut gpui::TestAppContext) {
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new_multiline("", 3, cx));
        input.update_in(cx, |input, window, cx| {
            input.set_text("prefix", cx);
            input.complete_candidates(vec!["A\r\nB".into(), "C\r\nD".into()], 0..6, window, cx);
            assert_eq!(input.text(), "A\nB");
            assert_eq!(input.selection(), 3..3);
            assert!(input.is_cycling_completion());

            input.complete_candidates(Vec::new(), 0..0, window, cx);
            assert_eq!(input.text(), "C\nD");
            assert_eq!(input.selection(), 3..3);
            assert!(input.is_cycling_completion());
        });
    }

    #[test]
    fn larger_fonts_get_additional_line_height() {
        assert_eq!(extra_line_height(13.), 0.);
        assert_eq!(extra_line_height(20.), 8.);
    }

    #[gpui::test]
    fn delayed_input_uses_the_original_selection_once(cx: &mut gpui::TestAppContext) {
        use gpui::{EntityInputHandler as _, InputEdit};

        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new(cx));
        let target = input.update_in(cx, |input, window, cx| {
            window.focus(&input.focus_handle, cx);
            input.set_text("TAIL日本語", cx);
            let target = input.input_target(window, cx).unwrap();
            input.selected_range = 0..4;
            target
        });
        target.clone().apply(InputEdit::Preedit("あ".into(), None));
        target.apply(InputEdit::Commit("あ".into()));
        input.read_with(cx, |input, _| assert_eq!(input.text(), "TAIL日本語あ"));

        let target = input.update_in(cx, |input, window, cx| {
            input.set_text("TAIL", cx);
            input.selected_range = 0..0;
            input.input_target(window, cx).unwrap()
        });
        target.clone().apply(InputEdit::Preedit("あ".into(), None));
        target.apply(InputEdit::Preedit(String::new(), None));
        input.read_with(cx, |input, _| assert_eq!(input.text(), "TAIL"));
    }

    #[gpui::test]
    fn only_the_commit_reaches_an_unfocused_editor(cx: &mut gpui::TestAppContext) {
        use gpui::{EntityInputHandler as _, InputEdit};

        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new(cx));
        let target = input.update_in(cx, |input, window, cx| {
            window.focus(&input.focus_handle, cx);
            let target = input.input_target(window, cx).unwrap();
            window.blur(cx);
            target
        });
        target.clone().apply(InputEdit::Preedit("あ".into(), None));
        input.read_with(cx, |input, _| assert_eq!(input.text(), ""));
        target.apply(InputEdit::Commit("あ".into()));
        input.update_in(cx, |input, window, _| {
            assert_eq!(input.text(), "あ");
            assert!(!input.focus_handle.is_focused(window));
        });
    }

    #[gpui::test]
    fn an_ignored_preedit_hands_its_selection_to_the_commit(cx: &mut gpui::TestAppContext) {
        use gpui::{EntityInputHandler as _, InputEdit};

        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new(cx));
        // `a` at the end, then the selection moves to `TAIL`, then Enter.
        let (first, second) = input.update_in(cx, |input, window, cx| {
            window.focus(&input.focus_handle, cx);
            input.set_text("TAIL日本語", cx);
            let first = input.input_target(window, cx).unwrap();
            input.selected_range = 0..4;
            let second = input.input_target(window, cx).unwrap();
            window.blur(cx);
            (first, second)
        });
        first.apply(InputEdit::Preedit("あ".into(), None));
        second.apply(InputEdit::Commit("あ".into()));
        input.read_with(cx, |input, _| assert_eq!(input.text(), "TAIL日本語あ"));
    }

    #[gpui::test]
    fn focus_round_trip_invalidates_actions_but_keeps_the_editor(cx: &mut gpui::TestAppContext) {
        use gpui::EntityInputHandler as _;

        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new(cx));
        input.update_in(cx, |input, window, cx| {
            window.focus(&input.focus_handle, cx);
            let before = input.input_target(window, cx).unwrap();
            assert!(before.same_focus(&input.input_target(window, cx).unwrap()));
            window.blur(cx);
            window.focus(&input.focus_handle, cx);
            let after = input.input_target(window, cx).unwrap();
            assert!(!before.same_focus(&after));
            assert!(!before.continues_composition(&after));
        });
    }

    #[gpui::test]
    fn ime_marked_text_is_preserved_until_the_composition_is_committed(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::EntityInputHandler as _;

        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new(cx));
        input.update_in(cx, |input, window, cx| {
            input.replace_and_mark_text_in_range(None, "𠮷かな", Some(2..4), window, cx);
            assert!(input.is_composing());
            assert_eq!(&input.content[input.selected_range.clone()], "かな");
            input.unmark_text(window, cx);
            assert!(!input.is_composing());
            assert_eq!(input.content.as_ref(), "𠮷かな");
            assert_eq!(
                input.selected_range,
                input.content.len()..input.content.len()
            );
        });
    }

    #[gpui::test]
    fn ime_caret_only_update_moves_inside_unchanged_supplementary_preedit(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::EntityInputHandler as _;

        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new(cx));
        input.update_in(cx, |input, window, cx| {
            input.replace_and_mark_text_in_range(None, "𠮷かな", Some(4..4), window, cx);
            assert_eq!(input.text(), "𠮷かな");
            assert_eq!(input.selection(), 10..10);

            input.replace_and_mark_text_in_range(None, "𠮷かな", Some(2..2), window, cx);
            assert_eq!(input.text(), "𠮷かな");
            assert_eq!(input.selection(), 4..4);
            assert!(input.is_composing());
        });
    }

    #[gpui::test]
    fn focus_loss_clears_the_ime_clause_selection(cx: &mut gpui::TestAppContext) {
        use gpui::EntityInputHandler as _;

        struct Host(Entity<TextInput>, Entity<TextInput>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(300.)).children([self.0.clone(), self.1.clone()])
            }
        }
        let input = cx.new(TextInput::new);
        let next = cx.new(TextInput::new);
        let (_, cx) = cx.add_window_view(|_, _| Host(input.clone(), next.clone()));
        input.update_in(cx, |input, window, cx| {
            window.focus(&input.focus_handle, cx);
            input.replace_and_mark_text_in_range(None, "𠮷かな", Some(2..4), window, cx);
            assert!(input.is_composing());
            assert_eq!(&input.content[input.selected_range.clone()], "かな");
        });
        next.update_in(cx, |next, window, cx| window.focus(&next.focus_handle, cx));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        input.read_with(cx, |input, _| {
            assert!(!input.is_composing());
            assert_eq!(input.content.as_ref(), "𠮷かな");
            let end = input.content.len();
            assert_eq!(input.selected_range, end..end);
        });
    }

    #[gpui::test]
    fn secret_fields_mask_ime_reads_and_reject_clipboard_copy_and_cut(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::EntityInputHandler as _;

        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new_field("", "pä55", true, cx));
        cx.write_to_clipboard(ClipboardItem::new_string("keep".into()));
        input.update_in(cx, |input, window, cx| {
            input.selected_range = 0..input.content.len();
            assert_eq!(
                input.text_for_range(0..4, &mut None, window, cx),
                Some("****".into())
            );
            input.copy(&Copy, window, cx);
            input.cut(&Cut, window, cx);
            assert_eq!(input.text(), "pä55");
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("keep".into())
            );
        });
    }

    #[gpui::test]
    fn secret_menu_disables_copy_and_cut_and_dispatch_keeps_clipboard(
        cx: &mut gpui::TestAppContext,
    ) {
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new_field("", "secret", true, cx));
        cx.write_to_clipboard(ClipboardItem::new_string("keep".into()));
        input.update(cx, |input, _| input.selected_range = 0..input.content.len());
        let labels = MenuLabels::new([
            "Undo".into(),
            "Redo".into(),
            "Cut".into(),
            "Copy".into(),
            "Paste".into(),
            "Delete".into(),
            "Select All".into(),
            "Upload".into(),
            "Clear".into(),
        ]);
        input.read_with(cx, |input, _| {
            let entries = input
                .menu_entries(&labels)
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            assert!(
                !entries
                    .iter()
                    .find(|(choice, _, _)| matches!(choice, MenuChoice::Copy))
                    .unwrap()
                    .2
            );
            assert!(
                !entries
                    .iter()
                    .find(|(choice, _, _)| matches!(choice, MenuChoice::Cut))
                    .unwrap()
                    .2
            );
        });
        input.update_in(cx, |input, window, cx| {
            input.choose(MenuChoice::Copy, window, cx);
            input.choose(MenuChoice::Cut, window, cx);
            assert_eq!(input.text(), "secret");
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("keep".into())
            );
        });
    }

    #[gpui::test]
    fn upload_menu_requires_an_explicit_host_capability(cx: &mut gpui::TestAppContext) {
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new_live("", cx));
        let labels = MenuLabels::new([
            "Undo".into(),
            "Redo".into(),
            "Cut".into(),
            "Copy".into(),
            "Paste".into(),
            "Delete".into(),
            "Select All".into(),
            "Upload".into(),
            "Clear".into(),
        ]);
        input.read_with(cx, |input, _| {
            assert!(
                !input
                    .menu_entries(&labels)
                    .into_iter()
                    .flatten()
                    .any(|(choice, _, _)| matches!(choice, MenuChoice::Upload))
            );
        });
        input.update(cx, |input, _| input.enable_upload_action());
        input.read_with(cx, |input, _| {
            assert!(
                input
                    .menu_entries(&labels)
                    .into_iter()
                    .flatten()
                    .any(|(choice, _, _)| matches!(choice, MenuChoice::Upload))
            );
        });
    }

    #[gpui::test]
    fn wrapped_rows_keep_vertical_cursor_movement(cx: &mut gpui::TestAppContext) {
        struct Host(Entity<TextInput>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(200.)).child(self.0.clone())
            }
        }

        let input = cx.new(|cx| TextInput::new_multiline(&"word ".repeat(30), 4, cx));
        let (host, cx) = cx.add_window_view(|_, _| Host(input.clone()));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        input.update_in(cx, |input, window, cx| {
            assert!(input.wrapped.as_ref().unwrap().height() > px(60.));
            input.move_to(0, cx);
            input.down(&Down, window, cx);
            let second = input.selection().start;
            assert!(second > 0 && second < input.text().len());
            input.up(&Up, window, cx);
            assert_eq!(input.selection(), 0..0);
        });
        drop(host);
    }
}
