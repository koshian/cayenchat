// SPDX-License-Identifier: GPL-3.0-only
//! Shared translation controls and layout for "translate and send".
//! Sending, restoring the chat draft and drawing the host overlay stay in the
//! application.

use cayenchat_ui_common::{dialog, input::TextInput, theme::UiTheme};
use gpui::{prelude::*, *};

use crate::pair::{self, Host, Side, TextCatalog, TranslatePair};

/// Translation state and controls owned by a translate-and-send dialog.
pub struct Dialog {
    pub pair: TranslatePair,
    from_button: FocusHandle,
    into_button: FocusHandle,
    again: FocusHandle,
}

impl Dialog {
    pub fn new<H: Host>(
        original: &str,
        from: cayenchat_translate::Language,
        into: cayenchat_translate::Language,
        model: cayenchat_translate::ModelId,
        named: bool,
        cx: &mut Context<H>,
    ) -> Self {
        let source = cx.new(|cx| TextInput::new_field("", original, false, cx).bordered());
        let translated = cx.new(|cx| TextInput::new_field("", "", false, cx).bordered());
        let mut pair = TranslatePair::new(
            source,
            translated,
            (Some(from), Some(into)),
            model,
            false,
            false,
            cx,
        );
        // Whether the settings name the model for this use; else the
        // daemon's default applies (D131).
        pair.chosen = named;
        Self {
            pair,
            from_button: cx.focus_handle().tab_stop(true),
            into_button: cx.focus_handle().tab_stop(true),
            again: cx.focus_handle().tab_stop(true),
        }
    }

    pub fn inputs(&self) -> impl Iterator<Item = &Entity<TextInput>> {
        self.pair.inputs()
    }

    /// Tab / Shift+Tab through the translation controls and the host's action
    /// buttons, in the same order as the dialog is drawn.
    pub fn step_focus(
        &self,
        forward: bool,
        action_focus: [&FocusHandle; 2],
        window: &mut Window,
        cx: &mut App,
    ) {
        let order = [
            self.from_button.clone(),
            self.into_button.clone(),
            self.pair.source.focus_handle(cx),
            self.pair.translated.focus_handle(cx),
            self.again.clone(),
            action_focus[0].clone(),
            action_focus[1].clone(),
        ];
        let step = if forward { 1 } else { order.len() - 1 };
        let at = order.iter().position(|handle| handle.is_focused(window));
        let at = at.unwrap_or(if forward { order.len() - 1 } else { 0 });
        window.focus(&order[(at + step) % order.len()], cx);
    }

    /// Let the open language picker handle its keys before the host handles
    /// Escape to close the dialog.
    pub fn picker_key<H: Host>(host: &mut H, key: &str, cx: &mut Context<H>) -> bool {
        pair::picker_key(host, key, cx)
    }

    pub fn close_picker<H: Host>(host: &mut H, cx: &mut Context<H>) -> bool {
        pair::close_picker(host, cx)
    }
}

/// Draws the translation controls and content. The caller supplies only the
/// platform-specific send/cancel action row.
pub fn render<H: Host>(
    dialog_state: &Dialog,
    i18n: &impl TextCatalog,
    theme: &UiTheme,
    quiet_color: Hsla,
    actions: AnyElement,
    cx: &mut Context<H>,
) -> AnyElement {
    let pair = &dialog_state.pair;
    let status = pair.status().map(|(key, kind)| {
        let color = match kind {
            pair::StatusKind::Quiet => quiet_color,
            pair::StatusKind::Warning => theme.warning.into(),
        };
        (i18n.text(key), color)
    });
    let from_button = pair::language_button(
        "translate-dialog-from",
        Side::From,
        pair,
        &dialog_state.from_button,
        i18n,
        theme,
        cx,
    );
    let into_button = pair::language_button(
        "translate-dialog-into",
        Side::Into,
        pair,
        &dialog_state.into_button,
        i18n,
        theme,
        cx,
    );
    let again = dialog::cancel_button(
        "translate-dialog-again",
        i18n.text(crate::TextKey("translate_dialog_retranslate")),
        &dialog_state.again,
        theme,
        |this: &mut H, _, cx| pair::again(this, cx),
        cx,
    );
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .child(i18n.text(crate::TextKey("translate_dialog_title"))),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(i18n.text(crate::TextKey("translate_dialog_from")))
                .child(from_button)
                .child(i18n.text(crate::TextKey("translate_dialog_to")))
                .child(into_button),
        )
        .child(i18n.text(crate::TextKey("translate_dialog_original")))
        .child(
            div()
                .debug_selector(|| "translate-dialog-source".into())
                .w_full()
                .min_w_0()
                .child(pair.source.clone()),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .gap_2()
                        .child(i18n.text(crate::TextKey("translate_dialog_translation")))
                        .when_some(status, |d, (status, color)| {
                            d.child(
                                div()
                                    .id("translate-dialog-status")
                                    .debug_selector(|| "translate-dialog-status".into())
                                    .min_w_0()
                                    .text_color(color)
                                    .child(status),
                            )
                        }),
                )
                .child(again),
        )
        .child(
            div()
                .debug_selector(|| "translate-dialog-translated".into())
                .w_full()
                .min_w_0()
                .child(pair.translated.clone()),
        )
        .when_some(pair.error.clone(), |d, error| {
            d.child(div().text_color(theme.warning).child(error))
        })
        .child(
            div()
                .debug_selector(|| "translate-dialog-actions".into())
                .w_full()
                .min_w_0()
                .child(actions),
        )
        .into_any_element()
}
