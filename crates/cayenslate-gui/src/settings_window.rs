// SPDX-License-Identifier: GPL-3.0-only
//! Cayenslate's settings window: what translates (this computer's model or an
//! external server), the models and their license, and the server's API key.
//! The model rows and the server fields are the shared ones of
//! `cayenchat-translate-ui`; this window supplies the files and the settings.
//! The server's key and where it is kept are the service's.

use std::rc::Rc;

use cayenchat_model::display::shown_line;
use cayenchat_storage::{CredentialBackendKind, TranslationBackend, credentials};
use cayenchat_translate::ModelId;
use cayenchat_translate::daemon::Update;
use cayenchat_translate::daemon::{Failure, ModelError, ModelStatus};
use cayenchat_translate::download::{Phase, Progress};
use cayenchat_translate::model::{LICENSE_URL_EN, LICENSE_URL_JA};
use cayenchat_translate::openai::{self, ServerUrlError};
use cayenchat_translate_ui::copy_helper;
use cayenchat_translate_ui::kit::{self, KeyControls, KeyStoreRows, ServerRows, ServerState};
use cayenchat_translate_ui::models::{self, Follow, Operation};
use cayenchat_translate_ui::service::{
    self, DeviceStatus, ServerView, Shared, StoreChoice, StoreMove, server_failure,
};
use cayenchat_translate_ui::settings::{
    ModelActionHandler, ModelEntry, ModelRowLabels, ModelState, ModelStatusTexts, ServerField,
    ServerKeyStatus, ServerSettings, model_row, model_status, size_text,
};
use cayenchat_ui_common::input::TextInput;
use cayenchat_ui_common::key_recorder::{self, Recorded, Rejection};
use cayenchat_ui_common::login_item::Status;
use cayenchat_ui_common::page_focus::{self, PageFocus, PageFocusHost};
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
    pub(crate) consent: Option<ModelId>,
    pub(crate) url: Entity<TextInput>,
    server_model: Entity<TextInput>,
    key: Entity<TextInput>,
    feedback: Option<String>,
    /// The last failure of the server's settings or key, shown with a way to
    /// copy it while it is the feedback.
    key_error: Option<String>,
    /// The key of "Translate from other apps" is being recorded; the notice
    /// says why the last key pressed was not taken.
    pub(crate) recording: Option<KeyRecording>,
    /// The copy helper the settings ask for is not running.
    helper_failed: bool,
    /// The command link of macOS, when the command is beside this program.
    #[cfg(any(target_os = "macos", all(test, unix)))]
    command: Option<crate::cli_link::Paths>,
    /// The last change of that link failed.
    #[cfg(any(target_os = "macos", all(test, unix)))]
    command_failed: bool,
    /// The default model and the device, which the daemon keeps and
    /// CayenChat shows too (D131).
    service: Shared,
    /// The service's server and whether a key is saved for it.
    server: ServerView,
    /// Where the service keeps the key, while this window asks about it.
    store_choice: StoreChoice,
    /// How this window looks at the daemon's models, which it gets, checks
    /// and removes (D131): a download goes on in the daemon when this window
    /// closes.
    following: Follow,
    /// The window's own focus, so Tab has somewhere to start from.
    focus: FocusHandle,
    /// The Tab being followed on the Kit's page.
    page_focus: PageFocus,
    _activation: Subscription,
}

impl PageFocusHost for SettingsView {
    fn page_focus(&mut self) -> &mut PageFocus {
        &mut self.page_focus
    }
}

pub(crate) struct KeyRecording {
    notice: Option<&'static str>,
    _subscription: Subscription,
    /// Recording ends when the window's own focus is left (the search field,
    /// a text field), so editing keys there are not taken as the shortcut.
    _blur: Subscription,
}

/// How often the window looks whether the copy helper is still running: a key
/// another program has is found out by the helper, a moment after it starts.
const HELPER_POLL: std::time::Duration = std::time::Duration::from_secs(1);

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

