// SPDX-License-Identifier: GPL-3.0-only
//! Channel tree rows. Hosts add status, marks, drag guides and actions.

use cayenchat_model::{ConversationId, NetworkId, display};
use gpui::{Div, FontWeight, Rgba, Stateful, div, prelude::*, px};

pub fn server_row(id: NetworkId) -> Stateful<Div> {
    div()
        .id(("server", id.0))
        .w_full()
        .px_2()
        .pt_2()
        .pb_1()
        .flex()
}

pub fn server_name(label: String) -> Div {
    div().min_w_0().truncate().child(label)
}

pub fn channel_row(id: ConversationId, dragging: bool, selection: Option<Rgba>) -> Stateful<Div> {
    div()
        .id(("channel", id.0))
        .debug_selector(move || format!("conversation-{}", id.0))
        .relative()
        // The full row remains a drop target with a drag digit in the gutter.
        .w_full()
        .flex()
        .items_center()
        .when(dragging, |d| d.pl_1())
        .when(!dragging, |d| d.pl_4())
        .pr_2()
        .py(px(2.))
        .cursor_pointer()
        .when_some(selection, |d, color| d.bg(color))
}

pub fn channel_name(name: &str, unread: bool, limit: Option<usize>) -> Div {
    // Only the name is bold when unread. The browser uses a single line.
    div()
        .min_w_0()
        .when(unread, |d| d.font_weight(FontWeight::BOLD))
        .when(limit.is_some(), |d| d.truncate())
        .child(display::shown_line(name, limit))
}
