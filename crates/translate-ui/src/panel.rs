// SPDX-License-Identifier: GPL-3.0-only
//! Shared translation-panel layout. Hosts supply localized text, controls,
//! and colors; window creation and decoration stay with each application.

use cayenchat_ui_common::{button_order, dialog, theme::UiTheme};
use gpui::{prelude::*, *};
use std::sync::Arc;

use cayenchat_translate::{Language, ModelId, Request, Translator};
use cayenchat_ui_common::input::TextInput;

use crate::pair::{self, Host, Side, StatusKind, TextCatalog, TextKey, TranslatePair};

gpui::actions!(translate_ui, [PanelFocusNext, PanelFocusPrevious]);

/// Minimal services the panel needs from its application. A host remains the
/// owner of translator setup, model storage and server configuration.
pub trait PanelHost: Sized + 'static {
    fn translator(&mut self, cx: &mut Context<Self>) -> Option<Arc<Translator>>;
    fn animation_ms(&self) -> u32;
    fn highlight_color(&self, cx: &App) -> Hsla;
    /// Whether a translation can run. `None`: no model is named, so the
    /// daemon's default applies and is checked there (D131).
    fn model_usable(&self, model: Option<ModelId>) -> bool;
    fn server_active(&self) -> bool;
    fn model_installed(&self, model: ModelId) -> bool;
    fn initial_model(&self) -> ModelId;
    /// The initial model is one the host's settings name for this window,
    /// not the daemon's default (D131).
    fn initial_model_named(&self) -> bool {
        false
    }
    fn engine_available() -> bool;

    fn text(&self, key: TextKey) -> String;
    fn text_catalog(&self) -> Box<dyn TextCatalog>;
    fn time_color(&self, cx: &App) -> Hsla;
    fn ui_theme(&self, cx: &App) -> UiTheme;
    fn decorate(
        &self,
        content: AnyElement,
        title: String,
        window: &mut Window,
        cx: &App,
    ) -> AnyElement;

    fn initial_language() -> Language {
        crate::pair::system_language()
    }
}

/// Whether a key that nothing above the fields took is an Escape left to close
/// the window with. One press does one thing: a repeat of a held key is not a
/// new Escape, an input method composing in a field keeps it, and an edit menu
/// left open (the focus can leave it by Tab) is closed instead.
pub fn escape_left(event: &KeyDownEvent, inputs: &[&Entity<TextInput>], cx: &mut App) -> bool {
    if event.keystroke.key != "escape"
        || event.keystroke.modifiers.modified()
        || event.is_held
        || inputs.iter().any(|input| input.read(cx).is_composing())
    {
        return false;
    }
    let mut menu = false;
    for input in inputs {
        if input.read(cx).has_menu() {
            input.update(cx, |input, cx| input.close_menu(cx));
            menu = true;
        }
    }
    !menu
}

/// Shared translation panel state and controls. The application owns the
/// window and supplies only its services, catalog and theme colors.
pub struct Panel<H: PanelHost> {
    host: WeakEntity<H>,
    pub pair: TranslatePair,
    focus_source: bool,
    from_button: FocusHandle,
    into_button: FocusHandle,
    model_button: FocusHandle,
    model_open: bool,
    swap: FocusHandle,
    again: FocusHandle,
    copy: FocusHandle,
    copy_close: FocusHandle,
    keep: FocusHandle,
    overwrite: FocusHandle,
    /// A text that waits for the user to let it replace what they edited
    /// (#1734). The fields are untouched while it waits.
    asking: Option<Asking>,
}

struct Asking {
    request: Request,
    /// The question is on screen. It waits for an input method to finish:
    /// taking the focus would end the composition.
    shown: bool,
    /// Where the focus goes back to when the question is answered.
    focus: Option<FocusHandle>,
}

