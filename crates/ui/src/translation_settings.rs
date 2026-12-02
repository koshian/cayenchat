// SPDX-License-Identifier: GPL-3.0-only
//! The translation rows of the Experimental tab (#1162): the switch, the
//! PLaMo Community License, and the model's download and removal.
//!
//! Turning the switch on with no model asks first: the license is shown and
//! only "accept" starts the download from the publisher. The switch is on
//! while the model is being fetched. Cancelling, failing or removing a model
//! leaves the switch and the other models alone: only the uses of that model
//! wait for it, and the default model can always be chosen again (#1189).

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use cayenchat_translate::download::{self, DownloadError, Phase, Progress};
use cayenchat_translate::model::{LICENSE_URL_EN, LICENSE_URL_JA, ModelStore};
use cayenchat_translate::{CancelToken, ModelId, engine_available};
use futures_util::StreamExt;
use gpui::{prelude::*, *};
use gpui_component::setting::{NumberFieldOptions, SettingField, SettingItem};

use crate::{
    SettingsWindow,
    localization::Key,
    settings_kit::{EnglishSearch as _, element_item, field_item},
    settings_theme,
    translation::{model_id, model_key},
};

/// Frames the page may take to scroll to a question that was just opened.
const CONSENT_REVEAL_FRAMES: u8 = 40;

/// Frames the question or row may stay where it is before the page counts as
/// having stopped.
const REVEAL_STALLED_FRAMES: u8 = 4;

/// How long the question takes to fade in.
const CONSENT_FADE_MS: u64 = 150;

/// What a model is doing.
pub(crate) enum Model {
    Idle,
    Downloading {
        progress: Progress,
        cancel: CancelToken,
    },
    /// The last download failed; "download" tries again and continues from
    /// what is there.
    Failed(String),
}

/// One model of the four: its file and what is being done to it. Each is
/// independent, so a download, a failure or a removal of one never touches
/// another (#1189).
pub(crate) struct Entry {
    pub(crate) state: Model,
    installed: bool,
    /// A partial file may be there (an interrupted or failed download).
    partial: bool,
}

/// The license is shown for one model and waits for the answer.
#[derive(Clone, Copy)]
pub(crate) struct Consent {
    pub(crate) model: ModelId,
    /// The question came from the switch (accepting turns it on) rather than
    /// from a model's own button.
    switch: bool,
}

pub(crate) struct TranslationSettings {
    entries: [Entry; 4],
    pub(crate) consent: Option<Consent>,
    /// Where the question was last painted (below its model's row), and the
    /// frames still allowed to scroll it into view (#1217).
    consent_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    consent_reveal: u8,
    consent_seen: Option<Bounds<Pixels>>,
    reveal_stalled: u8,
    reveal_waiting_for_bounds: bool,
    /// Where each model's row was last painted, and the row that the page is
    /// to show after its question was accepted (its progress is there).
    row_bounds: Rc<Cell<[Option<Bounds<Pixels>>; 4]>>,
    reveal_row: Option<ModelId>,
    /// A declined question while it folds away: its model and its height.
    /// It cannot be answered any more.
    consent_closing: Option<(Consent, Pixels, u64)>,
    consent_close_generation: u64,
    /// The last change of the `cayenslate` link failed (macOS).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) command_failed: bool,
}

fn slot(model: ModelId) -> usize {
    ModelId::ALL
        .iter()
        .position(|&other| other == model)
        .expect("every model is listed")
}

impl TranslationSettings {
    pub(crate) fn new() -> Self {
        Self {
            entries: ModelId::ALL.map(|model| Entry {
                state: Model::Idle,
                installed: store(model).is_some_and(|store| store.is_installed()),
                partial: store(model).is_some_and(|store| store.partial_bytes() > 0),
            }),
            consent: None,
            consent_bounds: Rc::default(),
            consent_reveal: 0,
            consent_seen: None,
            reveal_stalled: 0,
            reveal_waiting_for_bounds: false,
            row_bounds: Rc::default(),
            reveal_row: None,
            consent_closing: None,
            consent_close_generation: 0,
            command_failed: false,
        }
    }

    pub(crate) fn entry(&self, model: ModelId) -> &Entry {
        &self.entries[slot(model)]
    }

    fn entry_mut(&mut self, model: ModelId) -> &mut Entry {
        &mut self.entries[slot(model)]
    }

    fn cancel_downloads(&self) {
        for entry in &self.entries {
            if let Model::Downloading { cancel, .. } = &entry.state {
                cancel.cancel();
            }
        }
    }
}

impl Drop for TranslationSettings {
    /// Closing the settings window stops the downloads (the partial files
    /// stay and are continued next time).
    fn drop(&mut self) {
        self.cancel_downloads();
    }
}

fn directory() -> Option<PathBuf> {
    cayenchat_storage::translation_model_directory().ok()
}

fn store(model: ModelId) -> Option<ModelStore> {
    directory().map(|directory| ModelStore::for_model(directory, model))
}

