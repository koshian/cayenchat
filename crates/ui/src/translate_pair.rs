// SPDX-License-Identifier: GPL-3.0-only
//! The part "translate and send" (#1167) and the translation window (#1171)
//! share: an original and a translation field that follow each other, and the
//! two language choices.
//!
//! The translation follows the original: half a second after the last key in
//! the original, the running translation (if any) is cancelled and the new
//! original is translated; text pasted into the original is translated at
//! once. Once the translation has been edited by hand it is never replaced
//! silently: the automatic update stops, the view says so, and "Translate
//! again" (or a change of language) translates on request.
//!
//! What may start or finish a translation is decided by the pair's own state:
//! a result is applied only while the pair still waits for that very request
//! (its [`CancelToken`]); dropping the pair cancels the running one. The view
//! that owns a pair implements [`Host`], and the functions here take it so the
//! background tasks can reach it again.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cayenchat_model::display;
use cayenchat_translate::{
    CancelToken, Error, Language, MAX_INPUT_BYTES, ModelId, Request, Translator,
};
use gpui::{prelude::*, *};

use crate::dialog;
use crate::input::{Pasted, TextInput};
use crate::localization::{Key, Localizer};
use crate::theme::Theme;
use crate::translate_effect;
use crate::translation::Failure;

/// How long the original must stay unchanged before it is translated again.
pub(crate) const AUTO_UPDATE_DELAY: Duration = Duration::from_millis(500);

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

/// Which of the two language choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    From,
    Into,
}

/// A view that owns a [`TranslatePair`].
pub(crate) trait Host: Sized + 'static {
    /// The pair, while the view has one.
    fn pair(&mut self) -> Option<&mut TranslatePair>;
    /// The translator that runs the requests (the app's one, with its limits).
    fn translator(&mut self, cx: &mut Context<Self>) -> Option<Arc<Translator>>;
    /// The longest the update effects take (#1188), in milliseconds. 0 (the
    /// default) shows every change at once: only the translation window asks
    /// for the effects.
    fn animation_ms(&mut self, _cx: &mut Context<Self>) -> u32 {
        0
    }
}

/// The original's highlight after a text from outside (#1188). Drawn by the
/// view that owns the pair, while [`Highlight::active`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Highlight {
    /// A new one for each highlight, so the view restarts its fade.
    pub serial: usize,
    pub duration: Duration,
    /// The color it was started with (the OS accent, else the selection
    /// color), kept for the whole fade even if the accent changes meanwhile.
    pub color: Hsla,
    started: Instant,
}

/// The color a highlight starting now takes (#1202).
fn highlight_color(cx: &App) -> Hsla {
    crate::settings_theme::accent(cx).unwrap_or_else(|| crate::theme::current(cx).selected.into())
}

impl Highlight {
    pub(crate) fn active(&self) -> bool {
        self.started.elapsed() < self.duration
    }
}

pub(crate) struct TranslatePair {
    /// `None`: the model detects the language of the original.
    pub from: Option<Language>,
    /// `None`: Japanese and English switch (Japanese into English and the
    /// reverse), which is for those two languages only.
    pub into: Option<Language>,
    /// The model the requests name (#1189). Starts as the setting of the
    /// use the pair is for; a change here is this pair's only.
    pub model: ModelId,
    pub source: Entity<TextInput>,
    pub translated: Entity<TextInput>,
    /// The texts last seen in the fields, to tell a change of text from a
    /// caret move (both notify the field).
    seen_source: String,
    seen_translated: String,
    pub progress: Progress,
    /// The translation was edited by hand: it is not replaced until asked.
    pub manual: bool,
    /// The wait before an automatic update. Dropping it ends the wait.
    delay: Option<Task<()>>,
    pub error: Option<String>,
    /// The original was replaced from outside or by a paste (#1188).
    pub highlight: Option<Highlight>,
    highlights: usize,
    /// The effects of a text from outside that came before the system's
    /// reduced-motion setting was read (#1218): they start when it is, if
    /// the request is still the one shown. The text is the original then.
    /// Dropping it ends the wait.
    late_effects: Option<(Subscription, String)>,
    /// The language list that is open, with the entry it points at.
    picker: Option<(Side, usize)>,
    picker_scroll: ScrollHandle,
    /// Several lines are kept; otherwise everything is one line of text.
    multiline: bool,
    /// The translation window itself (not "translate and send"): a paste is
    /// translated at once (in the dialog it waits like typing, so Enter right
    /// after it still only brings the translation forward), and the
    /// translation field's copy and cut are locked while it holds no answer
    /// to the original (#1188). The dialog's field stays as before.
    standalone: bool,
    _subscriptions: [Subscription; 3],
}

