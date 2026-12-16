// SPDX-License-Identifier: GPL-3.0-only
//! The translation window (#1171, experimental): View > Translate opens a
//! window of its own that translates text typed or pasted into it, with the
//! same local model as the received-message and "translate and send"
//! translations. It is not tied to a connection or a conversation, and
//! nothing in it reaches IRC; there is no Send.
//!
//! The original and the translation are several lines each and follow the
//! window's size. How the translation follows the original is
//! [`crate::translate_pair`], shared with the "translate and send" dialog.
//! The window asks the chat window for the translator, so the model, its
//! limits and its queue are the app's one. Nothing is read from the clipboard
//! unless the user pastes.

use std::sync::Arc;

use cayenchat_translate::{ModelId, Request, Translator};
use gpui::{prelude::*, *};

use crate::dialog;
use crate::input::TextInput;
use crate::localization::{Key, Localizer};
use crate::os_text::WindowOsText;
use crate::theme::Theme;
use crate::translate_daemon;
use crate::translate_effect;
use crate::translate_pair::{self, Host, Side, StatusKind, TranslatePair};
use crate::translation::{self, Use};
use crate::{ChatWindow, FocusNextField, FocusPreviousField};

/// How much of the selection color the original's highlight starts with.
const HIGHLIGHT_MIX: f32 = 0.3;

/// Lines of text the two fields keep at the least.
const MIN_ROWS: usize = 3;

pub(crate) struct TranslatePanel {
    chat: WeakEntity<ChatWindow>,
    pair: TranslatePair,
    i18n: Localizer,
    from_button: FocusHandle,
    into_button: FocusHandle,
    model_button: FocusHandle,
    /// The list of models is open.
    model_open: bool,
    swap: FocusHandle,
    again: FocusHandle,
    copy: FocusHandle,
    copy_close: FocusHandle,
}

impl Host for TranslatePanel {
    fn pair(&mut self) -> Option<&mut TranslatePair> {
        Some(&mut self.pair)
    }

    fn translator(&mut self, cx: &mut Context<Self>) -> Option<Arc<Translator>> {
        self.chat
            .update(cx, |chat, cx| chat.shared_translator(cx))
            .ok()
            .flatten()
    }

    fn animation_ms(&mut self, cx: &mut Context<Self>) -> u32 {
        self.chat
            .read_with(cx, |chat, _| chat.translation.animation_ms())
            .unwrap_or(0)
    }

    fn highlight_color(&self, cx: &App) -> Hsla {
        crate::settings_theme::accent(cx)
            .unwrap_or_else(|| crate::theme::current(cx).selected.into())
    }

    fn initial_language() -> cayenchat_translate::Language {
        #[cfg(test)]
        return cayenchat_translate::Language::English;
        #[cfg(not(test))]
        cayenchat_translate_ui::pair::system_language()
    }
}

impl TranslatePanel {
    /// Cancels what is on its way (the model went away).
    pub(crate) fn stop(&mut self, lost: &[ModelId], cx: &mut Context<Self>) {
        // Only a window that uses a model that went (it may have been changed
        // there from the settings'): the others keep what they wait for.
        if lost.contains(&self.pair.model) {
            self.pair.stop(cx);
            // A mask would wait for a result that does not come.
            self.pair
                .translated
                .update(cx, |translated, cx| translated.clear_overlay(cx));
            cx.notify();
        }
    }

    pub(crate) fn set_localizer(&mut self, i18n: Localizer, cx: &mut Context<Self>) {
        self.i18n = i18n;
        cx.notify();
    }

    /// What a pick in the model list does.
    #[cfg(test)]
    pub(crate) fn set_model_for_test(&mut self, model: ModelId, cx: &mut Context<Self>) {
        translate_pair::set_model(self, model, cx);
    }

    #[cfg(test)]
    pub(crate) fn pair_for_test(&self) -> &TranslatePair {
        &self.pair
    }

