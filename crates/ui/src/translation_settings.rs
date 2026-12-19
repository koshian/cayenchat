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
//! Which files are there is read again when the tab is shown, when the window
//! is activated and when a download is verified. A downloaded file gets its
//! name only where its result is applied to the settings, so a window closed
//! (or the app quit) before that leaves the partial file and changes nothing.

use std::cell::Cell;
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use crate::translation::{DeviceStatus, device_setting};
use cayenchat_storage::TranslationBackend;
use cayenchat_translate::daemon::Update;
use cayenchat_translate::download::{self, DownloadError, Phase, Progress};
use cayenchat_translate::model::{LICENSE_URL_EN, LICENSE_URL_JA, ModelStore};
use cayenchat_translate::openai::{self, ServerUrlError};
use cayenchat_translate::{CancelToken, ModelId};
use futures_util::StreamExt;
use gpui::{prelude::*, *};
use gpui_component::setting::{NumberFieldOptions, SettingField, SettingItem};

use crate::{
    SettingsWindow,
    localization::Key,
    settings_kit::{EnglishSearch as _, element_item, field_item},
    settings_theme::{self, switch_field},
    translate_daemon,
    translation::{model_id, model_key, model_setting, models_on_disk, partial_model_on_disk},
};

/// How long the question takes to fade in and to fold away.
const CONSENT_FADE_MS: u64 = 150;

/// Gives a verified download its file name ([`download::Verified::install`]);
/// boxed so that tests can stand in for one.
type Install = Box<dyn FnOnce(&CancelToken) -> Result<(), DownloadError>>;