#[cfg(test)]
pub(crate) fn press_picker_for_test<H: Host>(host: &mut H, side: Side, cx: &mut Context<H>) {
    press_picker(host, side, cx);
}

impl TranslatePair {
    #[cfg(test)]
    pub(crate) fn picker_open(&self) -> bool {
        self.picker.is_some()
    }

    /// A pair over the two fields. `source` holds the original already.
    pub(crate) fn new<H: Host>(
        source: Entity<TextInput>,
        translated: Entity<TextInput>,
        (from, into): (Option<Language>, Option<Language>),
        model: ModelId,
        multiline: bool,
        standalone: bool,
        cx: &mut Context<H>,
    ) -> Self {
        let subscriptions = [
            cx.observe(&source, |this, _, cx| source_edited(this, cx)),
            cx.observe(&translated, |this, _, cx| translation_edited(this, cx)),
            cx.subscribe(&source, |this, _, _: &Pasted, cx| pasted(this, cx)),
        ];
        let seen_source = source.read(cx).text().to_owned();
        Self {
            from,
            into,
            model,
            source,
            translated,
            seen_source,
            seen_translated: String::new(),
            progress: Progress::Idle,
            manual: false,
            delay: None,
            error: None,
            highlight: None,
            highlights: 0,
            late_effects: None,
            picker: None,
            picker_scroll: ScrollHandle::new(),
            multiline,
            standalone,
            _subscriptions: subscriptions,
        }
    }

    /// Every input, for the composition check.
    pub(crate) fn inputs(&self) -> impl Iterator<Item = &Entity<TextInput>> {
        [&self.source, &self.translated].into_iter()
    }

    /// Cancels the running translation, if any.
    pub(crate) fn cancel_running(&mut self) {
        self.late_effects = None;
        if let Progress::Running(token) = &self.progress {
            token.cancel();
        }
    }

    /// Sets the progress and, in the translation window, with it whether the
    /// translation field may be copied from: not while it holds the answer to
    /// an older original (awaited or failed), whether or not a mask is drawn.
    pub(crate) fn set_progress(&mut self, progress: Progress, cx: &mut App) {
        let locked = self.standalone && !matches!(progress, Progress::Idle);
        self.progress = progress;
        self.translated
            .update(cx, |translated, _| translated.set_copy_locked(locked));
    }

    /// Cancels everything that is on its way (the running translation and the
    /// wait before one), leaving the fields as they are.
    pub(crate) fn stop(&mut self, cx: &mut App) {
        self.cancel_running();
        self.delay = None;
        if matches!(self.progress, Progress::Running(_) | Progress::Waiting) {
            self.set_progress(Progress::Idle, cx);
        }
    }

    /// The text as the model gets it.
    fn request_text(&self, text: &str) -> String {
        if self.multiline {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            one_plain_line(text)
        }
    }

    /// The text as the translation field shows it: the one display gate (no
    /// formatting codes, no bidirectional controls to disguise the text),
    /// line by line where lines are kept.
    fn shown(&self, text: &str) -> String {
        if self.multiline {
            shown_lines(text)
        } else {
            display::shown_line(&one_plain_line(text), None)
        }
    }

    /// The text of the status line, if there is something to say.
    pub(crate) fn status(&self) -> Option<(Key, StatusKind)> {
        match &self.progress {
            Progress::Waiting | Progress::Running(_) => {
                Some((Key::TranslateDialogPending, StatusKind::Quiet))
            }
            Progress::Failed(failure) => Some((failure.text_key(), StatusKind::Warning)),
            Progress::Idle if self.manual => Some((Key::TranslateDialogManual, StatusKind::Quiet)),
            Progress::Idle => None,
        }
    }
}

