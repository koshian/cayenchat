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

use cayenchat_translate::{Request, Translator};
use gpui::{prelude::*, *};

use crate::dialog;
use crate::input::TextInput;
use crate::localization::{Key, Localizer};
use crate::os_text::WindowOsText;
use crate::translate_pair::{self, Host, Side, StatusKind, TranslatePair};
use crate::{ChatWindow, FocusNextField, FocusPreviousField};

/// Lines of text the two fields keep at the least.
const MIN_ROWS: usize = 3;

/// How long after the copy "Copy and close" looks at the clipboard: long
/// enough for a Wayland compositor to have taken the new selection.
const COPY_CHECK_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

pub(crate) struct TranslatePanel {
    chat: WeakEntity<ChatWindow>,
    pair: TranslatePair,
    i18n: Localizer,
    from_button: FocusHandle,
    into_button: FocusHandle,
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
            .update(cx, |chat, _| {
                chat.translation.translator(ChatWindow::translation_store)
            })
            .ok()
            .flatten()
    }
}

impl TranslatePanel {
    /// Cancels what is on its way (the model went away).
    pub(crate) fn stop(&mut self, cx: &mut Context<Self>) {
        self.pair.stop();
        cx.notify();
    }

    pub(crate) fn set_localizer(&mut self, i18n: Localizer, cx: &mut Context<Self>) {
        self.i18n = i18n;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn pair_for_test(&self) -> &TranslatePair {
        &self.pair
    }

    /// Tab / Shift+Tab: the controls in the order they are drawn.
    fn step_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let order = [
            self.from_button.clone(),
            self.swap.clone(),
            self.into_button.clone(),
            self.pair.source.focus_handle(cx),
            self.again.clone(),
            self.copy.clone(),
            self.copy_close.clone(),
            self.pair.translated.focus_handle(cx),
        ];
        // An open language list would cover the field focus moves to.
        translate_pair::close_picker(self, cx);
        let step = if forward { 1 } else { order.len() - 1 };
        let at = order.iter().position(|handle| handle.is_focused(window));
        window.focus(&order[at.map_or(0, |at| (at + step) % order.len())], cx);
    }

    fn copy_translation(&mut self, cx: &mut Context<Self>) {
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

    /// Copies the translation and closes the window; when there is nothing to
    /// copy, the window stays, so the original is not lost for nothing.
    pub(crate) fn copy_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_copy_and_close(cx) {
            return;
        }
        self.copy_translation(cx);
        // The write reports nothing (another program may hold the clipboard
        // open), and on Wayland it takes effect when the compositor says so:
        // look once after a moment, and close only when the window is as it
        // was (anything typed or translated meanwhile stays) and the
        // translation is what is on the clipboard then.
        let original = self.pair.source.read(cx).text().to_owned();
        let text = self.pair.translated.read(cx).text().to_owned();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(COPY_CHECK_DELAY).await;
            cx.update(|window, cx| {
                let unchanged = this
                    .read_with(cx, |panel, cx| {
                        panel.can_copy_and_close(cx)
                            && panel.pair.source.read(cx).text() == original
                            && panel.pair.translated.read(cx).text() == text
                    })
                    .unwrap_or(false);
                // Only then is the clipboard looked at.
                let copied = unchanged
                    && cx
                        .read_from_clipboard()
                        .and_then(|item| item.text())
                        .is_some_and(|now| now == text);
                if copied {
                    window.remove_window();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether the app can translate now, and if not why: the model is not
    /// downloaded, or this build has no engine.
    fn missing(&self, cx: &App) -> Option<Key> {
        let ready = self
            .chat
            .read_with(cx, |chat, _| chat.translation.ready())
            .unwrap_or(false);
        if ready {
            None
        } else if cayenchat_translate::engine_available() {
            Some(Key::TranslationErrorNoModel)
        } else {
            Some(Key::TranslationErrorUnavailable)
        }
    }
}

impl Render for TranslatePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = crate::theme::current(cx);
        let i18n = self.i18n.clone();
        let missing = self.missing(cx);
        let status = self.pair.status().map(|(key, kind)| {
            (
                i18n.text(key),
                match kind {
                    StatusKind::Quiet => theme.time,
                    StatusKind::Warning => theme.warning,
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
        let swap = dialog::cancel_button(
            "translate-panel-swap",
            format!("⇄ {}", i18n.text(Key::TranslatePanelSwap)),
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
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(theme.window)
            .text_color(theme.text)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    // Each label stays with its button when the row wraps.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(i18n.text(Key::TranslateDialogFrom))
                            .child(from_button)
                            .child(swap),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(i18n.text(Key::TranslateDialogTo))
                            .child(into_button),
                    ),
            )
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
            .child(i18n.text(Key::TranslateDialogOriginal))
            .child(
                div()
                    .flex_1()
                    .min_h(px(80.))
                    .child(self.pair.source.clone()),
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
                            .flex_wrap()
                            .max_w_full()
                            .gap_x_2()
                            .child(i18n.text(Key::TranslateDialogTranslation))
                            .when_some(status, |d, (status, color)| {
                                d.child(
                                    div()
                                        .id("translate-panel-status")
                                        .min_w_0()
                                        .max_w_full()
                                        .text_color(color)
                                        .child(status),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(again)
                            .child(copy)
                            .child(copy_close),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(80.))
                    .child(self.pair.translated.clone()),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.text_secondary)
                    .child(i18n.text(Key::TranslatePanelNotSent)),
            );
        crate::decorations::window_frame(window, cx, i18n.text(Key::TranslatePanelTitle), content)
    }
}

impl ChatWindow {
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
        translate_pair::load(self, &request.text, request.source, request.target, cx);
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
                    // Detected source, Japanese/English switching (the
                    // window's own defaults, apart from the other
                    // translations' settings).
                    let pair = TranslatePair::new(source, translated, None, None, true, true, cx);
                    let mut panel = TranslatePanel {
                        chat,
                        pair,
                        i18n,
                        from_button: cx.focus_handle().tab_stop(true),
                        into_button: cx.focus_handle().tab_stop(true),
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

    /// The model went away: nothing in the window may still be waiting for
    /// it.
    pub(crate) fn stop_translate_panel(&mut self, cx: &mut Context<Self>) {
        for handle in self
            .translate_panel
            .into_iter()
            .chain(self.translate_panels_aside.clone())
        {
            let _ = handle.update(cx, |panel, _, cx| panel.stop(cx));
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
