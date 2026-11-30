// SPDX-License-Identifier: GPL-3.0-only
//! "Translate and send" (#1167, experimental): the key opens a dialog with the
//! draft as the original and its translation, and "Send" sends the
//! translation to the conversation as an ordinary message.
//!
//! The draft is not touched while the dialog is open. Cancel and Escape put
//! the original (as edited in the dialog) back into it; a send clears it.
//!
//! The translation follows the original: half a second after the last key in
//! the original, the running translation (if any) is cancelled and the new
//! original is translated. Once the translation has been edited by hand it is
//! never replaced silently: the automatic update stops, the dialog says so,
//! and "Translate again" (or a change of language) translates on request.
//!
//! What may start or finish a translation is decided by the dialog's own
//! state: a result is applied only while the dialog still waits for that very
//! request (its [`CancelToken`]); the dialog's end cancels the running one.

use std::time::Duration;

use cayenchat_model::display;
use cayenchat_translate::{CancelToken, Error, Language, Request};
use gpui::{prelude::*, *};

use crate::localization::Key;
use crate::translation::Failure;
use crate::{
    ChatWindow, FocusNextField, FocusPreviousField, Selection, TranslateAndSend, button_order,
    dialog, input::TextInput, theme,
};

/// How long the original must stay unchanged before it is translated again.
pub(crate) const AUTO_UPDATE_DELAY: Duration = Duration::from_millis(500);

const BOX_WIDTH: Pixels = px(560.);

/// What the translation field shows the state of.
#[derive(Clone, Debug)]
pub(crate) enum Progress {
    /// The translation is what it was asked to be (or was edited by hand).
    Idle,
    /// The original changed; the translation starts after the delay.
    Waiting,
    /// A translation of the original is running.
    Running(CancelToken),
    /// The last translation failed.
    Failed(Failure),
}

pub(crate) struct TranslateDialog {
    selection: Selection,
    network: cayenchat_model::NetworkId,
    from: Language,
    into: Language,
    source: Entity<TextInput>,
    translated: Entity<TextInput>,
    /// The texts last seen in the fields, to tell a change of text from a
    /// caret move (both notify the field).
    seen_source: String,
    seen_translated: String,
    progress: Progress,
    /// The translation was edited by hand: it is not replaced until asked.
    manual: bool,
    /// The wait before an automatic update. Dropping it ends the wait.
    delay: Option<Task<()>>,
    error: Option<String>,
    from_button: FocusHandle,
    into_button: FocusHandle,
    again: FocusHandle,
    cancel: FocusHandle,
    confirm: FocusHandle,
    previous: Option<FocusHandle>,
    focus_pending: bool,
    _observers: [Subscription; 2],
}

impl TranslateDialog {
    pub(crate) fn network(&self) -> cayenchat_model::NetworkId {
        self.network
    }

    /// Every input of the dialog, for the composition check.
    pub(crate) fn inputs(&self) -> impl Iterator<Item = &Entity<TextInput>> {
        [&self.source, &self.translated].into_iter()
    }

    fn cancel_running(&mut self) {
        if let Progress::Running(token) = &self.progress {
            token.cancel();
        }
    }

    #[cfg(test)]
    pub(crate) fn source(&self) -> &Entity<TextInput> {
        &self.source
    }

    #[cfg(test)]
    pub(crate) fn translated(&self) -> &Entity<TextInput> {
        &self.translated
    }

    #[cfg(test)]
    pub(crate) fn progress(&self) -> &Progress {
        &self.progress
    }

    #[cfg(test)]
    pub(crate) fn manual(&self) -> bool {
        self.manual
    }

    #[cfg(test)]
    pub(crate) fn languages(&self) -> (Language, Language) {
        (self.from, self.into)
    }