impl Drop for TranslatePair {
    fn drop(&mut self) {
        self.cancel_running();
    }
}

/// How the status line is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatusKind {
    Quiet,
    Warning,
}

/// A model's answer or an original as one line of plain text: no formatting
/// codes and no line breaks (an IRC message is one line).
pub(crate) fn one_plain_line(text: &str) -> String {
    display::strip_formatting(text)
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A model's answer with its line breaks kept: each line goes through the
/// display gate on its own, and the empty lines at both ends go.
fn shown_lines(text: &str) -> String {
    let plain = display::strip_formatting(text);
    let lines: Vec<String> = plain
        .lines()
        .map(|line| display::shown_line(line, None))
        .collect();
    let start = lines.iter().position(|line| !line.is_empty());
    let end = lines.iter().rposition(|line| !line.is_empty());
    match (start, end) {
        (Some(start), Some(end)) => lines[start..=end].join("\n"),
        _ => String::new(),
    }
}

/// The text of the original changed (not only the caret): the translation
/// follows after the delay, unless it was edited by hand.
fn source_edited<H: Host>(host: &mut H, cx: &mut Context<H>) {
    let Some(pair) = host.pair() else {
        return;
    };
    let text = pair.source.read(cx).text().to_owned();
    if text == pair.seen_source {
        return;
    }
    pair.seen_source = text;
    pair.error = None;
    if pair.manual {
        // Kept as the user left it; "Translate again" replaces it.
        cx.notify();
        return;
    }
    pair.cancel_running();
    pair.set_progress(Progress::Waiting, cx);
    pair.delay = Some(cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(AUTO_UPDATE_DELAY).await;
            let again = this.update(cx, |this, cx| auto_update_due(this, cx));
            if !again.unwrap_or(false) {
                break;
            }
        }
    }));
    cx.notify();
}

/// Text was pasted into the original: no wait. The whole original as it is
/// now is translated, and the older translation and the timer are dropped.
/// What is still being converted by an input method, or a translation the
/// user edited, is left to the ordinary rules.
fn pasted<H: Host>(host: &mut H, cx: &mut Context<H>) {
    let Some(pair) = host.pair() else {
        return;
    };
    if !pair.standalone || pair.source.read(cx).is_composing() {
        return;
    }
    // Whether the field's change was seen already or not, it is now: the
    // late notification must not start a wait that cancels this request.
    pair.seen_source = pair.source.read(cx).text().to_owned();
    pair.delay = None;
    // No highlight: the eye is on the window already.
    let Some(pair) = host.pair() else {
        return;
    };
    if pair.manual {
        // The translation stays as the user left it.
        pair.error = None;
        cx.notify();
        return;
    }
    run(host, cx);
}

/// The translation was edited by hand: it is the user's now.
fn translation_edited<H: Host>(host: &mut H, cx: &mut Context<H>) {
    let Some(pair) = host.pair() else {
        return;
    };
    let text = pair.translated.read(cx).text().to_owned();
    if text == pair.seen_translated {
        return;
    }
    pair.seen_translated = text;
    pair.error = None;
    pair.manual = true;
    // A result still on its way would replace what was just typed.
    pair.cancel_running();
    pair.delay = None;
    pair.set_progress(Progress::Idle, cx);
    cx.notify();
}

/// The delay after the last key ran out. Returns whether to wait again (the
/// original still holds uncommitted input-method text).
fn auto_update_due<H: Host>(host: &mut H, cx: &mut Context<H>) -> bool {
    let Some(pair) = host.pair() else {
        return false;
    };
    if !matches!(pair.progress, Progress::Waiting) {
        return false;
    }
    if pair.source.read(cx).is_composing() {
        return true;
    }
    run(host, cx);
    false
}