/// A file size as shown: megabytes, or gigabytes from 1 GB on (1 MB = 10^6
/// bytes, as on the model's download page).
fn size_text(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{:.0} MB", bytes as f64 / 1e6)
    }
}

/// The model's name as the lists show it.
fn model_name(i18n: &crate::localization::Localizer, model: ModelId) -> String {
    format!("PLaMo 3 Translate {}", i18n.text(model_key(model)))
}

impl SettingsWindow {
    /// Saves the switch and tells the chat window.
    fn set_translation(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.values.experimental.translation = on;
        self.feedback = None;
        self.autosave_now(None, cx);
        cx.notify();
    }

    /// The model that translates received messages, which the switch needs.
    fn default_translation_model(&self) -> ModelId {
        model_id(self.settings.values.experimental.translation_model)
    }

    pub(crate) fn toggle_translation(&mut self, cx: &mut Context<Self>) {
        let default = self.default_translation_model();
        if self.settings.values.experimental.translation {
            // Off stops the downloads in progress too.
            self.translation.cancel_downloads();
            self.translation.consent = None;
            self.set_translation(false, cx);
        } else if self.translation.entry(default).installed {
            self.set_translation(true, cx);
        } else {
            self.show_consent(
                Consent {
                    model: default,
                    switch: true,
                },
                cx,
            );
        }
    }

    /// Opens the question below its model's row (only one is open) and has
    /// the page scroll to it.
    fn show_consent(&mut self, consent: Consent, cx: &mut Context<Self>) {
        self.translation.consent = Some(consent);
        self.translation.consent_closing = None;
        self.translation.reveal_row = None;
        self.translation.consent_bounds.set(None);
        self.translation.consent_seen = None;
        self.translation.reveal_stalled = 0;
        self.translation.consent_reveal = CONSENT_REVEAL_FRAMES;
        self.translation.reveal_waiting_for_bounds = true;
        cx.notify();
    }

    /// Declines the question: it folds away (at once when the system asks
    /// for less motion) and cannot be answered while it does.
    fn decline_translation_license(&mut self, cx: &mut Context<Self>) {
        let Some(consent) = self.translation.consent.take() else {
            return;
        };
        self.fold_translation_license(consent, cx);
        cx.notify();
    }

