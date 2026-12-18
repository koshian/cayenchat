// SPDX-License-Identifier: GPL-3.0-only
//! Cayenslate's settings window: what translates (this computer's model or an
//! external server), the models and their license, and the server's API key.
//! The model rows and the server fields are the shared ones of
//! `cayenchat-translate-ui`; this window supplies the files, the settings and
//! the credential store.

use cayenchat_storage::{
    CredentialStore, SecretKey, TranslationBackend, TranslationDevice, bind_translation_key,
};
use cayenchat_translate::download::{self, DownloadError, Phase, Progress};
use cayenchat_translate::model::{LICENSE_URL_EN, LICENSE_URL_JA, ModelStore};
use cayenchat_translate::openai::{self, ServerUrlError};
use cayenchat_translate::{CancelToken, ModelId};
use cayenchat_translate_ui::settings::{
    ModelActionHandler, ModelEntry, ModelRowLabels, ModelState, ServerField, ServerKeyStatus,
    ServerSettings, ServerSettingsView, download_percent, model_row, server_settings_view,
};
use cayenchat_ui_common::input::TextInput;
use cayenchat_ui_common::theme::{self, UiTheme};
use cayenslate::{Settings, backend};
use futures_util::StreamExt;
use gpui::{prelude::*, *};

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
    /// The window's own focus, so Tab has somewhere to start from.
    focus: FocusHandle,
}

gpui::actions!(cayenslate_settings, [FocusNext, FocusPrevious]);

impl Drop for SettingsView {
    /// Closing the settings window stops the downloads: nothing would apply
    /// their result then. The partial files stay and are continued next time.
    fn drop(&mut self) {
        self.cancel_downloads();
    }
}

fn slot(model: ModelId) -> usize {
    ModelId::ALL
        .iter()
        .position(|&candidate| candidate == model)
        .unwrap_or_default()
}

fn directory() -> Option<std::path::PathBuf> {
    cayenchat_storage::translation_model_directory().ok()
}

fn store(model: ModelId) -> Option<ModelStore> {
    directory().map(|directory| ModelStore::for_model(directory, model))
}

/// A file size as shown: megabytes, or gigabytes from 1 GB on.
fn size_text(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{:.0} MB", bytes as f64 / 1e6)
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

/// A button. The look is the shared dialog buttons': a border, filled when
/// it is the chosen one.
fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    chosen: bool,
    theme: &UiTheme,
) -> Stateful<Div> {
    let hover = theme.hover;
    let focus_border = theme.text;
    div()
        .id(id)
        // A tab stop: Tab and Shift+Tab reach it, Enter or Space presses it.
        .tab_index(0)
        .focus(move |style| style.border_color(focus_border))
        .px_2()
        .py_1()
        .border_1()
        .border_color(theme.border)
        .cursor_pointer()
        .when(chosen, |button| {
            button.bg(theme.selected).border_color(theme.selected)
        })
        .hover(move |style| style.bg(hover))
        .child(label.into())
}

fn model_button(
    id: String,
    label: SharedString,
    click: ModelActionHandler,
    cx: &App,
) -> AnyElement {
    button(SharedString::from(id), label, false, &theme::current(cx))
        .on_click(click)
        .into_any_element()
}

impl SettingsView {
    pub fn new(app: WeakEntity<Cayenslate>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let (settings, installed) = app
            .read_with(cx, |app, _| (app.settings.clone(), app.installed().clone()))
            .unwrap_or_default();
        let entries = ModelId::ALL.map(|model| {
            ModelEntry::new(
                installed.contains(&model),
                store(model).is_some_and(|store| store.partial_bytes() > 0),
            )
        });
        let i18n = Text::new();
        let field = |placeholder: &str, value: &str, secret: bool, cx: &mut Context<Self>| {
            cx.new(|cx| TextInput::new_settings_field(placeholder, value, secret, cx))
        };
        Self {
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
            focus,
            app,
        }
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
        self.start_download(model, cx);
    }