/// Translates the original now: cancels what runs, then asks again.
pub(crate) fn run<H: Host>(host: &mut H, cx: &mut Context<H>) {
    let animation_ms = effect_ms(host, cx);
    let Some(pair) = host.pair() else {
        return;
    };
    pair.cancel_running();
    pair.error = None;
    let text = pair.request_text(pair.source.read(cx).text());
    let (from, into, model) = (pair.from, pair.into, pair.model);
    let token = CancelToken::new();
    if text.len() > MAX_INPUT_BYTES {
        // Over the limit however it would be handled: never copied over.
        pair.set_progress(Progress::Running(token.clone()), cx);
        finished(host, &token, Err(Error::BadInput), cx);
        return;
    }
    if text.trim().is_empty() || (from.is_some() && from == into) {
        // Nothing to translate, or already in that language.
        pair.set_progress(Progress::Idle, cx);
        clear_effect(pair, cx);
        set_translation(host, &text, cx);
        return;
    }
    pair.set_progress(Progress::Running(token.clone()), cx);
    // The translation field shows the mask from now until the result is
    // there; the request is not held back for it.
    if animation_ms > 0 {
        let mask = translate_effect::mask(&text);
        pair.translated
            .update(cx, |translated, cx| translated.show_mask(&mask, cx));
    } else {
        clear_effect(pair, cx);
    }
    let Some(translator) = host.translator(cx) else {
        finished(host, &token, Err(Error::NoModel), cx);
        return;
    };
    let (done, result) = futures_channel::oneshot::channel();
    let request = Request {
        text,
        source: from,
        target: into,
        model: Some(model),
    };
    let submitted = translator.submit(request, token.clone(), move |result| {
        let _ = done.send(result);
    });
    if let Err(error) = submitted {
        finished(host, &token, Err(error), cx);
        return;
    }
    cx.spawn(async move |this, cx| {
        // A dropped sender means the worker is gone without an answer.
        let result = result
            .await
            .unwrap_or_else(|_| Err(Error::Engine("the worker stopped".into())));
        let _ = this.update(cx, |this, cx| finished(this, &token, result, cx));
    })
    .detach();
    cx.notify();
}

/// The longest the update effects take now: 0 when the host asks for none or
/// the system asks for less motion (or has not yet said).
fn effect_ms<H: Host>(host: &mut H, cx: &mut Context<H>) -> u32 {
    if cx.reduce_motion() || !crate::settings_theme::reduce_motion_settled(cx) {
        0
    } else {
        host.animation_ms(cx)
    }
}

/// Ends the effect on the translation field: it draws its own text.
fn clear_effect<H: 'static>(pair: &TranslatePair, cx: &mut Context<H>) {
    pair.translated
        .update(cx, |translated, cx| translated.clear_overlay(cx));
}

/// Highlights the original (#1188): a text came from outside.
fn flash_source<H: Host>(host: &mut H, cx: &mut Context<H>) {
    let duration = translate_effect::highlight_duration(effect_ms(host, cx));
    let color = highlight_color(cx);
    let Some(pair) = host.pair() else {
        return;
    };
    pair.highlight = None;
    if !duration.is_zero() {
        pair.highlights += 1;
        pair.highlight = Some(Highlight {
            serial: pair.highlights,
            duration,
            color,
            started: Instant::now(),
        });
    }
    cx.notify();
}

/// Puts `text` into the translation field without counting as an edit by
/// hand.
fn set_translation<H: Host>(host: &mut H, text: &str, cx: &mut Context<H>) {
    let Some(pair) = host.pair() else {
        return;
    };
    let text = pair.shown(text);
    pair.seen_translated = text.clone();
    pair.manual = false;
    pair.translated
        .update(cx, |translated, cx| translated.set_text(&text, cx));
    cx.notify();
}

