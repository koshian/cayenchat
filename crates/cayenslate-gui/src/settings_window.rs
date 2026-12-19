// SPDX-License-Identifier: GPL-3.0-only
//! Cayenslate's settings window: what translates (this computer's model or an
//! external server), the models and their license, and the server's API key.
//! The model rows and the server fields are the shared ones of
//! `cayenchat-translate-ui`; this window supplies the files, the settings and
//! the credential store.

use std::rc::Rc;

use cayenchat_storage::{CredentialStore, SecretKey, TranslationBackend, bind_translation_key};
use cayenchat_translate::ModelId;
use cayenchat_translate::daemon::{Failure, ModelError, ModelStatus, Update};
use cayenchat_translate::download::{Phase, Progress};
use cayenchat_translate::model::{LICENSE_URL_EN, LICENSE_URL_JA};
use cayenchat_translate::openai::{self, ServerUrlError};
use cayenchat_translate_ui::kit::{self, KeyControls, ServerRows, ServerState};
use cayenchat_translate_ui::models::{self, Follow, Operation};
use cayenchat_translate_ui::service::{self, Shared};
use cayenchat_translate_ui::settings::{
    ModelActionHandler, ModelEntry, ModelRowLabels, ModelState, ModelStatusTexts, ServerField,
    ServerKeyStatus, ServerSettings, model_row, model_status, size_text,
};
use cayenchat_ui_common::input::TextInput;
use cayenchat_ui_common::theme;
use cayenslate::{Settings, backend};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _,
    setting::{SettingGroup, SettingItem, SettingPage, Settings as KitSettings},
};

use crate::app::Cayenslate;
use crate::text::Text;

pub struct SettingsView {
    app: WeakEntity<Cayenslate>,
    entries: [ModelEntry; 4],
    /// The model whose license is being asked about.
    consent: Option<ModelId>,
    url: Entity<TextInput>,
    server_model: Entity<TextInput>,
    key: Entity<TextInput>,
    feedback: Option<String>,
    /// The default model and the device, which the daemon keeps and
    /// CayenChat shows too (D131).
    service: Shared,
    /// How this window looks at the daemon's models, which it gets, checks
    /// and removes (D131): a download goes on in the daemon when this window
    /// closes.
    following: Follow,
    /// The window's own focus, so Tab has somewhere to start from.
    focus: FocusHandle,
}

gpui::actions!(cayenslate_settings, [FocusNext, FocusPrevious]);

fn slot(model: ModelId) -> usize {
    ModelId::ALL
        .iter()
        .position(|&candidate| candidate == model)
        .unwrap_or_default()
}

/// The words for a download that failed.
fn failure_key(failure: Failure) -> &'static str {
    match failure {
        Failure::Network => "translation_model_network",
        Failure::Io => "translation_model_io",
        Failure::Mismatch => "translation_model_mismatch",
    }
}

/// The words for a request about a model that the daemon did not carry out.
fn refusal_key(error: &ModelError) -> &'static str {
    match error {
        ModelError::InUse => "translation_model_in_use",
        ModelError::Storage => "translation_model_io",
        ModelError::Daemon(_) => "translation_model_no_daemon",
    }
}

fn model_name(i18n: &Text, model: ModelId) -> String {
    let key = match model {
        ModelId::Plamo0_8b => "translation_model_name_0_8b",
        ModelId::Plamo2b => "translation_model_name_2b",
        ModelId::Plamo8b => "translation_model_name_8b",
        ModelId::Plamo31b => "translation_model_name_31b",
    };
    format!("PLaMo 3 Translate {}", i18n.text(key))
}

/// What keeps the server address `url` from being used, if anything.
fn url_problem(url: &str) -> Option<&'static str> {
    let url = url.trim();
    if url.is_empty() {
        return Some("translation_server_not_set_up");
    }
    match openai::check_server_url(url) {
        Ok(()) => None,
        Err(ServerUrlError::Insecure) => Some("translation_server_url_insecure"),
        Err(ServerUrlError::Invalid) => Some("translation_server_url_invalid"),
    }
}

