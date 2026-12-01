// SPDX-License-Identifier: GPL-3.0-only
//! Translating a received message on request (#1162, experimental).
//!
//! [`Translations`] is the window's whole state for it and knows nothing of
//! GPUI: which message has a translation, whether it is running, shown or
//! failed. A translation belongs to its message (the conversation and the
//! message's sequence, which is never reused) and lives only while the window
//! does; it is never written to the log, sent, or searched.
//!
//! What starts, stops and replaces a request is decided here, by the message
//! it belongs to. A request that comes back is applied only to the entry that
//! still waits for that very request (its [`CancelToken`]), so a result of a
//! translation that was cancelled, pressed again or removed is dropped.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use cayenchat_app::Selection;
use cayenchat_model::{ConversationId, display};
use cayenchat_storage::{Experimental, TranslationTarget};
use cayenchat_translate::model::ModelStore;
use cayenchat_translate::{CancelToken, Error, Language, Request, Translator};
use gpui::{prelude::*, *};

use crate::ChatWindow;
use crate::copy_helper;
use crate::localization::Key as TextKey;
use crate::theme::Theme;
use crate::tooltip::TextTooltip;

/// The group of a message row: its button shows while the row is hovered.
pub(crate) const ROW_GROUP: &str = "message-row";

/// The width reserved at the right end of a row for the button.
const BUTTON_WIDTH: f32 = 30.;

/// How far the log's scrollbar strip reaches into a row's right end: the
/// strip is `TRACK_WIDTH` wide and the frame's side padding is `FRAME_X`
/// (#1172 moves the strip to the pane's edge, so only the difference is left).
/// The button stays this far from the row's right end, clear of the strip.
const SCROLLBAR_OVERLAP: f32 = crate::scrollbar::TRACK_WIDTH - crate::channel_look::FRAME_X;

/// Translations kept at once. A bounded log drops old messages; this bounds
/// what is kept for them.
pub(crate) const MAX_ENTRIES: usize = 200;

/// The message a translation belongs to.
pub(crate) type Key = (ConversationId, u64);

/// Why there is no translation, in the terms the window shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// Too many translations are waiting.
    Busy,
    /// The message is too long to translate.
    TooLong,
    /// The model file is missing.
    NoModel,
    /// This build has no engine.
    Unavailable,
    /// Loading the model or generating failed.
    Engine,
}

impl Failure {
    pub(crate) fn of(error: &Error) -> Option<Self> {
        match error {
            Error::Cancelled => None,
            Error::Busy => Some(Self::Busy),
            Error::BadInput => Some(Self::TooLong),
            Error::NoModel => Some(Self::NoModel),
            Error::Unavailable => Some(Self::Unavailable),
            Error::Engine(_) => Some(Self::Engine),
        }
    }

    /// The localization key of the text shown in the row.
    pub(crate) fn text_key(self) -> TextKey {
        match self {
            Self::Busy => TextKey::TranslationErrorBusy,
            Self::TooLong => TextKey::TranslationErrorTooLong,
            Self::NoModel => TextKey::TranslationErrorNoModel,
            Self::Unavailable => TextKey::TranslationErrorUnavailable,
            Self::Engine => TextKey::TranslationErrorEngine,
        }
    }
}

enum State {
    Pending(CancelToken),
    Done(String),
    Failed(Failure),
}

struct Entry {
    state: State,
    /// Done translations toggle; the others are always shown.
    shown: bool,
}

/// What a row shows under its message.
pub(crate) enum View<'a> {
    Pending,
    Text(&'a str),
    Failed(Failure),
}

/// What pressing the button did.
#[derive(Debug)]
pub(crate) enum Pressed {
    /// Translate: the caller submits the request with this token.
    Start(CancelToken),
    /// A running translation was cancelled and removed.
    Cancelled,
    /// A finished translation was shown or hidden.
    Toggled,
}

pub(crate) struct Translations {
    enabled: bool,
    /// The engine is in this build and the model file is there.
    ready: bool,
    target: Language,
    /// The languages "translate and send" opens with (#1167): what the user
    /// writes in, and what it is translated into.
    send_from: Language,
    send_into: Language,
    translator: Option<Arc<Translator>>,
    /// The longest the translation window's update effects take (#1188).
    animation_ms: u32,
    entries: HashMap<Key, Entry>,
    /// Oldest first, for the bound.
    order: VecDeque<Key>,
}