fn finished<H: Host>(
    host: &mut H,
    token: &CancelToken,
    result: Result<String, Error>,
    cx: &mut Context<H>,
) {
    let Some(pair) = host.pair() else {
        return;
    };
    // Only the request the pair still waits for counts: an older one was
    // cancelled when the original or a language changed.
    if !matches!(&pair.progress, Progress::Running(waiting) if waiting.same(token)) {
        return;
    }
    match result {
        Ok(text) => {
            pair.set_progress(Progress::Idle, cx);
            set_translation(host, &text, cx);
            // From the first grapheme, at once: the result is in the field
            // already, only what is drawn is replaced step by step.
            let animation_ms = effect_ms(host, cx);
            if let Some(pair) = host.pair() {
                pair.translated.update(cx, |translated, cx| {
                    translated.replace_mask(animation_ms, cx)
                });
            }
        }
        Err(error) => {
            if let Error::Engine(detail) = &error {
                log::warn!("translation failed: {detail}");
            }
            let progress = match Failure::of(&error) {
                Some(failure) => Progress::Failed(failure),
                None => Progress::Idle,
            };
            pair.set_progress(progress, cx);
            // No mask is left behind; the field shows what it held.
            pair.late_effects = None;
            clear_effect(pair, cx);
            cx.notify();
        }
    }
}

/// Puts a text that came from outside (#1179, `cayenslate --panel`) into the
/// original with its languages and model and translates it now, replacing
/// whatever the fields held.
pub(crate) fn load<H: Host>(
    host: &mut H,
    text: &str,
    from: Option<Language>,
    into: Option<Language>,
    model: ModelId,
    cx: &mut Context<H>,
) {
    let Some(pair) = host.pair() else {
        return;
    };
    pair.from = from;
    pair.into = into;
    pair.model = model;
    pair.manual = false;
    pair.delay = None;
    // What another program sends is not trusted to display: control
    // characters, formatting codes and bidirectional controls go through the
    // same gate as the translation. The replacement is one edit, so what was
    // typed here before can be brought back with undo.
    let text = pair.shown(text);
    pair.source
        .update(cx, |source, cx| source.replace_text(&text, cx));
    // The field's notification is not an edit by the user: no wait is
    // started that would cancel this request.
    pair.seen_source = pair.source.read(cx).text().to_owned();
    flash_source(host, cx);
    run(host, cx);
    await_late_effects(host, cx);
}

/// A text from outside that came before the reduced-motion setting was read
/// shows its effects when it is, if nothing has replaced it since: no later
/// request (`run` drops the wait), no edit of either field, no failure.
fn await_late_effects<H: Host>(host: &mut H, cx: &mut Context<H>) {
    let Some(pair) = host.pair() else {
        return;
    };
    let Some(subscription) = crate::settings_theme::when_reduce_motion_settled(cx, |host, cx| {
        let Some(pair) = host.pair() else {
            return;
        };
        let Some((_, armed)) = pair.late_effects.take() else {
            return;
        };
        if pair.manual || pair.seen_source != armed || matches!(pair.progress, Progress::Failed(_))
        {
            return;
        }
        start_late_effects(host, cx);
    }) else {
        return;
    };
    let armed = pair.seen_source.clone();
    pair.late_effects = Some((subscription, armed));
}

/// The effects `load` could not show: the highlight, and the mask over the
/// request still running or, when its result is in, the replacement of it.
pub(crate) fn start_late_effects<H: Host>(host: &mut H, cx: &mut Context<H>) {
    let animation_ms = effect_ms(host, cx);
    if animation_ms == 0 {
        return;
    }
    flash_source(host, cx);
    let Some(pair) = host.pair() else {
        return;
    };
    let text = pair.request_text(pair.source.read(cx).text());
    if text.trim().is_empty() || pair.from.is_some() && pair.from == pair.into {
        return;
    }
    let running = matches!(pair.progress, Progress::Running(_));
    let mask = translate_effect::mask(&text);
    pair.translated.update(cx, |translated, cx| {
        translated.show_mask(&mask, cx);
        if !running {
            translated.replace_mask(animation_ms, cx);
        }
    });
}

/// Ends the wait of an automatic update and translates now (Enter in the
/// original).
pub(crate) fn bring_forward<H: Host>(host: &mut H, cx: &mut Context<H>) {
    if let Some(pair) = host.pair() {
        pair.delay = None;
    }
    run(host, cx);
}

/// "Translate again": now, replacing a translation edited by hand.
pub(crate) fn again<H: Host>(host: &mut H, cx: &mut Context<H>) {
    let Some(pair) = host.pair() else {
        return;
    };
    pair.manual = false;
    pair.delay = None;
    run(host, cx);
}

