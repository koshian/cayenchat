// SPDX-License-Identifier: GPL-3.0-only
//! The translation rows of the Experimental tab (#1162): the switch, the
//! PLaMo Community License, and the model's download and removal.
//!
//! Getting a model is the first setup, apart from the switch (#1232): with no
//! model only the list is shown, and a download starts from a model's row,
//! after "accept" on the license shown there. The first model obtained
//! becomes the default and, on the first setup ever, turns the switch on.
//! Cancelling, failing or removing a model leaves the switch and the other
//! models alone: only the uses of that model wait for it, and the default
//! model can always be chosen again (#1189).
//!
//! The daemon gets, verifies and removes the files (D131): this window asks it
//! and shows what it says, which is read again when the tab is shown, when the
//! window is activated, after each request and while a download runs. A
//! download goes on in the daemon when the window closes (or the app quits),
//! and the other product sees it too.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use crate::translation::{DeviceStatus, device_setting};
use cayenchat_storage::{CredentialBackendKind, TranslationBackend};
use cayenchat_translate::ModelId;
use cayenchat_translate::daemon::{Failure, ModelError, ModelStatus, Update};
use cayenchat_translate::download::{Phase, Progress};
use cayenchat_translate::model::{LICENSE_URL_EN, LICENSE_URL_JA};
use cayenchat_translate::openai::{self, ServerUrlError};
use cayenchat_translate_ui::models::{self, Follow, Operation};
use gpui::{prelude::*, *};
use gpui_component::setting::SettingItem;

use crate::{
    SettingsWindow,
    localization::Key,
    secrets,
    settings_kit::{EnglishSearch as _, element_item, field_item},
    settings_theme::{self, switch_field},
    translate_daemon,
    translation::{model_id, model_key, model_setting, models_on_disk},
};

/// How long the question takes to fade in and to fold away.
const CONSENT_FADE_MS: u64 = 150;

/// Where Cayenslate, which has the translation daemon, is downloaded.
const ENGINE_URL: &str = "https://github.com/koshian/cayenchat/releases?q=cayenslate";

use cayenchat_translate_ui::kit::{
    KeyControls, KeyStoreRows, ServerRows, ServerState, key_controls, key_store_items, server_items,
};
use cayenchat_translate_ui::service::{self, ServerView, Shared, StoreChoice, StoreMove};
use cayenchat_translate_ui::settings::{
    BackendChoice, ModelActionHandler, ModelRowLabels, ModelStatusTexts, ServerField,
    ServerKeyStatus, ServerSettings, model_status, size_text,
};
pub(crate) use cayenchat_translate_ui::settings::{ModelEntry as Entry, ModelState as Model};

pub(crate) struct TranslationSettings {
    entries: [Entry; 4],
    /// The model whose license is shown and waits for the answer.
    pub(crate) consent: Option<ModelId>,
    /// Where the question was last painted (below its model's row): its
    /// height is what folds away when it is declined (#1217).
    consent_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// A declined question while it folds away: its model and its height.
    /// It cannot be answered any more.
    consent_closing: Option<(ModelId, Pixels, u64)>,
    consent_close_generation: u64,
    /// The last change of the `cayenslate` link failed (macOS).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) command_failed: bool,
    /// The last failure of the server's settings or key, which the status
    /// line offers to copy while it is the one shown.
    pub(crate) key_error: Option<String>,
    /// The default model and the device, which the daemon keeps and
    /// Cayenslate shows too (D131).
    service: Shared,
    /// The service's server and whether a key is saved for it.
    server: ServerView,
    /// Where the service keeps the key, while this window asks about it.
    store_choice: StoreChoice,
    /// How this window looks at the daemon's models.
    following: Follow,
    /// Models this window asked the daemon to get, with the number of the
    /// download once the daemon answered it: only the install by that
    /// download can turn the switch on (#1232), not one begun after it ended.
    asked: HashMap<ModelId, Option<u64>>,
}

fn slot(model: ModelId) -> usize {
    ModelId::ALL
        .iter()
        .position(|&other| other == model)
        .expect("every model is listed")
}

impl TranslationSettings {
    pub(crate) fn new() -> Self {
        let on_disk = models_on_disk();
        Self {
            // What is partial comes with the daemon's first answer.
            entries: ModelId::ALL.map(|model| Entry::new(on_disk.contains(&model), false)),
            consent: None,
            consent_bounds: Rc::default(),
            consent_closing: None,
            consent_close_generation: 0,
            command_failed: false,
            key_error: None,
            service: Shared::default(),
            server: ServerView::default(),
            store_choice: StoreChoice::default(),
            following: Follow::default(),
            asked: HashMap::new(),
        }
    }

    pub(crate) fn entry(&self, model: ModelId) -> &Entry {
        &self.entries[slot(model)]
    }

    fn entry_mut(&mut self, model: ModelId) -> &mut Entry {
        &mut self.entries[slot(model)]
    }

    fn any_installed(&self) -> bool {
        self.entries.iter().any(|entry| entry.installed)
    }
}

/// The words for a download that failed.
fn failure_key(failure: Failure) -> Key {
    match failure {
        Failure::Network => Key::TranslationModelNetwork,
        Failure::Io => Key::TranslationModelIo,
        Failure::Mismatch => Key::TranslationModelMismatch,
    }
}

/// The words for a request about a model that the daemon did not carry out.
fn refusal_key(error: &ModelError) -> Key {
    match error {
        ModelError::InUse => Key::TranslationModelInUse,
        ModelError::Storage => Key::TranslationModelIo,
        ModelError::Daemon(_) => Key::TranslationModelNoDaemon,
    }
}

/// What keeps the external server of `settings` from being used, if
/// anything: the same check the chat window and the backend make
/// (`translation::Server::is_set_up`, `openai::check_server_url`).
/// What is wrong with the address first, so it can be fixed before the
/// model ID is typed.
fn server_problem(settings: &cayenchat_storage::Experimental) -> Option<Key> {
    url_problem(&settings.translation_server_url).or_else(|| {
        settings
            .translation_server_model
            .trim()
            .is_empty()
            .then_some(Key::TranslationServerNotSetUp)
    })
}

/// What keeps the server address `url` from being used, if anything.
fn url_problem(url: &str) -> Option<Key> {
    let url = url.trim();
    if url.is_empty() {
        return Some(Key::TranslationServerNotSetUp);
    }
    match openai::check_server_url(url) {
        Ok(()) => None,
        Err(ServerUrlError::Insecure) => Some(Key::TranslationServerUrlInsecure),
        Err(ServerUrlError::Invalid) => Some(Key::TranslationServerUrlInvalid),
    }
}

/// The model's name as the lists show it.
fn model_name(i18n: &crate::localization::Localizer, model: ModelId) -> String {
    format!("PLaMo 3 Translate {}", i18n.text(model_key(model)))
}

impl SettingsWindow {
    /// Saves a change of the translation settings and tells the chat window.
    fn save_translation(&mut self, cx: &mut Context<Self>) {
        self.feedback = None;
        self.autosave_now(None, cx);
        cx.notify();
    }

    /// Sends `update` (the default one only reads) to the daemon, which keeps
    /// the default model and the device. With its answer the chat's own copy
    /// of them in the settings follows, which the translations of this app
    /// use.
    pub(crate) fn ask_service(&mut self, update: Update, cx: &mut Context<Self>) {
        let Some((client, _)) = translate_daemon::daemon() else {
            return;
        };
        service::ask(
            self,
            client,
            update,
            |this| &mut this.translation.service,
            |this, settings, cx| {
                let experimental = &mut this.settings.values.experimental;
                let model = model_setting(settings.model);
                let device = device_setting(settings.device);
                if experimental.translation_model != model
                    || experimental.translation_device != device
                {
                    experimental.translation_model = model;
                    experimental.translation_device = device;
                    this.save_translation(cx);
                }
            },
            cx,
        );
    }

    /// Reads the service's server and whether a key is saved for it, never
    /// the key.
    pub(crate) fn refresh_translation_server(&mut self, cx: &mut Context<Self>) {
        let Some((client, _)) = translate_daemon::daemon() else {
            self.translation.server = ServerView::Failed(cayenchat_translate::Error::Unavailable);
            return;
        };
        service::server_request(
            client,
            |client| client.server(),
            |this, result, cx| {
                this.translation.server.answered(result);
                cx.notify();
            },
            cx,
        );
    }

    /// The switch only says whether to translate: it starts no download and
    /// stops none.
    pub(crate) fn toggle_translation(&mut self, cx: &mut Context<Self>) {
        let experimental = &mut self.settings.values.experimental;
        experimental.translation = !experimental.translation;
        experimental.translation_set_up = true;
        self.save_translation(cx);
    }

    /// The file of `model` has just been downloaded, verified and named. The
    /// daemon makes the first model on the machine its default, which is read
    /// back here.
    fn model_obtained(&mut self, model: ModelId, cx: &mut Context<Self>) {
        self.translation.entry_mut(model).installed = true;
        self.ask_service(Update::default(), cx);
        let _ = self
            .owner
            .update(cx, |owner, _, cx| owner.translation_model_changed(cx));
        cx.notify();
    }

    /// Asks the daemon again which model files, finished or partial, are
    /// there and what it is downloading: they can be lost, added or started
    /// outside this window (in Cayenslate). The answer comes later.
    pub(crate) fn sync_translation_models(&mut self, cx: &mut Context<Self>) {
        // The default model, the device and the server may have been changed
        // in Cayenslate since.
        if self.settings.values.experimental.translation_backend == TranslationBackend::Local {
            self.ask_service(Update::default(), cx);
        } else {
            self.refresh_translation_server(cx);
        }
        if let Some(service) = translate_daemon::models() {
            models::refresh(self, service, Self::models_host(), cx);
        }
    }

    fn models_host() -> models::Host<Self> {
        models::Host {
            follow: |this| &mut this.translation.following,
            apply: Self::models_answered,
        }
    }