    #[cfg(test)]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

impl Drop for TranslateDialog {
    fn drop(&mut self) {
        self.cancel_running();
    }
}

/// The language after `current` in the list the dialog offers.
fn next_language(current: Language) -> Language {
    let all = Language::ALL;
    let at = all.iter().position(|language| *language == current);
    all[at.map_or(0, |at| (at + 1) % all.len())]
}

fn language_key(language: Language) -> Key {
    match language {
        Language::Japanese => Key::TranslationLangJa,
        Language::English => Key::TranslationLangEn,
    }
}

/// A model's answer as one line of plain text: no formatting codes and no
/// line breaks (an IRC message is one line).
fn one_plain_line(text: &str) -> String {
    display::strip_formatting(text)
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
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
        if !self.translation.ready() || self.dialog_open() {
            return;
        }
        let selection = self.state.selection();
        let Selection::Channel(id) = selection else {
            return;
        };
        let Some(input) = self.inputs.get(&selection).cloned() else {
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
        let observers = [
            cx.observe(&source, |this, _, cx| this.translate_source_edited(cx)),
            cx.observe(&translated, |this, _, cx| {
                this.translate_translation_edited(cx)
            }),
        ];
        self.server_menu = None;
        self.member_menu = None;
        self.channel_menu = None;
        self.log_menu = None;
        self.translate_dialog = Some(TranslateDialog {
            selection,
            network,
            from,
            into,
            source,
            translated,
            seen_source: text,
            seen_translated: String::new(),
            progress: Progress::Idle,
            manual: false,
            delay: None,
            error: None,
            from_button: cx.focus_handle().tab_stop(true),
            into_button: cx.focus_handle().tab_stop(true),
            again: cx.focus_handle().tab_stop(true),
            cancel: cx.focus_handle().tab_stop(true),
            confirm: cx.focus_handle().tab_stop(true),
            previous: window.focused(cx),
            focus_pending: true,
            _observers: observers,
        });
        self.run_dialog_translation(cx);
        cx.notify();
    }

    /// The text of the original changed (not only the caret): the translation
    /// follows after the delay, unless it was edited by hand.
    fn translate_source_edited(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.translate_dialog.as_mut() else {
            return;
        };
        let text = dialog.source.read(cx).text().to_owned();
        if text == dialog.seen_source {
            return;
        }
        dialog.seen_source = text;
        dialog.error = None;
        if dialog.manual {
            // Kept as the user left it; "Translate again" replaces it.
            cx.notify();
            return;
        }
        dialog.cancel_running();
        dialog.progress = Progress::Waiting;
        dialog.delay = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTO_UPDATE_DELAY).await;
                let again = this.update(cx, |this, cx| this.auto_update_due(cx));
                if !again.unwrap_or(false) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// The translation was edited by hand: it is the user's now.
    fn translate_translation_edited(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.translate_dialog.as_mut() else {
            return;
        };
        let text = dialog.translated.read(cx).text().to_owned();
        if text == dialog.seen_translated {
            return;
        }
        dialog.seen_translated = text;
        dialog.error = None;
        dialog.manual = true;
        // A result still on its way would replace what was just typed.
        dialog.cancel_running();
        dialog.delay = None;
        dialog.progress = Progress::Idle;
        cx.notify();
    }

    /// The delay after the last key ran out. Returns whether to wait again
    /// (the original still holds uncommitted input-method text).
    fn auto_update_due(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(dialog) = self.translate_dialog.as_ref() else {
            return false;
        };
        if !matches!(dialog.progress, Progress::Waiting) {
            return false;
        }
        if dialog.source.read(cx).is_composing() {
            return true;
        }
        self.run_dialog_translation(cx);
        false
    }

    /// Translates the original now: cancels what runs, then asks again.
    fn run_dialog_translation(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.translate_dialog.as_mut() else {
            return;
        };
        dialog.cancel_running();
        dialog.error = None;
        let text = one_plain_line(dialog.source.read(cx).text());
        let (from, into) = (dialog.from, dialog.into);
        if text.is_empty() || from == into {
            // Nothing to translate, or already in that language.
            dialog.progress = Progress::Idle;
            self.set_dialog_translation(&text, cx);
            return;
        }
        let token = CancelToken::new();
        dialog.progress = Progress::Running(token.clone());
        let Some(translator) = self.translation.translator(Self::translation_store) else {
            self.dialog_translation_finished(&token, Err(Error::NoModel), cx);
            return;
        };
        let (done, result) = futures_channel::oneshot::channel();
        let request = Request {
            text,
            source: Some(from),
            target: into,
        };
        let submitted = translator.submit(request, token.clone(), move |result| {
            let _ = done.send(result);
        });
        if let Err(error) = submitted {
            self.dialog_translation_finished(&token, Err(error), cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            // A dropped sender means the worker is gone without an answer.
            let result = result
                .await
                .unwrap_or_else(|_| Err(Error::Engine("the worker stopped".into())));
            let _ = this.update(cx, |this, cx| {
                this.dialog_translation_finished(&token, result, cx)
            });
        })
        .detach();
        cx.notify();
    }

    /// Puts `text` into the translation field without counting as an edit by
    /// hand.
    fn set_dialog_translation(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(dialog) = self.translate_dialog.as_mut() else {
            return;
        };
        // The one display gate: the text is shown (and sent) as the user sees
        // it, with no bidirectional controls to disguise it.
        let text = display::shown_line(text, None);
        dialog.seen_translated = text.clone();
        dialog.manual = false;
        dialog
            .translated
            .update(cx, |translated, cx| translated.set_text(&text, cx));
        cx.notify();
    }

    fn dialog_translation_finished(
        &mut self,
        token: &CancelToken,
        result: Result<String, Error>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.translate_dialog.as_mut() else {
            return;
        };
        // Only the request the dialog still waits for counts: an older one
        // was cancelled when the original or the language changed.
        if !matches!(&dialog.progress, Progress::Running(waiting) if waiting.same(token)) {
            return;
        }
        match result {
            Ok(text) => {
                dialog.progress = Progress::Idle;
                self.set_dialog_translation(&one_plain_line(&text), cx);
            }
            Err(error) => {
                if let Error::Engine(detail) = &error {
                    log::warn!("translation failed: {detail}");
                }
                dialog.progress = match Failure::of(&error) {
                    Some(failure) => Progress::Failed(failure),
                    None => Progress::Idle,
                };
                cx.notify();
            }
        }
    }

    /// A language button: the next language, and the translation is made
    /// again (this is an explicit request, so a hand-edited one is replaced).
    pub(crate) fn cycle_dialog_language(&mut self, source_side: bool, cx: &mut Context<Self>) {
        let Some(dialog) = self.translate_dialog.as_mut() else {
            return;
        };
        if source_side {
            dialog.from = next_language(dialog.from);
        } else {
            dialog.into = next_language(dialog.into);
        }
        self.translate_dialog_again(cx);
    }

    /// "Translate again": now, replacing a translation edited by hand.
    pub(crate) fn translate_dialog_again(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.translate_dialog.as_mut() else {
            return;
        };
        dialog.manual = false;
        dialog.delay = None;
        self.run_dialog_translation(cx);
    }

    /// Escape and Cancel: nothing is sent, the original goes back to the
    /// draft.
    pub(crate) fn cancel_translate_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.translate_dialog.as_ref() else {
            return;
        };
        let text = dialog.source.read(cx).text().to_owned();
        if let Some(input) = self.inputs.get(&dialog.selection) {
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
        if matches!(dialog.progress, Progress::Waiting)
            && dialog.source.focus_handle(cx).is_focused(window)
        {
            dialog.delay = None;
            self.run_dialog_translation(cx);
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
        if !matches!(dialog.progress, Progress::Idle) {
            return;
        }
        let text = dialog.translated.read(cx).text().trim().to_owned();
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
                dialog.error = Some(error);
            }
            cx.notify();
            return;
        }
        match self.send_text(&text, false, window, cx) {
            Ok(()) => {
                if let Some(input) = self.inputs.get(&selection) {
                    input.update(cx, |input, cx| input.clear_after_send(cx));
                }
                self.close_translate_dialog(window, cx);
            }
            Err(error) => {
                if let Some(dialog) = self.translate_dialog.as_mut() {
                    dialog.error = Some(error);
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
            dialog.source.focus_handle(cx),
            dialog.translated.focus_handle(cx),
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
            let source = dialog.source.focus_handle(cx);
            window.focus(&source, cx);
        }
        let theme = theme::current(cx);
        let dialog = self.translate_dialog.as_ref()?;
        let i18n = &self.i18n;
        let box_width = dialog::box_width(BOX_WIDTH, window);
        let can_send = matches!(dialog.progress, Progress::Idle);
        let (status, status_color) = match &dialog.progress {
            Progress::Waiting | Progress::Running(_) => {
                (Some(i18n.text(Key::TranslateDialogPending)), theme.time)
            }
            Progress::Failed(failure) => (Some(i18n.text(failure.text_key())), theme.warning),
            Progress::Idle if dialog.manual => {
                (Some(i18n.text(Key::TranslateDialogManual)), theme.time)
            }
            Progress::Idle => (None, theme.time),
        };
        let from_button = dialog::cancel_button(
            "translate-dialog-from",
            format!("{} ▾", i18n.text(language_key(dialog.from))),
            &dialog.from_button,
            &theme,
            |this, _, cx| this.cycle_dialog_language(true, cx),
            cx,
        );
        let into_button = dialog::cancel_button(
            "translate-dialog-into",
            format!("{} ▾", i18n.text(language_key(dialog.into))),
            &dialog.into_button,
            &theme,
            |this, _, cx| this.cycle_dialog_language(false, cx),
            cx,
        );
        let again = dialog::cancel_button(
            "translate-dialog-again",
            i18n.text(Key::TranslateDialogRetranslate),
            &dialog.again,
            &theme,
            |this, _, cx| this.translate_dialog_again(cx),
            cx,
        );
        let confirm = dialog::confirm_button(
            "translate-dialog-send",
            i18n.text(Key::TranslateDialogSend),
            &dialog.confirm,
            &theme,
            |this, window, cx| this.confirm_translate_dialog(window, cx),
            cx,
        )
        .when(!can_send, |button| button.opacity(0.5));
        let cancel = dialog::cancel_button(
            "translate-dialog-cancel",
            i18n.text(Key::Cancel),
            &dialog.cancel,
            &theme,
            |this, window, cx| this.cancel_translate_dialog(window, cx),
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
                    // Escape ends an input-method conversion first.
                    let composing = this
                        .translate_dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.inputs().any(|i| i.read(cx).is_composing()));
                    if event.keystroke.key == "escape" && !composing {
                        this.cancel_translate_dialog(window, cx);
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
                        .child(dialog.source.clone())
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
                                        .child(i18n.text(Key::TranslateDialogTranslation))
                                        .when_some(status, |d, status| {
                                            d.child(
                                                div()
                                                    .id("translate-dialog-status")
                                                    .text_color(status_color)
                                                    .child(status),
                                            )
                                        }),
                                )
                                .child(again),
                        )
                        .child(dialog.translated.clone())
                        .when_some(dialog.error.clone(), |d, error| {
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
