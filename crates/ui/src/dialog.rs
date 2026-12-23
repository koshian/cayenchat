// SPDX-License-Identifier: GPL-3.0-only
//! CayenChat's native-checkbox adapter for shared question components.

pub use cayenchat_ui_common::dialog::{
    box_width, cancel_button, confirm_button, dialog_box, overlay, prompt_list,
};

use cayenchat_ui_common::theme::UiTheme;
use gpui::{prelude::*, *};

/// Tab / Shift+Tab: the focus goes round `order`, starting at its first.
pub(crate) fn step_focus(order: &[FocusHandle], forward: bool, window: &mut Window, cx: &mut App) {
    let step = if forward { 1 } else { order.len() - 1 };
    let at = order.iter().position(|handle| handle.is_focused(window));
    window.focus(&order[at.map_or(0, |at| (at + step) % order.len())], cx);
}

/// A labelled checkbox of a question, reachable by Tab: Enter, Space or a
/// click toggles it, using CayenChat's native settings palette.
pub(crate) fn check_row<H: 'static>(
    id: &'static str,
    label: String,
    checked: bool,
    focus: &FocusHandle,
    theme: &UiTheme,
    on_toggle: impl Fn(&mut H, &mut Window, &mut Context<H>) + Copy + 'static,
    cx: &mut Context<H>,
) -> Stateful<Div> {
    let text = theme.text;
    crate::settings_theme::checkbox_row(div().id(id), focus)
        .debug_selector(|| id.into())
        .flex()
        .items_center()
        .gap_2()
        .px_1()
        .border_1()
        .border_color(theme.surface)
        .focus(move |s| s.border_color(text))
        .cursor_pointer()
        .child(crate::settings_theme::checkbox(
            SharedString::from(format!("{id}-box")),
            label.clone(),
            checked,
            cx,
        ))
        .child(label)
        // GPUI also calls on_click for Enter and Space on a focused element.
        .on_click(cx.listener(move |this, _, window, cx| on_toggle(this, window, cx)))
}