    /// What the daemon says of the models. A model that was being downloaded,
    /// or that a download of this window installed, has just been obtained;
    /// one that was there and is not has been removed. The first of this
    /// window's installs ever turns the switch on unless another model was
    /// there (D106). Returns whether a download is running.
    fn models_answered(&mut self, statuses: Vec<ModelStatus>, cx: &mut Context<Self>) -> bool {
        let (mut obtained, mut mine) = (Vec::new(), Vec::new());
        let (mut removed, mut appeared) = (Vec::new(), false);
        for status in &statuses {
            let i18n = &self.i18n;
            let asked = self.translation.asked.get(&status.model);
            let is_mine = status.installed_by.is_some() && asked == Some(&status.installed_by);
            let entry = self.translation.entry_mut(status.model);
            let (was_downloading, was_installed) = (entry.is_downloading(), entry.installed);
            entry.apply(status, &|failure| i18n.text(failure_key(failure)));
            if is_mine {
                mine.push(status.model);
            }
            match (was_installed, entry.installed) {
                (false, true) if was_downloading || is_mine => obtained.push(status.model),
                (false, true) => appeared = true,
                (true, false) => removed.push(status.model),
                // Seen installed a look before the daemon named who did it.
                _ if is_mine => obtained.push(status.model),
                _ => {}
            }
        }
        if !removed.is_empty() {
            self.models_removed(cx);
        }
        // A model that was there besides those this window has just got.
        let other_installed = ModelId::ALL
            .into_iter()
            .any(|model| self.translation.entry(model).installed && !mine.contains(&model));
        if !mine.is_empty() {
            let experimental = &mut self.settings.values.experimental;
            if !experimental.translation_set_up && !other_installed {
                experimental.translation = true;
            }
            experimental.translation_set_up = true;
            self.save_translation(cx);
        }
        for &model in &obtained {
            self.model_obtained(model, cx);
        }
        for model in mine {
            self.translation.asked.remove(&model);
        }
        if obtained.is_empty() && appeared {
            let _ = self
                .owner
                .update(cx, |owner, _, cx| owner.translation_model_changed(cx));
        }
        self.translation.entries.iter().any(Entry::is_downloading)
    }

    /// Asks the daemon to get, stop getting or delete `model`. What it does
    /// shows at the next look, which follows at once.
    fn ask_model(&mut self, operation: Operation, model: ModelId, cx: &mut Context<Self>) {
        let entry = self.translation.entry_mut(model);
        if entry.removing || (operation != Operation::Cancel && entry.is_downloading()) {
            return;
        }
        let Some(service) = translate_daemon::models() else {
            let text = self.i18n.text(Key::TranslationModelNoDaemon);
            self.translation.entry_mut(model).state = Model::RemovalFailed(text);
            cx.notify();
            return;
        };
        match operation {
            Operation::Fetch => {
                // Shown at once; the daemon's answer corrects it.
                entry.state = Model::Downloading {
                    progress: Progress {
                        phase: Phase::Downloading,
                        done: 0,
                        total: model.spec().bytes,
                    },
                };
                self.translation.asked.insert(model, None);
            }
            Operation::Cancel => {
                self.translation.asked.remove(&model);
            }
            Operation::Remove => {
                entry.removing = true;
                // What this window translates with the model stops first; the
                // daemon lets go of it for every client before it deletes it
                // (#1189, #1201).
                let _ = self
                    .owner
                    .update(cx, |owner, _, _| owner.translation.stop_using(model));
            }
        }
        cx.notify();
        models::operate(
            self,
            service,
            operation,
            model,
            Self::models_host(),
            Self::model_asked,
            cx,
        );
    }

    /// The daemon answered a request of this window.
    fn model_asked(
        &mut self,
        operation: Operation,
        model: ModelId,
        result: Result<Option<u64>, ModelError>,
        _cx: &mut Context<Self>,
    ) {
        let failed = result
            .as_ref()
            .err()
            .map(|error| self.i18n.text(refusal_key(error)));
        if operation == Operation::Fetch {
            match result {
                Ok(Some(job)) => {
                    self.translation
                        .asked
                        .entry(model)
                        .and_modify(|asked| *asked = Some(job));
                }
                // Refused, or there already: no download of this window.
                _ => drop(self.translation.asked.remove(&model)),
            }
        }
        let entry = self.translation.entry_mut(model);
        if operation == Operation::Remove {
            entry.removing = false;
        }
        // The files and the work are as the next look shows them.
        match failed {
            Some(text) => entry.state = Model::RemovalFailed(text),
            // What was refused before is settled.
            None if operation != Operation::Fetch => entry.state = Model::Idle,
            None => {}
        }
    }

