// SPDX-License-Identifier: GPL-3.0-only
//! "Translate and send" (#1167, experimental): the key opens a dialog with the
//! draft as the original and its translation, and "Send" sends the
//! translation to the conversation as an ordinary message.
//!
//! The draft is not touched while the dialog is open. Cancel and Escape put
//! the original (as edited in the dialog) back into it; a send clears it.
//!
//! How the translation follows the original, and what may start or finish
//! it, is in [`crate::translate_pair`], which the translation window (#1171)
//! shares. The dialog's end drops the pair and so cancels the running request.

use std::sync::Arc;

use cayenchat_translate::Translator;
use gpui::{prelude::*, *};

use crate::localization::Key;
use crate::translate_pair::{self, Host, Side, StatusKind, TranslatePair};
use crate::translation::Use;
use crate::{
    ChatWindow, FocusNextField, FocusPreviousField, Selection, TranslateAndSend, button_order,
    dialog, input::TextInput, theme,
};

#[cfg(test)]
pub(crate) use crate::translate_pair::AUTO_UPDATE_DELAY;
pub(crate) use crate::translate_pair::Progress;

const BOX_WIDTH: Pixels = px(560.);

pub(crate) struct TranslateDialog {
    selection: Selection,
    network: cayenchat_model::NetworkId,
    /// The fields, the languages and what follows the original.
    pair: TranslatePair,
    from_button: FocusHandle,
    into_button: FocusHandle,
    again: FocusHandle,
    cancel: FocusHandle,
    confirm: FocusHandle,
    previous: Option<FocusHandle>,
    focus_pending: bool,
}

impl TranslateDialog {
    /// The model its translations are made with.
    pub(crate) fn model(&self) -> cayenchat_translate::ModelId {
        self.pair.model
    }

    pub(crate) fn network(&self) -> cayenchat_model::NetworkId {
        self.network
    }

    /// Every input of the dialog, for the composition check.
    pub(crate) fn inputs(&self) -> impl Iterator<Item = &Entity<TextInput>> {
        self.pair.inputs()
    }

    #[cfg(test)]
    pub(crate) fn source(&self) -> &Entity<TextInput> {
        &self.pair.source
    }

    #[cfg(test)]
    pub(crate) fn translated(&self) -> &Entity<TextInput> {
        &self.pair.translated
    }

    #[cfg(test)]
    pub(crate) fn progress(&self) -> &Progress {
        &self.pair.progress
    }

    #[cfg(test)]
    pub(crate) fn manual(&self) -> bool {
        self.pair.manual
    }

    #[cfg(test)]
    pub(crate) fn languages(
        &self,
    ) -> (
        Option<cayenchat_translate::Language>,
        Option<cayenchat_translate::Language>,
    ) {
        (self.pair.from, self.pair.into)
    }

    #[cfg(test)]
    pub(crate) fn error(&self) -> Option<&str> {
        self.pair.error.as_deref()
    }
}

impl Host for ChatWindow {
    fn pair(&mut self) -> Option<&mut TranslatePair> {
        self.translate_dialog
            .as_mut()
            .map(|dialog| &mut dialog.pair)
    }

    fn translator(&mut self, cx: &mut Context<Self>) -> Option<Arc<Translator>> {
        self.shared_translator(cx)
    }
}

impl ChatWindow {
    /// The "translate and send" key. Opens the dialog from the focused chat
    /// draft; the key does nothing inside the dialog (a held key repeats).
    pub(crate) fn translate_and_send(
        &mut self,
        _: &TranslateAndSend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = self.translation.model_for(Use::Send);
        if !self.translation.usable(model) || self.dialog_open() {
            return;
        }
        let selection = self.state.selection();
        let Selection::Channel(id) = selection else {
            return;
        };
        let Some(input) = self.draft_input.read(cx).input(selection) else {
            return;
        };
        if !input.focus_handle(cx).is_focused(window) || input.read(cx).is_composing() {
            return;
        }
        let text = input.read(cx).text().to_owned();
        // A command is not a sentence to translate.
        if text.trim().is_empty() || text.starts_with('/') {
            return;
        }
        let Some(network) = self.state.conversation(id).map(|c| c.network) else {
            return;
        };
        let (from, into) = self.translation.send_languages();
        let source = cx.new(|cx| TextInput::new_field("", &text, false, cx).bordered());
        let translated = cx.new(|cx| TextInput::new_field("", "", false, cx).bordered());
        let pair = TranslatePair::new(
            source,
            translated,
            (Some(from), Some(into)),
            model,
            false,
            false,
            cx,
        );
        self.server_menu = None;
        self.close_member_menu(cx);
        self.channel_menu = None;
        self.log_menu = None;
        self.translate_dialog = Some(TranslateDialog {
            selection,
            network,
            pair,
            from_button: cx.focus_handle().tab_stop(true),
            into_button: cx.focus_handle().tab_stop(true),
            again: cx.focus_handle().tab_stop(true),
            cancel: cx.focus_handle().tab_stop(true),
            confirm: cx.focus_handle().tab_stop(true),
            previous: window.focused(cx),
            focus_pending: true,
        });
        translate_pair::run(self, cx);
        cx.notify();
    }