pub(crate) fn model_name(i18n: &Text, model: ModelId) -> String {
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
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(HELPER_POLL).await;
                // Ends with the window.
                let Ok(()) = this.update(cx, |this, cx| {
                    let failed = this
                        .app
                        .update(cx, |app, _| app.copy_helper_failed())
                        .unwrap_or(false);
                    if failed != this.helper_failed {
                        this.helper_failed = failed;
                        cx.notify();
                    }
                }) else {
                    break;
                };
            }
        })
        .detach();
        // Recording takes the keys of the whole application: it does not wait
        // while another window (a translation window) is in front.
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() && this.recording.take().is_some() {
                cx.notify();
            }
        });
        // A button that had the focus may leave the window; its keys (Escape)
        // would then reach nothing.
        cx.on_focus_lost(window, |this, window, cx| window.focus(&this.focus, cx))
            .detach();
        let mut view = Self {
            _activation: activation,
            entries,
            consent: None,
            recording: None,
            helper_failed: false,
            #[cfg(any(target_os = "macos", all(test, unix)))]
            command: crate::cli_link::paths(),
            #[cfg(any(target_os = "macos", all(test, unix)))]
            command_failed: false,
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
            key_error: None,
            service: Shared::default(),
            server: ServerView::default(),
            store_choice: StoreChoice::default(),
            following: Follow::default(),
            focus,
            page_focus: PageFocus::default(),
            app,
        };
        view.reading_service(cx);
        view.rechecking_copy_helper(cx);
        // Coming back to the window: the other product may have got or
        // removed a model, or changed the default, while it was in the back.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.reading_service(cx);
                this.rechecking_copy_helper(cx);
            }
        })
        .detach();
        // The system's answer about the login registration comes later.
        if let Some(app) = view.app.upgrade() {
            cx.observe(&app, |_, _, cx| cx.notify()).detach();
        }
        view
    }

    /// The login registration may have been turned off or on in the system's
    /// settings since the last look.
    fn rechecking_copy_helper(&mut self, cx: &mut Context<Self>) {
        let _ = self.app.update(cx, |app, cx| app.recheck_copy_helper(cx));
    }

    /// Reads the daemon's settings and models, which the other product may
    /// have changed since this one last looked.
    fn reading_service(&mut self, cx: &mut Context<Self>) {
        self.ask_service(Update::default(), cx);
        self.refresh_server(cx);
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

    fn refresh_server(&mut self, cx: &mut Context<Self>) {
        let Some((client, _)) = backend::daemon() else {
            self.server = ServerView::Failed(cayenchat_translate::Error::Unavailable);
            return;
        };
        service::server_request(
            client,
            |client| client.server(),
            |this: &mut Self, result, cx| {
                this.server.answered(result);
                cx.notify();
            },
            cx,
        );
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
        // A helper that could not start shows at once, not at the next look.
        self.helper_failed = self
            .app
            .update(cx, |app, _| app.copy_helper_failed())
            .unwrap_or(false);
        cx.notify();
    }

    // ----- the key of "Translate from other apps" -----

    /// Starts recording a key; again while recording stops.
    pub(crate) fn toggle_key_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            cx.notify();
            return;
        }
        let subscription =
            key_recorder::record(cx, |this, recorded, _, cx| this.key_recorded(recorded, cx));
        window.focus(&self.focus, cx);
        let blur = cx.on_blur(&self.focus, window, |this, _, cx| {
            if this.recording.take().is_some() {
                cx.notify();
            }
        });
        self.recording = Some(KeyRecording {
            notice: None,
            _subscription: subscription,
            _blur: blur,
        });
        cx.notify();
    }

    /// What the recording came to. A key the system cannot register as a
    /// hotkey is refused like one that types text, and recording goes on.
    fn key_recorded(&mut self, recorded: Recorded, cx: &mut Context<Self>) {
        let notice = match recorded {
            Recorded::Key(key) if copy_helper::Hotkey::parse(&key).is_some() => {
                self.recording = None;
                self.change(false, |settings| settings.copy_helper_key = Some(key), cx);
                return;
            }
            Recorded::Key(_) => "copy_key_unsupported",
            Recorded::Cancelled => {
                self.recording = None;
                cx.notify();
                return;
            }
            Recorded::Rejected(Rejection::NeedsModifier) => "shortcut_needs_modifier",
            Recorded::Rejected(Rejection::TypesText) => "shortcut_types_text",
        };
        if let Some(recording) = &mut self.recording {
            recording.notice = Some(notice);
        }
        cx.notify();
    }

    fn reset_key(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        self.change(false, |settings| settings.copy_helper_key = None, cx);
    }

    /// The control of the key's row: the double copy until the user records a
    /// key, which is pressed once. Change records, Restore default goes back
    /// to the double copy. When the helper could not take it, it says so.
    fn copy_key_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let i18n = self.i18n(cx);
        let key = self.settings(cx).copy_helper_key;
        let key = crate::app::usable_saved_key(key.as_deref()).map(str::to_owned);
        let danger = cx.theme().danger;
        let shown = match &self.recording {
            Some(recording) => i18n.text(recording.notice.unwrap_or("shortcut_press")),
            None => match &key {
                Some(key) => key_recorder::describe(key),
                None => i18n.text(if cfg!(target_os = "windows") {
                    "copy_key_default_windows"
                } else {
                    "copy_key_default"
                }),
            },
        };
        div()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            // A press outside the key's row ends the recording; the press
            // still reaches what was clicked, so a search field keeps its
            // edits (paste) instead of the key being recorded.
            .when(self.recording.is_some(), |d| {
                d.on_mouse_down_out(
                    cx.listener(|this, _, _, cx| this.key_recorded(Recorded::Cancelled, cx)),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "copy-key-shown".to_owned())
                            .when(key.is_some() && self.recording.is_none(), |d| {
                                d.font_weight(FontWeight::BOLD)
                            })
                            .child(shown),
                    )
                    .child(model_button(
                        "copy-key-change".to_owned(),
                        i18n.text("shortcut_change").into(),
                        Box::new(
                            cx.listener(|this, _, window, cx| {
                                this.toggle_key_recording(window, cx)
                            }),
                        ),
                        cx,
                    ))
                    .when(key.is_some(), |row| {
                        row.child(model_button(
                            "copy-key-reset".to_owned(),
                            i18n.text("copy_key_reset").into(),
                            Box::new(cx.listener(|this, _, _, cx| this.reset_key(cx))),
                            cx,
                        ))
                    }),
            )
            .when(self.helper_failed, |d| {
                d.child(
                    div()
                        .debug_selector(|| "copy-helper-failed".to_owned())
                        .text_color(danger)
                        .child(i18n.text("cayenslate_copy_helper_failed")),
                )
            })
            .into_any_element()
    }

    fn model_changed(&mut self, model: ModelId, cx: &mut Context<Self>) {
        let _ = self.app.update(cx, |app, cx| app.model_lost(model, cx));
    }

    // ----- models -----

    pub(crate) fn ask_license(&mut self, model: ModelId, cx: &mut Context<Self>) {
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

    /// Makes the address and model ID of the server fields the service's,
    /// with `key` saved for that address; this product's own setting, which
    /// is the destination it allows, takes the same values. Nothing is
    /// written when the address is unusable or the model is empty.
    fn apply_server(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        let i18n = self.i18n(cx);
        let url = self.url.read(cx).text().trim().to_owned();
        let model = self.server_model.read(cx).text().trim().to_owned();
        let problem = url_problem(&url)
            .or_else(|| model.is_empty().then_some("translation_server_not_set_up"));
        let (None, Some((client, _))) = (problem, backend::daemon()) else {
            self.feedback = Some(i18n.text(problem.unwrap_or("cayenslate_no_daemon")));
            cx.notify();
            return;
        };
        // A key goes with the revision this window shows, so that it is not
        // saved where the screen does not say.
        let shown = key.map(|key| {
            self.server
                .key_save_revision(|key| i18n.text(key), "translation_server_apply_failed")
                .map(|shown| (key, shown))
        });
        let key = match shown.transpose() {
            Ok(key) => key,
            Err(said) => {
                self.refresh_server(cx);
                self.show_failure(said);
                cx.notify();
                return;
            }
        };
        let with_key = key.is_some();
        let (allowed_url, allowed_model) = (url.clone(), model.clone());
        service::server_request(
            client,
            move |client| {
                let key = key.as_ref().map(|(key, shown)| (key.as_str(), *shown));
                client.apply_server(&url, &model, key)
            },
            move |this: &mut Self, result, cx| {
                let i18n = this.i18n(cx);
                match result {
                    Ok(state) => {
                        this.server = ServerView::Read(state);
                        this.change(
                            true,
                            move |settings| {
                                settings.server_url = allowed_url;
                                settings.server_model = allowed_model;
                            },
                            cx,
                        );
                        if with_key {
                            this.key.update(cx, |field, cx| field.set_text("", cx));
                        }
                        // What kept the settings from being saved stays said.
                        if this.feedback.is_none() {
                            this.feedback = Some(i18n.text(if with_key {
                                "translation_server_key_saved_feedback"
                            } else {
                                "cayenslate_server_applied"
                            }));
                        }
                    }
                    Err(error) => {
                        this.refresh_server(cx);
                        this.say_server_failure("translation_server_apply_failed", &error, cx);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    fn save_key(&mut self, cx: &mut Context<Self>) {
        let key = self.key.read(cx).text().trim().to_owned();
        if key.is_empty() {
            self.feedback = Some(self.i18n(cx).text("translation_server_key_required"));
            cx.notify();
            return;
        }
        self.apply_server(Some(key), cx);
    }

    fn choose_key_store(&mut self, to: CredentialBackendKind, cx: &mut Context<Self>) {
        if let Some(chosen) = self.store_choice.choose(self.server.state(), to) {
            self.move_key(chosen, cx);
        }
        cx.notify();
    }

    fn answer_key_store(&mut self, yes: bool, cx: &mut Context<Self>) {
        if let Some(chosen) = self.store_choice.answer(yes) {
            self.move_key(chosen, cx);
        }
        cx.notify();
    }

    /// Asks the service to keep the key in another store (#2016).
    fn move_key(&mut self, chosen: StoreMove, cx: &mut Context<Self>) {
        let Some((client, _)) = backend::daemon() else {
            return;
        };
        service::server_request(
            client,
            move |client| client.move_server_key(chosen.to, chosen.revision, chosen.leave),
            |this: &mut Self, result, cx| {
                match result {
                    Ok(state) => {
                        this.server = ServerView::Read(state);
                        this.feedback =
                            Some(this.i18n(cx).text("translation_server_key_store_moved"));
                    }
                    Err(error) => {
                        this.refresh_server(cx);
                        this.say_server_failure("translation_server_key_store_failed", &error, cx);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Where the service keeps the key, the same row as CayenChat's.
    fn key_store_rows(&self, this: &WeakEntity<Self>, i18n: &Text) -> Vec<SettingItem> {
        let Some(state) = self.server.state() else {
            return Vec::new();
        };
        let place = |kind| {
            i18n.text(match kind {
                CredentialBackendKind::System => "credential_system",
                CredentialBackendKind::LocalFile => "credential_local",
            })
        };
        let file = credentials::local_credentials_path()
            .map(|path| shown_line(&path.display().to_string(), None))
            .unwrap_or_else(|error| error);
        kit::key_store_items(
            this,
            KeyStoreRows {
                title: i18n.text("translation_server_key_store").into(),
                hint: i18n.text("translation_server_key_store_hint").into(),
                system: place(CredentialBackendKind::System).into(),
                local: place(CredentialBackendKind::LocalFile).into(),
                current: state.store,
                old_service: i18n.text("translation_server_key_store_old_service").into(),
                left: state.left.map(|left| {
                    i18n.format(
                        "translation_server_key_store_left",
                        &[("location", &place(left))],
                    )
                    .into()
                }),
                confirm: self.store_choice.asking().map(|asked| {
                    let unread = asked
                        .leave
                        .then(|| i18n.text("translation_server_key_store_unread"));
                    let plain = (asked.to == CredentialBackendKind::LocalFile)
                        .then(|| i18n.format("credential_local_detail", &[("path", &file)]));
                    let yes = if asked.leave {
                        "translation_server_key_store_unread_confirm"
                    } else {
                        "credential_switch_confirm"
                    };
                    [
                        unread
                            .into_iter()
                            .chain(plain)
                            .collect::<Vec<_>>()
                            .join("\n")
                            .into(),
                        i18n.text(yes).into(),
                        i18n.text("cancel").into(),
                    ]
                }),
                choose: Self::choose_key_store,
                answer: Self::answer_key_store,
                button: model_button,
            },
        )
    }

    fn delete_key(&mut self, cx: &mut Context<Self>) {
        // The key this window was shown: one saved since, such as by the
        // other product, is not deleted.
        let (Some(state), Some((client, _))) = (self.server.state(), backend::daemon()) else {
            return;
        };
        let revision = state.server.key_revision;
        service::server_request(
            client,
            move |client| client.delete_server_key(revision),
            |this: &mut Self, result, cx| {
                match result {
                    Ok(state) => {
                        this.server = ServerView::Read(state);
                        this.feedback = Some(
                            this.i18n(cx)
                                .text("translation_server_key_deleted_feedback"),
                        );
                    }
                    Err(error) => {
                        this.refresh_server(cx);
                        this.say_server_failure("translation_server_key_delete_failed", &error, cx);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Says why `operation` (a locale key) failed.
    fn say_server_failure(
        &mut self,
        operation: &'static str,
        error: &cayenchat_translate::Error,
        cx: &mut Context<Self>,
    ) {
        let i18n = self.i18n(cx);
        self.show_failure(server_failure(|key| i18n.text(key), operation, error));
    }

    fn show_failure(&mut self, said: String) {
        self.key_error = Some(said.clone());
        self.feedback = Some(said);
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
        let note_failure = self
            .app
            .read_with(cx, |app, _| app.note_failure.clone())
            .ok()
            .flatten();
        if let Some(why) = note_failure {
            let message = i18n.format("cayenslate_note_failed", &[("error", &why)]);
            let copy: SharedString = i18n.text("copy_error").into();
            intro.push(kit::element_item(this, move |_, _, cx| {
                let theme = theme::current(cx);
                div()
                    .text_color(theme.warning)
                    .child(kit::copyable_error(
                        message.clone(),
                        copy.clone(),
                        &theme,
                        cx,
                    ))
                    .into_any_element()
            }));
        }
        if service::incompatible(
            settings.backend == TranslationBackend::External,
            &self.service,
            &self.server,
        ) {
            intro.push(Self::note(
                this,
                i18n.text("translation_error_incompatible"),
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
            let said = if self.key_error.as_ref() == Some(feedback) {
                let message = feedback.clone();
                let copy: SharedString = i18n.text("copy_error").into();
                kit::element_item(this, move |_, _, cx| {
                    let theme = theme::current(cx);
                    div()
                        .text_color(theme.warning)
                        .child(kit::copyable_error(
                            message.clone(),
                            copy.clone(),
                            &theme,
                            cx,
                        ))
                        .into_any_element()
                })
            } else {
                Self::note(this, feedback.clone(), false)
            };
            groups.push(SettingGroup::new().item(said.keywords(terms)));
        }
        kit::page(i18n.text("cayenslate_page_translation"), groups, cx)
    }

    /// Where the last translation ran (D122): the device in use, which may
    /// not be the one chosen.
    fn device_in_use(&self, cx: &App) -> AnyElement {
        let status = self
            .app
            .read_with(cx, |app, _| app.device_status())
            .unwrap_or(DeviceStatus::NotLoaded);
        let text = self.i18n(cx).text(match status {
            DeviceStatus::NotLoaded => "translation_device_not_loaded",
            DeviceStatus::Cpu => "translation_device_in_use_cpu",
            DeviceStatus::Gpu => "translation_device_in_use_gpu",
            DeviceStatus::FellBack => "translation_device_in_use_fell_back",
            DeviceStatus::GpuNext => "translation_device_in_use_gpu_next",
        });
        let color = if status == DeviceStatus::FellBack {
            cx.theme().warning
        } else {
            cx.theme().muted_foreground
        };
        div()
            .debug_selector(move || format!("translation-device-in-use-{status:?}"))
            .text_color(color)
            .child(text)
            .into_any_element()
    }

    /// The default model, the device and the models to download.
    fn model_group(&mut self, this: &WeakEntity<Self>, i18n: &Text) -> SettingGroup {
        let mut items = Vec::new();
        if !backend::available() {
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
                    not_responding: i18n.text("translation_error_not_responding"),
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
            items.push(
                // The status is a sentence: under the name, not beside it.
                kit::wide_field_item(
                    this,
                    i18n.text("translation_device_in_use"),
                    i18n.text("cayenslate_device_in_use_hint"),
                    |this, _, cx| this.device_in_use(cx),
                )
                .keywords([i18n.text("translation_device")]),
            );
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
        let shared_status = match &self.server {
            ServerView::Reading => i18n.text("translation_server_reading"),
            ServerView::Failed(_) | ServerView::Incompatible => {
                i18n.text("translation_server_unreadable")
            }
            ServerView::Read(state) => match service::shown_server(state) {
                Some([url, model]) => i18n.format(
                    "translation_server_shared_status",
                    &[("url", &url), ("model", &model)],
                ),
                None => i18n.text("translation_server_shared_status_none"),
            },
        };
        // Said of the key only once the service has answered.
        let key_unavailable = i18n.text(match self.server {
            ServerView::Reading => "translation_server_reading",
            ServerView::Failed(_) | ServerView::Incompatible => "translation_server_unreadable",
            ServerView::Read(_) => "translation_server_key_unavailable",
        });
        items.push(Self::note(this, shared_status, false));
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
                key_unavailable: key_unavailable.into(),
                field_width: px(320.),
                state: Rc::new(|this, cx| {
                    let i18n = this.i18n(cx);
                    let key = this.server.key();
                    // What is wrong with the typed address first; otherwise
                    // what is left before this app sends to the shared server.
                    let typed = this.url.read(cx).text().trim().to_owned();
                    let warning = (!typed.is_empty())
                        .then(|| url_problem(&typed))
                        .flatten()
                        .or_else(|| {
                            service::server_unready(&this.server, &this.settings(cx).server_url)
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
                let focus_border = theme.text;
                div()
                    .flex()
                    .child(
                        kit::native_button("server-apply", true, kit::current(cx), &theme)
                            .tab_index(0)
                            .focus(move |style| style.border_color(focus_border))
                            .child(apply.clone())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply_server(None, cx);
                            })),
                    )
                    .into_any_element()
            })
            .keywords(terms),
        );
        items.extend(self.key_store_rows(this, i18n));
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
                // A copy left behind is deleted the same way.
                delete: (matches!(
                    settings.key_status(),
                    ServerKeyStatus::ForCurrentUrl | ServerKeyStatus::ForOtherUrl
                ) || self
                    .server
                    .state()
                    .is_some_and(|state| state.left.is_some()))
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
                    this.change(
                        false,
                        |settings| {
                            settings.copy_helper = on;
                            // Asked for again when the helper is on again.
                            settings.copy_helper_background &= on;
                        },
                        cx,
                    )
                });
            },
        );
        let background = self.background_item(this, i18n, cx);
        let key = kit::wide_field_item(
            this,
            i18n.text("copy_key"),
            i18n.text(if cfg!(target_os = "windows") {
                "copy_key_hint_windows"
            } else {
                "copy_key_hint"
            }),
            |this, _, cx| this.copy_key_control(cx),
        );
        let groups = vec![SettingGroup::new().item(item).item(background).item(key)];
        // macOS alone: the other systems' packages put the command in place.
        #[cfg(any(target_os = "macos", all(test, unix)))]
        let groups = {
            let mut groups = groups;
            if self.command.is_some() {
                groups.push(SettingGroup::new().item(self.command_item(this, i18n)));
            }
            groups
        };
        kit::page(i18n.text("cayenslate_page_other_apps"), groups, cx)
    }

    #[cfg(any(target_os = "macos", all(test, unix)))]
    fn command_item(&self, this: &WeakEntity<Self>, i18n: &Text) -> SettingItem {
        // The status names the link's full path: under the hint, not beside it.
        kit::wide_field_item(
            this,
            i18n.text("cayenslate_command"),
            i18n.text("cayenslate_command_hint"),
            |this, _, cx| this.command_row(cx),
        )
    }

    /// The `cayenslate` link: where it is, and the button that fits it.
    #[cfg(any(target_os = "macos", all(test, unix)))]
    fn command_row(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::cli_link::{self, Status};
        let Some(paths) = &self.command else {
            return div().into_any_element();
        };
        let i18n = self.i18n(cx);
        let path = paths.link.display().to_string();
        let status = cli_link::status(paths);
        let (key, warning) = match status {
            _ if self.command_failed => ("cayenslate_command_failed", true),
            Status::Missing => ("cayenslate_command_missing", false),
            Status::Installed => ("cayenslate_command_ready", false),
            Status::CayenChat => ("cayenslate_command_cayenchat", true),
            Status::Occupied => ("cayenslate_command_occupied", true),
        };
        let button = match status {
            Status::Missing => Some(("command-install", "cayenslate_command_install", true)),
            Status::CayenChat => Some(("command-replace", "cayenslate_command_replace", true)),
            Status::Installed => Some(("command-remove", "cayenslate_command_remove", false)),
            Status::Occupied => None,
        };
        let button = button.map(|(id, label, install)| {
            let this = cx.entity().downgrade();
            model_button(
                id.to_owned(),
                i18n.text(label).into(),
                Box::new(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.change_command(install, cx));
                }),
                cx,
            )
        });
        let theme = cx.theme();
        let color = if warning {
            theme.warning
        } else {
            theme.muted_foreground
        };
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_color(color)
                    .child(i18n.format(key, &[("path", &path)])),
            )
            .children(button)
            .into_any_element()
    }

    #[cfg(any(target_os = "macos", all(test, unix)))]
    fn change_command(&mut self, install: bool, cx: &mut Context<Self>) {
        let Some(paths) = &self.command else {
            return;
        };
        let result = if install {
            crate::cli_link::install(paths)
        } else {
            crate::cli_link::remove(paths)
        };
        self.command_failed = result.is_err();
        cx.notify();
    }

    /// The switch that keeps the helper watching while Cayenslate is not
    /// running (#1695), with what the system says of its registration.
    fn background_item(&self, this: &WeakEntity<Self>, i18n: &Text, cx: &App) -> SettingItem {
        let (read, write) = (this.clone(), this.clone());
        let registration = self
            .app
            .read_with(cx, |app, _| app.registration.clone())
            .ok()
            .flatten();
        let mut hint = i18n.text("cayenslate_copy_helper_background_hint");
        let note = match registration {
            Some(Ok(Status::DisabledByUser)) => Some(i18n.text(if cfg!(target_os = "windows") {
                "cayenslate_copy_helper_background_disabled_windows"
            } else {
                "cayenslate_copy_helper_background_disabled"
            })),
            Some(Err(error)) => Some(i18n.format(
                "cayenslate_copy_helper_background_failed",
                &[("error", &error)],
            )),
            _ => None,
        };
        if let Some(note) = note {
            hint = format!("{hint} {note}");
        }
        kit::switch_item(
            i18n.text("cayenslate_copy_helper_background"),
            hint,
            move |cx| {
                read.read_with(cx, |this, cx| {
                    let settings = this.settings(cx);
                    settings.copy_helper && settings.copy_helper_background
                })
                .unwrap_or(false)
            },
            move |on, cx| {
                let _ = write.update(cx, |this, cx| {
                    this.change(false, |settings| settings.copy_helper_background = on, cx)
                });
            },
        )
        .disabled(!self.settings(cx).copy_helper)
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

impl SettingsView {
    /// An Escape that nothing inside took (the key recording, the search
    /// field, a list or a menu) answers the license question with no, and
    /// otherwise closes the window. One press does one thing: a repeat of a
    /// held key is not a new Escape, an input method composing in a field keeps
    /// it, and an edit menu left open (the focus can leave it by Tab) is closed
    /// instead.
    fn escape(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let inputs = [&self.url, &self.server_model, &self.key];
        if event.keystroke.key != "escape"
            || event.keystroke.modifiers.modified()
            || event.is_held
            || inputs.iter().any(|input| input.read(cx).is_composing())
        {
            return;
        }
        if let Some(input) = inputs.into_iter().find(|input| input.read(cx).has_menu()) {
            input.update(cx, |input, cx| input.close_menu(cx));
        } else if self.consent.take().is_some() {
            cx.notify();
        } else {
            window.remove_window();
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        kit::sync(cx);
        page_focus::reveal(self, window, cx);
        let this = cx.entity().downgrade();
        let i18n = self.i18n(cx);
        let mut pages = vec![self.translation_page(&this, &i18n, cx)];
        // The tests show the page on every system to click through it.
        if cfg!(any(target_os = "macos", target_os = "windows", test)) {
            pages.push(self.other_apps_page(&this, &i18n, cx));
        }
        let theme = cx.theme();
        let (background, foreground) = (theme.background, theme.foreground);
        div()
            .id("cayenslate-settings")
            .key_context("CayenslateSettings")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| {
                let rest = this.focus.clone();
                page_focus::traverse(this, true, &rest, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| {
                let rest = this.focus.clone();
                page_focus::traverse(this, false, &rest, window, cx)
            }))
            .on_key_down(crate::close_window_on_key)
            .on_key_down(cx.listener(Self::escape))
            .size_full()
            .bg(background)
            .text_color(foreground)
            .when_some(kit::current(cx), |d, native| {
                d.font_family(native.defaults.font.family.clone())
                    .text_size(px(native.defaults.font.size))
            })
            .child(
                div().size_full().child(
                    KitSettings::new("cayenslate-settings-pages")
                        .sidebar_width(px(170.))
                        .sidebar_size_range(px(120.)..px(300.))
                        .on_page_prepaint(page_focus::page_painted(this))
                        .pages(pages),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{ModelId, Recorded, Rejection, SettingsView};
    use gpui::{Focusable, WeakEntity};

    /// A key the system cannot register as a hotkey or that types a
    /// character is refused with its reason, and recording goes on; Escape
    /// leaves it.
    #[gpui::test]
    fn a_key_that_cannot_be_used_keeps_recording_with_the_reason(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx
            .add_window_view(|window, cx| SettingsView::new(WeakEntity::new_invalid(), window, cx));
        let notice = |view: &gpui::Entity<SettingsView>, cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.recording.as_ref().map(|recording| recording.notice)
            })
        };
        view.update_in(cx, |view, window, cx| view.toggle_key_recording(window, cx));
        assert_eq!(notice(&view, cx), Some(None));
        view.update(cx, |view, cx| {
            view.key_recorded(Recorded::Key("ctrl-escape".into()), cx)
        });
        assert_eq!(notice(&view, cx), Some(Some("copy_key_unsupported")));
        view.update(cx, |view, cx| {
            view.key_recorded(Recorded::Rejected(Rejection::NeedsModifier), cx)
        });
        assert_eq!(notice(&view, cx), Some(Some("shortcut_needs_modifier")));
        view.update(cx, |view, cx| view.key_recorded(Recorded::Cancelled, cx));
        assert_eq!(notice(&view, cx), None);
    }

    /// Recording ends when the window is no longer the one in front, so a
    /// key pressed in a translation window is not taken as the shortcut.
    #[gpui::test]
    fn recording_ends_when_the_window_goes_to_the_background(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx
            .add_window_view(|window, cx| SettingsView::new(WeakEntity::new_invalid(), window, cx));
        view.update_in(cx, |view, window, cx| view.toggle_key_recording(window, cx));
        assert!(view.read_with(cx, |view, _| view.recording.is_some()));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.deactivate_window();
        assert!(view.read_with(cx, |view, _| view.recording.is_none()));
    }

    /// Recording ends when the focus moves to another field of the window
    /// (the search field), so Ctrl+V there is not taken as the shortcut.
    #[gpui::test]
    fn recording_ends_when_the_focus_moves_to_another_field(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let (view, cx) = cx
            .add_window_view(|window, cx| SettingsView::new(WeakEntity::new_invalid(), window, cx));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| view.toggle_key_recording(window, cx));
        assert!(view.read_with(cx, |view, _| view.recording.is_some()));
        // A frame passes between the start and the click on the other field.
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
        cx.run_until_parked();
        let other = view.read_with(cx, |view, cx| view.url.focus_handle(cx));
        cx.update(|window, cx| window.focus(&other, cx));
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.recording.is_none()));
    }

    /// A real click on the search field while recording ends the recording
    /// and still reaches the field, so Ctrl+V pastes there and the key stays.
    #[gpui::test]
    fn clicking_the_search_field_ends_recording_and_keeps_edits(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let saved = cayenslate::Settings {
            copy_helper_key: Some("ctrl-shift-t".into()),
            ..Default::default()
        };
        let app = gpui::AppContext::new(cx, |_| crate::app::Cayenslate::for_test(saved));
        let (view, cx) =
            cx.add_window_view(|window, cx| SettingsView::new(app.downgrade(), window, cx));
        cx.run_until_parked();
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
        cx.run_until_parked();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("zzzz-no-such-row".into()));
        // The second page of the sidebar is "Translate from other apps".
        for y in [70., 90., 110., 130.] {
            if cx.debug_bounds("copy-key-change").is_some() {
                break;
            }
            cx.simulate_click(
                gpui::point(gpui::px(85.), gpui::px(y)),
                gpui::Modifiers::none(),
            );
            cx.run_until_parked();
        }
        let change = cx
            .debug_bounds("copy-key-change")
            .expect("the key's row is shown");
        cx.simulate_click(change.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.recording.is_some()));
        cx.simulate_click(
            gpui::point(gpui::px(85.), gpui::px(24.)),
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.recording.is_none()));
        // The click has been handled; now the paste reaches the field.
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-v"
        } else {
            "ctrl-v"
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.recording.is_none()));
        // The pasted text narrowed the rows to none, so it is in the search
        // field.
        assert!(
            cx.debug_bounds("copy-key-change").is_none(),
            "the paste reached the search field"
        );
        let key = app.read_with(cx, |app, _| app.settings.copy_helper_key.clone());
        assert_eq!(key.as_deref(), Some("ctrl-shift-t"), "the key is kept");
    }

    /// The command row of the second page replaces CayenChat's old link,
    /// removes its own and makes it again (#2080).
    #[cfg(unix)]
    #[gpui::test]
    fn the_command_row_replaces_removes_and_installs_the_link(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let directory = tempfile::tempdir().unwrap();
        let paths = crate::cli_link::Paths {
            link: directory.path().join("cayenslate-link"),
            command: directory.path().join("cayenslate"),
        };
        std::fs::write(&paths.command, "").unwrap();
        std::os::unix::fs::symlink(
            "/Applications/CayenChat.app/Contents/MacOS/CayenChat",
            &paths.link,
        )
        .unwrap();
        let (view, cx) = cx
            .add_window_view(|window, cx| SettingsView::new(WeakEntity::new_invalid(), window, cx));
        view.update(cx, |view, _| view.command = Some(paths.clone()));
        cx.run_until_parked();
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(2000.)));
        cx.run_until_parked();
        for y in [70., 90., 110., 130.] {
            if cx.debug_bounds("command-replace").is_some() {
                break;
            }
            cx.simulate_click(
                gpui::point(gpui::px(85.), gpui::px(y)),
                gpui::Modifiers::none(),
            );
            cx.run_until_parked();
        }
        let press = |id: &'static str, cx: &mut gpui::VisualTestContext| {
            let button = cx.debug_bounds(id).expect(id);
            cx.simulate_click(button.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };
        press("command-replace", cx);
        assert_eq!(std::fs::read_link(&paths.link).unwrap(), paths.command);
        press("command-remove", cx);
        assert!(std::fs::symlink_metadata(&paths.link).is_err());
        press("command-install", cx);
        assert_eq!(std::fs::read_link(&paths.link).unwrap(), paths.command);
    }

    /// Tab and Shift+Tab on a window too small for the page scroll it to the
    /// field they reach, into groups the Kit had not painted and back, and a
    /// field already in view does not move the page (#2101).
    #[gpui::test]
    fn tab_scrolls_the_page_to_the_focused_field(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        cx.update(crate::bind_keys);
        let saved = cayenslate::Settings {
            backend: cayenchat_storage::TranslationBackend::External,
            ..Default::default()
        };
        let app = gpui::AppContext::new(cx, |_| crate::app::Cayenslate::for_test(saved));
        let (view, cx) =
            cx.add_window_view(|window, cx| SettingsView::new(app.downgrade(), window, cx));
        cx.update(|window, _| window.activate_window());
        const HEIGHT: f32 = 260.;
        cx.simulate_resize(gpui::size(gpui::px(700.), gpui::px(HEIGHT)));
        cx.run_until_parked();
        let (url, key) = view.read_with(cx, |view, cx| {
            (view.url.focus_handle(cx), view.key.focus_handle(cx))
        });

        // Draws frames until the Tab being followed has settled.
        let press = |keys: &str, cx: &mut gpui::VisualTestContext| {
            cx.simulate_keystrokes(keys);
            for _ in 0..40 {
                // The test platform asks for no further frame; the app does.
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
        };
        let reach = |keys: &str, to: &gpui::FocusHandle, cx: &mut gpui::VisualTestContext| {
            for _ in 0..40 {
                press(keys, cx);
                if cx.update(|window, _| to.is_focused(window)) {
                    let at = cx
                        .update(|window, cx| {
                            cayenchat_ui_common::focus_reveal::focused_bounds(window, cx)
                        })
                        .expect("the focused field is painted");
                    assert!(
                        at.top() >= gpui::px(0.) && at.bottom() <= gpui::px(HEIGHT),
                        "{keys} left the field out of view: {at:?}"
                    );
                    return;
                }
            }
            panic!("{keys} never reached the field");
        };
        reach("tab", &key, cx);
        reach("shift-tab", &url, cx);

        // The model field follows the URL field and fits beside it.
        cx.simulate_resize(gpui::size(gpui::px(700.), gpui::px(900.)));
        cx.run_until_parked();
        let top = |cx: &mut gpui::VisualTestContext| {
            cx.debug_bounds("translation-server-url-field")
                .expect("the URL field is shown")
                .top()
        };
        let before = top(cx);
        press("tab", cx);
        assert_eq!(top(cx), before, "a field in view moved the page");

        // Tab within the sidebar leaves a page scrolled part of the way
        // where it is.
        cx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(420.)));
        cx.run_until_parked();
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(gpui::px(600.), gpui::px(200.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-40.))),
            ..Default::default()
        });
        cx.run_until_parked();
        // The search box of the sidebar.
        cx.simulate_click(
            gpui::point(gpui::px(85.), gpui::px(24.)),
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        let before = top(cx);
        for keys in ["tab", "shift-tab", "tab", "shift-tab"] {
            press(keys, cx);
            assert_eq!(top(cx), before, "{keys} in the sidebar moved the page");
        }
    }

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
