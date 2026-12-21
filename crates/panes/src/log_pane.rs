// SPDX-License-Identifier: GPL-3.0-only
//! The log reads only the visible rows. Its scroll state belongs to a screen,
//! independent of where the chat values came from.

use crate::log::{LogColors, TimeColumn, bounded_message_row, history_gap_notice};
use cayenchat_app::ChatState;
use cayenchat_model::{ConversationId, Message};
use cayenchat_ui_common::log_list::LogList;
use gpui::{
    AnyElement, App, Context, Div, List, ListState, Pixels, Render, Stateful, Window, div, list,
    prelude::*,
};
use std::rc::Rc;

pub fn details_unavailable(chat: &ChatState, id: ConversationId) -> bool {
    chat.members(id).is_none() || chat.lines(id).is_none()
}

pub fn lines_of(chat: &ChatState, id: ConversationId) -> &[Message] {
    chat.lines(id)
        .filter(|_| !details_unavailable(chat, id))
        .unwrap_or_default()
}

/// A correction can change the prefix width or make words bold.
pub fn drawn_alike(a: &Message, b: &Message) -> bool {
    a.time == b.time
        && a.activity == b.activity
        && a.action == b.action
        && a.sender == b.sender
        && a.text == b.text
        && a.highlights == b.highlights
}

fn sequences(lines: &[Message]) -> Vec<u64> {
    lines.iter().map(|line| line.sequence).collect()
}

/// A retained list can have a leading status row and grouped messages.
pub fn sync_messages(log: &mut LogList, lines: &[Message], status: bool, shapes: &[u8]) {
    log.sync_shaped(usize::from(status), &sequences(lines), shapes);
}

/// Pass a previous state only for the same conversation in the same ID
/// space. A new selection or newly available details start at the top.
pub fn sync_snapshot(
    log: &mut LogList,
    previous: Option<&ChatState>,
    chat: &ChatState,
    selected: Option<ConversationId>,
) {
    let lines = selected.map_or(&[][..], |id| lines_of(chat, id));
    if let (Some(old), Some(id)) = (previous, selected)
        && !details_unavailable(old, id)
    {
        let before = lines_of(old, id);
        log.sync_snapshot(&sequences(lines), |i, j| {
            !drawn_alike(&before[i], &lines[j])
        });
    } else {
        *log = LogList::new_top();
        sync_messages(log, lines, false, &[]);
    }
}

/// Reconcile live changes without retaining a second copy of the old logs.
/// Only surviving sequences present in the batch can have changed height.
pub fn sync_changes(
    log: &mut LogList,
    chat: &ChatState,
    id: ConversationId,
    changes: &std::collections::HashSet<(ConversationId, u64)>,
) {
    let lines = lines_of(chat, id);
    log.sync_snapshot(&sequences(lines), |_, j| {
        changes.contains(&(id, lines[j].sequence))
    });
}

/// Decorations outside the cached viewport, e.g. keyboard focus, wallpaper
/// and a spinner painted over a preview.
pub struct LogFrame {
    pub surface: Stateful<Div>,
    pub overlay: Option<AnyElement>,
    pub grow: f32,
}

pub trait LogSource: Sized + 'static {
    fn prepare(&self, window: &mut Window, cx: &mut App) -> Option<LogRows>;
    /// A cached pane keeps the original source for the lifetime of the key.
    /// Return a key only for a live source that notifies the pane of changes.
    fn cache_key(&self) -> Option<gpui::EntityId> {
        None
    }
    fn observe(&self, _: &mut Context<LogPane<Self>>) -> Option<gpui::Subscription> {
        None
    }
}

/// One frame's virtual rows and any decorations that scroll with the log.
pub struct LogRows {
    list: List,
    notices: Vec<AnyElement>,
    overlays: Vec<AnyElement>,
}

impl LogRows {
    pub fn new(
        state: ListState,
        row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            list: list(state, row),
            notices: Vec::new(),
            overlays: Vec::new(),
        }
    }

    pub fn overlay(&mut self, element: impl IntoElement) {
        self.overlays.push(element.into_any_element());
    }
}

pub struct LogPane<S> {
    source: S,
    _changes: Option<gpui::Subscription>,
}

impl<S: LogSource> LogPane<S> {
    pub fn new(source: S, cx: &mut Context<Self>) -> Self {
        Self {
            _changes: source.observe(cx),
            source,
        }
    }

    pub(crate) fn draw(data: &S, window: &mut Window, cx: &mut App) -> Div {
        let Some(rows) = data.prepare(window, cx) else {
            return div();
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .children(rows.notices)
            .child(rows.list.w_full().flex_1().min_h_0())
            .children(rows.overlays)
    }
}

impl<S: LogSource> Render for LogPane<S> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Self::draw(&self.source, window, cx)
    }
}

/// Read-only rows from one screen's current chat values.
pub struct BoundedLog {
    pub chat: Rc<ChatState>,
    pub selected: Option<ConversationId>,
    pub state: ListState,
    pub time: TimeColumn,
    pub colors: LogColors,
    pub line_width: Pixels,
}

impl LogSource for BoundedLog {
    fn prepare(&self, _: &mut Window, _: &mut App) -> Option<LogRows> {
        let selected = self.selected;
        let chat = self.chat.clone();
        let colors = self.colors;
        let time = self.time.clone();
        let width = self.line_width;
        let mut rows = LogRows::new(self.state.clone(), move |index, _, _| {
            selected
                .and_then(|id| lines_of(&chat, id).get(index))
                .map(|message| bounded_message_row(index, message, &colors, &time, width))
                .unwrap_or_else(div)
                .into_any_element()
        });
        if selected.is_some_and(|id| details_unavailable(&self.chat, id)) {
            rows.notices.push(
                div()
                    .text_sm()
                    .text_color(self.time.color)
                    .child("Members and log details were not included in the initial snapshot.")
                    .into_any_element(),
            );
        }
        if selected.is_some_and(|id| self.chat.history_gap(id)) {
            rows.notices
                .push(history_gap_notice(colors.warning).into_any_element());
        }
        Some(rows)
    }
}