/// A new language for `side`: the translation is made again (this is an
/// explicit request, so a hand-edited one is replaced).
pub(crate) fn set_language<H: Host>(
    host: &mut H,
    side: Side,
    language: Option<Language>,
    cx: &mut Context<H>,
) {
    let Some(pair) = host.pair() else {
        return;
    };
    match side {
        Side::From => pair.from = language,
        Side::Into => {
            pair.into = language;
            // The automatic target allows no source language.
            if language.is_none() {
                pair.from = None;
            }
        }
    }
    pair.picker = None;
    again(host, cx);
}

/// A new model: the translation is made again with it, like a change of
/// language (an explicit request, so a hand-edited translation is replaced).
/// Nothing but this pair changes.
pub(crate) fn set_model<H: Host>(host: &mut H, model: ModelId, cx: &mut Context<H>) {
    let Some(pair) = host.pair() else {
        return;
    };
    if pair.model == model {
        return;
    }
    pair.model = model;
    pair.picker = None;
    again(host, cx);
}

/// The two languages after "swap", or `None` when swapping would mean
/// guessing one: an automatic side has no language to move to the other
/// side, and the automatic target takes no source language.
pub(crate) fn swapped(
    from: Option<Language>,
    into: Option<Language>,
) -> Option<(Option<Language>, Option<Language>)> {
    Some((Some(into?), Some(from?)))
}

/// Swaps the languages only. The original is kept as the user wrote it (a
/// translation, edited by hand or not, never replaces it) and is translated
/// with the swapped languages.
pub(crate) fn swap<H: Host>(host: &mut H, cx: &mut Context<H>) {
    let Some(pair) = host.pair() else {
        return;
    };
    let Some((from, into)) = swapped(pair.from, pair.into) else {
        return;
    };
    pair.from = from;
    pair.into = into;
    pair.picker = None;
    again(host, cx);
}

// ---- the language choice ----

/// The entries of a language list: the automatic one, then every language.
/// While the target is automatic (Japanese/English switching) the original
/// can only be detected, as the model's template allows no source language
/// with it.
fn choices(side: Side, into: Option<Language>) -> impl Iterator<Item = Option<Language>> {
    let all = if side == Side::From && into.is_none() {
        0
    } else {
        Language::ALL.len()
    };
    std::iter::once(None).chain(Language::ALL.into_iter().take(all).map(Some))
}

fn choice_at(side: Side, into: Option<Language>, index: usize) -> Option<Language> {
    choices(side, into).nth(index).flatten()
}

fn index_of(side: Side, into: Option<Language>, choice: Option<Language>) -> usize {
    choices(side, into)
        .position(|entry| entry == choice)
        .unwrap_or(0)
}

/// The language of the user's OS locale, which a translation window starts
/// with as its target; English when the locale is unknown or not one the
/// model has.
pub(crate) fn system_language() -> Language {
    // Tests do not depend on the machine they run on.
    #[cfg(test)]
    return Language::English;
    #[cfg(not(test))]
    sys_locale::get_locale()
        .and_then(|tag| Language::from_locale(&tag))
        .unwrap_or(Language::English)
}

/// The text of a language, or of the automatic entry of `side`.
pub(crate) fn choice_text(i18n: &Localizer, side: Side, choice: Option<Language>) -> String {
    i18n.text(match (choice, side) {
        (Some(language), _) => language_key(language),
        (None, Side::From) => Key::TranslationLangAutoDetect,
        (None, Side::Into) => Key::TranslationLangAutoJaEn,
    })
}

