// SPDX-License-Identifier: GPL-3.0-only
//! CayenChat's native-checkbox adapter for shared question components.

pub use cayenchat_ui_common::dialog::{
    box_width, cancel_button, confirm_button, dialog_box, overlay, prompt_list,
};

use cayenchat_ui_common::theme::UiTheme;
use gpui::{prelude::*, *};

/// Tab / Shift+Tab: the focus goes round `order`, and to its first when
/// nothing in it has the focus.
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

#[cfg(test)]
mod tests {
    use gpui::{FocusHandle, TestAppContext, VisualTestContext};

    #[gpui::test]
    fn stepping_the_focus_goes_round_the_order(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        let order: Vec<FocusHandle> =
            cx.update(|_, cx| (0..3).map(|_| cx.focus_handle()).collect());
        let step = |forward: bool, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                super::step_focus(&order, forward, window, cx);
                order.iter().position(|handle| handle.is_focused(window))
            })
        };
        let forward = [(); 4].map(|()| step(true, cx));
        assert_eq!(forward, [Some(0), Some(1), Some(2), Some(0)]);
        let back = [(); 3].map(|()| step(false, cx));
        assert_eq!(back, [Some(2), Some(1), Some(0)]);

        // Nothing in the order has the focus: its first, either way.
        for forward in [true, false] {
            cx.update(|window, cx| {
                let elsewhere = cx.focus_handle();
                window.focus(&elsewhere, cx);
            });
            assert_eq!(step(forward, cx), Some(0));
        }
    }
}
