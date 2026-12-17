// SPDX-License-Identifier: GPL-3.0-only
//! Shared translation-dialog layout. Sending and restoring a chat draft are
//! host operations and are deliberately outside this crate.

use gpui::{prelude::*, *};

/// Values needed to draw the translation dialog.
pub struct View {
    pub title: String,
    pub from_label: String,
    pub to_label: String,
    pub original_label: String,
    pub translation_label: String,
    pub from_button: AnyElement,
    pub into_button: AnyElement,
    pub source: AnyElement,
    pub translated: AnyElement,
    pub status: Option<(String, Hsla)>,
    pub again: AnyElement,
    pub actions: AnyElement,
    pub error: Option<String>,
    pub warning: Hsla,
}

/// Draws the dialog box. The host owns the overlay, focus behavior and
/// callbacks, including the chat send operation.
pub fn render(view: View) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().font_weight(FontWeight::BOLD).child(view.title))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(view.from_label)
                .child(view.from_button)
                .child(view.to_label)
                .child(view.into_button),
        )
        .child(view.original_label)
        .child(
            div()
                .debug_selector(|| "translate-dialog-source".into())
                .w_full()
                .min_w_0()
                .child(view.source),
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
                        .gap_2()
                        .child(view.translation_label)
                        .when_some(view.status, |d, (status, color)| {
                            d.child(
                                div()
                                    .id("translate-dialog-status")
                                    .text_color(color)
                                    .child(status),
                            )
                        }),
                )
                .child(view.again),
        )
        .child(
            div()
                .debug_selector(|| "translate-dialog-translated".into())
                .w_full()
                .min_w_0()
                .child(view.translated),
        )
        .when_some(view.error, |d, error| {
            d.child(div().text_color(view.warning).child(error))
        })
        .child(
            div()
                .debug_selector(|| "translate-dialog-actions".into())
                .w_full()
                .min_w_0()
                .child(view.actions),
        )
        .into_any_element()
}