pub(crate) fn language_key(language: Language) -> Key {
    use Language as L;
    match language {
        L::Japanese => Key::TranslationLangJa,
        L::English => Key::TranslationLangEn,
        L::ChineseSimplified => Key::TranslationLangZhHans,
        L::ChineseTraditional => Key::TranslationLangZhHant,
        L::Korean => Key::TranslationLangKo,
        L::Arabic => Key::TranslationLangAr,
        L::Azerbaijani => Key::TranslationLangAz,
        L::Belarusian => Key::TranslationLangBe,
        L::Bulgarian => Key::TranslationLangBg,
        L::Bengali => Key::TranslationLangBn,
        L::Catalan => Key::TranslationLangCa,
        L::Cebuano => Key::TranslationLangCeb,
        L::German => Key::TranslationLangDe,
        L::Spanish => Key::TranslationLangEs,
        L::Estonian => Key::TranslationLangEt,
        L::Basque => Key::TranslationLangEu,
        L::Persian => Key::TranslationLangFa,
        L::French => Key::TranslationLangFr,
        L::Gujarati => Key::TranslationLangGu,
        L::Hebrew => Key::TranslationLangHe,
        L::Hindi => Key::TranslationLangHi,
        L::Croatian => Key::TranslationLangHr,
        L::Hungarian => Key::TranslationLangHu,
        L::Armenian => Key::TranslationLangHy,
        L::Indonesian => Key::TranslationLangId,
        L::Italian => Key::TranslationLangIt,
        L::Javanese => Key::TranslationLangJv,
        L::Georgian => Key::TranslationLangKa,
        L::Kazakh => Key::TranslationLangKk,
        L::Khmer => Key::TranslationLangKm,
        L::Lithuanian => Key::TranslationLangLt,
        L::Latvian => Key::TranslationLangLv,
        L::Malayalam => Key::TranslationLangMl,
        L::Marathi => Key::TranslationLangMr,
        L::Malay => Key::TranslationLangMs,
        L::Burmese => Key::TranslationLangMy,
        L::Nepali => Key::TranslationLangNe,
        L::Dutch => Key::TranslationLangNl,
        L::Punjabi => Key::TranslationLangPa,
        L::Polish => Key::TranslationLangPl,
        L::Russian => Key::TranslationLangRu,
        L::Sinhala => Key::TranslationLangSi,
        L::Slovak => Key::TranslationLangSk,
        L::Slovenian => Key::TranslationLangSl,
        L::Serbian => Key::TranslationLangSr,
        L::Swahili => Key::TranslationLangSw,
        L::Tamil => Key::TranslationLangTa,
        L::Telugu => Key::TranslationLangTe,
        L::Thai => Key::TranslationLangTh,
        L::Tagalog => Key::TranslationLangTl,
        L::Urdu => Key::TranslationLangUr,
        L::Uzbek => Key::TranslationLangUz,
        L::Vietnamese => Key::TranslationLangVi,
    }
}

/// The button of a language list: pressing it opens the list, or takes the
/// entry the list points at.
pub(crate) fn language_button<H: Host>(
    id: &'static str,
    side: Side,
    pair: &TranslatePair,
    focus: &FocusHandle,
    i18n: &Localizer,
    theme: &Theme,
    cx: &mut Context<H>,
) -> Div {
    let choice = match side {
        Side::From => pair.from,
        Side::Into => pair.into,
    };
    let button = dialog::cancel_button(
        id,
        format!("{} ▾", choice_text(i18n, side, choice)),
        focus,
        theme,
        move |this: &mut H, _, cx| press_picker(this, side, cx),
        cx,
    );
    let open = pair.picker.filter(|(open, _)| *open == side);
    let list = open.map(|(_, at)| {
        let mut rows = div()
            .id((id, 1usize))
            .debug_selector(move || format!("{id}-list"))
            .absolute()
            .top(px(30.))
            .left_0()
            .w(px(240.))
            .max_h(px(260.))
            .overflow_y_scroll()
            .track_scroll(&pair.picker_scroll)
            .occlude()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .flex()
            .flex_col();
        for (index, entry) in choices(side, pair.into).enumerate() {
            let hover = theme.hover_strong;
            rows = rows.child(
                div()
                    .id(("language", index))
                    .px_2()
                    .py_0p5()
                    .cursor_pointer()
                    .when(index == at, |row| row.bg(theme.selected))
                    .hover(move |row| row.bg(hover))
                    .child(choice_text(i18n, side, entry))
                    .on_click(cx.listener(move |this: &mut H, _, _, cx| {
                        set_language(this, side, entry, cx);
                    })),
            );
        }
        deferred(rows).with_priority(1)
    });
    div().relative().child(button).children(list)
}

