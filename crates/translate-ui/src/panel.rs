// SPDX-License-Identifier: GPL-3.0-only
//! Shared translation-panel layout. Hosts supply localized text, controls,
//! and colors; window creation and decoration stay with each application.

use gpui::{prelude::*, *};
use std::sync::Arc;

use cayenchat_translate::{Language, ModelId, Translator};

/// Minimal services the panel needs from its application. A host remains the
/// owner of translator setup, model storage and server configuration.
pub trait PanelHost: Sized + 'static {
    fn translator(&mut self, cx: &mut Context<Self>) -> Option<Arc<Translator>>;
    fn animation_ms(&self) -> u32;
    fn highlight_color(&self, cx: &App) -> Hsla;
    fn model_usable(&self, model: ModelId) -> bool;
    fn server_active(&self) -> bool;
    fn model_installed(&self, model: ModelId) -> bool;
    fn initial_model(&self) -> ModelId;
    fn engine_available() -> bool;

    fn initial_language() -> Language {
        crate::pair::system_language()
    }
}

/// Values needed to draw the translation panel without depending on a host's
/// theme or localization types.
pub struct View {
    pub original_label: String,
    pub translation_label: String,
    pub missing: Option<(String, Option<String>)>,
    pub source: AnyElement,
    pub source_overlay: Option<AnyElement>,
    pub translated: AnyElement,
    pub from_button: AnyElement,
    pub into_button: AnyElement,
    pub model_button: Option<AnyElement>,
    pub status: Option<(String, Hsla)>,
    pub swap: AnyElement,
    pub actions: AnyElement,
    pub window: Hsla,
    pub text: Hsla,
    pub warning: Hsla,
}

/// Draws the panel content. The host wraps this in its own window frame.
pub fn render(view: View) -> AnyElement {
    div()
        .id("translate-panel")
        .id("translate-panel")
        .size_full()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .bg(view.window)
        .text_color(view.text)
        .when_some(view.missing, |d, (message, hint)| {
            d.child(
                div()
                    .id("translate-panel-missing")
                    .text_color(view.warning)
                    .child(message)
                    .when_some(hint, |d, hint| d.child(format!(" {hint}"))),
            )
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(view.original_label)
                .child(view.from_button),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(px(80.))
                .child(view.source)
                .children(view.source_overlay),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(view.translation_label)
                .child(view.into_button)
                .children(view.model_button)
                .when_some(view.status, |d, (status, color)| {
                    d.child(
                        div()
                            .id("translate-panel-status")
                            .min_w_0()
                            .max_w_full()
                            .text_color(color)
                            .child(status),
                    )
                })
                .child(div().ml_auto().child(view.swap)),
        )
        .child(div().flex_1().min_h(px(80.)).child(view.translated))
        .child(view.actions)
        .into_any_element()
}