    /// Shows the license below the model's row before its download (explicit
    /// consent; the same text for every size). Only one is open, and the page
    /// does not scroll to it.
    fn ask_model_license(&mut self, model: ModelId, cx: &mut Context<Self>) {
        self.translation.consent = Some(model);
        self.translation.consent_closing = None;
        self.translation.consent_bounds.set(None);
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

    fn fold_translation_license(&mut self, consent: ModelId, cx: &mut Context<Self>) {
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

    fn accept_translation_license(&mut self, model: ModelId, cx: &mut Context<Self>) {
        if self.translation.consent != Some(model) {
            return;
        }
        self.translation.consent = None;
        self.fold_translation_license(model, cx);
        self.ask_model(Operation::Fetch, model, cx);
    }

    /// A model's file is gone (its entry already says so).
    fn models_removed(&mut self, cx: &mut Context<Self>) {
        // A model was here, so the setup is over even for settings saved
        // before this was recorded: getting one again keeps the switch.
        if !self.settings.values.experimental.translation_set_up {
            self.settings.values.experimental.translation_set_up = true;
            self.save_translation(cx);
        }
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
        // What translates comes first: an external server needs no model
        // (#1390).
        let backend = match self.settings.values.experimental.translation_backend {
            TranslationBackend::Local => BackendChoice::Local,
            TranslationBackend::External => BackendChoice::External,
        };
        let mut items = self.kit_table(
            crate::settings_items::EXPERIMENTAL_TRANSLATION_BACKEND,
            this,
        );
        // Both go through the daemon, which is Cayenslate's (#2066). Without
        // it only the way to get one; the saved choices and models stay.
        if !translate_daemon::available() {
            items.push(element_item(this, |this, _, cx| {
                div()
                    .debug_selector(|| "translation-no-engine".into())
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .text_color(settings_theme::palette(cx).text_secondary)
                            .child(this.i18n.text(Key::TranslationNoEngine)),
                    )
                    .child(
                        settings_theme::button("translation-get-engine", false, cx)
                            .child(this.i18n.text(Key::TranslationGetEngine))
                            .on_click(|_, _, cx| cx.open_url(ENGINE_URL)),
                    )
                    .into_any_element()
            }));
            return items;
        }
        // Whatever the backend and whether a model is there.
        if service::incompatible(
            backend == BackendChoice::External,
            &self.translation.service,
            &self.translation.server,
        ) {
            items.push(
                element_item(this, |this, _, cx| {
                    div()
                        .debug_selector(|| "translation-incompatible".into())
                        .text_color(settings_theme::palette(cx).warning)
                        .child(this.i18n.text(Key::TranslationErrorIncompatible))
                        .into_any_element()
                })
                .keywords([i18n.text(Key::TranslationSwitch)]),
            );
        }
        if backend == BackendChoice::External {
            items.extend(self.translation_server_items(this));
            items.extend(self.use_items(this, false));
            #[cfg(target_os = "macos")]
            items.push(self.command_item(this));
            return items;
        }
        // With no model, only the list and what to do with it (#1232).
        let set_up = self.translation.any_installed();
        if set_up {
            items.extend(self.device_items(this));
            items.extend(self.use_items(this, true));
        } else {
            items.extend([element_item(this, |this, _, _| {
                div()
                    .debug_selector(|| "translation-needs-model".into())
                    .child(this.i18n.text(Key::TranslationNeedsModel))
                    .into_any_element()
            })
            .keywords([i18n.text(Key::TranslationSwitch)])]);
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
            // The question is asked right below the row of its model. The
            // Kit drops a row without keywords while searching; it is found
            // by the model's name, as the row is (#1221).
            if self.translation.consent == Some(model) {
                items.push(
                    element_item(this, move |this, _, cx| {
                        this.license_panel(model, None, true, cx)
                    })
                    .keywords([model_name(i18n, model)]),
                );
            } else if let Some((_, height, generation)) = self
                .translation
                .consent_closing
                .filter(|(closing, _, _)| *closing == model)
            {
                items.push(
                    element_item(this, move |this, _, cx| {
                        this.license_panel(model, Some((height, generation)), false, cx)
                    })
                    .keywords([model_name(i18n, model)]),
                );
            }
        }
        // The `cayenslate` link (#1179): macOS only, the other systems get
        // it from the package or a batch file.
        #[cfg(target_os = "macos")]
        if set_up {
            items.push(self.command_item(this));
        }
        items
    }

    /// Where the local model runs and where it runs now (#1468). The second
    /// is read from the chat window's translator when drawn, so it shows the
    /// fallback to the CPU as soon as a translation has loaded the model.
    fn device_items(&self, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        // The default model and the device are the daemon's (D131): the
        // same rows are in Cayenslate.
        let mut items = service::items(
            this,
            service::Host {
                shared: |this: &SettingsWindow| &this.translation.service,
                change: SettingsWindow::ask_service,
            },
            service::Labels {
                shared_note: i18n.text(Key::TranslationSharedNote),
                not_responding: i18n.text(Key::TranslationErrorNotResponding),
                model_title: i18n.text(Key::TranslationDefaultModel),
                model_hint: i18n.text(Key::TranslationDefaultModelHint),
                device_title: i18n.text(Key::TranslationDevice),
                device_hint: i18n.text(Key::TranslationDeviceHint),
                models: ModelId::ALL
                    .map(|model| (model, model_name(i18n, model)))
                    .to_vec(),
                devices: [
                    i18n.text(Key::TranslationDeviceCpu),
                    i18n.text(Key::TranslationDeviceAuto),
                    i18n.text(Key::TranslationDeviceGpu),
                ],
            },
        );
        items.push(
            field_item(
                this,
                i18n.text(Key::TranslationDeviceInUse),
                String::new(),
                |this, _, cx| {
                    let status = this
                        .owner
                        .read_with(cx, |chat, _| chat.translation.device_status())
                        .unwrap_or(DeviceStatus::NotLoaded);
                    let text = this.i18n.text(match status {
                        DeviceStatus::NotLoaded => Key::TranslationDeviceNotLoaded,
                        DeviceStatus::Cpu => Key::TranslationDeviceInUseCpu,
                        DeviceStatus::Gpu => Key::TranslationDeviceInUseGpu,
                        DeviceStatus::FellBack => Key::TranslationDeviceInUseFellBack,
                        DeviceStatus::GpuNext => Key::TranslationDeviceInUseGpuNext,
                    });
                    let palette = settings_theme::palette(cx);
                    let color = if status == DeviceStatus::FellBack {
                        palette.warning
                    } else {
                        palette.text_secondary
                    };
                    div()
                        .debug_selector(move || format!("translation-device-in-use-{status:?}"))
                        .text_color(color)
                        .child(text)
                        .into_any_element()
                },
            )
            .keywords([i18n.text(Key::TranslationDevice)]),
        );
        items
    }

    #[cfg(target_os = "macos")]
    fn command_item(&self, this: &WeakEntity<Self>) -> SettingItem {
        // The status names the link's full path: under the hint, not beside it.
        crate::settings_kit::wide_field_item(
            this,
            self.i18n.text(Key::TranslationCommand),
            self.i18n.text(Key::TranslationCommandHint),
            |this, _, cx| this.command_row(cx),
        )
    }

    /// The external server (#1390): its address and model, what is wrong
    /// with them, its API key, and that the text goes to it.
    fn translation_server_items(&self, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        let mut items = vec![
            element_item(this, |this, _, cx| {
                div()
                    .debug_selector(|| "translation-server-privacy".into())
                    .text_color(settings_theme::palette(cx).warning)
                    .child(this.i18n.text(Key::TranslationServerPrivacy))
                    .into_any_element()
            })
            .keywords([i18n.text(Key::TranslationBackendExternal)]),
        ];
        let server = self.translation.server.clone();
        items.push(element_item(this, move |this, _, cx| {
            let text = match &server {
                ServerView::Reading => this.i18n.text(Key::TranslationServerReading),
                ServerView::Failed(_) | ServerView::Incompatible => {
                    this.i18n.text(Key::TranslationServerUnreadable)
                }
                ServerView::Read(state) => match service::shown_server(state) {
                    Some([url, model]) => this.i18n.format(
                        Key::TranslationServerSharedStatus,
                        &[("url", &url), ("model", &model)],
                    ),
                    None => this.i18n.text(Key::TranslationServerSharedStatusNone),
                },
            };
            div()
                .debug_selector(|| "translation-server-shared-status".into())
                .text_color(settings_theme::palette(cx).text_secondary)
                .child(text)
                .into_any_element()
        }));
        items.extend(self.translation_server_rows(this));
        items.push(element_item(this, |this, _, cx| {
            div()
                .flex()
                .child(
                    settings_theme::button("translation-server-apply", true, cx)
                        .debug_selector(|| "translation-server-apply".into())
                        .tab_index(0)
                        .child(this.i18n.text(Key::TranslationServerApply))
                        .on_click(
                            cx.listener(|this, _, _, cx| this.apply_server_settings(None, cx)),
                        ),
                )
                .into_any_element()
        }));
        items.extend(self.key_store_rows(this));
        items
    }

    /// Where the service keeps the key (#2016): its setting, not this app's
    /// credential store.
    fn key_store_rows(&self, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        let Some(state) = self.translation.server.state() else {
            return Vec::new();
        };
        let place = |kind| {
            i18n.text(match kind {
                CredentialBackendKind::System => Key::CredentialSystem,
                CredentialBackendKind::LocalFile => Key::CredentialLocal,
            })
        };
        key_store_items(
            this,
            KeyStoreRows {
                title: i18n.text(Key::TranslationServerKeyStore).into(),
                hint: i18n.text(Key::TranslationServerKeyStoreHint).into(),
                system: place(CredentialBackendKind::System).into(),
                local: place(CredentialBackendKind::LocalFile).into(),
                current: state.store,
                old_service: i18n.text(Key::TranslationServerKeyStoreOldService).into(),
                left: state
                    .left
                    .map(|left| i18n.translation_server_key_store_left(&place(left)).into()),
                confirm: self.translation.store_choice.asking().map(|asked| {
                    let unread = asked
                        .leave
                        .then(|| i18n.text(Key::TranslationServerKeyStoreUnread));
                    let plain = (asked.to == CredentialBackendKind::LocalFile)
                        .then(|| i18n.credential_local_detail(&secrets::local_path_text()));
                    let yes = if asked.leave {
                        Key::TranslationServerKeyStoreUnreadConfirm
                    } else {
                        Key::CredentialSwitchConfirm
                    };
                    [
                        unread
                            .into_iter()
                            .chain(plain)
                            .collect::<Vec<_>>()
                            .join("\n")
                            .into(),
                        i18n.text(yes).into(),
                        i18n.text(Key::Cancel).into(),
                    ]
                }),
                choose: Self::choose_key_store,
                answer: Self::answer_key_store,
                button: settings_model_button,
            },
        )
    }

    pub(crate) fn choose_key_store(&mut self, to: CredentialBackendKind, cx: &mut Context<Self>) {
        let server = self.translation.server.state();
        if let Some(chosen) = self.translation.store_choice.choose(server, to) {
            self.move_server_key(chosen, cx);
        }
        cx.notify();
    }

    pub(crate) fn answer_key_store(&mut self, yes: bool, cx: &mut Context<Self>) {
        if let Some(chosen) = self.translation.store_choice.answer(yes) {
            self.move_server_key(chosen, cx);
        }
        cx.notify();
    }

    fn move_server_key(&mut self, chosen: StoreMove, cx: &mut Context<Self>) {
        let Some((client, _)) = translate_daemon::daemon() else {
            return;
        };
        service::server_request(
            client,
            move |client| client.move_server_key(chosen.to, chosen.revision, chosen.leave),
            |this, result, cx| {
                match result {
                    Ok(state) => {
                        this.translation.server = ServerView::Read(state);
                        this.feedback = Some(this.i18n.text(Key::TranslationServerKeyStoreMoved));
                    }
                    Err(error) => {
                        this.refresh_translation_server(cx);
                        this.say_server_failure(Key::TranslationServerKeyStoreFailed, &error);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    /// The address, the model and the key of the server: the rows both
    /// products show, with this window's fields and key operations.
    fn translation_server_rows(&self, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        let field = |id: &'static str, label: Key, hint: Key| {
            let input = self
                .settings
                .item_field(id)
                .expect("translation server field is registered")
                .clone();
            ServerField {
                id,
                label: i18n.text(label).into(),
                hint: i18n.text(hint).into(),
                input,
            }
        };
        let rows = server_items(
            this,
            ServerRows {
                url: field(
                    "translation-server-url",
                    Key::TranslationServerUrl,
                    Key::TranslationServerUrlHint,
                ),
                model: field(
                    "translation-server-model",
                    Key::TranslationServerModel,
                    Key::TranslationServerModelHint,
                ),
                key_missing: i18n.text(Key::TranslationServerKeyNone).into(),
                key_current: i18n.text(Key::TranslationServerKeySaved).into(),
                key_other: i18n.text(Key::TranslationServerKeyOtherAddress).into(),
                // Said of the key only once the service has answered.
                key_unavailable: i18n
                    .text(match self.translation.server {
                        ServerView::Reading => Key::TranslationServerReading,
                        ServerView::Failed(_) | ServerView::Incompatible => {
                            Key::TranslationServerUnreadable
                        }
                        ServerView::Read(_) => Key::TranslationServerKeyUnavailable,
                    })
                    .into(),
                field_width: px(crate::settings_items::TEXT_FIELD_WIDTH),
                state: Rc::new(|this, _| ServerState {
                    settings: ServerSettings {
                        key: this.translation.server.key(),
                    },
                    warning: server_problem(&this.saved.experimental)
                        .map(|key| this.i18n.text(key).into()),
                }),
                key_controls: Rc::new(|this, settings, _, cx| this.server_key_row(settings, cx)),
            },
        );
        // Each row is found by its own texts, and the key's by the key's.
        let texts = [
            [Key::TranslationServerUrl, Key::TranslationServerUrlHint],
            [Key::TranslationServerModel, Key::TranslationServerModelHint],
            [Key::TranslationServerKey, Key::TranslationServerKeyHint],
        ];
        rows.into_iter()
            .zip(texts)
            .map(|(row, keys)| {
                let texts = keys.map(|key| i18n.text(key));
                row.keywords(texts.clone())
                    .english(&[texts[0].as_str(), texts[1].as_str()])
            })
            .collect()
    }

    /// The state of the API key, the field for a new one and its buttons.
    /// The key is written to the credential store at once; the field is
    /// emptied and never shows a saved key.
    fn server_key_row(&mut self, settings: &ServerSettings, cx: &mut Context<Self>) -> AnyElement {
        let i18n = &self.i18n;
        // Showing the row never reads the store (#642); the safe snapshot
        // of the shared server rows says whether a key is saved.
        // A copy left behind is deleted the same way.
        let has_saved = matches!(
            settings.key_status(),
            ServerKeyStatus::ForCurrentUrl | ServerKeyStatus::ForOtherUrl
        ) || self
            .translation
            .server
            .state()
            .is_some_and(|state| state.left.is_some());
        key_controls(
            KeyControls {
                input: self.translation_key.clone(),
                width: px(crate::settings_items::TEXT_FIELD_WIDTH),
                save: i18n.text(Key::TranslationServerKeySave).into(),
                delete: has_saved.then(|| i18n.text(Key::TranslationServerKeyDelete).into()),
                hint: Some(i18n.text(Key::TranslationServerKeyHint).into()),
                save_action: Box::new(cx.listener(|this, _, _, cx| this.save_server_key(cx))),
                delete_action: Box::new(cx.listener(|this, _, _, cx| this.delete_server_key(cx))),
                button: settings_model_button,
            },
            cx,
        )
    }

    /// Makes the address and model of the fields the service's, with `key`
    /// saved for that address. Only when that worked does this product allow
    /// that destination: what is typed in the field allows nothing.
    fn apply_server_settings(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        let text = |id| {
            self.settings
                .item_field(id)
                .map(|field| field.read(cx).text().trim().to_owned())
                .unwrap_or_default()
        };
        let url = text("translation-server-url");
        let model = text("translation-server-model");
        let problem = url_problem(&url)
            .or_else(|| model.is_empty().then_some(Key::TranslationServerNotSetUp));
        let daemon = translate_daemon::daemon();
        // A key goes with the revision this window shows, so that it is not
        // saved where the screen does not say.
        let shown = key.map(|key| {
            self.translation
                .server
                .key_save_revision(
                    |key| self.i18n.text_named(key),
                    Key::TranslationServerApplyFailed.as_str(),
                )
                .map(|shown| (key, shown))
        });
        let key = match shown.transpose() {
            Ok(key) => key,
            Err(said) => {
                self.refresh_translation_server(cx);
                self.show_server_failure(said);
                cx.notify();
                return;
            }
        };
        let (None, Some((client, _))) = (problem, daemon) else {
            // Nothing is written: not the key, and not the address.
            self.feedback = Some(
                self.i18n
                    .text(problem.unwrap_or(Key::TranslationServerApplyFailed)),
            );
            cx.notify();
            return;
        };
        let with_key = key.is_some();
        let allowed = url.clone();
        service::server_request(
            client,
            move |client| {
                let key = key.as_ref().map(|(key, shown)| (key.as_str(), *shown));
                client.apply_server(&url, &model, key)
            },
            move |this: &mut Self, result, cx| {
                match result {
                    Ok(state) => {
                        this.translation.server = ServerView::Read(state);
                        this.settings
                            .values
                            .experimental
                            .translation_server_allowed_url = allowed;
                        this.save_translation(cx);
                        let done = if with_key {
                            this.translation_key
                                .update(cx, |field, cx| field.set_text("", cx));
                            Key::TranslationServerKeySavedFeedback
                        } else {
                            Key::TranslationServerApplied
                        };
                        // What kept the settings file from being written
                        // stays said.
                        if this.feedback.is_none() {
                            this.feedback = Some(this.i18n.text(done));
                        }
                    }
                    Err(error) => {
                        this.refresh_translation_server(cx);
                        this.say_server_failure(Key::TranslationServerApplyFailed, &error);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Says in the status line why `operation` failed.
    fn say_server_failure(&mut self, operation: Key, error: &cayenchat_translate::Error) {
        let said =
            service::server_failure(|key| self.i18n.text_named(key), operation.as_str(), error);
        self.show_server_failure(said);
    }

    fn show_server_failure(&mut self, said: String) {
        self.translation.key_error = Some(said.clone());
        self.feedback = Some(said);
    }

    /// Applies the fields and saves the typed key in the service, which keeps
    /// it in its own store.
    pub(crate) fn save_server_key(&mut self, cx: &mut Context<Self>) {
        let key = self.translation_key.read(cx).text().trim().to_owned();
        if key.is_empty() {
            self.feedback = Some(self.i18n.text(Key::TranslationServerKeyRequired));
            cx.notify();
            return;
        }
        self.apply_server_settings(Some(key), cx);
    }

    pub(crate) fn delete_server_key(&mut self, cx: &mut Context<Self>) {
        let Some((client, _)) = translate_daemon::daemon() else {
            return;
        };
        // The key this window was shown: one saved since is not deleted.
        let Some(revision) = self
            .translation
            .server
            .state()
            .map(|state| state.server.key_revision)
        else {
            self.feedback = Some(self.i18n.text(Key::TranslationServerApplyFailed));
            cx.notify();
            return;
        };
        service::server_request(
            client,
            move |client| client.delete_server_key(revision),
            |this, result, cx| {
                match result {
                    Ok(state) => {
                        this.translation.server = ServerView::Read(state);
                        this.feedback =
                            Some(this.i18n.text(Key::TranslationServerKeyDeletedFeedback));
                    }
                    Err(error) => {
                        this.refresh_translation_server(cx);
                        this.say_server_failure(Key::TranslationServerKeyDeleteFailed, &error);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    /// The switch and the settings of the uses, shown once there is a model
    /// or an external server, whether the switch is on or off. `models`: the
    /// rows of the local models (an external server has its own model).
    fn use_items(&self, this: &WeakEntity<Self>, models: bool) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        let on = self.settings.values.experimental.translation;
        let toggle = this.clone();
        let switch = SettingItem::new(
            i18n.text(Key::TranslationSwitch),
            switch_field(i18n.text(Key::TranslationSwitch), on, move |_, cx| {
                let _ = toggle.update(cx, |this, cx| this.toggle_translation(cx));
            }),
        )
        .english(&[
            &i18n.text(Key::TranslationSwitch),
            &i18n.text(Key::TranslationSwitchHint),
        ])
        .description(i18n.text(Key::TranslationSwitchHint));
        let mut items = vec![switch];
        let mut table = |table| items.extend(self.kit_table(table, this));
        use crate::settings_items as tables;
        table(tables::EXPERIMENTAL_TRANSLATION);
        table(tables::EXPERIMENTAL_TRANSLATE_SEND);
        if models {
            table(tables::EXPERIMENTAL_TRANSLATE_SEND_MODEL);
        }
        // A model a use is set to and that is not downloaded: said right
        // here.
        if on && models {
            for model in self.missing_selected_models() {
                items.push(
                    element_item(this, move |this, _, cx| {
                        this.missing_model_notice(model, cx)
                    })
                    .keywords([model_name(i18n, model)]),
                );
            }
        }
        items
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
            .flex_col()
            .items_start()
            .gap_2()
            .child(div().w_full().min_w_0().text_color(color).child(text))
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

    /// The models the two uses are set to that are not downloaded and not
    /// being downloaded, each once.
    fn missing_selected_models(&self) -> Vec<ModelId> {
        let experimental = &self.settings.values.experimental;
        let default = model_id(experimental.translation_model);
        let uses = [
            default,
            experimental.translate_send_model.map_or(default, model_id),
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

    /// "This model is chosen but not downloaded". It is obtained from its row
    /// in the list, where the license is shown, or another one is chosen.
    fn missing_model_notice(&mut self, model: ModelId, cx: &mut Context<Self>) -> AnyElement {
        let theme = settings_theme::palette(cx);
        let i18n = &self.i18n;
        let text = i18n.translation_model_selected_missing(
            &model_name(i18n, model),
            &size_text(model.spec().bytes),
        );
        div()
            .min_w_0()
            .text_color(theme.warning)
            .child(text)
            .into_any_element()
    }

    /// The license shown before a download: what it says that matters here,
    /// and the full text of the publisher.
    fn license_panel(
        &mut self,
        model: ModelId,
        closing: Option<(Pixels, u64)>,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = settings_theme::palette(cx);
        let i18n = &self.i18n;
        let spec = model.spec();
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
            .child(i18n.translation_license_intro(&model_name(i18n, model), &size, spec.repo))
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
                                    this.accept_translation_license(model, cx)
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
                    ("translation-license-open", slot(model)),
                    Animation::new(Duration::from_millis(CONSENT_FADE_MS)),
                    |panel, delta| panel.opacity(delta),
                )
                .into_any_element()
        }
    }

    /// One model's state and the buttons that fit it.
    fn model_row(&mut self, model: ModelId, cx: &mut Context<Self>) -> AnyElement {
        let i18n = &self.i18n;
        let code = model.code();
        let entry = self.translation.entry(model);
        let status = model_status(
            entry,
            model.spec().bytes,
            &ModelStatusTexts {
                downloading: &|percent, done, size| {
                    i18n.translation_model_downloading(percent, done, size)
                },
                verifying: &|percent| i18n.translation_model_verifying(percent),
                ready: &|size| i18n.translation_model_ready(size),
                missing: &|size| i18n.translation_model_missing(size),
            },
        );
        cayenchat_translate_ui::settings::model_row(
            code,
            entry,
            ModelRowLabels {
                status: status.into(),
                cancel: i18n.text(Key::TranslationModelCancel).into(),
                remove: i18n.text(Key::TranslationModelRemove).into(),
                retry: i18n.text(Key::TranslationModelRetry).into(),
                download: i18n.text(Key::TranslationModelDownload).into(),
                cancel_action: Box::new(
                    cx.listener(move |this, _, _, cx| this.ask_model(Operation::Cancel, model, cx)),
                ),
                remove_action: Box::new(
                    cx.listener(move |this, _, _, cx| this.ask_model(Operation::Remove, model, cx)),
                ),
                retry_action: Box::new(
                    cx.listener(move |this, _, _, cx| this.ask_model(Operation::Fetch, model, cx)),
                ),
                download_action: Box::new(
                    cx.listener(move |this, _, _, cx| this.ask_model_license(model, cx)),
                ),
                button: settings_model_button,
            },
            cx,
        )
    }
}

fn settings_model_button(
    id: String,
    label: SharedString,
    click: ModelActionHandler,
    app: &App,
) -> AnyElement {
    let selector = id.clone();
    settings_theme::button(id, false, app)
        .debug_selector(move || selector.clone())
        .child(label)
        .on_click(click)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use super::{Model, ModelId, slot};
    use crate::{SettingsWindow, settings_file::TestFile, translation::put_test_model};
    use cayenchat_storage::TranslationModel as M;
    use cayenchat_translate::CancelToken;
    use cayenchat_translate::Error;
    use cayenchat_translate::daemon::{Failure, ModelError, ModelStatus, Work};
    use cayenchat_translate::download::{Phase, Progress};
    use cayenchat_translate_ui::models::{Operation, Service};
    use gpui::{Context, Entity, TestAppContext, VisualTestContext};

    /// The daemon's model files, as far as a window can tell: what it says
    /// of each model, the requests it was sent, and what it answers them
    /// (success unless a refusal is queued). A request that succeeds does
    /// what the daemon would.
    #[derive(Default)]
    struct FakeModels {
        statuses: Mutex<Vec<ModelStatus>>,
        sent: Mutex<Vec<(Operation, ModelId)>>,
        refusals: Mutex<VecDeque<ModelError>>,
        looks: Mutex<usize>,
        /// The number of the last download started.
        jobs: Mutex<u64>,
    }

    impl FakeModels {
        fn new() -> Arc<Self> {
            let fake = Self::default();
            *fake.statuses.lock().unwrap() = ModelId::ALL
                .map(|model| ModelStatus {
                    model,
                    installed: false,
                    partial: 0,
                    installed_by: None,
                    work: Work::Idle,
                })
                .to_vec();
            Arc::new(fake)
        }

        fn say(&self, model: ModelId, installed: bool, partial: u64, work: Work) {
            self.statuses.lock().unwrap()[slot(model)] = ModelStatus {
                model,
                installed,
                partial,
                installed_by: None,
                work,
            };
        }

        /// The last download started puts the file of `model` there.
        fn install(&self, model: ModelId) {
            put_test_model(model, true);
            self.say(model, true, 0, Work::Idle);
            self.statuses.lock().unwrap()[slot(model)].installed_by =
                Some(*self.jobs.lock().unwrap());
        }

        fn sent(&self) -> Vec<(Operation, ModelId)> {
            self.sent.lock().unwrap().clone()
        }
    }

    impl Service for FakeModels {
        fn models(&self) -> Result<Vec<ModelStatus>, Error> {
            *self.looks.lock().unwrap() += 1;
            Ok(self.statuses.lock().unwrap().clone())
        }

        fn operate(&self, operation: Operation, model: ModelId) -> Result<Option<u64>, ModelError> {
            self.sent.lock().unwrap().push((operation, model));
            if let Some(refusal) = self.refusals.lock().unwrap().pop_front() {
                return Err(refusal);
            }
            let partial = self.statuses.lock().unwrap()[slot(model)].partial;
            match operation {
                Operation::Fetch => self.say(
                    model,
                    false,
                    partial,
                    Work::Downloading(Progress {
                        phase: Phase::Downloading,
                        done: partial,
                        total: 10,
                    }),
                ),
                Operation::Cancel => self.say(model, false, partial.max(1), Work::Idle),
                Operation::Remove => self.say(model, false, 0, Work::Idle),
            }
            if operation != Operation::Fetch {
                return Ok(None);
            }
            let mut jobs = self.jobs.lock().unwrap();
            *jobs += 1;
            Ok(Some(*jobs))
        }
    }

    /// Makes the windows of this test ask `fake` for the models.
    fn with_models(fake: &Arc<FakeModels>) {
        crate::translate_daemon::set_models(Some(fake.clone()));
    }

    /// What the daemon says of every model, as this window shows them now.
    fn statuses(form: &SettingsWindow) -> Vec<ModelStatus> {
        ModelId::ALL
            .map(|model| {
                let entry = form.translation.entry(model);
                ModelStatus {
                    model,
                    installed: entry.installed,
                    partial: u64::from(entry.partial),
                    installed_by: None,
                    work: match &entry.state {
                        Model::Downloading { progress } => Work::Downloading(*progress),
                        _ => Work::Idle,
                    },
                }
            })
            .to_vec()
    }

    /// The daemon says this of `model` (and the rest as it was).
    fn said(
        form: &mut SettingsWindow,
        model: ModelId,
        installed: bool,
        partial: u64,
        work: Work,
        cx: &mut Context<SettingsWindow>,
    ) {
        said_by(form, model, installed, partial, None, work, cx);
    }

    fn said_by(
        form: &mut SettingsWindow,
        model: ModelId,
        installed: bool,
        partial: u64,
        installed_by: Option<u64>,
        work: Work,
        cx: &mut Context<SettingsWindow>,
    ) {
        let mut all = statuses(form);
        all[slot(model)] = ModelStatus {
            model,
            installed,
            installed_by,
            partial,
            work,
        };
        form.models_answered(all, cx);
    }

    fn progress() -> Work {
        Work::Downloading(Progress {
            phase: Phase::Downloading,
            done: 1,
            total: 2,
        })
    }

    fn open(
        cx: &mut TestAppContext,
        default: M,
        send: Option<M>,
        on: bool,
    ) -> (Entity<SettingsWindow>, &mut VisualTestContext) {
        crate::support::install_test_globals(cx);
        let mut settings = crate::settings_with_channels("#a");
        settings.experimental.translation = on;
        settings.experimental.translation_model = default;
        settings.experimental.translate_send_model = send;
        // Only the 0.8B is on this test's disk.
        put_test_model(ModelId::Plamo0_8b, true);
        let owner = cx.add_window({
            let settings = settings.clone();
            move |window, cx| crate::ChatWindow::with_settings(settings, None, window, cx)
        });
        let (form, vcx) = cx
            .add_window_view(|window, cx| SettingsWindow::new(owner, settings.clone(), window, cx));
        vcx.run_until_parked();
        (form, vcx)
    }

    /// Settings that never had a model: the first setup is still to come.
    fn open_without_models(
        cx: &mut TestAppContext,
        default: M,
        on: bool,
    ) -> (Entity<SettingsWindow>, &mut VisualTestContext) {
        let (form, cx) = open(cx, default, None, on);
        put_test_model(ModelId::Plamo0_8b, false);
        form.update(cx, |form, _| {
            form.translation.entry_mut(ModelId::Plamo0_8b).installed = false;
        });
        (form, cx)
    }

    /// A download this window asked for, as the daemon reports it.
    fn downloading(form: &mut SettingsWindow, model: ModelId, cx: &mut Context<SettingsWindow>) {
        form.translation.asked.insert(model, Some(1));
        let partial = u64::from(form.translation.entry(model).partial);
        said(form, model, false, partial, progress(), cx);
    }

    /// How a download ended, as the daemon tells it.
    enum Ended {
        Installed,
        Failed(Failure),
        /// Cancelled: what was fetched stays.
        Stopped,
    }

    fn finish(
        form: &mut SettingsWindow,
        model: ModelId,
        ended: Ended,
        cx: &mut Context<SettingsWindow>,
    ) {
        downloading(form, model, cx);
        match ended {
            Ended::Installed => {
                // The daemon named the file: it is on this test's disk.
                put_test_model(model, true);
                said_by(form, model, true, 0, Some(1), Work::Idle, cx);
            }
            Ended::Failed(failure) => said(form, model, false, 1, Work::Failed(failure), cx),
            Ended::Stopped => said(form, model, false, 1, Work::Idle, cx),
        }
    }

    /// Takes the file of `model` away and tells the form.
    fn remove(form: &mut SettingsWindow, model: ModelId, cx: &mut Context<SettingsWindow>) {
        put_test_model(model, false);
        said(form, model, false, 0, Work::Idle, cx);
    }

    #[gpui::test]
    fn a_model_lost_or_added_outside_the_window_is_seen_when_the_tab_is_shown(
        cx: &mut TestAppContext,
    ) {
        use crate::settings_window::SettingsTab;
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        fake.say(ModelId::Plamo0_8b, true, 0, Work::Idle);
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        cx.run_until_parked();
        // Another process removed it.
        fake.say(ModelId::Plamo0_8b, false, 0, Work::Idle);
        put_test_model(ModelId::Plamo0_8b, false);
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        cx.run_until_parked();
        form.update(cx, |form, cx| {
            assert!(!form.translation.any_installed());
            // It was there, so the off is kept for the next one.
            assert!(form.settings.values.experimental.translation_set_up);
            finish(form, ModelId::Plamo2b, Ended::Installed, cx);
            assert_eq!(choice(form), (false, M::Plamo0_8b));
        });
        // Another product got a model, and is getting another.
        fake.say(ModelId::Plamo8b, true, 0, Work::Idle);
        fake.say(ModelId::Plamo31b, false, 5, progress());
        form.update(cx, |form, cx| form.sync_translation_models(cx));
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert!(form.translation.entry(ModelId::Plamo8b).installed);
            // The download under way is shown as one.
            let entry = form.translation.entry(ModelId::Plamo31b);
            assert!(entry.is_downloading() && !entry.installed && entry.partial);
        });
    }

    #[gpui::test]
    fn a_partial_file_made_or_removed_outside_the_window_is_seen_when_the_tab_is_shown(
        cx: &mut TestAppContext,
    ) {
        use crate::settings_window::SettingsTab;
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        for there in [true, false] {
            fake.say(ModelId::Plamo2b, false, u64::from(there), Work::Idle);
            form.update(cx, |form, cx| {
                form.show_tab(SettingsTab::Connection, cx);
                form.show_tab(SettingsTab::Experimental, cx);
            });
            cx.run_until_parked();
            form.read_with(cx, |form, _| {
                assert_eq!(form.translation.entry(ModelId::Plamo2b).partial, there);
            });
        }
    }

    /// The daemon's download goes on without a request: the window looks
    /// again after a moment while one runs, and stops looking when none does.
    #[gpui::test]
    fn the_window_keeps_looking_while_a_download_runs(cx: &mut TestAppContext) {
        use crate::settings_window::SettingsTab;
        use std::time::Duration;
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        fake.say(ModelId::Plamo2b, false, 1, progress());
        let looks = || *fake.looks.lock().unwrap();
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        cx.run_until_parked();
        let first = looks();
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        assert!(looks() > first, "no look while the download runs");
        // The download ended in the daemon: the window sees it and stops.
        put_test_model(ModelId::Plamo2b, true);
        fake.say(ModelId::Plamo2b, true, 0, Work::Idle);
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert!(form.translation.entry(ModelId::Plamo2b).installed);
        });
        let done = looks();
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        assert_eq!(looks(), done, "kept looking with nothing running");
    }

    #[gpui::test]
    fn a_model_found_at_startup_ends_the_first_setup_of_older_settings(cx: &mut TestAppContext) {
        crate::support::install_test_globals(cx);
        let settings = crate::settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let start = |cx: &mut TestAppContext| {
            let settings = settings.clone();
            cx.add_window(move |window, cx| {
                crate::ChatWindow::with_settings(settings, None, window, cx)
            });
            crate::settings_file::load().unwrap().unwrap().experimental
        };
        assert!(!start(cx).translation_set_up);
        put_test_model(ModelId::Plamo2b, true);
        let experimental = start(cx);
        assert!(experimental.translation_set_up && !experimental.translation);
    }

    /// The daemon installs the file itself, so a window that goes (also on a
    /// quit) leaves the download to it: nothing is cancelled, and the next
    /// window or the other product sees the model.
    #[gpui::test]
    fn closing_the_window_leaves_the_download_to_the_daemon(cx: &mut TestAppContext) {
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        form.update(cx, |form, cx| {
            form.ask_model_license(ModelId::Plamo2b, cx);
            form.accept_translation_license(ModelId::Plamo2b, cx);
        });
        cx.run_until_parked();
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert_eq!(fake.sent(), [(Operation::Fetch, ModelId::Plamo2b)]);
    }

    #[gpui::test]
    fn a_model_lost_during_a_download_is_seen_with_the_new_one(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        form.update(cx, |form, cx| {
            downloading(form, ModelId::Plamo2b, cx);
            // One look tells both: the old model is gone and the new one is
            // there.
            put_test_model(ModelId::Plamo0_8b, false);
            put_test_model(ModelId::Plamo2b, true);
            let mut all = statuses(form);
            all[slot(ModelId::Plamo0_8b)].installed = false;
            all[slot(ModelId::Plamo2b)].installed = true;
            all[slot(ModelId::Plamo2b)].work = Work::Idle;
            form.models_answered(all, cx);
            assert!(!form.translation.entry(ModelId::Plamo0_8b).installed);
            assert!(form.translation.entry(ModelId::Plamo2b).installed);
            // The default is the daemon's to keep, not this window's.
            assert_eq!(choice(form), (false, M::Plamo0_8b));
        });
    }

    fn choice(form: &SettingsWindow) -> (bool, M) {
        let experimental = &form.settings.values.experimental;
        (experimental.translation, experimental.translation_model)
    }

    #[gpui::test]
    fn the_first_model_obtained_here_turns_the_switch_on(cx: &mut TestAppContext) {
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        form.update(cx, |form, cx| {
            // A failure or a cancellation changes nothing.
            finish(form, ModelId::Plamo8b, Ended::Failed(Failure::Mismatch), cx);
            finish(form, ModelId::Plamo2b, Ended::Stopped, cx);
            assert_eq!(choice(form), (false, M::Plamo0_8b));
            assert!(!form.settings.values.experimental.translation_set_up);
            assert!(!form.translation.any_installed());
            finish(form, ModelId::Plamo8b, Ended::Installed, cx);
            // The default model is the daemon's, which sets it itself.
            assert_eq!(choice(form), (true, M::Plamo0_8b));
            // A second model changes nothing.
            finish(form, ModelId::Plamo2b, Ended::Installed, cx);
            assert_eq!(choice(form), (true, M::Plamo0_8b));
            // Nor does it after the user switched off.
            form.toggle_translation(cx);
            finish(form, ModelId::Plamo31b, Ended::Installed, cx);
            assert_eq!(choice(form), (false, M::Plamo0_8b));
        });
    }

    /// A download that Cayenslate started and this window only watched, or
    /// one that ended with the window closed, does not decide this
    /// product's switch.
    #[gpui::test]
    fn a_model_obtained_by_the_other_product_leaves_the_switch_alone(cx: &mut TestAppContext) {
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        form.update(cx, |form, cx| {
            said(form, ModelId::Plamo2b, false, 0, progress(), cx);
            put_test_model(ModelId::Plamo2b, true);
            said(form, ModelId::Plamo2b, true, 0, Work::Idle, cx);
            assert!(form.translation.entry(ModelId::Plamo2b).installed);
            assert_eq!(choice(form), (false, M::Plamo0_8b));
            assert!(!form.settings.values.experimental.translation_set_up);
        });
    }

    /// Asks for `model` as the user does, and lets the daemon answer.
    fn ask_for(form: &Entity<SettingsWindow>, model: ModelId, cx: &mut VisualTestContext) {
        form.update(cx, |form, cx| {
            form.ask_model_license(model, cx);
            form.accept_translation_license(model, cx);
        });
        cx.run_until_parked();
    }

    /// The window looks at the daemon again.
    fn look(form: &Entity<SettingsWindow>, cx: &mut VisualTestContext) {
        form.update(cx, |form, cx| form.sync_translation_models(cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_download_stopped_elsewhere_is_no_longer_this_windows(cx: &mut TestAppContext) {
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        ask_for(&form, ModelId::Plamo2b, cx);
        // Cayenslate stops it and gets the same model itself at once: no look
        // of this window falls between the two.
        fake.operate(Operation::Cancel, ModelId::Plamo2b).unwrap();
        fake.operate(Operation::Fetch, ModelId::Plamo2b).unwrap();
        look(&form, cx);
        fake.install(ModelId::Plamo2b);
        look(&form, cx);
        form.read_with(cx, |form, _| {
            assert!(form.translation.entry(ModelId::Plamo2b).installed);
            assert_eq!(choice(form), (false, M::Plamo0_8b));
            assert!(!form.settings.values.experimental.translation_set_up);
        });
    }

    #[gpui::test]
    fn another_model_got_here_leaves_the_switch_alone(cx: &mut TestAppContext) {
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        // Cayenslate got the first one.
        put_test_model(ModelId::Plamo8b, true);
        fake.say(ModelId::Plamo8b, true, 0, Work::Idle);
        look(&form, cx);
        ask_for(&form, ModelId::Plamo2b, cx);
        fake.install(ModelId::Plamo2b);
        look(&form, cx);
        form.read_with(cx, |form, _| {
            assert_eq!(choice(form), (false, M::Plamo0_8b));
            assert!(form.settings.values.experimental.translation_set_up);
        });
    }

    #[gpui::test]
    fn the_first_model_asked_for_here_turns_the_switch_on(cx: &mut TestAppContext) {
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        ask_for(&form, ModelId::Plamo2b, cx);
        // A look may see the file before the daemon names who installed it.
        put_test_model(ModelId::Plamo2b, true);
        fake.say(ModelId::Plamo2b, true, 0, Work::Idle);
        look(&form, cx);
        form.read_with(cx, |form, _| {
            assert_eq!(choice(form), (false, M::Plamo0_8b))
        });
        fake.install(ModelId::Plamo2b);
        look(&form, cx);
        form.read_with(cx, |form, _| {
            assert_eq!(choice(form), (true, M::Plamo0_8b));
        });
    }

    #[gpui::test]
    fn an_off_stays_off_when_a_model_is_obtained_again(cx: &mut TestAppContext) {
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        form.update(cx, |form, cx| {
            finish(form, ModelId::Plamo8b, Ended::Installed, cx);
            form.toggle_translation(cx);
            remove(form, ModelId::Plamo8b, cx);
            // The default model is the daemon's to replace.
            finish(form, ModelId::Plamo2b, Ended::Installed, cx);
            assert_eq!(choice(form), (false, M::Plamo0_8b));
        });
        // A default that is not there stays chosen while another model works.
        form.update(cx, |form, cx| {
            form.settings.values.experimental.translation_model = M::Plamo31b;
            finish(form, ModelId::Plamo8b, Ended::Installed, cx);
            assert_eq!(choice(form), (false, M::Plamo31b));
        });
    }

    #[gpui::test]
    fn settings_saved_before_the_first_setup_was_recorded_keep_their_switch(
        cx: &mut TestAppContext,
    ) {
        // Off with a model there: removing it records that there was one.
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        form.update(cx, |form, cx| {
            remove(form, ModelId::Plamo0_8b, cx);
            finish(form, ModelId::Plamo0_8b, Ended::Installed, cx);
            assert_eq!(choice(form), (false, M::Plamo0_8b));
        });
        // On with no model: it stays on.
        let (form, cx) = open_without_models(cx, M::Plamo8b, true);
        form.update(cx, |form, cx| {
            finish(form, ModelId::Plamo0_8b, Ended::Installed, cx);
            assert_eq!(choice(form), (true, M::Plamo8b));
        });
        // Deleting only the partial file of a failed download records nothing.
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        form.update(cx, |form, cx| {
            finish(form, ModelId::Plamo2b, Ended::Failed(Failure::Mismatch), cx);
            remove(form, ModelId::Plamo2b, cx);
            finish(form, ModelId::Plamo2b, Ended::Installed, cx);
            assert_eq!(choice(form), (true, M::Plamo0_8b));
        });
    }

    #[gpui::test]
    fn the_switch_neither_asks_nor_stops_a_download(cx: &mut TestAppContext) {
        // The default is not there but another model is.
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open(cx, M::Plamo8b, None, false);
        form.update(cx, |form, cx| {
            downloading(form, ModelId::Plamo8b, cx);
            form.toggle_translation(cx);
            assert!(form.settings.values.experimental.translation);
            form.toggle_translation(cx);
            assert!(!form.settings.values.experimental.translation);
            assert!(form.translation.consent.is_none());
            assert!(form.translation.entry(ModelId::Plamo8b).is_downloading());
        });
        cx.run_until_parked();
        // Nothing was asked of the daemon.
        assert_eq!(fake.sent(), []);
    }

    #[gpui::test]
    fn the_other_settings_are_shown_only_with_a_model(cx: &mut TestAppContext) {
        use crate::settings_window::SettingsTab;
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, true);
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        cx.run_until_parked();
        let rows = |form: &Entity<SettingsWindow>, cx: &mut VisualTestContext| {
            let weak = form.downgrade();
            form.read_with(cx, |form, _| form.translation_items(&weak).len())
        };
        // What translates, the guidance, the hint on the models and their
        // four rows.
        let without = 7;
        assert_eq!(rows(&form, cx), without);
        crate::support::scroll_settings_to(cx, "translation-needs-model");
        form.update(cx, |form, cx| {
            // The daemon makes the first model its default; this is the copy.
            form.settings.values.experimental.translation_model = M::Plamo2b;
            finish(form, ModelId::Plamo2b, Ended::Installed, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("translation-needs-model").is_none());
        // Off keeps them shown.
        let on = rows(&form, cx);
        assert!(on > without);
        form.update(cx, |form, cx| form.toggle_translation(cx));
        let missing = form.read_with(cx, |form, _| form.missing_selected_models().len());
        assert_eq!(missing, 0);
        assert_eq!(rows(&form, cx), on);
    }

    #[gpui::test]
    fn the_device_and_where_the_model_runs_are_shown_with_a_model(cx: &mut TestAppContext) {
        use crate::settings_window::SettingsTab;
        let (form, cx) = open(cx, M::Plamo0_8b, None, true);
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        cx.run_until_parked();
        let rows = |form: &Entity<SettingsWindow>, cx: &mut VisualTestContext| {
            let weak = form.downgrade();
            form.read_with(cx, |form, _| form.device_items(&weak).len())
        };
        // The note that the settings are shared, the default model, the device
        // and the device in use.
        assert_eq!(rows(&form, cx), 4);
        crate::support::scroll_settings_to(cx, "translation-device-in-use-NotLoaded");
        assert!(
            cx.debug_bounds("translation-device-in-use-NotLoaded")
                .is_some()
        );
    }

    #[gpui::test]
    fn choosing_the_device_redraws_the_device_in_use_once_saved(cx: &mut TestAppContext) {
        use crate::settings_window::SettingsTab;
        use cayenchat_storage::TranslationDevice;
        use cayenchat_translate::{Language, Request, Translator};
        let (form, cx) = open(cx, M::Plamo0_8b, None, true);
        // A model loaded on the CPU, before any choice.
        let owner = form.read_with(cx, |form, _| form.owner);
        let (done, loaded) = std::sync::mpsc::channel();
        owner
            .update(cx, |chat, _, _| {
                chat.translation
                    .use_translator(Translator::from_fn(|_, _| Ok(String::new())));
                let translator = chat.translation.translator(|_| None).unwrap();
                translator
                    .submit(
                        Request {
                            text: "a".into(),
                            source: None,
                            target: Some(Language::Japanese),
                            model: None,
                        },
                        CancelToken::new(),
                        move |_| done.send(()).unwrap(),
                    )
                    .unwrap();
            })
            .unwrap();
        loaded.recv().unwrap();
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        cx.run_until_parked();
        crate::support::scroll_settings_to(cx, "translation-device-in-use-Cpu");
        assert!(cx.debug_bounds("translation-device-in-use-Cpu").is_some());
        // Chosen and saved with the window left alone: the row follows.
        form.update(cx, |form, cx| {
            form.settings.values.experimental.translation_device = TranslationDevice::Gpu;
            form.autosave_now(None, cx);
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("translation-device-in-use-GpuNext")
                .is_some()
        );
    }

    #[gpui::test]
    fn the_question_opens_below_its_model_and_moves_to_another(cx: &mut TestAppContext) {
        use crate::settings_window::SettingsTab;
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        cx.run_until_parked();
        crate::support::scroll_settings_to(cx, "translation-model-download-31b");
        let button = cx.debug_bounds("translation-model-download-31b").unwrap();
        form.update(cx, |form, cx| form.ask_model_license(ModelId::Plamo31b, cx));
        cx.run_until_parked();
        // Right below the button of that model, and only one.
        let accept = cx.debug_bounds("translation-license-accept").unwrap();
        assert!(accept.top() > button.bottom());
        // Another model's button moves the question.
        form.update(cx, |form, cx| form.ask_model_license(ModelId::Plamo2b, cx));
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert_eq!(form.translation.consent, Some(ModelId::Plamo2b));
        });
        crate::support::scroll_settings_to(cx, "translation-license-accept");
        let button = cx.debug_bounds("translation-model-download-2b").unwrap();
        let accept = cx.debug_bounds("translation-license-accept").unwrap();
        assert!(accept.top() > button.bottom());
    }

    #[gpui::test]
    fn cancelling_closes_the_license_without_starting_a_download(cx: &mut TestAppContext) {
        use crate::settings_window::SettingsTab;
        use gpui::Modifiers;
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        cx.run_until_parked();
        form.update(cx, |form, cx| form.ask_model_license(ModelId::Plamo2b, cx));
        cx.run_until_parked();
        crate::support::scroll_settings_to(cx, "translation-license-decline");
        let decline = cx.debug_bounds("translation-license-decline").unwrap();
        cx.simulate_click(decline.center(), Modifiers::default());
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert!(form.translation.consent.is_none());
            assert!(matches!(
                form.translation.entry(ModelId::Plamo2b).state,
                Model::Idle
            ));
        });
    }

    #[gpui::test]
    fn accepting_starts_the_download_of_that_models_row_only(cx: &mut TestAppContext) {
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        form.update(cx, |form, cx| {
            form.ask_model_license(ModelId::Plamo2b, cx);
            let consent = form.translation.consent.expect("asked");
            // Nothing is asked of the daemon before the answer.
            assert_eq!(fake.sent(), []);
            form.accept_translation_license(consent, cx);
            assert!(form.translation.entry(ModelId::Plamo2b).is_downloading());
        });
        cx.run_until_parked();
        assert_eq!(fake.sent(), [(Operation::Fetch, ModelId::Plamo2b)]);
        form.read_with(cx, |form, _| {
            assert!(form.translation.consent.is_none());
            // What the daemon says of it: the progress it makes.
            assert!(form.translation.entry(ModelId::Plamo2b).is_downloading());
            for model in ModelId::ALL.into_iter().filter(|m| *m != ModelId::Plamo2b) {
                assert!(matches!(form.translation.entry(model).state, Model::Idle));
            }
        });
    }

    /// The cancel button asks the daemon to stop; what was fetched stays.
    #[gpui::test]
    fn cancelling_a_download_asks_the_daemon_and_keeps_the_partial_file(cx: &mut TestAppContext) {
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        fake.say(ModelId::Plamo8b, false, 5, progress());
        form.update(cx, |form, cx| form.sync_translation_models(cx));
        cx.run_until_parked();
        form.update(cx, |form, cx| {
            form.ask_model(Operation::Cancel, ModelId::Plamo8b, cx);
        });
        cx.run_until_parked();
        assert_eq!(fake.sent(), [(Operation::Cancel, ModelId::Plamo8b)]);
        form.read_with(cx, |form, _| {
            let entry = form.translation.entry(ModelId::Plamo8b);
            assert!(matches!(entry.state, Model::Idle));
            assert!(entry.partial && !entry.installed);
        });
    }

    /// A download that cannot even be started shows why, and can be asked
    /// for again.
    #[gpui::test]
    fn a_download_the_daemon_cannot_start_says_so(cx: &mut TestAppContext) {
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        fake.refusals
            .lock()
            .unwrap()
            .push_back(ModelError::Daemon(Error::Engine("down".into())));
        form.update(cx, |form, cx| {
            form.ask_model(Operation::Fetch, ModelId::Plamo2b, cx);
        });
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            let entry = form.translation.entry(ModelId::Plamo2b);
            assert!(matches!(entry.state, Model::RemovalFailed(_)));
            // The download button is back.
            assert!(entry.actions().download);
        });
    }

    #[gpui::test]
    fn a_model_a_use_is_set_to_and_that_is_missing_is_named_once(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, M::Plamo0_8b, Some(M::Plamo2b), true);
        form.read_with(cx, |form, _| {
            assert_eq!(form.missing_selected_models(), [ModelId::Plamo2b]);
        });
        // A use that follows the default names the default.
        let (form, cx) = open(cx, M::Plamo31b, None, true);
        form.read_with(cx, |form, _| {
            assert_eq!(form.missing_selected_models(), [ModelId::Plamo31b]);
        });
    }

    #[gpui::test]
    fn deleting_an_unselected_model_keeps_the_switch_and_adds_no_missing_choice(
        cx: &mut TestAppContext,
    ) {
        let (form, cx) = open(cx, M::Plamo0_8b, None, true);
        form.update(cx, |form, cx| {
            put_test_model(ModelId::Plamo2b, true);
            said(form, ModelId::Plamo2b, true, 0, Work::Idle, cx);
            remove(form, ModelId::Plamo2b, cx);
        });
        form.read_with(cx, |form, _| {
            assert!(!form.translation.entry(ModelId::Plamo2b).installed);
            assert!(form.translation.entry(ModelId::Plamo0_8b).installed);
            assert!(form.settings.values.experimental.translation);
            // The removed panel model was not a chat translation use.
            assert!(form.missing_selected_models().is_empty());
        });
        // Not even the default's removal turns the switch off: the default
        // can be chosen again and the other models keep working (#1189).
        form.update(cx, |form, cx| remove(form, ModelId::Plamo0_8b, cx));
        form.read_with(cx, |form, _| {
            assert!(form.settings.values.experimental.translation);
        });
    }

    #[gpui::test]
    fn a_failed_or_cancelled_download_keeps_its_partial_file_to_retry_or_delete(
        cx: &mut TestAppContext,
    ) {
        // The switch is off: the model's own button still works.
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        form.update(cx, |form, cx| {
            finish(form, ModelId::Plamo8b, Ended::Stopped, cx);
        });
        form.read_with(cx, |form, _| {
            let entry = form.translation.entry(ModelId::Plamo8b);
            assert!(entry.partial && !entry.installed);
            assert!(matches!(entry.state, Model::Idle));
        });
    }

    /// A removal turned away by another process's download is not a failed
    /// download: getting the model still asks for the license first (#1534).
    #[gpui::test]
    fn a_refused_removal_does_not_skip_the_license(cx: &mut TestAppContext) {
        use crate::settings_window::SettingsTab;
        use gpui::Modifiers;
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        let model = ModelId::Plamo2b;
        // Another process is downloading it: the daemon keeps the files.
        fake.say(model, false, 4, Work::Idle);
        fake.refusals.lock().unwrap().push_back(ModelError::InUse);
        form.update(cx, |form, cx| {
            form.show_tab(SettingsTab::Experimental, cx);
        });
        cx.run_until_parked();
        form.update(cx, |form, cx| form.ask_model(Operation::Remove, model, cx));
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            let entry = form.translation.entry(model);
            assert!(matches!(entry.state, Model::RemovalFailed(_)));
            // Nothing was removed, and the window still says so.
            assert!(entry.partial && !entry.removing);
        });
        crate::support::scroll_settings_to(cx, "translation-model-download-2b");
        let button = cx.debug_bounds("translation-model-download-2b").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert_eq!(form.translation.consent, Some(model));
            assert!(!matches!(
                form.translation.entry(model).state,
                Model::Downloading { .. }
            ));
        });
        // The removal can be tried again once the other one is done.
        form.update(cx, |form, cx| form.ask_model(Operation::Remove, model, cx));
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            let entry = form.translation.entry(model);
            assert!(matches!(entry.state, Model::Idle));
            assert!(!entry.partial);
        });
        assert_eq!(fake.sent(), [(Operation::Remove, model); 2]);
    }

    /// A daemon that does not let go of the model keeps the file, which can
    /// be removed again later; pressed again while it waits, nothing more is
    /// asked.
    #[gpui::test]
    fn a_model_the_daemon_did_not_let_go_is_not_removed(cx: &mut TestAppContext) {
        let fake = FakeModels::new();
        with_models(&fake);
        let (form, cx) = open(cx, M::Plamo0_8b, None, false);
        let model = ModelId::Plamo2b;
        fake.say(model, true, 0, Work::Idle);
        put_test_model(model, true);
        fake.refusals.lock().unwrap().push_back(ModelError::InUse);
        form.update(cx, |form, cx| {
            form.sync_translation_models(cx);
        });
        cx.run_until_parked();
        form.update(cx, |form, cx| {
            form.ask_model(Operation::Remove, model, cx);
            assert!(form.translation.entry(model).removing);
            form.ask_model(Operation::Remove, model, cx);
        });
        cx.run_until_parked();
        assert_eq!(fake.sent(), [(Operation::Remove, model)]);
        form.read_with(cx, |form, _| {
            let entry = form.translation.entry(model);
            assert!(matches!(entry.state, Model::RemovalFailed(_)));
            assert!(entry.installed && !entry.removing);
        });
        form.update(cx, |form, cx| form.ask_model(Operation::Remove, model, cx));
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert!(!form.translation.entry(model).installed);
        });
    }

    #[gpui::test]
    fn an_external_server_needs_no_model_and_says_the_text_goes_to_it(cx: &mut TestAppContext) {
        use crate::settings_window::SettingsTab;
        use cayenchat_storage::TranslationBackend;
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        form.update(cx, |form, cx| {
            form.settings.values.experimental.translation_backend = TranslationBackend::External;
            form.show_tab(SettingsTab::Experimental, cx);
        });
        cx.run_until_parked();
        crate::support::scroll_settings_to(cx, "translation-server-privacy");
        assert!(cx.debug_bounds("translation-server-privacy").is_some());
        assert!(cx.debug_bounds("translation-server-key-hint").is_some());
        // Nothing to download: no guidance to get a model, no model list.
        assert!(cx.debug_bounds("translation-needs-model").is_none());
        assert!(cx.debug_bounds("translation-model-download-08b").is_none());
        // The switch is there without a model and asks for none.
        form.update(cx, |form, cx| form.toggle_translation(cx));
        form.read_with(cx, |form, _| {
            assert!(form.settings.values.experimental.translation);
            assert_eq!(form.translation.consent, None);
            assert!(
                !form
                    .settings
                    .values
                    .experimental
                    .translation_server_key_saved
            );
        });
    }

    /// The server another product set is read as soon as the external one is
    /// chosen, not only when the window is opened or activated again.
    #[gpui::test]
    fn choosing_the_external_server_reads_the_one_the_service_has(cx: &mut TestAppContext) {
        use cayenchat_translate_ui::service::ServerView;
        let service = crate::support::daemon_with_credentials(
            |_, _| Err(cayenchat_translate::Error::NoModel),
            std::sync::Arc::new(cayenchat_storage::CredentialStore::open),
        );
        let client = crate::translate_daemon::daemon().unwrap().0;
        client
            .apply_server("https://translate.example/v1", "m", None)
            .unwrap();
        let (form, cx) = open(cx, M::Plamo0_8b, None, true);
        cx.executor().allow_parking();
        form.read_with(cx, |form, _| {
            assert_eq!(form.translation.server, ServerView::Reading);
        });
        form.update(cx, |form, cx| {
            form.choose(
                &crate::settings_items::EXPERIMENTAL_TRANSLATION_BACKEND[0],
                1,
                cx,
            );
        });
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            let state = form.translation.server.state().expect("the server is read");
            assert_eq!(state.server.url, "https://translate.example/v1");
        });
        drop(service);
    }

    /// A daemon of an earlier version answers with a revision and no store.
    /// A newer daemon that took its place before the save gets no key until
    /// the window has shown where it keeps it.
    #[gpui::test]
    fn a_key_is_not_saved_from_a_screen_that_cannot_say_where(cx: &mut TestAppContext) {
        use cayenchat_storage::{CredentialBackendKind, CredentialStore, credentials};
        use cayenchat_translate::daemon::{KeyStatus, ServerState};
        use cayenchat_translate_ui::service::ServerView;
        let store = Arc::new(credentials::MemoryBackend::new(
            CredentialBackendKind::System,
        ));
        let service = crate::support::daemon_with_credentials(
            |_, _| Err(cayenchat_translate::Error::NoModel),
            Arc::new(move |_| CredentialStore::with_backend(store.clone())),
        );
        let client = crate::translate_daemon::daemon().unwrap().0;
        let url = "https://translate.example/v1";
        let current = client.apply_server(url, "m", None).unwrap();
        let (form, cx) = open(cx, M::Plamo0_8b, None, true);
        cx.executor().allow_parking();
        form.update(cx, |form, cx| {
            form.translation.server = ServerView::Read(ServerState {
                store: None,
                ..current
            });
            for (id, text) in [
                ("translation-server-url", url),
                ("translation-server-model", "m"),
            ] {
                let field = form.settings.item_field(id).unwrap();
                field.update(cx, |field, cx| field.set_text(text, cx));
            }
            form.translation_key
                .update(cx, |field, cx| field.set_text("secret", cx));
            form.save_server_key(cx);
        });
        cx.run_until_parked();
        assert_eq!(client.server().unwrap().key, KeyStatus::None);
        form.update(cx, |form, cx| {
            let said = form.translation.key_error.as_deref().expect("said");
            let why = "translation_server_key_store_old_service";
            assert!(said.contains(&form.i18n.text_named(why)), "{said}");
            let shown = form.translation.server.state().expect("read again");
            assert!(shown.store.is_some());
            form.save_server_key(cx);
        });
        cx.run_until_parked();
        assert_eq!(client.server().unwrap().key, KeyStatus::ForCurrentUrl);
        drop(service);
    }

    /// A daemon of another version refuses the requests starting with
    /// `refused`. Both products are to be updated, which is said with no model
    /// yet and with the external server, where the rows are not shown.
    #[cfg(unix)]
    fn another_version_is_said(cx: &mut TestAppContext, external: bool, refused: &'static str) {
        use std::io::{Read as _, Write as _};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("s.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 256];
                let read = stream.read(&mut request).unwrap_or(0);
                let answer: &[u8] = if request[..read].starts_with(refused.as_bytes()) {
                    b"err bad-input 0\n"
                } else {
                    b"ok 0\n"
                };
                let _ = stream.write_all(answer);
            }
        });
        let client = cayenchat_translate::daemon::Client::new(
            &path,
            "/nonexistent/cayenslated",
            "/nonexistent",
        );
        crate::translate_daemon::set_daemon(Some((
            std::sync::Arc::new(client),
            directory.path().to_owned(),
        )));
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        cx.executor().allow_parking();
        form.update(cx, |form, cx| {
            if external {
                form.settings.values.experimental.translation_backend =
                    cayenchat_storage::TranslationBackend::External;
            }
            form.show_tab(crate::settings_window::SettingsTab::Experimental, cx);
        });
        cx.run_until_parked();
        crate::support::scroll_settings_to(cx, "translation-incompatible");
        assert!(cx.debug_bounds("translation-incompatible").is_some());
        crate::translate_daemon::set_daemon(None);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn another_version_is_said_with_no_model(cx: &mut TestAppContext) {
        another_version_is_said(cx, false, "");
    }

    #[cfg(unix)]
    #[gpui::test]
    fn another_version_is_said_with_the_external_server(cx: &mut TestAppContext) {
        another_version_is_said(cx, true, "");
    }

    /// An older daemon of the same protocol takes the settings and the models
    /// but not the external server.
    #[cfg(unix)]
    #[gpui::test]
    fn another_version_is_said_when_only_the_server_is_refused(cx: &mut TestAppContext) {
        another_version_is_said(cx, true, "cayenslated/2 server");
    }

    #[test]
    fn what_keeps_the_server_from_being_used_is_named() {
        use crate::localization::Key;
        use cayenchat_storage::Experimental;
        let server = |url: &str, model: &str| Experimental {
            translation_server_url: url.into(),
            translation_server_model: model.into(),
            ..Experimental::default()
        };
        let problem = |url, model| super::server_problem(&server(url, model));
        assert_eq!(problem("https://translate.example/v1", "m"), None);
        assert_eq!(problem("http://127.0.0.1:8080", "m"), None);
        assert_eq!(
            problem("http://translate.example", "m"),
            Some(Key::TranslationServerUrlInsecure)
        );
        assert_eq!(
            problem("https://user:key@translate.example", "m"),
            Some(Key::TranslationServerUrlInvalid)
        );
        assert_eq!(problem("", "m"), Some(Key::TranslationServerNotSetUp));
        assert_eq!(
            problem("https://translate.example", " "),
            Some(Key::TranslationServerNotSetUp)
        );
    }
}