    /// Tab / Shift+Tab: the controls in the order they are drawn.
    /// Whether an external server translates, so there is no model to pick.
    fn uses_server(&self, cx: &App) -> bool {
        self.chat
            .read_with(cx, |chat, _| chat.translation.server().is_some())
            .unwrap_or(false)
    }

    fn step_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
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
        // An open language list would cover the field focus moves to.
        translate_pair::close_picker(self, cx);
        self.model_open = false;
        let step = if forward { 1 } else { order.len() - 1 };
        let at = order.iter().position(|handle| handle.is_focused(window));
        window.focus(&order[at.map_or(0, |at| (at + step) % order.len())], cx);
    }

    pub(crate) fn copy_translation(&mut self, cx: &mut Context<Self>) {
        // While a translation is awaited (or the last one failed), what the
        // field holds is the answer to an older original, with or without a
        // mask drawn over it.
        if !matches!(self.pair.progress, translate_pair::Progress::Idle) {
            return;
        }
        let text = self.pair.translated.read(cx).text().to_owned();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Whether "Copy and close" has a translation to take: one that is
    /// there, and that is the answer for the original shown (not one left
    /// from before while the next is awaited or failed).
    fn can_copy_and_close(&self, cx: &App) -> bool {
        matches!(self.pair.progress, translate_pair::Progress::Idle)
            && !self.pair.translated.read(cx).text().is_empty()
    }

    /// Copies the translation as it is now and closes the window; when there
    /// is nothing to copy, the window stays, so the original is not lost for
    /// nothing. The write reports no result (GPUI gives none), so none is
    /// checked and the clipboard is never read back.
    pub(crate) fn copy_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_copy_and_close(cx) {
            return;
        }
        self.copy_translation(cx);
        window.remove_window();
    }

    /// Whether the app can translate now, and if not why: the model is not
    /// downloaded, this build has no engine, or the external server is not
    /// set up.
    fn missing(&self, cx: &App) -> Option<Key> {
        let model = self.pair.model;
        let (ready, server) = self
            .chat
            .read_with(cx, |chat, _| {
                (
                    chat.translation.usable(model),
                    chat.translation.server().is_some(),
                )
            })
            .unwrap_or((false, false));
        if ready {
            None
        } else if server {
            Some(Key::TranslationServerNotSetUp)
        } else if translate_daemon::available() {
            Some(Key::TranslationErrorNoModel)
        } else {
            Some(Key::TranslationErrorUnavailable)
        }
    }
}

impl TranslatePanel {
    /// The model of this window's translations (#1189): the button names it,
    /// and its list changes it for this window only (the settings are not
    /// written) and translates again. A model that is not downloaded is
    /// listed but cannot be taken.
    fn model_button(&mut self, i18n: &Localizer, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let button = dialog::cancel_button(
            "translate-panel-model",
            format!(
                "{}: {} ▾",
                i18n.text(Key::TranslatePanelModel),
                i18n.text(translation::model_key(self.pair.model))
            ),
            &self.model_button,
            theme,
            |this: &mut Self, _, cx| {
                translate_pair::close_picker(this, cx);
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
                    .chat
                    .read_with(cx, |chat, _| chat.translation.is_installed(model))
                    .unwrap_or(false);
                let hover = theme.hover_strong;
                let mut text = format!(
                    "PLaMo 3 Translate {}",
                    i18n.text(translation::model_key(model))
                );
                if !installed {
                    text = format!("{text} ({})", i18n.text(Key::TranslatePanelModelMissing));
                }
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
                                    translate_pair::set_model(this, model, cx);
                                }))
                        })
                        .when(!installed, |row| row.opacity(0.5))
                        .child(text),
                );
            }
            deferred(rows).with_priority(1)
        });
        div().relative().child(button).children(list)
    }
}