    fn start_download(&mut self, model: ModelId, cx: &mut Context<Self>) {
        let i18n = self.i18n(cx);
        let Some(store) = store(model) else {
            self.entries[slot(model)].state =
                ModelState::Failed(i18n.text("translation_model_no_directory"));
            cx.notify();
            return;
        };
        if self.entries[slot(model)].is_downloading() {
            return;
        }
        let cancel = CancelToken::new();
        self.entries[slot(model)].state = ModelState::Downloading {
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
        let shown = cancel.clone();
        cx.spawn(async move |this, cx| {
            // Ends when the download returns and drops its sender.
            while let Some(progress) = progress_rx.next().await {
                let updated = this.update(cx, |this, cx| {
                    // Only the download of this request is shown.
                    if let ModelState::Downloading {
                        progress: current,
                        cancel,
                    } = &mut this.entries[slot(model)].state
                        && cancel.same(&shown)
                    {
                        *current = progress;
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = download.await;
            let _ = this.update(cx, |this, cx| {
                this.download_finished(model, &cancel, result, cx)
            });
        })
        .detach();
    }

    fn download_finished(
        &mut self,
        model: ModelId,
        token: &CancelToken,
        result: Result<download::Verified, DownloadError>,
        cx: &mut Context<Self>,
    ) {
        // A download that was cancelled and started again is not this one.
        let current = matches!(
            &self.entries[slot(model)].state,
            ModelState::Downloading { cancel, .. } if cancel.same(token)
        );
        if !current {
            return;
        }
        let i18n = self.i18n(cx);
        // The verified file gets its name only here, where the result is
        // applied.
        match result.and_then(|verified| verified.install(token)) {
            Ok(()) => {
                let entry = &mut self.entries[slot(model)];
                entry.state = ModelState::Idle;
                entry.installed = true;
                entry.partial = false;
                // The first model obtained is the one to use.
                let none_before = self
                    .app
                    .read_with(cx, |app, _| app.installed().is_empty())
                    .unwrap_or(false);
                let _ = self.app.update(cx, |app, cx| app.refresh_models(cx));
                if none_before {
                    self.change(false, |settings| settings.set_model(model), cx);
                }
            }
            Err(DownloadError::Cancelled) => {
                // What was fetched stays and is continued, or deleted.
                let entry = &mut self.entries[slot(model)];
                entry.state = ModelState::Idle;
                entry.partial = true;
            }
            Err(error) => {
                let entry = &mut self.entries[slot(model)];
                entry.partial = true;
                log::warn!("translation model download failed: {error}");
                let key = match error {
                    DownloadError::Mismatch => "translation_model_mismatch",
                    DownloadError::Io(_) => "translation_model_io",
                    _ => "translation_model_network",
                };
                entry.state = ModelState::Failed(i18n.text(key));
            }
        }
        cx.notify();
    }

    fn remove_model(&mut self, model: ModelId, cx: &mut Context<Self>) {
        let entry = &mut self.entries[slot(model)];
        if entry.removing || entry.is_downloading() {
            return;
        }
        entry.removing = true;
        // The daemon lets go of the model first, so that the file is not in
        // use when it goes (#1189); Windows cannot delete a mapped file.
        let released = cx.background_executor().spawn(async move {
            match backend::daemon() {
                Some((client, _)) => client.release(model).is_ok(),
                None => true,
            }
        });
        cx.spawn(async move |this, cx| {
            let released = released.await;
            let _ = this.update(cx, |this, cx| this.model_released(model, released, cx));
        })
        .detach();
    }

    fn model_released(&mut self, model: ModelId, released: bool, cx: &mut Context<Self>) {
        let i18n = self.i18n(cx);
        self.entries[slot(model)].removing = false;
        // A download started meanwhile owns the files.
        if self.entries[slot(model)].is_downloading() {
            return;
        }
        // The daemon may still hold the file: it stays, and can be removed
        // again.
        if !released {
            self.entries[slot(model)].state =
                ModelState::RemovalFailed(i18n.text("translation_model_in_use"));
            cx.notify();
            return;
        }
        if let Some(store) = store(model)
            && let Err(error) = store.remove()
        {
            log::warn!("translation model removal failed: {error}");
            let key = if error.kind() == std::io::ErrorKind::WouldBlock {
                "translation_model_busy"
            } else {
                "translation_model_io"
            };
            self.entries[slot(model)].state = ModelState::RemovalFailed(i18n.text(key));
            cx.notify();
            return;
        }
        let entry = &mut self.entries[slot(model)];
        entry.installed = false;
        entry.partial = false;
        entry.state = ModelState::Idle;
        self.model_changed(model, cx);
        cx.notify();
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

    /// Stops every download; what was fetched stays and is continued later.
    fn cancel_downloads(&self) {
        for entry in &self.entries {
            if let ModelState::Downloading { cancel, .. } = &entry.state {
                cancel.cancel();
            }
        }
    }

    // ----- drawing -----

    fn heading(i18n: &Text, key: &str, hint: &str, theme: &UiTheme) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().font_weight(FontWeight::BOLD).child(i18n.text(key)))
            .child(
                div()
                    .text_color(theme.text_secondary)
                    .child(i18n.text(hint)),
            )
    }

    fn backend_choice(
        &self,
        settings: &Settings,
        i18n: &Text,
        theme: &UiTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let choice = |id: &'static str,
                      key: &str,
                      backend: TranslationBackend,
                      cx: &mut Context<Self>| {
            button(id, i18n.text(key), settings.backend == backend, theme).on_click(cx.listener(
                move |this, _, _, cx| this.change(true, |settings| settings.backend = backend, cx),
            ))
        };
        Self::heading(
            i18n,
            "translation_backend",
            "translation_backend_hint",
            theme,
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(choice(
                    "backend-local",
                    "translation_backend_local",
                    TranslationBackend::Local,
                    cx,
                ))
                .child(choice(
                    "backend-external",
                    "translation_backend_external",
                    TranslationBackend::External,
                    cx,
                )),
        )
    }

    /// The copy-twice helper's switch (macOS and Windows, #1587).
    fn copy_helper_choice(
        &self,
        settings: &Settings,
        i18n: &Text,
        theme: &UiTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let choice = |id: &'static str, key: &str, on: bool, cx: &mut Context<Self>| {
            button(id, i18n.text(key), settings.copy_helper == on, theme).on_click(cx.listener(
                move |this, _, _, cx| this.change(false, |settings| settings.copy_helper = on, cx),
            ))
        };
        Self::heading(
            i18n,
            "cayenslate_copy_helper",
            if cfg!(target_os = "windows") {
                "cayenslate_copy_helper_hint_windows"
            } else {
                "cayenslate_copy_helper_hint"
            },
            theme,
        )
        .child(
            div()
                .flex()
                .gap_2()
                .child(choice("copy-helper-on", "on", true, cx))
                .child(choice("copy-helper-off", "off", false, cx)),
        )
    }

    fn device_choice(
        &self,
        settings: &Settings,
        i18n: &Text,
        theme: &UiTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let choice = |id: &'static str,
                      key: &str,
                      device: TranslationDevice,
                      cx: &mut Context<Self>| {
            button(id, i18n.text(key), settings.device == device, theme).on_click(cx.listener(
                move |this, _, _, cx| this.change(false, |settings| settings.device = device, cx),
            ))
        };
        Self::heading(i18n, "translation_device", "translation_device_hint", theme).child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(choice(
                    "device-cpu",
                    "translation_device_cpu",
                    TranslationDevice::Cpu,
                    cx,
                ))
                .child(choice(
                    "device-auto",
                    "translation_device_auto",
                    TranslationDevice::Auto,
                    cx,
                ))
                .child(choice(
                    "device-gpu",
                    "translation_device_gpu",
                    TranslationDevice::Gpu,
                    cx,
                )),
        )
    }

    fn default_model_choice(
        &self,
        settings: &Settings,
        i18n: &Text,
        theme: &UiTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut row = div().flex().flex_wrap().gap_2();
        for model in ModelId::ALL {
            let id = SharedString::from(format!("default-model-{}", model.code()));
            row = row.child(
                button(
                    id,
                    i18n.text(&format!(
                        "translation_model_name_{}",
                        model.code().replace('.', "_")
                    )),
                    settings.model() == model,
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change(false, |settings| settings.set_model(model), cx)
                })),
            );
        }
        Self::heading(
            i18n,
            "cayenslate_model_default",
            "cayenslate_model_default_hint",
            theme,
        )
        .child(row)
    }