use cayenchat_translate_ui::kit::{
    KeyControls, ServerRows, ServerState, key_controls, server_items,
};
use cayenchat_translate_ui::service::{self, ServerView, Shared};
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
    /// The default model and the device, which the daemon keeps and
    /// Cayenslate shows too (D131).
    service: Shared,
    /// The service's server and whether a key is saved for it.
    server: ServerView,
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
            entries: ModelId::ALL
                .map(|model| Entry::new(on_disk.contains(&model), partial_model_on_disk(model))),
            consent: None,
            consent_bounds: Rc::default(),
            consent_closing: None,
            consent_close_generation: 0,
            command_failed: false,
            service: Shared::default(),
            server: ServerView::default(),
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

    fn cancel_downloads(&self) {
        for entry in &self.entries {
            entry.cancel_download();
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

// Stands in for the model directory in a test that needs files in it.
#[cfg(test)]
thread_local! {
    static TEST_DIRECTORY: std::cell::RefCell<Option<PathBuf>> = Default::default();
}

fn directory() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(directory) = TEST_DIRECTORY.with_borrow(Clone::clone) {
        return Some(directory);
    }
    cayenchat_storage::translation_model_directory().ok()
}

fn store(model: ModelId) -> Option<ModelStore> {
    directory().map(|directory| ModelStore::for_model(directory, model))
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
            self.translation.server = ServerView::Failed;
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

    /// The file of `model` has just been downloaded, verified and named. When
    /// no model could be used before it, it becomes the default (the chosen
    /// one is not there), and on the first setup ever the switch goes on
    /// (#1232).
    fn model_obtained(&mut self, model: ModelId, none_before: bool, cx: &mut Context<Self>) {
        self.translation.entry_mut(model).installed = true;
        let experimental = &mut self.settings.values.experimental;
        if none_before {
            experimental.translation_model = model_setting(model);
            if !experimental.translation_set_up {
                experimental.translation = true;
            }
        }
        experimental.translation_set_up = true;
        self.save_translation(cx);
        if none_before {
            // The daemon keeps the default; Cayenslate sees it too.
            self.ask_service(
                Update {
                    model: Some(model),
                    device: None,
                },
                cx,
            );
        }
        let _ = self
            .owner
            .update(cx, |owner, _, cx| owner.translation_model_changed(cx));
        cx.notify();
    }

    /// Reads again which model files, finished or partial, are there: they can
    /// be lost or added outside this window. A model being downloaded is left
    /// to its download.
    pub(crate) fn sync_translation_models(&mut self, cx: &mut Context<Self>) {
        // The default model, the device and the server may have been changed
        // in Cayenslate since.
        if self.settings.values.experimental.translation_backend == TranslationBackend::Local {
            self.ask_service(Update::default(), cx);
        } else {
            self.refresh_translation_server(cx);
        }
        let on_disk = models_on_disk();
        let mut appeared = false;
        for model in ModelId::ALL {
            let entry = self.translation.entry_mut(model);
            if matches!(entry.state, Model::Downloading { .. }) {
                continue;
            }
            let there = on_disk.contains(&model);
            if entry.installed != there {
                if there {
                    entry.installed = true;
                    entry.state = Model::Idle;
                    appeared = true;
                } else {
                    self.model_removed(model, cx);
                }
                cx.notify();
            }
            // A partial file comes and goes without the finished one changing.
            let partial = partial_model_on_disk(model);
            let entry = self.translation.entry_mut(model);
            if entry.partial != partial {
                entry.partial = partial;
                cx.notify();
            }
        }
        if appeared {
            // The window may be in the middle of being drawn for its tab.
            let owner = self.owner;
            cx.defer(move |cx| {
                let _ = owner.update(cx, |owner, _, cx| owner.translation_model_changed(cx));
            });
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
        self.start_model_download(model, cx);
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
        let download = cx.background_executor().spawn(async move {
            download::download(&store, &token, &mut |progress| {
                let _ = progress_tx.unbounded_send(progress);
            })
        });
        let work = async move {
            download
                .await
                .map(|verified| Box::new(move |cancel: &_| verified.install(cancel)) as Install)
        };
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
        self.follow_download(model, cancel, work, cx);
    }

    /// Applies the result of a download. With this window gone, a verified
    /// file is dropped without its name.
    fn follow_download(
        &mut self,
        model: ModelId,
        token: CancelToken,
        work: impl Future<Output = Result<Install, DownloadError>> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.model_download_finished(model, &token, result, cx)
            });
        })
        .detach();
    }

    fn model_download_finished(
        &mut self,
        model: ModelId,
        token: &CancelToken,
        result: Result<Install, DownloadError>,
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
        let result = result.and_then(|install| {
            // Which other models can be used now, before this one gets its
            // name: they can have been lost while it was downloaded.
            self.sync_translation_models(cx);
            let none_before = !self.translation.any_installed();
            install(token)?;
            Ok(none_before)
        });
        match result {
            Ok(none_before) => {
                self.translation.entry_mut(model).state = Model::Idle;
                self.model_obtained(model, none_before, cx);
                return;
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
        let entry = self.translation.entry_mut(model);
        if entry.removing || matches!(entry.state, Model::Downloading { .. }) {
            return;
        }
        entry.removing = true;
        // What uses the model stops and the loaded one is dropped first, so
        // the file is not in use when it goes (#1189). The thread drops it
        // later, and Windows cannot delete a mapped file, so the file goes
        // once the thread says it is done (#1201).
        let (released_tx, released_rx) = futures_channel::oneshot::channel::<bool>();
        let _ = self.owner.update(cx, |owner, _, _| {
            owner.translation.release_then(model, move |released| {
                let _ = released_tx.send(released);
            })
        });
        cx.spawn(async move |this, cx| {
            // An Err means nobody asked the daemon.
            let released = released_rx.await.unwrap_or(false);
            let _ = this.update(cx, |this, cx| {
                this.remove_released_model(model, released, cx)
            });
        })
        .detach();
    }

    fn remove_released_model(&mut self, model: ModelId, released: bool, cx: &mut Context<Self>) {
        self.translation.entry_mut(model).removing = false;
        // A download started while the release was pending owns the files.
        if matches!(
            self.translation.entry(model).state,
            Model::Downloading { .. }
        ) {
            return;
        }
        // The daemon may still hold the file: it stays, and can be removed
        // again.
        if !released {
            let text = self.i18n.text(Key::TranslationModelInUse);
            self.translation.entry_mut(model).state = Model::RemovalFailed(text);
            cx.notify();
            return;
        }
        if let Some(store) = store(model)
            && let Err(error) = store.remove()
        {
            log::warn!("translation model removal failed: {error}");
            let key = if error.kind() == std::io::ErrorKind::WouldBlock {
                Key::TranslationModelBusy
            } else {
                Key::TranslationModelIo
            };
            self.translation.entry_mut(model).state = Model::RemovalFailed(self.i18n.text(key));
            cx.notify();
            return;
        }
        self.model_removed(model, cx);
    }

    /// The file of `model` is gone.
    fn model_removed(&mut self, model: ModelId, cx: &mut Context<Self>) {
        let entry = self.translation.entry_mut(model);
        let was_installed = entry.installed;
        entry.installed = false;
        entry.partial = false;
        entry.state = Model::Idle;
        // A model was here, so the setup is over even for settings saved
        // before this was recorded: getting one again keeps the switch.
        if was_installed && !self.settings.values.experimental.translation_set_up {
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
        // What translates comes first: an external server needs no model and
        // no engine in this build (#1390).
        let backend = match self.settings.values.experimental.translation_backend {
            TranslationBackend::Local => BackendChoice::Local,
            TranslationBackend::External => BackendChoice::External,
        };
        let mut items = self.kit_table(
            crate::settings_items::EXPERIMENTAL_TRANSLATION_BACKEND,
            this,
        );
        if backend == BackendChoice::External {
            items.extend(self.translation_server_items(this));
            items.extend(self.use_items(this, false));
            #[cfg(target_os = "macos")]
            items.push(self.command_item(this));
            return items;
        }
        if !translate_daemon::available() {
            items.push(element_item(this, |this, _, cx| {
                div()
                    .text_color(settings_theme::palette(cx).text_secondary)
                    .child(this.i18n.text(Key::TranslationNoEngine))
                    .into_any_element()
            }));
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
        field_item(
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
                ServerView::Failed => this.i18n.text(Key::TranslationServerUnreadable),
                ServerView::Read(state) if state.server.url.is_empty() => {
                    this.i18n.text(Key::TranslationServerSharedStatusNone)
                }
                ServerView::Read(state) => this.i18n.format(
                    Key::TranslationServerSharedStatus,
                    &[("url", &state.server.url), ("model", &state.server.model)],
                ),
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
        items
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
                        ServerView::Failed => Key::TranslationServerUnreadable,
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
        let has_saved = matches!(
            settings.key_status(),
            ServerKeyStatus::ForCurrentUrl | ServerKeyStatus::ForOtherUrl
        );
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
        let (None, Some((client, _))) = (problem, daemon) else {
            // Nothing is written: not the key, and not the address.
            self.feedback = Some(
                self.i18n
                    .text(problem.unwrap_or(Key::TranslationServerApplyFailed)),
            );
            cx.notify();
            return;
        };
        let store = self.saved.credential_backend;
        let with_key = key.is_some();
        let allowed = url.clone();
        service::server_request(
            client,
            move |client| {
                let key = key.as_deref().map(|key| (key, store));
                client.apply_server(&url, &model, key)
            },
            move |this: &mut Self, result, cx| {
                let done = match result {
                    Ok(state) => {
                        this.translation.server = ServerView::Read(state);
                        this.settings
                            .values
                            .experimental
                            .translation_server_allowed_url = allowed;
                        this.save_translation(cx);
                        if with_key {
                            this.translation_key
                                .update(cx, |field, cx| field.set_text("", cx));
                            Key::TranslationServerKeySavedFeedback
                        } else {
                            Key::TranslationServerApplied
                        }
                    }
                    Err(_) => {
                        this.refresh_translation_server(cx);
                        Key::TranslationServerApplyFailed
                    }
                };
                // What kept the settings file from being written stays said.
                if this.feedback.is_none() || done == Key::TranslationServerApplyFailed {
                    this.feedback = Some(this.i18n.text(done));
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Applies the fields and saves the typed key in the service, which keeps
    /// it in the credential store of this app's choice.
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
        // What this window shows, which the service checks is still so.
        let Some((url, seen)) = self
            .translation
            .server
            .state()
            .map(|state| (state.server.url.clone(), state.key))
        else {
            self.feedback = Some(self.i18n.text(Key::TranslationServerApplyFailed));
            cx.notify();
            return;
        };
        service::server_request(
            client,
            move |client| client.delete_server_key(&url, seen),
            |this, result, cx| {
                let said = match result {
                    Ok(state) => {
                        this.translation.server = ServerView::Read(state);
                        Key::TranslationServerKeyDeletedFeedback
                    }
                    Err(_) => {
                        this.refresh_translation_server(cx);
                        Key::TranslationServerApplyFailed
                    }
                };
                this.feedback = Some(this.i18n.text(said));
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
            table(tables::EXPERIMENTAL_TRANSLATE_PANEL);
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
        items.push(self.animation_item(this));
        // The shortcut that opens the translation window from another app.
        items.extend(self.kit_table(crate::settings_items::EXPERIMENTAL_COPY_HELPER, this));
        if cfg!(any(target_os = "macos", target_os = "windows"))
            && self.settings.values.experimental.copy_helper
        {
            items.push(self.copy_key_item(this));
        }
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
                cancel_action: Box::new(cx.listener(move |this, _, _, cx| {
                    this.translation.entry(model).cancel_download();
                    cx.notify();
                })),
                remove_action: Box::new(
                    cx.listener(move |this, _, _, cx| this.remove_translation_model(model, cx)),
                ),
                retry_action: Box::new(
                    cx.listener(move |this, _, _, cx| this.start_model_download(model, cx)),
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
    use super::{Install, Model, ModelId};
    use crate::{
        SettingsWindow,
        settings_file::TestFile,
        translation::{put_test_model, put_test_partial},
    };
    use cayenchat_storage::TranslationModel as M;
    use cayenchat_translate::CancelToken;
    use cayenchat_translate::download::{DownloadError, Phase, Progress};
    use gpui::{Context, Entity, TestAppContext, VisualTestContext};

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
        let (form, cx) = open(cx, default, None, None, on);
        put_test_model(ModelId::Plamo0_8b, false);
        form.update(cx, |form, _| {
            form.translation.entry_mut(ModelId::Plamo0_8b).installed = false;
        });
        (form, cx)
    }

    fn downloading(form: &mut SettingsWindow, model: ModelId) -> cayenchat_translate::CancelToken {
        let token = CancelToken::new();
        form.translation.entry_mut(model).state = Model::Downloading {
            progress: Progress {
                phase: Phase::Downloading,
                done: 1,
                total: 2,
            },
            cancel: token.clone(),
        };
        token
    }

    /// Stands in for a verified download: naming it puts the file there.
    fn verified(model: ModelId) -> Install {
        Box::new(move |_| {
            put_test_model(model, true);
            Ok(())
        })
    }

    fn finish(
        form: &mut SettingsWindow,
        model: ModelId,
        result: Result<(), DownloadError>,
        cx: &mut Context<SettingsWindow>,
    ) {
        let token = downloading(form, model);
        form.model_download_finished(model, &token, result.map(|()| verified(model)), cx);
    }

    /// Takes the file of `model` away and tells the form.
    fn remove(form: &mut SettingsWindow, model: ModelId, cx: &mut Context<SettingsWindow>) {
        put_test_model(model, false);
        form.model_removed(model, cx);
    }

    #[gpui::test]
    fn a_model_lost_or_added_outside_the_window_is_seen_when_the_tab_is_shown(
        cx: &mut TestAppContext,
    ) {
        use crate::settings_window::SettingsTab;
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Experimental, cx));
        put_test_model(ModelId::Plamo0_8b, false);
        form.update(cx, |form, cx| {
            form.show_tab(SettingsTab::Experimental, cx);
            assert!(!form.translation.any_installed());
            // It was there, so the off is kept for the next one.
            assert!(form.settings.values.experimental.translation_set_up);
            finish(form, ModelId::Plamo2b, Ok(()), cx);
            assert_eq!(choice(form), (false, M::Plamo2b));
        });
        put_test_model(ModelId::Plamo8b, true);
        form.update(cx, |form, cx| {
            let token = downloading(form, ModelId::Plamo31b);
            put_test_model(ModelId::Plamo31b, true);
            form.sync_translation_models(cx);
            assert!(form.translation.entry(ModelId::Plamo8b).installed);
            // The download under way reports for itself.
            assert!(!form.translation.entry(ModelId::Plamo31b).installed);
            assert!(!token.is_cancelled());
        });
    }

    #[gpui::test]
    fn a_partial_file_made_or_removed_outside_the_window_is_seen_when_the_tab_is_shown(
        cx: &mut TestAppContext,
    ) {
        use crate::settings_window::SettingsTab;
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        for there in [true, false] {
            put_test_partial(ModelId::Plamo2b, there);
            form.update(cx, |form, cx| {
                form.show_tab(SettingsTab::Connection, cx);
                form.show_tab(SettingsTab::Experimental, cx);
                assert_eq!(form.translation.entry(ModelId::Plamo2b).partial, there);
            });
        }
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

    /// The file is verified, then the settings window goes (also on a quit)
    /// before the result arrives.
    #[gpui::test]
    fn a_download_verified_after_the_window_closed_is_not_installed(cx: &mut TestAppContext) {
        crate::support::install_test_globals(cx);
        let settings = crate::settings_with_channels("#a");
        let _file = TestFile::with(&settings);
        let owner = cx.add_window({
            let settings = settings.clone();
            move |window, cx| crate::ChatWindow::with_settings(settings, None, window, cx)
        });
        let window =
            cx.add_window(move |window, cx| SettingsWindow::new(owner, settings, window, cx));
        cx.run_until_parked();
        let (send, result) = futures_channel::oneshot::channel::<()>();
        window
            .update(cx, |form, window, cx| {
                let token = downloading(form, ModelId::Plamo2b);
                let work = async move {
                    result.await.expect("sent");
                    Ok(verified(ModelId::Plamo2b))
                };
                form.follow_download(ModelId::Plamo2b, token, work, cx);
                window.remove_window();
            })
            .unwrap();
        cx.run_until_parked();
        send.send(()).expect("still followed");
        cx.run_until_parked();
        assert!(crate::translation::models_on_disk().is_empty());
        let saved = crate::settings_file::load().unwrap().unwrap().experimental;
        assert!(!saved.translation && !saved.translation_set_up);
    }

    #[gpui::test]
    fn a_model_lost_during_a_download_leaves_the_new_one_the_default(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        form.update(cx, |form, cx| {
            let token = downloading(form, ModelId::Plamo2b);
            // Nothing has told the window yet.
            put_test_model(ModelId::Plamo0_8b, false);
            form.model_download_finished(
                ModelId::Plamo2b,
                &token,
                Ok(verified(ModelId::Plamo2b)),
                cx,
            );
            assert!(!form.translation.entry(ModelId::Plamo0_8b).installed);
            assert_eq!(choice(form), (false, M::Plamo2b));
        });
    }

    #[gpui::test]
    fn of_two_first_downloads_the_one_applied_first_is_adopted(cx: &mut TestAppContext) {
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        form.update(cx, |form, cx| {
            let first = downloading(form, ModelId::Plamo8b);
            let second = downloading(form, ModelId::Plamo2b);
            // Both are verified; neither is there before its result is applied.
            let (a, b) = (verified(ModelId::Plamo8b), verified(ModelId::Plamo2b));
            form.model_download_finished(ModelId::Plamo8b, &first, Ok(a), cx);
            form.model_download_finished(ModelId::Plamo2b, &second, Ok(b), cx);
            assert_eq!(choice(form), (true, M::Plamo8b));
        });
    }

    fn choice(form: &SettingsWindow) -> (bool, M) {
        let experimental = &form.settings.values.experimental;
        (experimental.translation, experimental.translation_model)
    }

    #[gpui::test]
    fn the_first_model_obtained_becomes_the_default_and_turns_the_switch_on(
        cx: &mut TestAppContext,
    ) {
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        form.update(cx, |form, cx| {
            // A failure or a cancellation changes nothing.
            finish(form, ModelId::Plamo8b, Err(DownloadError::Mismatch), cx);
            finish(form, ModelId::Plamo2b, Err(DownloadError::Cancelled), cx);
            assert_eq!(choice(form), (false, M::Plamo0_8b));
            assert!(!form.settings.values.experimental.translation_set_up);
            assert!(!form.translation.any_installed());
            finish(form, ModelId::Plamo8b, Ok(()), cx);
            assert_eq!(choice(form), (true, M::Plamo8b));
            // A second model changes neither.
            finish(form, ModelId::Plamo2b, Ok(()), cx);
            assert_eq!(choice(form), (true, M::Plamo8b));
            // Nor does it after the user switched off.
            form.toggle_translation(cx);
            finish(form, ModelId::Plamo31b, Ok(()), cx);
            assert_eq!(choice(form), (false, M::Plamo8b));
        });
    }

    #[gpui::test]
    fn an_off_stays_off_when_a_model_is_obtained_again(cx: &mut TestAppContext) {
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        form.update(cx, |form, cx| {
            finish(form, ModelId::Plamo8b, Ok(()), cx);
            form.toggle_translation(cx);
            remove(form, ModelId::Plamo8b, cx);
            // The default is gone with the rest: the obtained one replaces it.
            finish(form, ModelId::Plamo2b, Ok(()), cx);
            assert_eq!(choice(form), (false, M::Plamo2b));
        });
        // A default that is not there stays chosen while another model works.
        form.update(cx, |form, cx| {
            form.settings.values.experimental.translation_model = M::Plamo31b;
            finish(form, ModelId::Plamo8b, Ok(()), cx);
            assert_eq!(choice(form), (false, M::Plamo31b));
        });
    }

    #[gpui::test]
    fn settings_saved_before_the_first_setup_was_recorded_keep_their_switch(
        cx: &mut TestAppContext,
    ) {
        // Off with a model there: removing it records that there was one.
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        form.update(cx, |form, cx| {
            remove(form, ModelId::Plamo0_8b, cx);
            finish(form, ModelId::Plamo0_8b, Ok(()), cx);
            assert_eq!(choice(form), (false, M::Plamo0_8b));
        });
        // On with no model: it stays on, and the obtained model serves it.
        let (form, cx) = open_without_models(cx, M::Plamo8b, true);
        form.update(cx, |form, cx| {
            finish(form, ModelId::Plamo0_8b, Ok(()), cx);
            assert_eq!(choice(form), (true, M::Plamo0_8b));
        });
        // Deleting only the partial file of a failed download records nothing.
        let (form, cx) = open_without_models(cx, M::Plamo0_8b, false);
        form.update(cx, |form, cx| {
            finish(form, ModelId::Plamo2b, Err(DownloadError::Mismatch), cx);
            form.model_removed(ModelId::Plamo2b, cx);
            finish(form, ModelId::Plamo2b, Ok(()), cx);
            assert_eq!(choice(form), (true, M::Plamo2b));
        });
    }

    #[gpui::test]
    fn the_switch_neither_asks_nor_stops_a_download(cx: &mut TestAppContext) {
        // The default is not there but another model is.
        let (form, cx) = open(cx, M::Plamo8b, None, None, false);
        form.update(cx, |form, cx| {
            let token = downloading(form, ModelId::Plamo8b);
            form.toggle_translation(cx);
            assert!(form.settings.values.experimental.translation);
            form.toggle_translation(cx);
            assert!(!form.settings.values.experimental.translation);
            assert!(form.translation.consent.is_none());
            assert!(!token.is_cancelled());
        });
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
        form.update(cx, |form, cx| finish(form, ModelId::Plamo2b, Ok(()), cx));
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
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, true);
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
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, true);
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
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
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
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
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
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        form.update(cx, |form, cx| {
            form.ask_model_license(ModelId::Plamo2b, cx);
            let consent = form.translation.consent.expect("asked");
            form.accept_translation_license(consent, cx);
            // Cancelled before the worker runs: it stops at its first check,
            // so no request is sent and no file is written.
            match &form.translation.entry(ModelId::Plamo2b).state {
                Model::Downloading { cancel, .. } => cancel.cancel(),
                _ => panic!("the accepted model is downloading"),
            }
        });
        form.read_with(cx, |form, _| {
            assert!(form.translation.consent.is_none());
            for model in ModelId::ALL.into_iter().filter(|m| *m != ModelId::Plamo2b) {
                assert!(matches!(form.translation.entry(model).state, Model::Idle));
            }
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
        // The switch is off: the model's own button still works.
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        form.update(cx, |form, cx| {
            finish(form, ModelId::Plamo8b, Err(DownloadError::Cancelled), cx);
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
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        let model = ModelId::Plamo2b;
        let directory = std::env::current_exe()
            .unwrap()
            .with_file_name(format!("removal-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        super::TEST_DIRECTORY.set(Some(directory.clone()));
        let file = model.spec().file_name;
        let partial = directory.join(format!("{file}.part"));
        std::fs::write(&partial, b"part").unwrap();
        // A lock this process's downloads do not know of, as another's is.
        let lock = std::fs::File::create(directory.join(format!("{file}.lock"))).unwrap();
        lock.try_lock().unwrap();
        form.update(cx, |form, cx| {
            form.translation.entry_mut(model).partial = true;
            form.show_tab(SettingsTab::Experimental, cx);
            form.remove_translation_model(model, cx);
        });
        cx.run_until_parked();
        form.read_with(cx, |form, _| {
            assert!(matches!(
                form.translation.entry(model).state,
                Model::RemovalFailed(_)
            ));
        });
        assert!(partial.exists());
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
        drop(lock);
        form.update(cx, |form, cx| form.remove_translation_model(model, cx));
        cx.run_until_parked();
        assert!(!partial.exists());
        super::TEST_DIRECTORY.set(None);
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// A daemon that does not let go of the model (here too busy to be
    /// asked) keeps the file, which can be removed again later.
    #[gpui::test]
    fn a_model_the_daemon_did_not_let_go_is_not_removed(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, false);
        cx.executor().allow_parking();
        let model = ModelId::Plamo2b;
        let directory = crate::support::tempdir().unwrap();
        super::TEST_DIRECTORY.set(Some(directory.path().to_owned()));
        let partial = directory
            .path()
            .join(format!("{}.part", model.spec().file_name));
        std::fs::write(&partial, b"part").unwrap();
        crate::translate_daemon::set_release_results(model, vec![false, true]);
        let remove = |cx: &mut VisualTestContext| {
            form.update(cx, |form, cx| {
                form.translation.entry_mut(model).partial = true;
                form.remove_translation_model(model, cx);
                assert!(form.translation.entry(model).removing);
                // Pressed again while it waits: nothing more is asked.
                form.remove_translation_model(model, cx);
            });
            for _ in 0..2000 {
                cx.run_until_parked();
                if !form.read_with(cx, |form, _| form.translation.entry(model).removing) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("the removal did not end");
        };
        remove(cx);
        form.read_with(cx, |form, _| {
            assert!(matches!(
                form.translation.entry(model).state,
                Model::RemovalFailed(_)
            ));
        });
        assert!(partial.exists());
        remove(cx);
        assert!(!partial.exists());
        crate::translate_daemon::set_release_results(model, vec![]);
        super::TEST_DIRECTORY.set(None);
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
        let (form, cx) = open(cx, M::Plamo0_8b, None, None, true);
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