impl<H: PanelHost> Host for Panel<H> {
    fn pair(&mut self) -> Option<&mut TranslatePair> {
        Some(&mut self.pair)
    }
    fn translator(&mut self, cx: &mut Context<Self>) -> Option<Arc<Translator>> {
        self.host
            .update(cx, |host, cx| host.translator(cx))
            .ok()
            .flatten()
    }
    fn animation_ms(&mut self, cx: &mut Context<Self>) -> u32 {
        self.host
            .read_with(cx, |host, _| host.animation_ms())
            .unwrap_or(0)
    }
    fn highlight_color(&self, cx: &App) -> Hsla {
        self.host
            .read_with(cx, |host, _| host.highlight_color(cx))
            .unwrap_or_else(|_| cayenchat_ui_common::theme::current(cx).selected.into())
    }
    fn initial_language() -> Language {
        H::initial_language()
    }
}

impl<H: PanelHost> Panel<H> {
    pub fn new(host: WeakEntity<H>, cx: &mut Context<Self>) -> Self {
        let model = host
            .read_with(cx, |host, _| host.initial_model())
            .unwrap_or_default();
        let source = cx.new(|cx| TextInput::new_multiline("", 3, cx).fill_height());
        let translated = cx.new(|cx| TextInput::new_multiline("", 3, cx).fill_height());
        let mut pair = TranslatePair::new(
            source,
            translated,
            (None, Some(H::initial_language())),
            model,
            true,
            true,
            cx,
        );
        pair.chosen = host
            .read_with(cx, |host, _| host.initial_model_named())
            .unwrap_or(false);
        Self {
            host,
            pair,
            focus_source: true,
            from_button: cx.focus_handle().tab_stop(true),
            into_button: cx.focus_handle().tab_stop(true),
            model_button: cx.focus_handle().tab_stop(true),
            model_open: false,
            swap: cx.focus_handle().tab_stop(true),
            again: cx.focus_handle().tab_stop(true),
            copy: cx.focus_handle().tab_stop(true),
            copy_close: cx.focus_handle().tab_stop(true),
            keep: cx.focus_handle().tab_stop(true),
            overwrite: cx.focus_handle().tab_stop(true),
            asking: None,
        }
    }

    pub fn stop(&mut self, lost: &[ModelId], cx: &mut Context<Self>) {
        if lost.contains(&self.pair.model) {
            self.pair.stop(cx);
            self.pair
                .translated
                .update(cx, |translated, cx| translated.clear_overlay(cx));
            cx.notify();
        }
    }

    pub fn load(&mut self, request: &Request, cx: &mut Context<Self>) {
        // A text still waiting to be asked about is older than this one.
        self.asking = None;
        self.model_open = false;
        pair::load(
            self,
            &request.text,
            request.source,
            request.target,
            request.model,
            cx,
        );
    }

    /// A text from outside for this open window. It replaces the fields at
    /// once, unless the user edited either of them or an input method is
    /// composing in one: then the user is asked first, and a later text takes
    /// the place of the one asked about.
    pub fn receive(&mut self, request: &Request, cx: &mut Context<Self>) {
        match &mut self.asking {
            Some(asking) => asking.request = request.clone(),
            None if !self.pair.edited(cx)
                && !self
                    .pair
                    .inputs()
                    .any(|input| input.read(cx).is_composing()) =>
            {
                self.load(request, cx);
                return;
            }
            None => {
                self.asking = Some(Asking {
                    request: request.clone(),
                    shown: false,
                    focus: None,
                });
            }
        }
        cx.notify();
    }

    fn asked(&self) -> bool {
        self.asking.as_ref().is_some_and(|asking| asking.shown)
    }