    fn model_row(
        &self,
        model: ModelId,
        i18n: &Text,
        theme: &UiTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entry = &self.entries[slot(model)];
        let size = size_text(model.spec().bytes);
        let (status, color) = match &entry.state {
            ModelState::Downloading { progress, .. } => {
                let percent = download_percent(progress).to_string();
                let text = match progress.phase {
                    Phase::Downloading => i18n.format(
                        "translation_model_downloading",
                        &[
                            ("percent", &percent),
                            ("done", &size_text(progress.done)),
                            ("size", &size),
                        ],
                    ),
                    Phase::Verifying => {
                        i18n.format("translation_model_verifying", &[("percent", &percent)])
                    }
                };
                (text, theme.text_secondary)
            }
            ModelState::Failed(text) | ModelState::RemovalFailed(text) => {
                (text.clone(), theme.warning)
            }
            ModelState::Idle if entry.installed => (
                i18n.format("translation_model_ready", &[("size", &size)]),
                theme.text_secondary,
            ),
            ModelState::Idle => (
                i18n.format("translation_model_missing", &[("size", &size)]),
                theme.text_secondary,
            ),
        };
        let row = model_row(
            model.code(),
            entry,
            ModelRowLabels {
                status: status.into(),
                cancel: i18n.text("translation_model_cancel").into(),
                remove: i18n.text("translation_model_remove").into(),
                retry: i18n.text("translation_model_retry").into(),
                download: i18n.text("translation_model_download").into(),
                cancel_action: Box::new(cx.listener(move |this, _, _, cx| {
                    this.entries[slot(model)].cancel_download();
                    cx.notify();
                })),
                remove_action: Box::new(
                    cx.listener(move |this, _, _, cx| this.remove_model(model, cx)),
                ),
                retry_action: Box::new(
                    cx.listener(move |this, _, _, cx| this.start_download(model, cx)),
                ),
                download_action: Box::new(
                    cx.listener(move |this, _, _, cx| this.ask_license(model, cx)),
                ),
                button: model_button,
                status_color: color.into(),
            },
            cx,
        );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().child(model_name(i18n, model)))
            .child(row)
            .into_any_element()
    }

    fn license_panel(
        &self,
        model: ModelId,
        i18n: &Text,
        theme: &UiTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let spec = model.spec();
        let url = if i18n.text("translation_license_lang") == "ja" {
            LICENSE_URL_JA
        } else {
            LICENSE_URL_EN
        };
        let intro = i18n.format(
            "translation_license_intro",
            &[
                ("model", &model_name(i18n, model)),
                ("size", &size_text(spec.bytes)),
                ("source", spec.repo),
            ],
        );
        div()
            .id("translation-license")
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_1()
            .border_color(theme.separator)
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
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
            .child(
                button(
                    "translation-license-open",
                    i18n.text("translation_license_open"),
                    false,
                    theme,
                )
                .on_click(cx.listener(move |_, _, _, cx| cx.open_url(url))),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button(
                            "translation-license-accept",
                            i18n.text("translation_license_accept"),
                            true,
                            theme,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.accept_license(model, cx)),
                        ),
                    )
                    .child(
                        button(
                            "translation-license-decline",
                            i18n.text("translation_license_decline"),
                            false,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.consent = None;
                            cx.notify();
                        })),
                    ),
            )
    }

    fn server_section(
        &self,
        settings: &Settings,
        i18n: &Text,
        theme: &UiTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key_status = match settings.key_url() {
            Some(url) if url == settings.server_url.trim() => ServerKeyStatus::ForCurrentUrl,
            Some(_) => ServerKeyStatus::ForOtherUrl,
            None => ServerKeyStatus::Missing,
        };
        let warning = url_problem(self.url.read(cx).text()).or_else(|| {
            self.server_model
                .read(cx)
                .text()
                .trim()
                .is_empty()
                .then_some("translation_server_not_set_up")
        });
        let key_controls = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().w(px(320.)).child(self.key.clone()))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button(
                            "server-key-save",
                            i18n.text("translation_server_key_save"),
                            false,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.save_key(cx))),
                    )
                    .child(
                        button(
                            "server-key-delete",
                            i18n.text("translation_server_key_delete"),
                            false,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.delete_key(cx))),
                    ),
            )
            .into_any_element();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_color(theme.warning)
                    .child(i18n.text("translation_server_privacy")),
            )
            .child(server_settings_view(
                &ServerSettings { key: key_status },
                ServerSettingsView {
                    url: ServerField {
                        id: "url",
                        label: i18n.text("translation_server_url").into(),
                        hint: i18n.text("translation_server_url_hint").into(),
                        input: self.url.clone(),
                    },
                    model: ServerField {
                        id: "model",
                        label: i18n.text("translation_server_model").into(),
                        hint: i18n.text("translation_server_model_hint").into(),
                        input: self.server_model.clone(),
                    },
                    key_missing: i18n.text("translation_server_key_none").into(),
                    key_current: i18n.text("translation_server_key_saved").into(),
                    key_other: i18n.text("translation_server_key_other_address").into(),
                    warning: warning.map(|key| i18n.text(key).into()),
                    key_controls,
                    warning_color: theme.warning.into(),
                    secondary_color: theme.text_secondary.into(),
                    field_width: px(320.),
                },
            ))
            .child(
                div().child(
                    button(
                        "server-apply",
                        i18n.text("cayenslate_server_apply"),
                        true,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.apply_server(cx);
                    })),
                ),
            )
            .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::current(cx);
        let i18n = self.i18n(cx);
        let settings = self.settings(cx);
        let unreadable = self
            .app
            .read_with(cx, |app, _| app.unreadable.clone())
            .ok()
            .flatten();
        let mut content = div()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .child(
                div()
                    .text_color(theme.text_secondary)
                    .child(i18n.text("cayenslate_settings_hint")),
            )
            .child(self.backend_choice(&settings, &i18n, &theme, cx));
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            content = content.child(self.copy_helper_choice(&settings, &i18n, &theme, cx));
        }
        if let Some(error) = unreadable {
            content = content.child(
                div()
                    .text_color(theme.warning)
                    .child(i18n.format("cayenslate_settings_unreadable", &[("error", &error)])),
            );
        }
        if settings.backend == TranslationBackend::External {
            content = content.child(self.server_section(&settings, &i18n, &theme, cx));
        } else {
            if backend::daemon_program().is_none() {
                content = content.child(
                    div()
                        .text_color(theme.warning)
                        .child(i18n.text("cayenslate_no_daemon")),
                );
            }
            content = content
                .child(self.default_model_choice(&settings, &i18n, &theme, cx))
                .child(self.device_choice(&settings, &i18n, &theme, cx))
                .child(
                    Self::heading(&i18n, "translation_model", "translation_model_hint", &theme)
                        .children(
                            ModelId::ALL.map(|model| self.model_row(model, &i18n, &theme, cx)),
                        ),
                );
            if let Some(model) = self.consent {
                content = content.child(self.license_panel(model, &i18n, &theme, cx));
            }
        }
        if let Some(feedback) = &self.feedback {
            content = content.child(
                div()
                    .text_color(theme.text_secondary)
                    .child(feedback.clone()),
            );
        }
        div()
            .id("cayenslate-settings")
            .key_context("CayenslateSettings")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)))
            .size_full()
            .bg(theme.window)
            .text_color(theme.text)
            .overflow_y_scroll()
            .child(content)
    }
}