/// A button in the OS's look, a tab stop: Tab and Shift+Tab reach it, Enter or
/// Space presses it.
fn model_button(
    id: String,
    label: SharedString,
    click: ModelActionHandler,
    cx: &App,
) -> AnyElement {
    let theme = theme::current(cx);
    let focus_border = theme.text;
    let selector = id.clone();
    kit::native_button(SharedString::from(id), false, kit::current(cx), &theme)
        .debug_selector(move || selector.clone())
        .tab_index(0)
        .focus(move |style| style.border_color(focus_border))
        .child(label)
        .on_click(click)
        .into_any_element()
}

impl SettingsView {
    pub fn new(app: WeakEntity<Cayenslate>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Read once when the window opens, like the settings of the OS.
        kit::refresh(cx);
        let (settings, installed) = app
            .read_with(cx, |app, _| (app.settings.clone(), app.installed().clone()))
            .unwrap_or_default();
        // The daemon's answer, asked for below, tells what is partial.
        let entries = ModelId::ALL.map(|model| ModelEntry::new(installed.contains(&model), false));
        let i18n = Text::new();
        let field = |placeholder: &str, value: &str, secret: bool, cx: &mut Context<Self>| {
            cx.new(|cx| kit::settings_field(placeholder, value, secret, cx))
        };
        let mut view = Self {
            entries,
            consent: None,
            url: field(
                &i18n.text("translation_server_url_placeholder"),
                &settings.server_url,
                false,
                cx,
            ),
            server_model: field(
                &i18n.text("translation_server_model_placeholder"),
                &settings.server_model,
                false,
                cx,
            ),
            key: field(
                &i18n.text("translation_server_key_placeholder"),
                "",
                true,
                cx,
            ),
            feedback: None,
            service: Shared::default(),
            following: Follow::default(),
            focus,
            app,
        };
        view.reading_service(cx);
        // Coming back to the window: the other product may have got or
        // removed a model, or changed the default, while it was in the back.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.reading_service(cx);
            }
        })
        .detach();
        view
    }

    /// Reads the daemon's settings and models, which the other product may
    /// have changed since this one last looked.
    fn reading_service(&mut self, cx: &mut Context<Self>) {
        self.ask_service(Update::default(), cx);
        self.look_at_models(cx);
    }

    fn models_host() -> models::Host<Self> {
        models::Host {
            follow: |this| &mut this.following,
            apply: Self::models_answered,
        }
    }

    /// The daemon that gets, checks and removes the model files.
    fn model_service() -> Option<std::sync::Arc<dyn models::Service>> {
        backend::daemon().map(|(client, _)| client as std::sync::Arc<dyn models::Service>)
    }

    fn look_at_models(&mut self, cx: &mut Context<Self>) {
        if let Some(service) = Self::model_service() {
            models::refresh(self, service, Self::models_host(), cx);
        }
    }

    /// Sends `update` to the daemon and, with its answer, the app's own copy
    /// of the model and the device (what its window and command translate with
    /// until the next look).
    fn ask_service(&mut self, update: Update, cx: &mut Context<Self>) {
        let Some((client, _)) = backend::daemon() else {
            return;
        };
        service::ask(
            self,
            client,
            update,
            |this| &mut this.service,
            |this, settings, cx| {
                let _ = this
                    .app
                    .update(cx, |app, cx| app.apply_service(settings, cx));
            },
            cx,
        );
    }

    fn i18n(&self, cx: &App) -> Text {
        self.app
            .read_with(cx, |app, _| app.i18n.clone())
            .unwrap_or_else(|_| Text::new())
    }

    fn settings(&self, cx: &App) -> Settings {
        self.app
            .read_with(cx, |app, _| app.settings.clone())
            .unwrap_or_default()
    }

    /// Changes the settings through the application, which saves them.
    fn change(
        &mut self,
        rebuild: bool,
        change: impl FnOnce(&mut Settings),
        cx: &mut Context<Self>,
    ) {
        let result = self
            .app
            .update(cx, |app, cx| app.change_settings(rebuild, change, cx));
        self.feedback = result.ok().and_then(Result::err);
        cx.notify();
    }

    fn model_changed(&mut self, model: ModelId, cx: &mut Context<Self>) {
        let _ = self.app.update(cx, |app, cx| app.model_lost(model, cx));
    }

    // ----- models -----

    fn ask_license(&mut self, model: ModelId, cx: &mut Context<Self>) {
        self.consent = Some(model);
        cx.notify();
    }

    fn accept_license(&mut self, model: ModelId, cx: &mut Context<Self>) {
        self.consent = None;
        self.ask_model(Operation::Fetch, model, cx);
    }

    /// Asks the daemon to get, stop getting or delete `model`. What it does
    /// shows at the next look, which follows at once.
    fn ask_model(&mut self, operation: Operation, model: ModelId, cx: &mut Context<Self>) {
        let i18n = self.i18n(cx);
        let entry = &mut self.entries[slot(model)];
        if entry.removing || (operation != Operation::Cancel && entry.is_downloading()) {
            return;
        }
        let Some(service) = Self::model_service() else {
            entry.state = ModelState::RemovalFailed(i18n.text("translation_model_no_daemon"));
            cx.notify();
            return;
        };
        match operation {
            Operation::Fetch => {
                // Shown at once; the daemon's answer corrects it.
                entry.state = ModelState::Downloading {
                    progress: Progress {
                        phase: Phase::Downloading,
                        done: 0,
                        total: model.spec().bytes,
                    },
                };
            }
            Operation::Remove => entry.removing = true,
            Operation::Cancel => {}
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
        cx: &mut Context<Self>,
    ) {
        let i18n = self.i18n(cx);
        let entry = &mut self.entries[slot(model)];
        if operation == Operation::Remove {
            entry.removing = false;
        }
        // The files and the work are as the next look shows them.
        match result {
            Err(error) => entry.state = ModelState::RemovalFailed(i18n.text(refusal_key(&error))),
            // What was refused before is settled.
            Ok(_) if operation != Operation::Fetch => entry.state = ModelState::Idle,
            Ok(_) => {}
        }
    }

    /// What the daemon says of the models: the files, and the work of a
    /// download this or the other product asked for. Returns whether one runs.
    fn models_answered(&mut self, statuses: Vec<ModelStatus>, cx: &mut Context<Self>) -> bool {
        let i18n = self.i18n(cx);
        let (mut obtained, mut lost, mut changed) = (Vec::new(), Vec::new(), false);
        for status in &statuses {
            let entry = &mut self.entries[slot(status.model)];
            let (was_downloading, was_installed) = (entry.is_downloading(), entry.installed);
            entry.apply(status, &|failure| i18n.text(failure_key(failure)));
            if was_downloading && entry.installed && !was_installed {
                obtained.push(status.model);
            }
            if was_installed && !entry.installed {
                lost.push(status.model);
            }
            changed |= was_installed != entry.installed;
        }
        if changed {
            let _ = self.app.update(cx, |app, cx| app.refresh_models(cx));
        }
        // What translates with a model that is gone stops.
        for model in lost {
            self.model_changed(model, cx);
        }
        // The daemon made the first model on the machine its default, whoever
        // was watching; the app's own copy is read back from it.
        if !obtained.is_empty() {
            self.ask_service(Update::default(), cx);
        }
        self.entries.iter().any(ModelEntry::is_downloading)
    }

    // ----- the external server -----

    /// Saves the address and model ID of the server fields. Not when the
    /// address is unusable: nothing is written then.
    fn apply_server(&mut self, cx: &mut Context<Self>) -> bool {
        let i18n = self.i18n(cx);
        let url = self.url.read(cx).text().trim().to_owned();
        let model = self.server_model.read(cx).text().trim().to_owned();
        if let Some(problem) = url_problem(&url) {
            self.feedback = Some(i18n.text(problem));
            cx.notify();
            return false;
        }
        self.change(
            true,
            |settings| {
                settings.server_url = url;
                settings.server_model = model;
            },
            cx,
        );
        if self.feedback.is_none() {
            self.feedback = Some(i18n.text("cayenslate_server_applied"));
        }
        cx.notify();
        true
    }

    fn save_key(&mut self, cx: &mut Context<Self>) {
        let i18n = self.i18n(cx);
        let key = self.key.read(cx).text().trim().to_owned();
        if key.is_empty() {
            self.feedback = Some(i18n.text("translation_server_key_required"));
            cx.notify();
            return;
        }
        // The key belongs to the address it is saved with.
        if !self.apply_server(cx) {
            return;
        }
        let url = self.settings(cx).server_url;
        let backend = self.settings(cx).credential_backend;
        let secret = bind_translation_key(&url, &key);
        self.key_written(
            move || CredentialStore::open(backend).set(&SecretKey::CayenslateServerKey, &secret),
            Some(url),
            cx,
        );
    }

    fn delete_key(&mut self, cx: &mut Context<Self>) {
        let backend = self.settings(cx).credential_backend;
        self.key_written(
            move || CredentialStore::open(backend).delete(&SecretKey::CayenslateServerKey),
            None,
            cx,
        );
    }

    /// The application writes the key and notes it in the settings, whether
    /// this window is still open or not; the window only shows the outcome.
    fn key_written(
        &mut self,
        write: impl FnOnce() -> Result<(), cayenchat_storage::CredentialError> + Send + 'static,
        key_url: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let saved = key_url.is_some();
        let started = self
            .app
            .update(cx, |app, cx| app.write_key(write, key_url, cx))
            .ok()
            .flatten();
        let Some(result) = started else {
            // Another write is still running.
            return;
        };
        cx.spawn(async move |this, cx| {
            let Ok(result) = result.await else { return };
            let _ = this.update(cx, |this, cx| {
                let i18n = this.i18n(cx);
                this.feedback = Some(match result {
                    Ok(()) => {
                        if saved {
                            this.key.update(cx, |field, cx| field.set_text("", cx));
                        }
                        i18n.text(if saved {
                            "translation_server_key_saved_feedback"
                        } else {
                            "translation_server_key_deleted_feedback"
                        })
                    }
                    Err(error) => error,
                });
                cx.notify();
            });
        })
        .detach();
    }

    // ----- drawing -----
    /// A row choosing one of `options` from a dropdown; `get` and `set` read
    /// and change the setting, `rebuild` says whether the translator must be
    /// made again for it.
    fn choice_row<T: Copy + PartialEq + 'static>(
        this: &WeakEntity<Self>,
        title: String,
        hint: String,
        options: Vec<(T, String)>,
        get: fn(&Settings) -> T,
        set: fn(&mut Settings, T),
        rebuild: bool,
    ) -> SettingItem {
        let values: Rc<Vec<T>> = Rc::new(options.iter().map(|(value, _)| *value).collect());
        let shown = options
            .into_iter()
            .enumerate()
            .map(|(at, (_, label))| (SharedString::from(at.to_string()), label.into()))
            .collect();
        let read = {
            let (this, values) = (this.clone(), values.clone());
            move |cx: &App| {
                let current = this.read_with(cx, |this, cx| get(&this.settings(cx))).ok();
                let at = current
                    .and_then(|current| values.iter().position(|value| *value == current))
                    .unwrap_or(0);
                SharedString::from(at.to_string())
            }
        };
        let write = {
            let this = this.clone();
            move |chosen: SharedString, cx: &mut App| {
                let Some(&value) = chosen.parse::<usize>().ok().and_then(|at| values.get(at))
                else {
                    return;
                };
                let _ = this.update(cx, |this, cx| {
                    this.change(rebuild, |settings| set(settings, value), cx)
                });
            }
        };
        kit::choice_item(title, hint, shown, read, write)
    }

    /// A line of text in its own row.
    fn note(this: &WeakEntity<Self>, text: String, warning: bool) -> SettingItem {
        kit::element_item(this, move |_, _, cx| {
            let theme = cx.theme();
            div()
                .text_color(if warning {
                    theme.warning
                } else {
                    theme.muted_foreground
                })
                .child(text.clone())
                .into_any_element()
        })
    }

    fn translation_page(
        &mut self,
        this: &WeakEntity<Self>,
        i18n: &Text,
        cx: &mut Context<Self>,
    ) -> SettingPage {
        let settings = self.settings(cx);
        let unreadable = self
            .app
            .read_with(cx, |app, _| app.unreadable.clone())
            .ok()
            .flatten();
        let mut intro = vec![Self::note(
            this,
            i18n.text("cayenslate_settings_hint"),
            false,
        )];
        if let Some(error) = unreadable {
            intro.push(Self::note(
                this,
                i18n.format("cayenslate_settings_unreadable", &[("error", &error)]),
                true,
            ));
        }
        intro.push(Self::choice_row(
            this,
            i18n.text("translation_backend"),
            i18n.text("translation_backend_hint"),
            vec![
                (
                    TranslationBackend::Local,
                    i18n.text("translation_backend_local"),
                ),
                (
                    TranslationBackend::External,
                    i18n.text("translation_backend_external"),
                ),
            ],
            |settings| settings.backend,
            |settings, backend| settings.backend = backend,
            true,
        ));
        let mut groups = vec![SettingGroup::new().items(intro)];
        if settings.backend == TranslationBackend::External {
            groups.push(self.server_group(this, i18n));
        } else {
            groups.push(self.model_group(this, i18n));
        }
        if let Some(feedback) = &self.feedback {
            // The result of what was done above stays with it while searching.
            let terms: Vec<_> = if settings.backend == TranslationBackend::External {
                [
                    "translation_server_url",
                    "translation_server_url_hint",
                    "translation_server_model",
                    "translation_server_model_hint",
                ]
                .map(|key| i18n.text(key))
                .to_vec()
            } else {
                ModelId::ALL.map(|model| model_name(i18n, model)).to_vec()
            };
            groups.push(
                SettingGroup::new().item(Self::note(this, feedback.clone(), false).keywords(terms)),
            );
        }
        kit::page(i18n.text("cayenslate_page_translation"), groups, cx)
    }

    /// The default model, the device and the models to download.
    fn model_group(&mut self, this: &WeakEntity<Self>, i18n: &Text) -> SettingGroup {
        let mut items = Vec::new();
        if backend::daemon_program().is_none() {
            items.push(Self::note(this, i18n.text("cayenslate_no_daemon"), true));
        }
        // The daemon keeps the model and the device; without it there is
        // nothing to show or change.
        if backend::daemon().is_some() {
            items.extend(service::items(
                this,
                service::Host {
                    shared: |this: &Self| &this.service,
                    change: Self::ask_service,
                },
                service::Labels {
                    shared_note: i18n.text("translation_shared_note"),
                    model_title: i18n.text("cayenslate_model_default"),
                    model_hint: i18n.text("cayenslate_model_default_hint"),
                    device_title: i18n.text("translation_device"),
                    device_hint: i18n.text("translation_device_hint"),
                    models: ModelId::ALL
                        .map(|model| (model, model_name(i18n, model)))
                        .to_vec(),
                    devices: [
                        i18n.text("translation_device_cpu"),
                        i18n.text("translation_device_auto"),
                        i18n.text("translation_device_gpu"),
                    ],
                },
            ));
        }
        items.push(Self::note(this, i18n.text("translation_model_hint"), false));
        for model in ModelId::ALL {
            items.push(kit::field_item(
                this,
                model_name(i18n, model),
                size_text(model.spec().bytes),
                move |this, _, cx| this.model_row(model, cx),
            ));
            // The question is asked right below the row of its model.
            if self.consent == Some(model) {
                // The Kit drops a row without keywords while searching; it
                // is found by the model's name, as the row is.
                items.push(
                    kit::element_item(this, move |this, _, cx| this.license_panel(model, cx))
                        .keywords([model_name(i18n, model)]),
                );
            }
        }
        SettingGroup::new()
            .title(i18n.text("translation_model"))
            .items(items)
    }

    /// The external server: that the text goes to it, its address and model,
    /// its key, and the button that saves the address and model.
    fn server_group(&mut self, this: &WeakEntity<Self>, i18n: &Text) -> SettingGroup {
        let field =
            |id: &'static str, label: &str, hint: &str, input: &Entity<TextInput>| ServerField {
                id,
                label: i18n.text(label).into(),
                hint: i18n.text(hint).into(),
                input: input.clone(),
            };
        let mut items = vec![Self::note(
            this,
            i18n.text("translation_server_privacy"),
            true,
        )];
        let url = field(
            "url",
            "translation_server_url",
            "translation_server_url_hint",
            &self.url,
        );
        let model = field(
            "model",
            "translation_server_model",
            "translation_server_model_hint",
            &self.server_model,
        );
        let terms = kit::server_search_terms(&url, &model);
        items.extend(kit::server_items(
            this,
            ServerRows {
                url,
                model,
                key_missing: i18n.text("translation_server_key_none").into(),
                key_current: i18n.text("translation_server_key_saved").into(),
                key_other: i18n.text("translation_server_key_other_address").into(),
                field_width: px(320.),
                state: Rc::new(|this, cx| {
                    let i18n = this.i18n(cx);
                    let settings = this.settings(cx);
                    let key = match settings.key_url() {
                        Some(url) if url == settings.server_url.trim() => {
                            ServerKeyStatus::ForCurrentUrl
                        }
                        Some(_) => ServerKeyStatus::ForOtherUrl,
                        None => ServerKeyStatus::Missing,
                    };
                    let warning = url_problem(this.url.read(cx).text()).or_else(|| {
                        this.server_model
                            .read(cx)
                            .text()
                            .trim()
                            .is_empty()
                            .then_some("translation_server_not_set_up")
                    });
                    ServerState {
                        settings: ServerSettings { key },
                        warning: warning.map(|key| i18n.text(key).into()),
                    }
                }),
                key_controls: Rc::new(|this, settings, _, cx| this.key_row(settings, cx)),
            },
        ));
        let apply = i18n.text("cayenslate_server_apply");
        items.push(
            kit::element_item(this, move |_, _, cx| {
                let theme = theme::current(cx);
                div()
                    .flex()
                    .child(
                        kit::native_button("server-apply", true, kit::current(cx), &theme)
                            .tab_index(0)
                            .child(apply.clone())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply_server(cx);
                            })),
                    )
                    .into_any_element()
            })
            .keywords(terms),
        );
        SettingGroup::new()
            .title(i18n.text("translation_backend_external"))
            .items(items)
    }

    /// The field for a new key and its buttons.
    fn key_row(&mut self, settings: &ServerSettings, cx: &mut Context<Self>) -> AnyElement {
        let i18n = self.i18n(cx);
        kit::key_controls(
            KeyControls {
                input: self.key.clone(),
                width: px(320.),
                save: i18n.text("translation_server_key_save").into(),
                delete: (settings.key_status() != ServerKeyStatus::Missing)
                    .then(|| i18n.text("translation_server_key_delete").into()),
                hint: Some(i18n.text("translation_server_key_hint").into()),
                save_action: Box::new(cx.listener(|this, _, _, cx| this.save_key(cx))),
                delete_action: Box::new(cx.listener(|this, _, _, cx| this.delete_key(cx))),
                button: model_button,
            },
            cx,
        )
    }

    /// The copy-twice helper's switch (macOS and Windows, #1587).
    fn other_apps_page(&self, this: &WeakEntity<Self>, i18n: &Text, cx: &App) -> SettingPage {
        let (read, write) = (this.clone(), this.clone());
        let item = kit::switch_item(
            i18n.text("cayenslate_copy_helper"),
            i18n.text(if cfg!(target_os = "windows") {
                "cayenslate_copy_helper_hint_windows"
            } else {
                "cayenslate_copy_helper_hint"
            }),
            move |cx| {
                read.read_with(cx, |this, cx| this.settings(cx).copy_helper)
                    .unwrap_or(false)
            },
            move |on, cx| {
                let _ = write.update(cx, |this, cx| {
                    this.change(false, |settings| settings.copy_helper = on, cx)
                });
            },
        );
        kit::page(
            i18n.text("cayenslate_page_other_apps"),
            vec![SettingGroup::new().item(item)],
            cx,
        )
    }

    /// One model's state and the buttons that fit it.
    fn model_row(&self, model: ModelId, cx: &mut Context<Self>) -> AnyElement {
        let i18n = self.i18n(cx);
        let entry = &self.entries[slot(model)];
        let status = model_status(
            entry,
            model.spec().bytes,
            &ModelStatusTexts {
                downloading: &|percent, done, size| {
                    i18n.format(
                        "translation_model_downloading",
                        &[("percent", percent), ("done", done), ("size", size)],
                    )
                },
                verifying: &|percent| {
                    i18n.format("translation_model_verifying", &[("percent", percent)])
                },
                ready: &|size| i18n.format("translation_model_ready", &[("size", size)]),
                missing: &|size| i18n.format("translation_model_missing", &[("size", size)]),
            },
        );
        model_row(
            model.code(),
            entry,
            ModelRowLabels {
                status: status.into(),
                cancel: i18n.text("translation_model_cancel").into(),
                remove: i18n.text("translation_model_remove").into(),
                retry: i18n.text("translation_model_retry").into(),
                download: i18n.text("translation_model_download").into(),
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
                    cx.listener(move |this, _, _, cx| this.ask_license(model, cx)),
                ),
                button: model_button,
            },
            cx,
        )
    }

    fn license_panel(&self, model: ModelId, cx: &mut Context<Self>) -> AnyElement {
        let i18n = self.i18n(cx);
        let theme = cx.theme();
        let (border, bold) = (theme.border, FontWeight::BOLD);
        let spec = model.spec();
        let url = if i18n.text("translation_license_lang") == "ja" {
            LICENSE_URL_JA
        } else {
            LICENSE_URL_EN
        };
        let intro = i18n.format(
            "translation_license_intro",
            &[
                ("model", &model_name(&i18n, model)),
                ("size", &size_text(spec.bytes)),
                ("source", spec.repo),
            ],
        );
        let button = |id: &'static str, key: &str, click: ModelActionHandler, cx: &App| {
            model_button(id.into(), i18n.text(key).into(), click, cx)
        };
        div()
            .id("translation-license")
            .debug_selector(|| "translation-license".into())
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_1()
            .border_color(border)
            .child(
                div()
                    .font_weight(bold)
                    .child(i18n.text("translation_license_title")),
            )
            .child(intro)
            .children(
                [
                    "translation_license_point_use",
                    "translation_license_point_output",
                    "translation_license_point_commercial",
                    "translation_license_point_local",
                ]
                .map(|key| div().child(format!("・{}", i18n.text(key)))),
            )
            .child(div().flex().child(button(
                "translation-license-open",
                "translation_license_open",
                Box::new(cx.listener(move |_, _, _, cx| cx.open_url(url))),
                cx,
            )))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        "translation-license-accept",
                        "translation_license_accept",
                        Box::new(cx.listener(move |this, _, _, cx| this.accept_license(model, cx))),
                        cx,
                    ))
                    .child(button(
                        "translation-license-decline",
                        "translation_license_decline",
                        Box::new(cx.listener(|this, _, _, cx| {
                            this.consent = None;
                            cx.notify();
                        })),
                        cx,
                    )),
            )
            .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        kit::sync(cx);
        let this = cx.entity().downgrade();
        let i18n = self.i18n(cx);
        let mut pages = vec![self.translation_page(&this, &i18n, cx)];
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            pages.push(self.other_apps_page(&this, &i18n, cx));
        }
        let theme = cx.theme();
        let (background, foreground) = (theme.background, theme.foreground);
        div()
            .id("cayenslate-settings")
            .key_context("CayenslateSettings")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)))
            .size_full()
            .bg(background)
            .text_color(foreground)
            .when_some(kit::current(cx), |d, native| {
                d.font_family(native.defaults.font.family.clone())
                    .text_size(px(native.defaults.font.size))
            })
            .child(
                KitSettings::new("cayenslate-settings-pages")
                    .sidebar_width(px(170.))
                    .sidebar_size_range(px(120.)..px(300.))
                    .pages(pages),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{ModelId, SettingsView};
    use gpui::WeakEntity;

    /// Searching for a model and pressing its "Download…" button still shows
    /// the license question: the Kit drops a row without keywords while
    /// searching, and the question is a row of its own.
    #[gpui::test]
    fn license_question_stays_while_searching_for_its_model(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let (_view, cx) = cx
            .add_window_view(|window, cx| SettingsView::new(WeakEntity::new_invalid(), window, cx));
        cx.run_until_parked();
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(2000.)));
        cx.run_until_parked();
        let id: &'static str = Box::leak(
            format!("translation-model-download-{}", ModelId::ALL[0].code()).into_boxed_str(),
        );
        assert!(cx.debug_bounds(id).is_some(), "shown without a search");
        // The search box is the first thing Tab reaches in the Kit.
        cx.simulate_click(
            gpui::point(gpui::px(85.), gpui::px(24.)),
            gpui::Modifiers::none(),
        );
        cx.simulate_input("0.8");
        cx.run_until_parked();
        let other: &'static str = Box::leak(
            format!("translation-model-download-{}", ModelId::ALL[1].code()).into_boxed_str(),
        );
        assert!(
            cx.debug_bounds(other).is_none(),
            "the search narrows the rows"
        );
        let code = ModelId::ALL[0].code();
        let button = cx
            .debug_bounds(Box::leak(
                format!("translation-model-download-{code}").into_boxed_str(),
            ))
            .expect("the model is found by its name");
        assert!(cx.debug_bounds("translation-license").is_none());
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("translation-license").is_some(),
            "the question must be shown within the search results"
        );
    }
}