    /// Puts a waiting question on screen, unless the focused field is being
    /// composed in. The end of the composition draws the window again.
    fn show_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let inputs = [self.pair.source.clone(), self.pair.translated.clone()];
        // An unfocused field drops its composition as it is drawn.
        let composing = inputs.iter().any(|input| {
            input.read(cx).is_composing() && input.focus_handle(cx).is_focused(window)
        });
        let Some(asking) = self.asking.as_mut().filter(|asking| !asking.shown) else {
            return;
        };
        if composing {
            return;
        }
        asking.shown = true;
        asking.focus = window.focused(cx);
        // Enter right away keeps what was edited.
        window.focus(&self.keep, cx);
        // Nothing may stay open above the question and edit the fields.
        pair::close_picker(self, cx);
        self.model_open = false;
        for input in inputs {
            input.update(cx, |input, cx| input.close_menu(cx));
        }
    }

    fn answer(&mut self, overwrite: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(asking) = self.asking.take() else {
            return;
        };
        if let Some(focus) = &asking.focus {
            window.focus(focus, cx);
        }
        if overwrite {
            self.load(&asking.request, cx);
        }
        cx.notify();
    }

    fn question(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = self.theme(cx);
        let overwrite = dialog::confirm_button(
            "translate-panel-overwrite",
            self.text("translate_panel_overwrite", cx),
            &self.overwrite,
            &theme,
            |this: &mut Self, window, cx| this.answer(true, window, cx),
            cx,
        );
        let keep = dialog::cancel_button(
            "translate-panel-keep",
            self.text("cancel", cx),
            &self.keep,
            &theme,
            |this: &mut Self, window, cx| this.answer(false, window, cx),
            cx,
        );
        dialog::overlay("translate-panel-question", &theme).child(
            dialog::dialog_box(&theme)
                .w(dialog::box_width(px(420.), window))
                .child(self.text("translate_panel_overwrite_question", cx))
                .child(
                    button_order::row(div().flex().flex_wrap().gap_2())
                        .child(overwrite)
                        .child(keep),
                ),
        )
    }

    /// The default model changed: what this window shows follows it unless a
    /// model was named here. Nothing is translated again.
    pub fn follow_model(&mut self, model: ModelId, cx: &mut Context<Self>) {
        self.pair.follow_default(model);
        cx.notify();
    }

    pub fn pair_for_test(&self) -> &TranslatePair {
        &self.pair
    }

    pub fn set_model_for_test(&mut self, model: ModelId, cx: &mut Context<Self>) {
        pair::set_model(self, model, cx);
    }

    fn uses_server(&self, cx: &App) -> bool {
        self.host
            .read_with(cx, |host, _| host.server_active())
            .unwrap_or(false)
    }

    fn text(&self, key: &'static str, cx: &App) -> String {
        self.host
            .read_with(cx, |host, _| host.text(TextKey(key)))
            .unwrap_or_else(|_| key.into())
    }

    fn catalog(&self, cx: &App) -> HostCatalog {
        HostCatalog(
            self.host
                .read_with(cx, |host, _| host.text_catalog())
                .unwrap_or_else(|_| Box::new(PlainCatalog)),
        )
    }

    fn theme(&self, cx: &App) -> UiTheme {
        self.host
            .read_with(cx, |host, _| host.ui_theme(cx))
            .unwrap_or_else(|_| cayenchat_ui_common::theme::current(cx))
    }

    fn missing_key(&self, cx: &App) -> Option<&'static str> {
        let model = self.pair.chosen.then_some(self.pair.model);
        let (ready, server) = self
            .host
            .read_with(cx, |host, _| {
                (host.model_usable(model), host.server_active())
            })
            .unwrap_or((false, false));
        if ready {
            None
        } else if server {
            Some("translation_server_not_set_up")
        } else if H::engine_available() {
            Some("translation_error_no_model")
        } else {
            Some("translation_error_unavailable")
        }
    }

    pub fn copy_translation(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.pair.progress, pair::Progress::Idle) {
            return;
        }
        let text = self.pair.translated.read(cx).text().to_owned();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn can_copy_and_close(&self, cx: &App) -> bool {
        matches!(self.pair.progress, pair::Progress::Idle)
            && !self.pair.translated.read(cx).text().is_empty()
    }

    pub fn copy_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_copy_and_close(cx) {
            self.copy_translation(cx);
            window.remove_window();
        }
    }

    fn step_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        // The question keeps the focus: two buttons, either direction.
        if self.asked() {
            let next = if self.keep.is_focused(window) {
                &self.overwrite
            } else {
                &self.keep
            };
            window.focus(next, cx);
            return;
        }
        let mut order = vec![
            self.from_button.clone(),
            self.pair.source.focus_handle(cx),
            self.into_button.clone(),
            self.model_button.clone(),
            self.swap.clone(),
            self.pair.translated.focus_handle(cx),
            self.again.clone(),
            self.copy.clone(),
            self.copy_close.clone(),
        ];
        if self.uses_server(cx) {
            order.retain(|handle| *handle != self.model_button);
        }
        pair::close_picker(self, cx);
        self.model_open = false;
        let at = order.iter().position(|handle| handle.is_focused(window));
        let step = if forward { 1 } else { order.len() - 1 };
        window.focus(&order[at.map_or(0, |at| (at + step) % order.len())], cx);
    }

    fn model_button(
        &mut self,
        i18n: &impl TextCatalog,
        theme: &UiTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let button = dialog::cancel_button(
            "translate-panel-model",
            format!(
                "{}: {} ▾",
                i18n.text(TextKey("translate_panel_model")),
                i18n.text(model_key(self.pair.model))
            ),
            &self.model_button,
            theme,
            |this: &mut Self, _, cx| {
                pair::close_picker(this, cx);
                this.model_open = !this.model_open;
                cx.notify();
            },
            cx,
        );
        let list = self.model_open.then(|| {
            let mut rows = div()
                .id("translate-panel-model-list")
                .debug_selector(|| "translate-panel-model-list".into())
                .absolute()
                .top(px(30.))
                .left_0()
                .w(px(240.))
                .occlude()
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border)
                .shadow_md()
                .flex()
                .flex_col();
            for (index, model) in ModelId::ALL.into_iter().enumerate() {
                let installed = self
                    .host
                    .read_with(cx, |host, _| host.model_installed(model))
                    .unwrap_or(false);
                let mut label = format!("PLaMo 3 Translate {}", i18n.text(model_key(model)));
                if !installed {
                    label = format!(
                        "{label} ({})",
                        i18n.text(TextKey("translate_panel_model_missing"))
                    );
                }
                let hover = theme.hover_strong;
                rows = rows.child(
                    div()
                        .id(("translate-panel-model", index))
                        .px_2()
                        .py_0p5()
                        .when(model == self.pair.model, |row| row.bg(theme.selected))
                        .when(installed, |row| {
                            row.cursor_pointer()
                                .hover(move |row| row.bg(hover))
                                .on_click(cx.listener(move |this: &mut Self, _, _, cx| {
                                    this.model_open = false;
                                    pair::set_model(this, model, cx);
                                }))
                        })
                        .when(!installed, |row| row.opacity(0.5))
                        .child(label),
                );
            }
            deferred(rows).with_priority(1)
        });
        div().relative().child(button).children(list)
    }
}