impl Translations {
    pub(crate) fn new() -> Self {
        Self {
            enabled: false,
            ready: false,
            target: Language::Japanese,
            send_from: Language::Japanese,
            send_into: Language::English,
            translator: None,
            animation_ms: cayenchat_storage::TRANSLATE_ANIMATION_DEFAULT_MS,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub(crate) fn animation_ms(&self) -> u32 {
        self.animation_ms
    }

    pub(crate) fn set_animation_ms(&mut self, ms: u32) {
        self.animation_ms = ms;
    }

    /// Whether the experimental translation is switched on, whether or not
    /// the model is there (the translation window is offered then, and says
    /// what is missing).
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Whether the button and the menu item are offered.
    pub(crate) fn ready(&self) -> bool {
        self.enabled && self.ready
    }

    /// The switch on and the model there, as a headless test cannot set up.
    #[cfg(test)]
    pub(crate) fn force_ready(&mut self) {
        self.enabled = true;
        self.ready = true;
    }

    pub(crate) fn target(&self) -> Language {
        self.target
    }

    pub(crate) fn set_target(&mut self, target: Language) {
        self.target = target;
    }

    /// The languages the "translate and send" dialog opens with.
    pub(crate) fn send_languages(&self) -> (Language, Language) {
        (self.send_from, self.send_into)
    }

    pub(crate) fn set_send_languages(&mut self, from: Language, into: Language) {
        self.send_from = from;
        self.send_into = into;
    }

    /// Answers with `translator` instead of loading the model.
    #[cfg(test)]
    pub(crate) fn use_translator(&mut self, translator: Translator) {
        self.translator = Some(Arc::new(translator));
    }

    /// Applies the switch. Turning it off cancels everything, forgets the
    /// translations and releases the model. Returns the messages whose rows
    /// changed.
    pub(crate) fn set_enabled(&mut self, enabled: bool) -> Vec<Key> {
        if self.enabled == enabled {
            return Vec::new();
        }
        self.enabled = enabled;
        if enabled {
            return Vec::new();
        }
        self.clear()
    }

    /// Notes whether the model file is there; losing it ends the running
    /// translations too. Returns the messages whose rows changed.
    pub(crate) fn set_model_installed(&mut self, installed: bool) -> Vec<Key> {
        let ready = installed && cayenchat_translate::engine_available();
        if self.ready == ready {
            return Vec::new();
        }
        self.ready = ready;
        if ready {
            return Vec::new();
        }
        self.clear()
    }

    fn clear(&mut self) -> Vec<Key> {
        // Dropping the translator tells what still waits in it and ends the
        // thread, which frees the model once the running request stops.
        self.translator = None;
        self.order.clear();
        let mut changed = Vec::new();
        for (key, entry) in self.entries.drain() {
            if let State::Pending(token) = &entry.state {
                token.cancel();
            }
            changed.push(key);
        }
        changed
    }

    /// The translator, made on first use.
    pub(crate) fn translator(
        &mut self,
        store: impl FnOnce() -> Option<ModelStore>,
    ) -> Option<Arc<Translator>> {
        if self.translator.is_none() {
            self.translator = Some(Arc::new(Translator::new(store()?)));
        }
        self.translator.clone()
    }

    /// What the row of `key` shows, if anything.
    pub(crate) fn view(&self, key: Key) -> Option<View<'_>> {
        let entry = self.entries.get(&key)?;
        match &entry.state {
            State::Pending(_) => Some(View::Pending),
            State::Done(_) if !entry.shown => None,
            State::Done(text) => Some(View::Text(text)),
            State::Failed(failure) => Some(View::Failed(*failure)),
        }
    }

    /// The button or menu item of the message `key`. The messages whose rows
    /// changed (the entry, and the oldest one when the bound was reached) are
    /// added to `changed`.
    pub(crate) fn press(&mut self, key: Key, changed: &mut Vec<Key>) -> Pressed {
        changed.push(key);
        match self.entries.get_mut(&key).map(|entry| &mut entry.state) {
            Some(State::Pending(token)) => {
                token.cancel();
                self.forget(key);
                Pressed::Cancelled
            }
            Some(State::Done(_)) => {
                let entry = self.entries.get_mut(&key).expect("looked up above");
                entry.shown = !entry.shown;
                Pressed::Toggled
            }
            // A failure is retried.
            Some(State::Failed(_)) => Pressed::Start(self.start(key)),
            None => {
                while self.entries.len() >= MAX_ENTRIES {
                    let Some(oldest) = self.order.front().copied() else {
                        break;
                    };
                    self.remove(oldest);
                    changed.push(oldest);
                }
                Pressed::Start(self.start(key))
            }
        }
    }

    fn start(&mut self, key: Key) -> CancelToken {
        let token = CancelToken::new();
        let entry = Entry {
            state: State::Pending(token.clone()),
            shown: true,
        };
        if self.entries.insert(key, entry).is_none() {
            self.order.push_back(key);
        }
        token
    }

    fn forget(&mut self, key: Key) {
        self.entries.remove(&key);
        self.order.retain(|kept| *kept != key);
    }

    /// Removes the translation of `key` (the × of the row), cancelling it if
    /// it runs. Returns whether there was one.
    pub(crate) fn remove(&mut self, key: Key) -> bool {
        let Some(entry) = self.entries.get(&key) else {
            return false;
        };
        if let State::Pending(token) = &entry.state {
            token.cancel();
        }
        self.forget(key);
        true
    }

    /// Applies the result of the request made with `token`. Only the entry
    /// that still waits for that request takes it; anything else (cancelled,
    /// pressed again, removed) is dropped. Returns whether the row changed.
    pub(crate) fn finish(
        &mut self,
        key: Key,
        token: &CancelToken,
        result: Result<String, Error>,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(&key) else {
            return false;
        };
        let State::Pending(waiting) = &entry.state else {
            return false;
        };
        if !waiting.same(token) {
            return false;
        }
        match result {
            Ok(text) => {
                entry.state = State::Done(text);
                entry.shown = true;
            }
            Err(error) => match Failure::of(&error) {
                Some(failure) => entry.state = State::Failed(failure),
                None => self.forget(key),
            },
        }
        true
    }

    /// Ends the translations of conversations that are gone. Returns nothing
    /// to redraw: their rows are gone with them.
    pub(crate) fn forget_conversations(&mut self, removed: &[ConversationId]) {
        let keys: Vec<Key> = self
            .entries
            .keys()
            .filter(|(id, _)| removed.contains(id))
            .copied()
            .collect();
        for key in keys {
            self.remove(key);
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The longest translation drawn, in characters (the text is cut by the
/// display gate, [`display::shown_line`]).
const SHOWN_LIMIT: usize = 1000;

impl ChatWindow {
    pub(crate) fn translation_store() -> Option<ModelStore> {
        cayenchat_storage::translation_model_directory()
            .ok()
            .map(ModelStore::new)
    }

    /// Applies the switch and the target of the saved settings, and notes
    /// whether the model file is there.
    pub(crate) fn apply_translation_settings(
        &mut self,
        settings: &Experimental,
        cx: &mut Context<Self>,
    ) {
        let mut changed = self.translation.set_enabled(settings.translation);
        let language = |target| match target {
            TranslationTarget::Japanese => Language::Japanese,
            TranslationTarget::English => Language::English,
        };
        self.translation
            .set_target(language(settings.translation_target));
        self.translation.set_send_languages(
            language(settings.translate_send_source),
            language(settings.translate_send_target),
        );
        self.translation.set_animation_ms(settings.animation_ms());
        changed.extend(self.refresh_translation_model());
        // The View menu offers the translation window only while it is on.
        self.refresh_menus(cx);
        self.sync_translate_ipc(cx);
        // Only while the translation is on: the helper hands text to the
        // door that is open only then.
        let key = copy_helper::effective_key(settings.copy_helper_key.as_deref());
        if !self.translation.enabled() || !settings.copy_helper {
            self.copy_helper = None;
        } else if self.copy_helper.as_ref().map(copy_helper::Helper::key) != Some(key) {
            // Not running, or waiting for another key: a new one.
            self.copy_helper = None;
            self.copy_helper = copy_helper::Helper::start(key);
        }
        if !self.translation.enabled() {
            self.close_translate_panel(cx);
        } else if !self.translation.ready() {
            self.stop_translate_panel(cx);
        }
        if !self.translation.ready() {
            // Turned off or the model gone: the dialog's translation is too.
            self.translate_dialog = None;
        }
        self.redraw_translations(&changed, cx);
    }

    /// The model file was downloaded or deleted in the settings window.
    pub(crate) fn translation_model_changed(&mut self, cx: &mut Context<Self>) {
        let changed = self.refresh_translation_model();
        self.redraw_translations(&changed, cx);
        // The buttons appear or go.
        cx.notify();
    }

    fn refresh_translation_model(&mut self) -> Vec<Key> {
        let installed = Self::translation_store().is_some_and(|store| store.is_installed());
        self.translation.set_model_installed(installed)
    }

    /// Redraws the rows of `keys`: the row's height changed, so the one the
    /// list measured is forgotten.
    fn redraw_translations(&mut self, keys: &[Key], cx: &mut Context<Self>) {
        for &(id, sequence) in keys {
            if let Some(list) = self.channel_log_lists.get_mut(&Selection::Channel(id)) {
                list.invalidate(sequence);
            }
        }
        if !keys.is_empty() {
            cx.notify();
        }
    }

    /// Whether a message row offers translation.
    pub(crate) fn translatable(&self, message: &cayenchat_model::Message) -> bool {
        self.translation.ready() && !message.activity
    }

    /// The button or the menu item of a message: translate it, cancel the
    /// running translation, or show and hide the finished one.
    pub(crate) fn press_translation(
        &mut self,
        id: ConversationId,
        sequence: u64,
        cx: &mut Context<Self>,
    ) {
        if !self.translation.ready() {
            return;
        }
        let Some(text) = self
            .state
            .conversation(id)
            .and_then(|conversation| {
                conversation
                    .messages
                    .iter()
                    .find(|message| message.sequence == sequence && !message.activity)
            })
            // The model reads the words, not the colors.
            .map(|message| display::strip_formatting(&message.text))
        else {
            return;
        };
        let key = (id, sequence);
        let mut changed = Vec::new();
        if let Pressed::Start(token) = self.translation.press(key, &mut changed) {
            self.start_translation(key, text, token, cx);
        }
        self.redraw_translations(&changed, cx);
    }

    fn start_translation(
        &mut self,
        key: Key,
        text: String,
        token: CancelToken,
        cx: &mut Context<Self>,
    ) {
        let target = self.translation.target();
        let Some(translator) = self.translation.translator(Self::translation_store) else {
            self.translation_finished(key, &token, Err(Error::NoModel), cx);
            return;
        };
        let (done, result) = futures_channel::oneshot::channel();
        let request = Request {
            text,
            source: None,
            target: Some(target),
        };
        let submitted = translator.submit(request, token.clone(), move |result| {
            let _ = done.send(result);
        });
        if let Err(error) = submitted {
            self.translation_finished(key, &token, Err(error), cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            // A dropped sender means the worker is gone without an answer.
            let result = result
                .await
                .unwrap_or_else(|_| Err(Error::Engine("the worker stopped".into())));
            let _ = this.update(cx, |this, cx| {
                this.translation_finished(key, &token, result, cx)
            });
        })
        .detach();
    }

    fn translation_finished(
        &mut self,
        key: Key,
        token: &CancelToken,
        result: Result<String, Error>,
        cx: &mut Context<Self>,
    ) {
        if let Err(Error::Engine(detail)) = &result {
            log::warn!("translation failed: {detail}");
        }
        if self.translation.finish(key, token, result) {
            self.redraw_translations(&[key], cx);
        }
    }

    /// The cross of a translated row.
    fn remove_translation(&mut self, key: Key, cx: &mut Context<Self>) {
        if self.translation.remove(key) {
            self.redraw_translations(&[key], cx);
        }
    }

    /// The right gutter of a row: the button, visible only while the pointer
    /// is on the row (`group_hover` of the row's `message-row` group, drawn
    /// without any state change). It is always as wide, so it never covers
    /// the text.
    pub(crate) fn translation_button(
        &self,
        id: ConversationId,
        sequence: u64,
        index: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        // The gutter has no height of its own, so the button never makes a
        // one-line row taller.
        div()
            .relative()
            .flex_shrink_0()
            .w(px(BUTTON_WIDTH))
            .h(px(0.))
            .child(
                div()
                    .id(("translate-button", index))
                    .debug_selector(move || format!("translate-button-{index}"))
                    .absolute()
                    .top_0()
                    .right(px(SCROLLBAR_OVERLAP))
                    .whitespace_nowrap()
                    .p(px(3.))
                    .invisible()
                    .group_hover(ROW_GROUP, |style| style.visible())
                    .border_1()
                    .border_color(theme.separator)
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.hover_strong))
                    // Lucide `languages` (assets/icons/ui/README.md).
                    .child(
                        svg()
                            .path("icons/ui/languages.svg")
                            .size(px(14.))
                            .text_color(theme.text_secondary),
                    )
                    .tooltip({
                        let label: SharedString = self.i18n.text(TextKey::TranslateButton).into();
                        move |_, cx| cx.new(|_| TextTooltip(label.clone())).into()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.press_translation(id, sequence, cx);
                        cx.stop_propagation();
                    })),
            )
    }

    /// The translation under a row, if it has one.
    pub(crate) fn translation_row(
        &self,
        id: ConversationId,
        sequence: u64,
        index: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let key = (id, sequence);
        let (text, color) = match self.translation.view(key)? {
            View::Pending => (self.i18n.text(TextKey::TranslationPending), theme.time),
            View::Text(text) => (
                display::shown_line(&display::strip_formatting(text), Some(SHOWN_LIMIT)),
                theme.time,
            ),
            View::Failed(failure) => (self.i18n.text(failure.text_key()), theme.warning),
        };
        Some(
            div()
                .id(("translation", index))
                .w_full()
                .flex()
                .items_start()
                .gap_1()
                .pl_2()
                .text_xs()
                .text_color(color)
                .child("└")
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    div()
                        .id(("translation-close", index))
                        .flex_shrink_0()
                        .px_1()
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.hover_strong))
                        .child("×")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_translation(key, cx);
                            cx.stop_propagation();
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it would bring GPUI's `test` attribute in.
    use super::{Failure, Key, MAX_ENTRIES, Pressed, Translations, View};
    use cayenchat_model::ConversationId;
    use cayenchat_translate::{CancelToken, Error};

    fn key(sequence: u64) -> Key {
        (ConversationId(1), sequence)
    }

    fn started(translations: &mut Translations, key: Key) -> CancelToken {
        match translations.press(key, &mut Vec::new()) {
            Pressed::Start(token) => token,
            other => panic!("expected a start, got {other:?}"),
        }
    }

    #[test]
    fn a_result_is_shown_and_pressing_again_toggles_it() {
        let mut t = Translations::new();
        let token = started(&mut t, key(1));
        assert!(matches!(t.view(key(1)), Some(View::Pending)));
        assert!(t.finish(key(1), &token, Ok("出ました".into())));
        assert!(matches!(t.view(key(1)), Some(View::Text("出ました"))));
        assert!(matches!(t.press(key(1), &mut Vec::new()), Pressed::Toggled));
        assert!(t.view(key(1)).is_none());
        assert!(matches!(t.press(key(1), &mut Vec::new()), Pressed::Toggled));
        assert!(matches!(t.view(key(1)), Some(View::Text(_))));
    }

    #[test]
    fn pressing_a_running_translation_cancels_it_and_a_late_result_is_dropped() {
        let mut t = Translations::new();
        let token = started(&mut t, key(1));
        assert!(matches!(
            t.press(key(1), &mut Vec::new()),
            Pressed::Cancelled
        ));
        assert!(token.is_cancelled());
        assert!(t.view(key(1)).is_none());
        assert!(!t.finish(key(1), &token, Ok("late".into())));
        // Pressed again, the old request's result still does not apply.
        let second = started(&mut t, key(1));
        assert!(!t.finish(key(1), &token, Ok("late".into())));
        assert!(matches!(t.view(key(1)), Some(View::Pending)));
        assert!(t.finish(key(1), &second, Ok("new".into())));
    }

    #[test]
    fn the_cross_removes_and_cancels() {
        let mut t = Translations::new();
        let token = started(&mut t, key(1));
        assert!(t.remove(key(1)));
        assert!(token.is_cancelled());
        assert!(!t.remove(key(1)));
        assert_eq!(t.len(), 0);
    }

    #[test]
    fn a_failure_is_shown_and_pressing_retries() {
        let mut t = Translations::new();
        let token = started(&mut t, key(1));
        assert!(t.finish(key(1), &token, Err(Error::Busy)));
        assert!(matches!(t.view(key(1)), Some(View::Failed(Failure::Busy))));
        let retry = started(&mut t, key(1));
        assert!(!retry.same(&token));
        assert!(t.finish(key(1), &retry, Err(Error::Cancelled)));
        assert!(t.view(key(1)).is_none());
    }

    #[test]
    fn closed_conversations_cancel_their_translations() {
        let mut t = Translations::new();
        let a = started(&mut t, (ConversationId(1), 1));
        let b = started(&mut t, (ConversationId(2), 2));
        t.forget_conversations(&[ConversationId(1)]);
        assert!(a.is_cancelled());
        assert!(!b.is_cancelled());
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn the_bound_drops_the_oldest_and_reports_its_row() {
        let mut t = Translations::new();
        for sequence in 0..MAX_ENTRIES as u64 {
            started(&mut t, key(sequence));
        }
        let mut changed = Vec::new();
        let first = t.press(key(1000), &mut changed);
        assert!(matches!(first, Pressed::Start(_)));
        assert_eq!(t.len(), MAX_ENTRIES);
        assert!(t.view(key(0)).is_none());
        assert!(changed.contains(&key(0)) && changed.contains(&key(1000)));
    }

    #[test]
    fn turning_it_off_cancels_everything() {
        let mut t = Translations::new();
        t.set_enabled(true);
        let token = started(&mut t, key(1));
        let changed = t.set_enabled(false);
        assert!(token.is_cancelled());
        assert_eq!(changed, vec![key(1)]);
        assert_eq!(t.len(), 0);
    }
}