    /// "Translate again": now, replacing a translation edited by hand.
    pub(crate) fn translate_dialog_again(&mut self, cx: &mut Context<Self>) {
        translate_pair::again(self, cx);
    }

    /// Escape and Cancel: nothing is sent, the original goes back to the
    /// draft.
    pub(crate) fn cancel_translate_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.translate_dialog.as_ref() else {
            return;
        };
        let text = dialog.pair.source.read(cx).text().to_owned();
        if let Some(input) = self.draft_input.read(cx).input(dialog.selection) {
            input.update(cx, |input, cx| input.set_text(&text, cx));
        }
        self.close_translate_dialog(window, cx);
    }

    /// Closes the dialog (cancelling a running translation) and puts the focus
    /// back.
    pub(crate) fn close_translate_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.translate_dialog.take()
            && let Some(handle) = &dialog.previous
        {
            window.focus(handle, cx);
        }
        cx.notify();
    }

    /// Enter in a field of the dialog. In the original it first brings a
    /// waiting translation forward; otherwise it sends. Always consumed while
    /// the dialog is open, so the draft behind it is never sent.
    pub(crate) fn submit_translate_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self.translate_dialog.as_mut() else {
            return false;
        };
        if matches!(dialog.pair.progress, Progress::Waiting)
            && dialog.pair.source.focus_handle(cx).is_focused(window)
        {
            translate_pair::bring_forward(self, cx);
        } else {
            self.confirm_translate_dialog(window, cx);
        }
        true
    }

    /// Sends the translation to the conversation the dialog was opened in,
    /// through the draft's own path, then empties the draft.
    pub(crate) fn confirm_translate_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.translate_dialog.as_mut() else {
            return;
        };
        if dialog.inputs().any(|input| input.read(cx).is_composing()) {
            return;
        }
        // Not while the translation is on its way or about to start, nor after
        // it failed: the field then holds the translation of an older original
        // (editing it by hand makes it the user's and clears the failure).
        if !matches!(dialog.pair.progress, Progress::Idle) {
            return;
        }
        let text = dialog.pair.translated.read(cx).text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let selection = dialog.selection;
        if selection != self.state.selection() {
            self.close_translate_dialog(window, cx);
            return;
        }
        // The text of the dialog is a sentence, never a command.
        if text.starts_with('/') {
            let error = self.i18n.text(Key::TranslateDialogSlash);
            if let Some(dialog) = self.translate_dialog.as_mut() {
                dialog.pair.error = Some(error);
            }
            cx.notify();
            return;
        }
        match self.send_text(&text, false, window, cx) {
            Ok(()) => {
                if let Some(input) = self.draft_input.read(cx).input(selection) {
                    input.update(cx, |input, cx| input.clear_after_send(cx));
                }
                self.close_translate_dialog(window, cx);
            }
            Err(error) => {
                if let Some(dialog) = self.translate_dialog.as_mut() {
                    dialog.pair.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    /// Tab / Shift+Tab through the whole dialog.
    fn step_translate_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.translate_dialog.as_ref() else {
            return;
        };
        let order = [
            dialog.from_button.clone(),
            dialog.into_button.clone(),
            dialog.pair.source.focus_handle(cx),
            dialog.pair.translated.focus_handle(cx),
            dialog.again.clone(),
            dialog.cancel.clone(),
            dialog.confirm.clone(),
        ];
        let step = if forward { 1 } else { order.len() - 1 };
        let at = order.iter().position(|handle| handle.is_focused(window));
        window.focus(&order[at.map_or(0, |at| (at + step) % order.len())], cx);
    }

    pub(crate) fn render_translate_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.translate_dialog.as_mut()?;
        if dialog.focus_pending {
            dialog.focus_pending = false;
            let source = dialog.pair.source.focus_handle(cx);
            window.focus(&source, cx);
        }
        let theme = theme::current(cx);
        let dialog = self.translate_dialog.as_ref()?;
        let i18n = &self.i18n;
        let box_width = dialog::box_width(BOX_WIDTH, window);
        let can_send = matches!(dialog.pair.progress, Progress::Idle);
        let status = dialog.pair.status().map(|(key, kind)| {
            (
                i18n.text(key),
                match kind {
                    StatusKind::Quiet => theme.time,
                    StatusKind::Warning => theme.warning,
                },
            )
        });
        let from_button = translate_pair::language_button(
            "translate-dialog-from",
            Side::From,
            &dialog.pair,
            &dialog.from_button,
            i18n,
            &theme,
            cx,
        );
        let into_button = translate_pair::language_button(
            "translate-dialog-into",
            Side::Into,
            &dialog.pair,
            &dialog.into_button,
            i18n,
            &theme,
            cx,
        );
        let again = dialog::cancel_button(
            "translate-dialog-again",
            i18n.text(Key::TranslateDialogRetranslate),
            &dialog.again,
            &theme,
            |this: &mut Self, _, cx| this.translate_dialog_again(cx),
            cx,
        );
        let confirm = dialog::confirm_button(
            "translate-dialog-send",
            i18n.text(Key::TranslateDialogSend),
            &dialog.confirm,
            &theme,
            |this: &mut Self, window, cx| this.confirm_translate_dialog(window, cx),
            cx,
        )
        .when(!can_send, |button| button.opacity(0.5));
        let cancel = dialog::cancel_button(
            "translate-dialog-cancel",
            i18n.text(Key::Cancel),
            &dialog.cancel,
            &theme,
            |this: &mut Self, window, cx| this.cancel_translate_dialog(window, cx),
            cx,
        );
        Some(
            dialog::overlay("translate-dialog", &theme)
                .key_context("TranslateDialog")
                .on_action(cx.listener(|this, _: &FocusNextField, window, cx| {
                    this.step_translate_focus(true, window, cx);
                }))
                .on_action(cx.listener(|this, _: &FocusPreviousField, window, cx| {
                    this.step_translate_focus(false, window, cx);
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let key = event.keystroke.key.as_str();
                    // An open language list takes the arrow keys, and Escape
                    // closes it before the dialog.
                    if translate_pair::picker_key(this, key, cx) {
                        cx.stop_propagation();
                        return;
                    }
                    // Escape ends an input-method conversion first.
                    let composing = this
                        .translate_dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.inputs().any(|i| i.read(cx).is_composing()));
                    if key == "escape" && !composing {
                        if !translate_pair::close_picker(this, cx) {
                            this.cancel_translate_dialog(window, cx);
                        }
                        cx.stop_propagation();
                    }
                }))
                .child(
                    dialog::dialog_box(&theme)
                        .debug_selector(|| "translate-dialog-box".into())
                        .w(box_width)
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .child(i18n.text(Key::TranslateDialogTitle)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(i18n.text(Key::TranslateDialogFrom))
                                .child(from_button)
                                .child(i18n.text(Key::TranslateDialogTo))
                                .child(into_button),
                        )
                        .child(i18n.text(Key::TranslateDialogOriginal))
                        .child(dialog.pair.source.clone())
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
                                        .child(i18n.text(Key::TranslateDialogTranslation))
                                        .when_some(status, |d, (status, color)| {
                                            d.child(
                                                div()
                                                    .id("translate-dialog-status")
                                                    .debug_selector(|| {
                                                        "translate-dialog-status".into()
                                                    })
                                                    .min_w_0()
                                                    .text_color(color)
                                                    .child(status),
                                            )
                                        }),
                                )
                                .child(again),
                        )
                        .child(dialog.pair.translated.clone())
                        .when_some(dialog.pair.error.clone(), |d, error| {
                            d.child(div().text_color(theme.warning).child(error))
                        })
                        // The pair sits at the right edge; the OS decides
                        // the order inside it (#1167).
                        .child(
                            div().flex().justify_end().child(
                                button_order::row(div().flex().gap_2())
                                    .child(confirm)
                                    .child(cancel),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}