impl<H: PanelHost> Render for Panel<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_source) {
            let source = self.pair.source.focus_handle(cx);
            window.focus(&source, cx);
            // A control that had the focus may leave the window (the model
            // button, with an external server): its keys (Escape) would then
            // reach nothing.
            cx.on_focus_lost(window, |this, window, cx| {
                let source = this.pair.source.focus_handle(cx);
                window.focus(&source, cx);
            })
            .detach();
        }
        self.show_question(window, cx);
        let theme = self.theme(cx);
        let status = self.pair.status().map(|(key, kind)| {
            let color = match kind {
                StatusKind::Quiet => self
                    .host
                    .read_with(cx, |host, _| host.time_color(cx))
                    .unwrap_or(theme.text_muted.into()),
                StatusKind::Warning => theme.warning.into(),
            };
            (self.text(key.0, cx), color)
        });
        let highlight = self
            .pair
            .highlight
            .filter(|highlight| highlight.active())
            .map(|highlight| {
                let accent = highlight.color;
                let id = ("translate-panel-highlight", highlight.serial);
                div().id(id).absolute().inset_0().with_animation(
                    id,
                    Animation::new(highlight.duration),
                    move |d, delta| {
                        d.bg(accent.opacity(0.3 * crate::effect::highlight_strength(delta)))
                    },
                )
            });
        let catalog = self.catalog(cx);
        let from_button = pair::language_button(
            "translate-panel-from",
            Side::From,
            &self.pair,
            &self.from_button,
            &catalog,
            &theme,
            cx,
        );
        let into_button = pair::language_button(
            "translate-panel-into",
            Side::Into,
            &self.pair,
            &self.into_button,
            &catalog,
            &theme,
            cx,
        );
        let model_button = (!self.uses_server(cx)).then(|| self.model_button(&catalog, &theme, cx));
        let can_swap = pair::swapped(self.pair.from, self.pair.into).is_some();
        let swap = dialog::cancel_button(
            "translate-panel-swap",
            format!("⇅ {}", self.text("translate_panel_swap", cx)),
            &self.swap,
            &theme,
            |this: &mut Self, _, cx| pair::swap(this, cx),
            cx,
        )
        .when(!can_swap, |button| button.opacity(0.5));
        let again = dialog::cancel_button(
            "translate-panel-again",
            self.text("translate_dialog_retranslate", cx),
            &self.again,
            &theme,
            |this: &mut Self, _, cx| pair::again(this, cx),
            cx,
        );
        let copy = dialog::cancel_button(
            "translate-panel-copy",
            self.text("translate_panel_copy", cx),
            &self.copy,
            &theme,
            |this: &mut Self, _, cx| this.copy_translation(cx),
            cx,
        );
        let copy_close = dialog::cancel_button(
            "translate-panel-copy-close",
            self.text("translate_panel_copy_close", cx),
            &self.copy_close,
            &theme,
            |this: &mut Self, window, cx| {
                if this.can_copy_and_close(cx) {
                    this.copy_translation(cx);
                    window.remove_window();
                }
            },
            cx,
        )
        .when(!self.can_copy_and_close(cx), |button| button.opacity(0.5));
        let missing = self.missing_key(cx).map(|key| {
            (
                self.text(key, cx),
                (key == "translation_error_no_model")
                    .then(|| self.text("translate_panel_no_model_hint", cx)),
            )
        });
        let actions = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(again)
            .child(copy)
            .child(copy_close)
            .into_any_element();
        let question = self.asked().then(|| self.question(window, cx));
        let content = div()
            .size_full()
            .relative()
            .key_context("TranslatePanel")
            .on_action(cx.listener(|this, _: &PanelFocusNext, window, cx| {
                this.step_focus(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PanelFocusPrevious, window, cx| {
                this.step_focus(false, window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if key == "escape" && this.asked() {
                    this.answer(false, window, cx);
                    cx.stop_propagation();
                } else if pair::picker_key(this, key, cx)
                    || (key == "escape" && pair::close_picker(this, cx))
                {
                    cx.stop_propagation();
                } else if key == "escape" && std::mem::take(&mut this.model_open) {
                    cx.notify();
                    cx.stop_propagation();
                } else if escape_left(event, &[&this.pair.source, &this.pair.translated], cx) {
                    window.remove_window();
                }
            }))
            .child(render(View {
                original_label: self.text("translate_dialog_original", cx),
                translation_label: self.text("translate_dialog_translation", cx),
                missing,
                source: self.pair.source.clone().into_any_element(),
                source_overlay: highlight.map(IntoElement::into_any_element),
                translated: self.pair.translated.clone().into_any_element(),
                from_button: from_button.into_any_element(),
                into_button: into_button.into_any_element(),
                model_button: model_button.map(IntoElement::into_any_element),
                status,
                swap: swap.into_any_element(),
                actions,
                window: theme.window.into(),
                text: theme.text.into(),
                warning: theme.warning.into(),
            }))
            .children(question)
            .into_any_element();
        let title = self.text("translate_panel_title", cx);
        self.host
            .read_with(cx, |host, _| host.decorate(content, title, window, cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

struct HostCatalog(Box<dyn TextCatalog>);
impl TextCatalog for HostCatalog {
    fn text(&self, key: TextKey) -> String {
        self.0.text(key)
    }
}
struct PlainCatalog;
impl TextCatalog for PlainCatalog {
    fn text(&self, key: TextKey) -> String {
        key.0.into()
    }
}

fn model_key(model: ModelId) -> TextKey {
    TextKey(match model {
        ModelId::Plamo0_8b => "translation_model_name_0_8b",
        ModelId::Plamo2b => "translation_model_name_2b",
        ModelId::Plamo8b => "translation_model_name_8b",
        ModelId::Plamo31b => "translation_model_name_31b",
    })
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

#[cfg(test)]
mod tests {
    use super::{Panel, PanelHost, PlainCatalog};
    use crate::pair::{TextCatalog, TextKey};
    use cayenchat_translate::{Language, ModelId, Request, Translator};
    use cayenchat_ui_common::theme::UiTheme;
    use gpui::{
        AnyElement, App, AppContext, Context, Entity, EntityInputHandler, Focusable, Hsla,
        Modifiers, MouseButton, TestAppContext, VisualTestContext, Window, black,
    };
    use std::sync::Arc;

    /// Counts the translations asked for: each asks for the translator once.
    struct Services(usize);

    impl PanelHost for Services {
        fn translator(&mut self, _: &mut Context<Self>) -> Option<Arc<Translator>> {
            self.0 += 1;
            None
        }
        fn animation_ms(&self) -> u32 {
            0
        }
        fn highlight_color(&self, _: &App) -> Hsla {
            black()
        }
        fn model_usable(&self, _: Option<ModelId>) -> bool {
            true
        }
        fn server_active(&self) -> bool {
            false
        }
        fn model_installed(&self, _: ModelId) -> bool {
            true
        }
        fn initial_model(&self) -> ModelId {
            ModelId::default()
        }
        fn engine_available() -> bool {
            true
        }
        fn text(&self, key: TextKey) -> String {
            key.0.into()
        }
        fn text_catalog(&self) -> Box<dyn TextCatalog> {
            Box::new(PlainCatalog)
        }
        fn time_color(&self, _: &App) -> Hsla {
            black()
        }
        fn ui_theme(&self, cx: &App) -> UiTheme {
            cayenchat_ui_common::theme::current(cx)
        }
        fn decorate(&self, content: AnyElement, _: String, _: &mut Window, _: &App) -> AnyElement {
            content
        }
    }

    fn request(text: &str) -> Request {
        Request {
            text: text.into(),
            source: None,
            target: Some(Language::Japanese),
            model: None,
        }
    }

    fn open(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Services>,
        Entity<Panel<Services>>,
        &mut VisualTestContext,
    ) {
        let host = cx.new(|_| Services(0));
        let weak = host.downgrade();
        let (panel, cx) = cx.add_window_view(|_, cx| Panel::new(weak, cx));
        cx.run_until_parked();
        (host, panel, cx)
    }

    fn receive(panel: &Entity<Panel<Services>>, text: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.activate_window();
            panel.update(cx, |panel, cx| panel.receive(&request(text), cx));
        });
        cx.run_until_parked();
    }

    fn fields(panel: &Entity<Panel<Services>>, cx: &mut VisualTestContext) -> (String, String) {
        panel.read_with(cx, |panel, cx| {
            (
                panel.pair.source.read(cx).text().to_owned(),
                panel.pair.translated.read(cx).text().to_owned(),
            )
        })
    }

    fn edit_translation(panel: &Entity<Panel<Services>>, cx: &mut VisualTestContext) {
        let translated = panel.read_with(cx, |panel, _| panel.pair.translated.clone());
        translated.update(cx, |translated, cx| translated.set_text("by hand", cx));
        cx.run_until_parked();
    }

    fn click(id: &'static str, cx: &mut VisualTestContext) {
        let bounds = cx.debug_bounds(id).unwrap();
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_text_replaces_an_unedited_translation_without_asking(cx: &mut TestAppContext) {
        let (host, panel, cx) = open(cx);
        receive(&panel, "first", cx);
        receive(&panel, "second", cx);
        assert_eq!(fields(&panel, cx).0, "second");
        assert!(cx.debug_bounds("translate-panel-question").is_none());
        assert_eq!(host.read_with(cx, |host, _| host.0), 2);
    }

    #[gpui::test]
    fn a_hand_edited_translation_stays_unless_overwriting_is_chosen(cx: &mut TestAppContext) {
        let (host, panel, cx) = open(cx);
        receive(&panel, "first", cx);
        edit_translation(&panel, cx);
        let kept = ("first".to_owned(), "by hand".to_owned());

        // Enter lands on Cancel; Escape cancels too.
        for key in ["enter", "escape"] {
            receive(&panel, "second", cx);
            assert!(cx.debug_bounds("translate-panel-question").is_some());
            assert_eq!(fields(&panel, cx), kept);
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert!(cx.debug_bounds("translate-panel-question").is_none());
            assert_eq!(fields(&panel, cx), kept);
        }
        assert_eq!(host.read_with(cx, |host, _| host.0), 1);

        // The newest of the texts that arrived is the one loaded, once.
        receive(&panel, "second", cx);
        receive(&panel, "third", cx);
        click("translate-panel-overwrite", cx);
        assert_eq!(fields(&panel, cx).0, "third");
        assert!(!panel.read_with(cx, |panel, _| panel.pair.manual));
        assert!(cx.debug_bounds("translate-panel-question").is_none());
        assert_eq!(host.read_with(cx, |host, _| host.0), 2);
    }

    #[gpui::test]
    fn an_edited_original_stays_unless_overwriting_is_chosen(cx: &mut TestAppContext) {
        // Typed into an empty window, and changed after a text from outside.
        for loaded in [false, true] {
            let (host, panel, cx) = open(cx);
            if loaded {
                receive(&panel, "first", cx);
            }
            let source = panel.read_with(cx, |panel, _| panel.pair.source.clone());
            source.update(cx, |source, cx| source.replace_text("typed", cx));
            cx.run_until_parked();
            // The automatic translation still follows the edit, and its
            // answer does not make the edit any less the user's.
            cx.executor().advance_clock(crate::pair::AUTO_UPDATE_DELAY);
            cx.run_until_parked();
            let asked = usize::from(loaded) + 1;
            assert_eq!(host.read_with(cx, |host, _| host.0), asked);
            assert!(!panel.read_with(cx, |panel, _| panel.pair.manual));
            let kept = fields(&panel, cx);
            assert_eq!(kept.0, "typed");

            receive(&panel, "second", cx);
            assert!(cx.debug_bounds("translate-panel-question").is_some());
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert_eq!(fields(&panel, cx), kept);
            assert_eq!(host.read_with(cx, |host, _| host.0), asked);

            receive(&panel, "second", cx);
            click("translate-panel-overwrite", cx);
            cx.executor().advance_clock(crate::pair::AUTO_UPDATE_DELAY);
            cx.run_until_parked();
            assert_eq!(fields(&panel, cx).0, "second");
            assert_eq!(host.read_with(cx, |host, _| host.0), asked + 1);

            // What was just loaded is not an edit.
            receive(&panel, "third", cx);
            assert!(cx.debug_bounds("translate-panel-question").is_none());
            assert_eq!(fields(&panel, cx).0, "third");
        }
    }

    #[gpui::test]
    fn the_question_waits_for_the_composition_to_end(cx: &mut TestAppContext) {
        for in_translation in [false, true] {
            let (_host, panel, cx) = open(cx);
            receive(&panel, "first", cx);
            let input = panel.read_with(cx, |panel, _| {
                if in_translation {
                    panel.pair.translated.clone()
                } else {
                    panel.pair.source.clone()
                }
            });
            cx.update(|window, cx| {
                let focus = input.focus_handle(cx);
                window.focus(&focus, cx);
                input.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(None, "かな", None, window, cx);
                });
            });
            cx.run_until_parked();
            receive(&panel, "second", cx);
            assert!(cx.debug_bounds("translate-panel-question").is_none());
            assert!(input.read_with(cx, |input, _| input.is_composing()));

            cx.update(|window, cx| {
                input.update(cx, |input, cx| input.unmark_text(window, cx));
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("translate-panel-question").is_some());
            let composed = fields(&panel, cx);
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert_eq!(fields(&panel, cx), composed);
            cx.update(|window, cx| assert!(input.focus_handle(cx).is_focused(window)));
        }
    }

    #[gpui::test]
    fn the_question_closes_an_open_edit_menu(cx: &mut TestAppContext) {
        let (_host, panel, cx) = open(cx);
        receive(&panel, "first", cx);
        edit_translation(&panel, cx);
        for side in [false, true] {
            let input = panel.read_with(cx, |panel, _| {
                if side {
                    panel.pair.translated.clone()
                } else {
                    panel.pair.source.clone()
                }
            });
            let at = input.read_with(cx, |input, _| input.last_bounds().unwrap().center());
            cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
            cx.run_until_parked();
            assert!(input.read_with(cx, |input, _| input.has_menu()));
            receive(&panel, "second", cx);
            assert!(!input.read_with(cx, |input, _| input.has_menu()));
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
    }
}