    fn fold_translation_license(&mut self, consent: Consent, cx: &mut Context<Self>) {
        self.translation.consent_reveal = 0;
        let height = self.translation.consent_bounds.get().map(|b| b.size.height);
        if let Some(height) = height.filter(|_| !cx.reduce_motion()) {
            self.translation.consent_close_generation =
                self.translation.consent_close_generation.wrapping_add(1);
            let generation = self.translation.consent_close_generation;
            self.translation.consent_closing = Some((consent, height, generation));
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(CONSENT_FADE_MS))
                    .await;
                this.update(cx, |this, cx| {
                    if this
                        .translation
                        .consent_closing
                        .is_some_and(|(_, _, current)| current == generation)
                    {
                        this.translation.consent_closing = None;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// While the question is new, scrolls the page by the least that shows
    /// all of it, a part of the way each frame (at once when the system asks
    /// for less motion). The page paints the whole group, so the question
    /// has bounds as soon as it is drawn; a question already in view does
    /// not scroll the page.
    pub(crate) fn reveal_consent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.translation.consent_reveal == 0 {
            return;
        }
        // After an accepted question folded away, the row's place is only
        // known once the layout stopped changing.
        if self.translation.consent.is_none() && self.translation.consent_closing.is_some() {
            let mut rows = self.translation.row_bounds.get();
            if let Some(model) = self.translation.reveal_row {
                rows[slot(model)] = None;
                self.translation.row_bounds.set(rows);
            }
            self.translation.consent_seen = None;
            self.translation.reveal_stalled = 0;
            self.translation.reveal_waiting_for_bounds = true;
            Self::another_frame(window, cx);
            return;
        }
        // The question; after it was accepted, the row of its model.
        let bounds = match (self.translation.consent, self.translation.reveal_row) {
            (Some(_), _) => self.translation.consent_bounds.get(),
            (None, Some(model)) => self.translation.row_bounds.get()[slot(model)],
            (None, None) => {
                self.translation.consent_reveal = 0;
                return;
            }
        };
        let Some(bounds) = bounds else {
            if self.translation.reveal_waiting_for_bounds {
                self.translation.reveal_waiting_for_bounds = false;
                Self::another_frame(window, cx);
            } else {
                self.translation.consent_reveal = 0;
            }
            return;
        };
        self.translation.reveal_waiting_for_bounds = false;
        let Some(view) = self.kit_page_view() else {
            self.translation.consent_reveal = 0;
            return;
        };
        // A scroll step is dispatched a frame later, so bounds that did not
        // move yet are not the end: stop once they stayed put for a few frames
        // (the page reached its end).
        if self.translation.consent_seen == Some(bounds) {
            self.translation.reveal_stalled += 1;
            if self.translation.reveal_stalled >= REVEAL_STALLED_FRAMES {
                self.translation.consent_reveal = 0;
                return;
            }
            self.translation.consent_reveal = self.translation.consent_reveal.saturating_sub(1);
            if self.translation.consent_reveal > 0 {
                Self::another_frame(window, cx);
            }
            return;
        }
        self.translation.reveal_stalled = 0;
        // A question taller than the page shows its end, where the buttons are.
        let room = (view.size.height - px(16.)).max(px(0.));
        let target = if self.translation.consent.is_some() && bounds.size.height > room {
            Bounds::new(
                point(bounds.origin.x, bounds.bottom() - room),
                size(bounds.size.width, room),
            )
        } else {
            bounds
        };
        let delta = crate::focus_reveal::delta_to_reveal(view, target);
        if delta == px(0.) {
            self.translation.consent_reveal = 0;
            return;
        }
        self.translation.consent_reveal -= 1;
        if self.translation.consent_reveal > 0 {
            self.translation.consent_seen = Some(bounds);
            let step = if cx.reduce_motion() || delta.abs() <= px(8.) {
                delta
            } else {
                delta * 0.3
            };
            Self::scroll_kit_page(view, step, window, cx);
            Self::another_frame(window, cx);
        }
    }

    fn accept_translation_license(&mut self, consent: Consent, cx: &mut Context<Self>) {
        if !self
            .translation
            .consent
            .is_some_and(|shown| shown.model == consent.model && shown.switch == consent.switch)
        {
            return;
        }
        self.translation.consent = None;
        self.fold_translation_license(consent, cx);
        // The page then shows the progress of that row, not what the folded
        // question leaves below it.
        self.translation.reveal_row = Some(consent.model);
        let mut rows = self.translation.row_bounds.get();
        rows[slot(consent.model)] = None;
        self.translation.row_bounds.set(rows);
        self.translation.consent_seen = None;
        self.translation.reveal_stalled = 0;
        self.translation.consent_reveal = CONSENT_REVEAL_FRAMES;
        self.translation.reveal_waiting_for_bounds = true;
        if consent.switch {
            self.set_translation(true, cx);
        }
        self.start_model_download(consent.model, cx);
    }

    fn start_model_download(&mut self, model: ModelId, cx: &mut Context<Self>) {
        let Some(store) = store(model) else {
            self.translation.entry_mut(model).state =
                Model::Failed(self.i18n.text(Key::TranslationModelNoDirectory));
            cx.notify();
            return;
        };
        if matches!(
            self.translation.entry(model).state,
            Model::Downloading { .. }
        ) {
            return;
        }
        let cancel = CancelToken::new();
        self.translation.entry_mut(model).state = Model::Downloading {
            progress: Progress {
                phase: Phase::Downloading,
                done: store.partial_bytes(),
                total: store.spec().bytes,
            },
            cancel: cancel.clone(),
        };
        cx.notify();
        let (progress_tx, mut progress_rx) = futures_channel::mpsc::unbounded();
        let token = cancel.clone();
        let work = cx.background_executor().spawn(async move {
            download::download(&store, &token, &mut |progress| {
                let _ = progress_tx.unbounded_send(progress);
            })
        });
        let progress_for = cancel.clone();
        cx.spawn(async move |this, cx| {
            // Ends when the download returns and drops its sender.
            while let Some(progress) = progress_rx.next().await {
                let updated = this.update(cx, |this, cx| {
                    // Only the download of this request is shown.
                    if let Model::Downloading {
                        progress: shown,
                        cancel: current,
                    } = &mut this.translation.entry_mut(model).state
                        && current.same(&progress_for)
                    {
                        *shown = progress;
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        let finished = cancel.clone();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.model_download_finished(model, &finished, result, cx)
            });
        })
        .detach();
    }

    fn model_download_finished(
        &mut self,
        model: ModelId,
        token: &CancelToken,
        result: Result<(), DownloadError>,
        cx: &mut Context<Self>,
    ) {
        // A download that was cancelled and started again is not this one.
        let current = matches!(
            &self.translation.entry(model).state,
            Model::Downloading { cancel, .. } if cancel.same(token)
        );
        if !current {
            return;
        }
        match result {
            Ok(()) => {
                let entry = self.translation.entry_mut(model);
                entry.state = Model::Idle;
                entry.installed = true;
            }
            Err(DownloadError::Cancelled) => {
                // What was fetched stays and is continued, or deleted.
                let entry = self.translation.entry_mut(model);
                entry.state = Model::Idle;
                entry.partial = true;
            }
            Err(error) => {
                self.translation.entry_mut(model).partial = true;
                log::warn!("translation model download failed: {error}");
                let text = match error {
                    DownloadError::Mismatch => self.i18n.text(Key::TranslationModelMismatch),
                    DownloadError::Io(_) => self.i18n.text(Key::TranslationModelIo),
                    _ => self.i18n.text(Key::TranslationModelNetwork),
                };
                self.translation.entry_mut(model).state = Model::Failed(text);
            }
        }
        let _ = self
            .owner
            .update(cx, |owner, _, cx| owner.translation_model_changed(cx));
        cx.notify();
    }

    fn remove_translation_model(&mut self, model: ModelId, cx: &mut Context<Self>) {
        if matches!(
            self.translation.entry(model).state,
            Model::Downloading { .. }
        ) {
            return;
        }
        // What uses the model stops and the loaded one is dropped first, so
        // the file is not in use when it goes (#1189). The thread drops it
        // later, and Windows cannot delete a mapped file, so the file goes
        // once the thread says it is done (#1201).
        let (released_tx, released_rx) = futures_channel::oneshot::channel::<()>();
        let _ = self.owner.update(cx, |owner, _, _| {
            owner.translation.release_then(model, move || {
                let _ = released_tx.send(());
            })
        });
        cx.spawn(async move |this, cx| {
            // An Err means the thread ended without answering: the model is gone too.
            let _ = released_rx.await;
            let _ = this.update(cx, |this, cx| this.remove_released_model(model, cx));
        })
        .detach();
    }

    fn remove_released_model(&mut self, model: ModelId, cx: &mut Context<Self>) {
        // A download started while the release was pending owns the files.
        if matches!(
            self.translation.entry(model).state,
            Model::Downloading { .. }
        ) {
            return;
        }
        if let Some(store) = store(model)
            && let Err(error) = store.remove()
        {
            log::warn!("translation model removal failed: {error}");
            self.translation.entry_mut(model).state =
                Model::Failed(self.i18n.text(Key::TranslationModelIo));
            cx.notify();
            return;
        }
        self.model_removed(model, cx);
    }

    /// The file of `model` is gone.
    fn model_removed(&mut self, model: ModelId, cx: &mut Context<Self>) {
        let entry = self.translation.entry_mut(model);
        entry.installed = false;
        entry.partial = false;
        entry.state = Model::Idle;
        // Only the uses of this model stop (the chat window sees to it); the
        // switch, the other models and the choices stay as they are.
        let _ = self
            .owner
            .update(cx, |owner, _, cx| owner.translation_model_changed(cx));
        cx.notify();
    }

    /// The rows of the translation group, in order.
    pub(crate) fn translation_items(&self, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        if !engine_available() {
            return vec![element_item(this, |this, _, cx| {
                div()
                    .text_color(settings_theme::palette(cx).text_secondary)
                    .child(this.i18n.text(Key::TranslationNoEngine))
                    .into_any_element()
            })];
        }
        let on = self.settings.values.experimental.translation;
        let toggle = this.clone();
        let switch = SettingItem::new(
            i18n.text(Key::TranslationSwitch),
            SettingField::switch(
                move |_| on,
                move |_, cx| {
                    let _ = toggle.update(cx, |this, cx| this.toggle_translation(cx));
                },
            ),
        )
        .english(&[
            &i18n.text(Key::TranslationSwitch),
            &i18n.text(Key::TranslationSwitchHint),
        ])
        .description(i18n.text(Key::TranslationSwitchHint));
        let mut items = vec![switch];
        items.extend(self.kit_table(crate::settings_items::EXPERIMENTAL_TRANSLATION, this));
        items.extend(self.kit_table(crate::settings_items::EXPERIMENTAL_TRANSLATE_SEND, this));
        items.extend(self.kit_table(crate::settings_items::EXPERIMENTAL_TRANSLATE_PANEL, this));
        // A model a use is set to and that is not downloaded: said right
        // here, with the way to get it.
        if on {
            for model in self.missing_selected_models() {
                items.push(element_item(this, move |this, _, cx| {
                    this.missing_model_notice(model, cx)
                }));
            }
        }
        // The shortcut that opens the translation window from another app
        // shows once the translation is on.
        if on {
            items.push(self.animation_item(this));
            items.extend(self.kit_table(crate::settings_items::EXPERIMENTAL_COPY_HELPER, this));
            if cfg!(any(target_os = "macos", target_os = "windows"))
                && self.settings.values.experimental.copy_helper
            {
                items.push(self.copy_key_item(this));
            }
        }
        // The models, one row each: file size, state and what can be done.
        items.push(element_item(this, |this, _, cx| {
            div()
                .text_color(settings_theme::palette(cx).text_secondary)
                .child(this.i18n.text(Key::TranslationModelHint))
                .into_any_element()
        }));
        for model in ModelId::ALL {
            items.push(field_item(
                this,
                model_name(i18n, model),
                size_text(model.spec().bytes),
                move |this, _, cx| this.model_row(model, cx),
            ));
            // The question is asked right below the row of its model.
            if let Some(consent) = self.translation.consent.filter(|c| c.model == model) {
                items.push(element_item(this, move |this, _, cx| {
                    this.license_panel(consent, None, true, cx)
                }));
            } else if let Some((consent, height, generation)) = self
                .translation
                .consent_closing
                .filter(|(c, _, _)| c.model == model)
            {
                items.push(element_item(this, move |this, _, cx| {
                    this.license_panel(consent, Some((height, generation)), false, cx)
                }));
            }
        }
        // The `cayenslate` link (#1179): macOS only, the other systems get
        // it from the package or a batch file.
        #[cfg(target_os = "macos")]
        items.push(field_item(
            this,
            i18n.text(Key::TranslationCommand),
            i18n.text(Key::TranslationCommandHint),
            |this, _, cx| this.command_row(cx),
        ));
        items
    }

    /// The longest time of the translation window's update effects (#1188).
    fn animation_item(&self, this: &WeakEntity<Self>) -> SettingItem {
        use cayenchat_storage::{TRANSLATE_ANIMATION_MAX_MS, TRANSLATE_ANIMATION_STEP_MS};
        let i18n = &self.i18n;
        let setter = this.clone();
        SettingItem::new(
            i18n.text(Key::TranslateAnimationMs),
            SettingField::number_input(
                NumberFieldOptions {
                    min: 0.,
                    max: f64::from(TRANSLATE_ANIMATION_MAX_MS),
                    step: f64::from(TRANSLATE_ANIMATION_STEP_MS),
                },
                {
                    // As typed (only kept in range): the field rewrites what
                    // is being typed with whatever this returns, and what is
                    // used (`Experimental::animation_ms`) is the same value.
                    let ms = self
                        .settings
                        .values
                        .experimental
                        .translate_animation_ms
                        .min(TRANSLATE_ANIMATION_MAX_MS);
                    move |_| f64::from(ms)
                },
                move |value, cx| {
                    let _ = setter.update(cx, |this, cx| {
                        this.settings.values.experimental.translate_animation_ms =
                            value.clamp(0., f64::from(TRANSLATE_ANIMATION_MAX_MS)) as u32;
                        cx.notify();
                    });
                },
            ),
        )
        .description(i18n.text(Key::TranslateAnimationMsHint))
    }

    /// The `cayenslate` link: where it is, and the button that fits it.
    #[cfg(target_os = "macos")]
    fn command_row(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use crate::cli_link::{self, Status};
        let theme = settings_theme::palette(cx);
        let i18n = &self.i18n;
        let (Some(link), Ok(executable)) = (cli_link::link_path(), std::env::current_exe()) else {
            return div().into_any_element();
        };
        let status = cli_link::status(&link, &executable);
        let path = link.display().to_string();
        let (text, color) = match status {
            _ if self.translation.command_failed => {
                (i18n.translation_command_failed(&path), theme.warning)
            }
            Status::Missing => (
                i18n.translation_command_missing(&path),
                theme.text_secondary,
            ),
            Status::Installed => (i18n.translation_command_ready(&path), theme.text_secondary),
            Status::Occupied => (i18n.translation_command_occupied(&path), theme.warning),
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().text_color(color).child(text))
            .when(status == Status::Missing, |d| {
                d.child(
                    settings_theme::button("translation-command-install", false, cx)
                        .child(i18n.text(Key::TranslationCommandInstall))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_command(true, cx);
                        })),
                )
            })
            .when(status == Status::Installed, |d| {
                d.child(
                    settings_theme::button("translation-command-remove", false, cx)
                        .child(i18n.text(Key::TranslationCommandRemove))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_command(false, cx);
                        })),
                )
            })
            .into_any_element()
    }

    #[cfg(target_os = "macos")]
    fn change_command(&mut self, install: bool, cx: &mut Context<Self>) {
        use crate::cli_link;
        let (Some(link), Ok(executable)) = (cli_link::link_path(), std::env::current_exe()) else {
            return;
        };
        let result = if install {
            cli_link::install(&link, &executable)
        } else {
            cli_link::remove(&link, &executable)
        };
        self.translation.command_failed = result.is_err();
        cx.notify();
    }

    /// The models the three uses are set to that are not downloaded and not
    /// being downloaded, each once.
    fn missing_selected_models(&self) -> Vec<ModelId> {
        let experimental = &self.settings.values.experimental;
        let default = model_id(experimental.translation_model);
        let uses = [
            default,
            experimental.translate_send_model.map_or(default, model_id),
            experimental.translate_panel_model.map_or(default, model_id),
        ];
        let mut missing = Vec::new();
        for model in uses {
            let entry = self.translation.entry(model);
            if !entry.installed
                && !matches!(entry.state, Model::Downloading { .. })
                && !missing.contains(&model)
            {
                missing.push(model);
            }
        }
        missing
    }

    /// "This model is chosen but not downloaded", and the button that leads
    /// to its license and download. Nothing is downloaded before that.
    fn missing_model_notice(&mut self, model: ModelId, cx: &mut Context<Self>) -> AnyElement {
        let theme = settings_theme::palette(cx);
        let i18n = &self.i18n;
        let text = i18n.translation_model_selected_missing(
            &model_name(i18n, model),
            &size_text(model.spec().bytes),
        );
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().text_color(theme.warning).child(text))
            .child(
                settings_theme::button(
                    format!("translation-model-notice-{}", model.code()),
                    false,
                    cx,
                )
                .child(i18n.text(Key::TranslationModelDownload))
                .on_click(cx.listener(move |this, _, _, cx| this.ask_model_license(model, cx))),
            )
            .into_any_element()
    }

    /// Shows the license before a model's download (explicit consent; the
    /// same text for every size).
    fn ask_model_license(&mut self, model: ModelId, cx: &mut Context<Self>) {
        self.show_consent(
            Consent {
                model,
                switch: false,
            },
            cx,
        );
    }

    /// The license shown before a download: what it says that matters here,
    /// and the full text of the publisher.
    fn license_panel(
        &mut self,
        consent: Consent,
        closing: Option<(Pixels, u64)>,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = settings_theme::palette(cx);
        let i18n = &self.i18n;
        let spec = consent.model.spec();
        let size = size_text(spec.bytes);
        let url = if i18n.text(Key::TranslationLicenseLang) == "ja" {
            LICENSE_URL_JA
        } else {
            LICENSE_URL_EN
        };
        let bounds = self.translation.consent_bounds.clone();
        let panel = div()
            .id("translation-license")
            .relative()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_1()
            .border_color(theme.separator)
            // Reports where the question is painted, for the scroll to it.
            .when(active, |panel| {
                panel.child(
                    canvas(move |bounds, _, _| bounds, {
                        let slot = bounds;
                        move |_, bounds, _, _| slot.set(Some(bounds))
                    })
                    .absolute()
                    .size_full(),
                )
            })
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .child(i18n.text(Key::TranslationLicenseTitle)),
            )
            .child(i18n.translation_license_intro(
                &model_name(i18n, consent.model),
                &size,
                spec.repo,
            ))
            .children(
                [
                    Key::TranslationLicensePointUse,
                    Key::TranslationLicensePointOutput,
                    Key::TranslationLicensePointCommercial,
                    Key::TranslationLicensePointLocal,
                ]
                .into_iter()
                .map(|key| div().child(format!("・{}", i18n.text(key)))),
            )
            .child(
                settings_theme::button("translation-license-open", false, cx)
                    .child(i18n.text(Key::TranslationLicenseOpen))
                    .when(active, |button| {
                        button.on_click(cx.listener(move |_, _, _, cx| cx.open_url(url)))
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        settings_theme::button("translation-license-accept", true, cx)
                            .debug_selector(|| "translation-license-accept".into())
                            .child(i18n.text(Key::TranslationLicenseAccept))
                            .when(active, |button| {
                                button.on_click(cx.listener(move |this, _, _, cx| {
                                    this.accept_translation_license(consent, cx)
                                }))
                            }),
                    )
                    .child(
                        settings_theme::button("translation-license-decline", false, cx)
                            .debug_selector(|| "translation-license-decline".into())
                            .child(i18n.text(Key::TranslationLicenseDecline))
                            .when(active, |button| {
                                button.on_click(cx.listener(|this, _, _, cx| {
                                    this.decline_translation_license(cx)
                                }))
                            }),
                    ),
            );
        // It folds away on cancellation and fades in on opening, unless the
        // system asks for less motion.
        if cx.reduce_motion() {
            return panel.into_any_element();
        }
        if let Some((height, generation)) = closing {
            panel
                .overflow_hidden()
                .with_animation(
                    ("translation-license-close", generation),
                    Animation::new(Duration::from_millis(CONSENT_FADE_MS)),
                    move |panel, delta| panel.h(height * (1. - delta)).opacity(1. - delta),
                )
                .into_any_element()
        } else {
            panel
                .with_animation(
                    ("translation-license-open", slot(consent.model)),
                    Animation::new(Duration::from_millis(CONSENT_FADE_MS)),
                    |panel, delta| panel.opacity(delta),
                )
                .into_any_element()
        }
    }

    /// One model's state and the buttons that fit it.
    fn model_row(&mut self, model: ModelId, cx: &mut Context<Self>) -> AnyElement {
        let theme = settings_theme::palette(cx);
        let i18n = &self.i18n;
        let code = model.code();
        let entry = self.translation.entry(model);
        let size = size_text(model.spec().bytes);
        let (status, color) = match &entry.state {
            Model::Downloading { progress, .. } => {
                let percent = (progress.done * 100)
                    .checked_div(progress.total)
                    .unwrap_or(0)
                    .to_string();
                let text = match progress.phase {
                    Phase::Downloading => i18n.translation_model_downloading(
                        &percent,
                        &size_text(progress.done),
                        &size,
                    ),
                    Phase::Verifying => i18n.translation_model_verifying(&percent),
                };
                (text, theme.text_secondary)
            }
            Model::Failed(text) => (text.clone(), theme.warning),
            Model::Idle if entry.installed => {
                (i18n.translation_model_ready(&size), theme.text_secondary)
            }
            Model::Idle => (i18n.translation_model_missing(&size), theme.text_secondary),
        };
        let downloading = matches!(entry.state, Model::Downloading { .. });
        let installed = entry.installed;
        let failed = matches!(entry.state, Model::Failed(_));
        let partial = entry.partial;
        let row_bounds = self.translation.row_bounds.clone();
        let row_code = code;
        div()
            .debug_selector(move || format!("translation-model-row-{row_code}"))
            .relative()
            .child(
                canvas(move |bounds, _, _| bounds, {
                    move |_, bounds, _, _| {
                        let mut rows = row_bounds.get();
                        rows[slot(model)] = Some(bounds);
                        row_bounds.set(rows);
                    }
                })
                .absolute()
                .size_full(),
            )
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().text_color(color).child(status))
            .when(downloading, |d| {
                d.child(
                    settings_theme::button(format!("translation-model-cancel-{code}"), false, cx)
                        .child(i18n.text(Key::TranslationModelCancel))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Model::Downloading { cancel, .. } =
                                &this.translation.entry(model).state
                            {
                                cancel.cancel();
                            }
                            cx.notify();
                        })),
                )
            })
            .when(!downloading && (installed || partial), |d| {
                d.child(
                    settings_theme::button(format!("translation-model-remove-{code}"), false, cx)
                        .debug_selector(move || format!("translation-model-remove-{code}"))
                        .child(i18n.text(Key::TranslationModelRemove))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_translation_model(model, cx)
                        })),
                )
            })
            // A failed download continues from what is there, without asking
            // for the license again.
            .when(!downloading && !installed && failed, |d| {
                d.child(
                    settings_theme::button(format!("translation-model-retry-{code}"), false, cx)
                        .child(i18n.text(Key::TranslationModelRetry))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.start_model_download(model, cx)),
                        ),
                )
            })
            .when(!downloading && !installed && !failed, |d| {
                d.child(
                    settings_theme::button(format!("translation-model-download-{code}"), false, cx)
                        .debug_selector(move || format!("translation-model-download-{code}"))
                        .child(i18n.text(Key::TranslationModelDownload))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.ask_model_license(model, cx)),
                        ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Consent, Model, ModelId};
    use crate::SettingsWindow;
    use cayenchat_storage::TranslationModel as M;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn open(
        cx: &mut TestAppContext,
        default: M,
        send: Option<M>,
        panel: Option<M>,
        on: bool,
    ) -> (Entity<SettingsWindow>, &mut VisualTestContext) {
        crate::support::install_test_globals(cx);
        let mut settings = crate::settings_with_channels("#a");
        settings.experimental.translation = on;
        settings.experimental.translation_model = default;
        settings.experimental.translate_send_model = send;
        settings.experimental.translate_panel_model = panel;
        let owner = cx.add_window({
            let settings = settings.clone();
            move |window, cx| crate::ChatWindow::with_settings(settings, None, window, cx)
        });
        let (form, vcx) = cx
            .add_window_view(|window, cx| SettingsWindow::new(owner, settings.clone(), window, cx));
        vcx.run_until_parked();
        // Whatever the machine has: only the 0.8B is there.
        form.update(vcx, |form, _| {
            for model in ModelId::ALL {
                form.translation.entry_mut(model).installed = model == ModelId::Plamo0_8b;
            }
        });
        (form, vcx)
    }

    #[gpui::test]
    fn the_switch_asks_for_the_license_of_the_default_model(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, M::Plamo8b, None, None, false);
        form.update(cx, |form, cx| form.toggle_translation(cx));
        form.read_with(cx, |form, _| {
            let Some(Consent { model, switch }) = form.translation.consent else {
                panic!("the license is shown");
            };
            assert_eq!((model, switch), (ModelId::Plamo8b, true));
            // Nothing is downloaded or switched on before the answer.
            assert!(!form.settings.values.experimental.translation);
            assert!(matches!(
                form.translation.entry(ModelId::Plamo8b).state,
                Model::Idle
            ));
        });
        // With the 0.8B as the default the switch needs no question.
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        form.update(cx, |form, cx| form.toggle_translation(cx));
        form.read_with(cx, |form, _| {
            assert!(form.translation.consent.is_none());
            assert!(form.settings.values.experimental.translation);
        });
    }

    #[gpui::test]
    fn the_question_opens_below_its_model_and_scrolls_into_view(cx: &mut TestAppContext) {
        use crate::settings_window::SettingsTab;
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        if !super::engine_available() {
            return;
        }
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        cx.run_until_parked();
        let size = cx.update(|window, _| window.viewport_size());
        crate::support::scroll_settings_to(cx, "translation-model-download-31b");
        let button = cx.debug_bounds("translation-model-download-31b").unwrap();
        form.update(cx, |form, cx| form.ask_model_license(ModelId::Plamo31b, cx));
        cx.run_until_parked();
        for _ in 0..super::CONSENT_REVEAL_FRAMES {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        // Right below the button of that model, and shown whole.
        let accept = cx.debug_bounds("translation-license-accept").unwrap();
        let decline = cx.debug_bounds("translation-license-decline").unwrap();
        assert!(accept.top() > button.bottom());
        assert!(accept.bottom() <= size.height, "{accept:?} in {size:?}");
        assert!(decline.bottom() <= size.height, "{decline:?} in {size:?}");
        // Another model's button moves the question; there is only one.
        form.update(cx, |form, cx| form.ask_model_license(ModelId::Plamo2b, cx));
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert_eq!(form.translation.consent.unwrap().model, ModelId::Plamo2b);
        });
        crate::support::scroll_settings_to(cx, "translation-license-accept");
    }

    #[gpui::test]
    fn cancelling_folds_the_license_without_starting_a_download(cx: &mut TestAppContext) {
        use crate::settings_window::SettingsTab;
        use gpui::Modifiers;
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        if !super::engine_available() {
            return;
        }
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        cx.run_until_parked();
        crate::support::scroll_settings_to(cx, "translation-model-download-31b");
        form.update(cx, |form, cx| form.ask_model_license(ModelId::Plamo31b, cx));
        cx.run_until_parked();
        for _ in 0..super::CONSENT_REVEAL_FRAMES {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let decline = cx.debug_bounds("translation-license-decline").unwrap();
        cx.simulate_click(decline.center(), Modifiers::default());
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert!(form.translation.consent.is_none());
            assert!(matches!(
                form.translation.entry(ModelId::Plamo31b).state,
                Model::Idle
            ));
        });
    }

    #[gpui::test]
    fn a_model_a_use_is_set_to_and_that_is_missing_is_named_once(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, M::Plamo0_8b, Some(M::Plamo2b), Some(M::Plamo2b), true);
        form.read_with(cx, |form, _| {
            assert_eq!(form.missing_selected_models(), [ModelId::Plamo2b]);
        });
        // A use that follows the default names the default.
        let (form, cx) = open(cx, M::Plamo31b, None, Some(M::Plamo0_8b), true);
        form.read_with(cx, |form, _| {
            assert_eq!(form.missing_selected_models(), [ModelId::Plamo31b]);
        });
        form.update(cx, |form, cx| form.ask_model_license(ModelId::Plamo31b, cx));
        form.read_with(cx, |form, _| {
            let consent = form.translation.consent.expect("asked");
            assert_eq!((consent.model, consent.switch), (ModelId::Plamo31b, false));
        });
    }

    #[gpui::test]
    fn deleting_a_model_that_is_not_the_default_keeps_the_switch(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, M::Plamo0_8b, None, Some(M::Plamo2b), true);
        form.update(cx, |form, cx| {
            form.translation.entry_mut(ModelId::Plamo2b).installed = true;
            form.model_removed(ModelId::Plamo2b, cx);
        });
        form.read_with(cx, |form, _| {
            assert!(!form.translation.entry(ModelId::Plamo2b).installed);
            assert!(form.translation.entry(ModelId::Plamo0_8b).installed);
            assert!(form.settings.values.experimental.translation);
            // The panel's choice stays and is now reported missing.
            assert_eq!(form.missing_selected_models(), [ModelId::Plamo2b]);
        });
        // Not even the default's removal turns the switch off: the default
        // can be chosen again and the other models keep working (#1189).
        form.update(cx, |form, cx| form.model_removed(ModelId::Plamo0_8b, cx));
        form.read_with(cx, |form, _| {
            assert!(form.settings.values.experimental.translation);
        });
    }

    #[gpui::test]
    fn a_failed_or_cancelled_download_keeps_its_partial_file_to_retry_or_delete(
        cx: &mut TestAppContext,
    ) {
        use cayenchat_translate::CancelToken;
        use cayenchat_translate::download::DownloadError;
        // The switch is off: the model's own button still works.
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        form.update(cx, |form, cx| {
            let token = CancelToken::new();
            form.translation.entry_mut(ModelId::Plamo8b).state = Model::Downloading {
                progress: cayenchat_translate::download::Progress {
                    phase: cayenchat_translate::download::Phase::Downloading,
                    done: 1,
                    total: 2,
                },
                cancel: token.clone(),
            };
            form.model_download_finished(
                ModelId::Plamo8b,
                &token,
                Err(DownloadError::Cancelled),
                cx,
            );
        });
        form.read_with(cx, |form, _| {
            let entry = form.translation.entry(ModelId::Plamo8b);
            assert!(entry.partial && !entry.installed);
            assert!(matches!(entry.state, Model::Idle));
        });
    }
}