impl Render for TranslatePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = crate::theme::current(cx);
        let i18n = self.i18n.clone();
        let missing = self.missing(cx);
        let status = self.pair.status().map(|(key, kind)| {
            (
                i18n.text_named(key.0),
                match kind {
                    StatusKind::Quiet => theme.time,
                    StatusKind::Warning => theme.warning,
                },
            )
        });
        // A text that came from outside or was pasted lights up the original
        // in the OS accent color (the theme's selection color when the OS
        // reported none), which fades out. It is drawn over
        // the field and takes no mouse events.
        let highlight = self.pair.highlight.filter(|h| h.active()).map(|h| {
            let accent = h.color;
            let id = ("translate-panel-highlight", h.serial);
            div().id(id).absolute().inset_0().with_animation(
                id,
                Animation::new(h.duration),
                move |d, delta| {
                    d.bg(accent.opacity(
                        HIGHLIGHT_MIX * translate_effect::highlight_strength(delta),
                    ))
                },
            )
        });
        let can_swap = translate_pair::swapped(self.pair.from, self.pair.into).is_some();
        let from_button = translate_pair::language_button(
            "translate-panel-from",
            Side::From,
            &self.pair,
            &self.from_button,
            &i18n,
            &theme,
            cx,
        );
        let into_button = translate_pair::language_button(
            "translate-panel-into",
            Side::Into,
            &self.pair,
            &self.into_button,
            &i18n,
            &theme,
            cx,
        );
        // The external server has its own model (#1390): there is nothing
        // to choose here.
        let model_button = (!self.uses_server(cx)).then(|| self.model_button(&i18n, &theme, cx));
        let swap = dialog::cancel_button(
            "translate-panel-swap",
            format!("⇅ {}", i18n.text(Key::TranslatePanelSwap)),
            &self.swap,
            &theme,
            |this: &mut Self, _, cx| translate_pair::swap(this, cx),
            cx,
        )
        .when(!can_swap, |button| button.opacity(0.5));
        let again = dialog::cancel_button(
            "translate-panel-again",
            i18n.text(Key::TranslateDialogRetranslate),
            &self.again,
            &theme,
            |this: &mut Self, _, cx| translate_pair::again(this, cx),
            cx,
        );
        let copy = dialog::cancel_button(
            "translate-panel-copy",
            i18n.text(Key::TranslatePanelCopy),
            &self.copy,
            &theme,
            |this: &mut Self, _, cx| this.copy_translation(cx),
            cx,
        );
        // For a text that came from another program (#1179): take the
        // translation and be done. Nothing here is sent anywhere.
        let copy_close = dialog::cancel_button(
            "translate-panel-copy-close",
            i18n.text(Key::TranslatePanelCopyClose),
            &self.copy_close,
            &theme,
            |this: &mut Self, window, cx| this.copy_and_close(window, cx),
            cx,
        )
        .when(!self.can_copy_and_close(cx), |button| button.opacity(0.5));
        let content = div()
            .id("translate-panel")
            .key_context("TranslatePanel")
            .on_action(cx.listener(|this, _: &FocusNextField, window, cx| {
                this.step_focus(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPreviousField, window, cx| {
                this.step_focus(false, window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let key = event.keystroke.key.as_str();
                // An open language list takes the arrow keys, and Escape
                // closes it.
                if translate_pair::picker_key(this, key, cx)
                    || (key == "escape" && translate_pair::close_picker(this, cx))
                {
                    cx.stop_propagation();
                } else if key == "escape" && std::mem::take(&mut this.model_open) {
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(theme.window)
            .text_color(theme.text)
            .when_some(missing, |d, key| {
                d.child(
                    div()
                        .id("translate-panel-missing")
                        .text_color(theme.warning)
                        .child(i18n.text(key))
                        .when(key == Key::TranslationErrorNoModel, |d| {
                            d.child(format!(" {}", i18n.text(Key::TranslatePanelNoModelHint)))
                        }),
                )
            })
            // Each heading carries the language choice of its side, so the
            // fields need no "from" / "into" labels.
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(i18n.text(Key::TranslateDialogOriginal))
                    .child(from_button),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(80.))
                    .child(self.pair.source.clone())
                    .children(highlight),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(i18n.text(Key::TranslateDialogTranslation))
                    .child(into_button)
                    .children(model_button)
                    .when_some(status, |d, (status, color)| {
                        d.child(
                            div()
                                .id("translate-panel-status")
                                .min_w_0()
                                .max_w_full()
                                .text_color(color)
                                .child(status),
                        )
                    })
                    // At the right end of the translation heading.
                    .child(div().ml_auto().child(swap)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(80.))
                    .child(self.pair.translated.clone()),
            )
            // The actions are one row under the translation, at the right.
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .child(again)
                    .child(copy)
                    .child(copy_close),
            );
        crate::decorations::window_frame(window, cx, i18n.text(Key::TranslatePanelTitle), content)
    }
}

impl ChatWindow {
    /// The model a text from outside that names none is translated with: the
    /// selection of the window it goes into, else (a new window is opened)
    /// the settings'. Which window that is follows [`raise`].
    pub(crate) fn translate_panel_model(&self, cx: &App) -> ModelId {
        self.translate_panel
            .and_then(|handle| handle.read(cx).ok())
            .filter(|panel| !panel.holds_user_work(cx))
            .map_or_else(
                || self.translation.model_for(Use::Panel),
                |panel| panel.pair.model,
            )
    }

    /// Opens the translation window, or raises the open one. Only while the
    /// experimental translation is on.
    pub(crate) fn open_translate_panel(&mut self, cx: &mut Context<Self>) {
        self.open_translate_panel_with(None, cx);
    }

    /// Opens the window with `text` as the original, already being
    /// translated (#1179), or raises the open one and replaces what it holds.
    pub(crate) fn open_translate_panel_with(
        &mut self,
        text: Option<Request>,
        cx: &mut Context<Self>,
    ) {
        if !self.translation.enabled() {
            return;
        }
        // The Kit reads the system's reduced-motion setting when it starts:
        // when the window is first wanted, not only on opening the settings
        // (#1188).
        crate::settings_theme::ensure_kit(cx);
        // Loading a text asks this window for the translator, so with a text
        // the open window is reached after this update too.
        if text.is_none()
            && let Some(handle) = self.translate_panel
            && raise(handle, &text, cx)
        {
            return;
        }
        let chat = cx.weak_entity();
        let i18n = self.i18n.clone();
        // After this update: the new window may draw at once and then asks
        // the chat window whether the model is there.
        cx.defer(move |cx| open_window(chat, i18n, text, cx));
    }
}

/// Raises the open window, with `text` in it when there is one. False when
/// the window is gone, or when it holds work of the user's that a text from
/// outside must not replace (the caller opens another window then).
fn raise(handle: WindowHandle<TranslatePanel>, text: &Option<Request>, cx: &mut App) -> bool {
    handle
        .update(cx, |panel, window, cx| {
            if text.is_some() && panel.holds_user_work(cx) {
                return false;
            }
            // A text from another program must be noticed: the window comes
            // to the front, and the app with it.
            cx.activate(true);
            window.activate_window();
            if let Some(request) = text {
                panel.load(request, cx);
            }
            true
        })
        .unwrap_or(false)
}

impl TranslatePanel {
    /// A translation edited by hand, or text still being composed with an
    /// input method: not replaced by a request from another program.
    fn holds_user_work(&self, cx: &App) -> bool {
        self.pair.manual
            || self.pair.source.read(cx).is_composing()
            || self.pair.translated.read(cx).is_composing()
    }

    /// Replaces the original with a text from outside and translates it.
    fn load(&mut self, request: &Request, cx: &mut Context<Self>) {
        // The model the sender names, else the one selected in this window
        // (a new window starts with the settings').
        let model = request.model.unwrap_or(self.pair.model);
        self.model_open = false;
        translate_pair::load(
            self,
            &request.text,
            request.source,
            request.target,
            model,
            cx,
        );
    }
}

fn open_window(chat: WeakEntity<ChatWindow>, i18n: Localizer, text: Option<Request>, cx: &mut App) {
    // A second request that came before this one ran finds the window.
    if let Some(handle) = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .ok()
        .flatten()
        && raise(handle, &text, cx)
    {
        return;
    }
    {
        let owner = chat.clone();
        let bounds = Bounds::centered(None, crate::about::frame_size(size(px(560.), px(580.))), cx);
        let title = i18n.text(Key::TranslatePanelTitle);
        let opened = cx.open_window(
            WindowOptions {
                app_id: Some(crate::APP_ID.into()),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(400.), px(560.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(title.clone().into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                // Gives X11 the UTF-8 title too (issue #143).
                window.os_set_title(&title);
                cx.new(|cx| {
                    let source =
                        cx.new(|cx| TextInput::new_multiline("", MIN_ROWS, cx).fill_height());
                    let translated =
                        cx.new(|cx| TextInput::new_multiline("", MIN_ROWS, cx).fill_height());
                    let focus = source.focus_handle(cx);
                    window.focus(&focus, cx);
                    // Detected source, into the user's locale (the window's
                    // own defaults, apart from the other translations'
                    // settings).
                    let model = chat
                        .read_with(cx, |chat, _| chat.translation.model_for(Use::Panel))
                        .unwrap_or_default();
                    let pair = TranslatePair::new(
                        source,
                        translated,
                        (None, Some(<TranslatePanel as Host>::initial_language())),
                        model,
                        true,
                        true,
                        cx,
                    );
                    let mut panel = TranslatePanel {
                        chat,
                        pair,
                        i18n,
                        from_button: cx.focus_handle().tab_stop(true),
                        into_button: cx.focus_handle().tab_stop(true),
                        model_button: cx.focus_handle().tab_stop(true),
                        model_open: false,
                        swap: cx.focus_handle().tab_stop(true),
                        again: cx.focus_handle().tab_stop(true),
                        copy: cx.focus_handle().tab_stop(true),
                        copy_close: cx.focus_handle().tab_stop(true),
                    };
                    if let Some(request) = &text {
                        panel.load(request, cx);
                    }
                    panel
                })
            },
        );
        match opened {
            Ok(handle) => {
                cx.activate(true);
                let _ = handle.update(cx, |_, window, _| window.activate_window());
                let _ = owner.update(cx, |chat, cx| {
                    // The window that was kept for what it holds stays open
                    // (and is closed with the others); the new one is the one
                    // the next request reaches.
                    if let Some(kept) = chat.translate_panel.replace(handle) {
                        chat.translate_panels_aside
                            .retain(|aside| aside.update(cx, |_, _, _| ()).is_ok());
                        if kept.update(cx, |_, _, _| ()).is_ok() {
                            chat.translate_panels_aside.push(kept);
                        }
                    }
                });
            }
            Err(error) => log::warn!("Could not open the translation window: {error}"),
        }
    }
}

impl ChatWindow {
    /// The switch went off: the window goes with it.
    pub(crate) fn close_translate_panel(&mut self, cx: &mut Context<Self>) {
        let handles = self
            .translate_panel
            .take()
            .into_iter()
            .chain(self.translate_panels_aside.drain(..));
        for handle in handles {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// A model went away: nothing in a window that uses it may still be
    /// waiting for it.
    pub(crate) fn stop_translate_panel(&mut self, lost: &[ModelId], cx: &mut Context<Self>) {
        for handle in self
            .translate_panel
            .into_iter()
            .chain(self.translate_panels_aside.clone())
        {
            let _ = handle.update(cx, |panel, _, cx| panel.stop(lost, cx));
        }
    }

    /// The language changed.
    pub(crate) fn localize_translate_panel(&mut self, cx: &mut Context<Self>) {
        for handle in self
            .translate_panel
            .into_iter()
            .chain(self.translate_panels_aside.clone())
        {
            let i18n = self.i18n.clone();
            let _ = handle.update(cx, |panel, window, cx| {
                window.os_set_title(&i18n.text(Key::TranslatePanelTitle));
                panel.set_localizer(i18n, cx);
            });
        }
    }
}