/// A press of a language button: it opens its list at the current language,
/// and pressed again it takes the entry the list points at.
fn press_picker<H: Host>(host: &mut H, side: Side, cx: &mut Context<H>) {
    let Some(pair) = host.pair() else {
        return;
    };
    let into = pair.into;
    match pair.picker {
        Some((open, at)) if open == side => set_language(host, side, choice_at(side, into, at), cx),
        _ => {
            let current = match side {
                Side::From => pair.from,
                Side::Into => pair.into,
            };
            let at = index_of(side, pair.into, current);
            pair.picker = Some((side, at));
            pair.picker_scroll.scroll_to_item(at);
            cx.notify();
        }
    }
}

/// Closes an open language list. Returns whether there was one.
pub(crate) fn close_picker<H: Host>(host: &mut H, cx: &mut Context<H>) -> bool {
    let Some(pair) = host.pair() else {
        return false;
    };
    let was_open = pair.picker.take().is_some();
    if was_open {
        cx.notify();
    }
    was_open
}

/// Up and Down move through an open language list. Returns whether the key
/// was taken.
pub(crate) fn picker_key<H: Host>(host: &mut H, key: &str, cx: &mut Context<H>) -> bool {
    let Some(pair) = host.pair() else {
        return false;
    };
    let Some((side, at)) = pair.picker else {
        return false;
    };
    let last = choices(side, pair.into).count() - 1;
    let at = match key {
        "up" => at.saturating_sub(1),
        "down" => (at + 1).min(last),
        "pageup" => at.saturating_sub(8),
        "pagedown" => (at + 8).min(last),
        "home" => 0,
        "end" => last,
        _ => return false,
    };
    pair.picker = Some((side, at));
    pair.picker_scroll.scroll_to_item(at);
    cx.notify();
    true
}

#[cfg(test)]
mod tests {
    // Named imports: `super::*` would bring in `gpui::test`, which shadows
    // the `#[test]` attribute.
    use super::{
        Side, choice_at, choices, index_of, language_key, one_plain_line, shown_lines, swapped,
    };
    use cayenchat_translate::Language;

    #[test]
    fn every_language_has_a_name_in_both_catalogs() {
        // `language_key` is exhaustive; this checks the texts exist.
        for language in Language::ALL {
            let key = language_key(language);
            for catalog in [
                include_str!("../../../locales/en.json"),
                include_str!("../../../locales/ja.json"),
            ] {
                assert!(
                    catalog.contains(&format!("\"{}\":", key.as_str())),
                    "{key:?}"
                );
            }
        }
    }

    #[test]
    fn swapping_never_guesses_a_language() {
        use Language::{English, French, Japanese};
        assert_eq!(
            swapped(Some(Japanese), Some(French)),
            Some((Some(French), Some(Japanese)))
        );
        // An automatic side has no language to move over, and the automatic
        // target takes no source language.
        assert_eq!(swapped(None, Some(English)), None);
        assert_eq!(swapped(Some(French), None), None);
        assert_eq!(swapped(None, None), None);
    }

    #[test]
    fn lines_are_kept_and_made_safe_one_by_one() {
        assert_eq!(shown_lines("\n a\u{202E}b \n\n c\n"), "a\u{200B}b\n\nc");
        assert_eq!(shown_lines("\u{2}bold\u{2}"), "bold");
        assert_eq!(shown_lines(" \n "), "");
        assert_eq!(one_plain_line("a\n\n b\r\nc"), "a b c");
    }

    #[test]
    fn the_list_starts_with_the_automatic_entry() {
        let (from, into) = (Side::From, Some(Language::German));
        assert_eq!(choice_at(from, into, 0), None);
        assert_eq!(choice_at(from, into, 1), Some(Language::Japanese));
        assert_eq!(index_of(from, into, Some(Language::English)), 2);
        assert_eq!(choices(from, into).count(), 54);
        assert_eq!(choices(Side::Into, None).count(), 54);
    }

    #[test]
    fn an_automatic_target_leaves_only_detection_as_the_source() {
        // The official template refuses a source language with it.
        assert_eq!(choices(Side::From, None).count(), 1);
    }
}
