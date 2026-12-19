// SPDX-License-Identifier: GPL-3.0-only
//! Translation settings state shared by GPUI front ends.
//!
//! The host owns persistence and credentials; the model files are the daemon's
//! (`models`). This module keeps the state shown by shared translation
//! settings independent of those host facilities.

use cayenchat_translate::{
    daemon::{Failure as DownloadFailure, ModelStatus, Work},
    download::{Phase, Progress},
};
use cayenchat_ui_common::input::TextInput;
use gpui::{
    AnyElement, App, ClickEvent, Entity, IntoElement, ParentElement, SharedString, Styled, Window,
    div,
};
use gpui_component::ActiveTheme as _;

/// Button callbacks supplied by the host that owns model operations.
pub type ModelActionHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
/// Host-provided button drawing so shared rows can use the host's settings theme.
pub type ModelButtonRenderer = fn(String, SharedString, ModelActionHandler, &App) -> AnyElement;

/// Localized labels and host callbacks for one shared model row.
pub struct ModelRowLabels {
    pub status: SharedString,
    pub cancel: SharedString,
    pub remove: SharedString,
    pub retry: SharedString,
    pub download: SharedString,
    pub cancel_action: ModelActionHandler,
    pub remove_action: ModelActionHandler,
    pub retry_action: ModelActionHandler,
    pub download_action: ModelActionHandler,
    pub button: ModelButtonRenderer,
}

/// Draws a model state and the actions permitted by that state.
pub fn model_row(
    code: &'static str,
    entry: &ModelEntry,
    labels: ModelRowLabels,
    app: &App,
) -> AnyElement {
    let actions = entry.actions();
    let button = labels.button;
    // A failure is in the Kit theme's warning color, the rest in its muted one.
    let theme = app.theme();
    let status_color = match entry.state {
        ModelState::Failed(_) | ModelState::RemovalFailed(_) => theme.warning,
        _ => theme.muted_foreground,
    };
    let mut row = div().flex().flex_wrap().items_center().gap_2().child(
        div()
            .min_w_0()
            .text_color(status_color)
            .child(labels.status),
    );
    if actions.cancel {
        row = row.child(button(
            format!("translation-model-cancel-{code}"),
            labels.cancel,
            labels.cancel_action,
            app,
        ));
    }
    if actions.remove {
        row = row.child(button(
            format!("translation-model-remove-{code}"),
            labels.remove,
            labels.remove_action,
            app,
        ));
    }
    if actions.retry {
        row = row.child(button(
            format!("translation-model-retry-{code}"),
            labels.retry,
            labels.retry_action,
            app,
        ));
    }
    if actions.download {
        row = row.child(button(
            format!("translation-model-download-{code}"),
            labels.download,
            labels.download_action,
            app,
        ));
    }
    row.into_any_element()
}

/// A file size as shown: megabytes, or gigabytes from 1 GB on (1 MB = 10^6
/// bytes, as on the model's download page).
pub fn size_text(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{:.0} MB", bytes as f64 / 1e6)
    }
}

/// The host's wording of a model's state; each takes the formatted values.
pub struct ModelStatusTexts<'a> {
    /// percent, size done, total size
    pub downloading: &'a dyn Fn(&str, &str, &str) -> String,
    /// percent
    pub verifying: &'a dyn Fn(&str) -> String,
    /// total size
    pub ready: &'a dyn Fn(&str) -> String,
    /// total size
    pub missing: &'a dyn Fn(&str) -> String,
}

/// The line a model row shows for `entry`, a model of `bytes`.
pub fn model_status(entry: &ModelEntry, bytes: u64, texts: &ModelStatusTexts) -> String {
    let size = size_text(bytes);
    match &entry.state {
        ModelState::Downloading { progress, .. } => {
            let percent = download_percent(progress).to_string();
            match progress.phase {
                Phase::Downloading => {
                    (texts.downloading)(&percent, &size_text(progress.done), &size)
                }
                Phase::Verifying => (texts.verifying)(&percent),
            }
        }
        ModelState::Failed(text) | ModelState::RemovalFailed(text) => text.clone(),
        ModelState::Idle if entry.installed => (texts.ready)(&size),
        ModelState::Idle => (texts.missing)(&size),
    }
}

/// One editable server field supplied by its host settings form.
pub struct ServerField {
    pub id: &'static str,
    pub label: SharedString,
    pub hint: SharedString,
    pub input: Entity<TextInput>,
}

/// Work shown for one local model. The daemon does it (D131): this is what it
/// said last, or what its host noted about a request of its own.
pub enum ModelState {
    Idle,
    Downloading {
        progress: Progress,
    },
    /// A failed download can be resumed without asking for the license again.
    Failed(String),
    /// The daemon turned a request away or could not be asked (a removal
    /// that found the files in use, a download that could not be started); a
    /// future download still needs license consent.
    RemovalFailed(String),
}

/// The state displayed for one model. Entries are independent: activity on
/// one model must not change the progress or failure shown for another.
pub struct ModelEntry {
    pub state: ModelState,
    pub installed: bool,
    pub partial: bool,
    pub removing: bool,
}

/// Operations the host should offer for one model row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelActions {
    pub cancel: bool,
    pub remove: bool,
    pub retry: bool,
    pub download: bool,
}

impl ModelEntry {
    pub fn new(installed: bool, partial: bool) -> Self {
        Self {
            state: ModelState::Idle,
            installed,
            partial,
            removing: false,
        }
    }

    pub fn is_downloading(&self) -> bool {
        matches!(self.state, ModelState::Downloading { .. })
    }

    pub fn actions(&self) -> ModelActions {
        let downloading = self.is_downloading();
        let failed = matches!(self.state, ModelState::Failed(_));
        ModelActions {
            cancel: downloading,
            remove: !downloading && (self.installed || self.partial),
            retry: !downloading && !self.installed && failed,
            download: !downloading && !self.installed && !failed,
        }
    }

    /// Takes in what the daemon says of this model. A request it turned away
    /// ([`ModelState::RemovalFailed`]) stays until the daemon has work for the
    /// model or the model's file comes or goes (the other product did it).
    pub fn apply(&mut self, status: &ModelStatus, failed: &dyn Fn(DownloadFailure) -> String) {
        let was_installed = std::mem::replace(&mut self.installed, status.installed);
        self.partial = status.partial > 0;
        self.state = match (
            status.work,
            std::mem::replace(&mut self.state, ModelState::Idle),
        ) {
            (Work::Downloading(progress), _) => ModelState::Downloading { progress },
            (Work::Failed(failure), _) => ModelState::Failed(failed(failure)),
            (Work::Idle, ModelState::RemovalFailed(text)) if was_installed == status.installed => {
                ModelState::RemovalFailed(text)
            }
            (Work::Idle, _) => ModelState::Idle,
        };
    }
}

/// Values that can be shared with translation settings without exposing the
/// host's credential store or serialized settings type.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerSettings {
    pub key: ServerKeyStatus,
}

impl ServerSettings {
    /// Returns whether a stored key belongs to the currently configured URL.
    /// The key itself is never part of this snapshot.
    pub fn key_status(&self) -> ServerKeyStatus {
        self.key
    }
}

/// API-key presence that is safe for a host to pass to the settings view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ServerKeyStatus {
    #[default]
    Missing,
    ForCurrentUrl,
    ForOtherUrl,
    /// The credential store could not be read, so saved state is unknown.
    Unavailable,
}

/// Translation backend choice shown by the shared settings UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendChoice {
    #[default]
    Local,
    External,
}

/// Progress percentage for a download row. A zero or malformed total is
/// treated as zero progress.
pub fn download_percent(progress: &Progress) -> u64 {
    if progress.total == 0 {
        return 0;
    }
    ((progress.done as u128 * 100) / progress.total as u128).min(100) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_translate::download::Phase;

    #[test]
    fn download_percentage_handles_zero_total_and_large_values() {
        let mut progress = Progress {
            phase: Phase::Downloading,
            done: 0,
            total: 0,
        };
        assert_eq!(download_percent(&progress), 0);
        progress.done = u64::MAX;
        progress.total = u64::MAX;
        assert_eq!(download_percent(&progress), 100);
    }

    #[test]
    fn model_entries_keep_removal_and_download_states_local() {
        let mut downloading = ModelEntry::new(false, true);
        downloading.state = ModelState::Downloading {
            progress: Progress {
                phase: Phase::Downloading,
                done: 1,
                total: 2,
            },
        };
        let idle = ModelEntry::new(true, false);
        assert!(downloading.is_downloading());
        assert!(!idle.is_downloading());
        assert!(downloading.partial);
        assert!(idle.installed);
        assert_eq!(
            downloading.actions(),
            ModelActions {
                cancel: true,
                ..ModelActions::default()
            }
        );
        assert_eq!(
            idle.actions(),
            ModelActions {
                remove: true,
                ..ModelActions::default()
            }
        );
        assert_eq!(
            ModelEntry::new(false, false).actions(),
            ModelActions {
                download: true,
                ..ModelActions::default()
            }
        );
    }

    fn said(installed: bool, partial: u64, work: Work) -> ModelStatus {
        ModelStatus {
            model: cayenchat_translate::ModelId::Plamo0_8b,
            installed,
            partial,
            installed_by: None,
            work,
        }
    }

    #[test]
    fn an_entry_follows_what_the_daemon_says() {
        let failed = |failure: DownloadFailure| format!("{failure:?}");
        let progress = Progress {
            phase: Phase::Downloading,
            done: 5,
            total: 9,
        };
        let mut entry = ModelEntry::new(false, false);
        entry.apply(&said(false, 5, Work::Downloading(progress)), &failed);
        assert!(entry.is_downloading() && entry.partial && !entry.installed);
        entry.apply(
            &said(false, 5, Work::Failed(DownloadFailure::Mismatch)),
            &failed,
        );
        assert!(matches!(&entry.state, ModelState::Failed(text) if text == "Mismatch"));
        // Gone from the daemon (dismissed, or removed by the other product).
        entry.apply(&said(false, 0, Work::Idle), &failed);
        assert!(matches!(entry.state, ModelState::Idle) && !entry.partial);
        // Another process installed it.
        entry.apply(&said(true, 0, Work::Idle), &failed);
        assert!(entry.installed && matches!(entry.state, ModelState::Idle));
    }

    #[test]
    fn a_turned_away_request_stays_while_the_files_are_there() {
        let failed = |_: DownloadFailure| String::new();
        let mut entry = ModelEntry::new(true, false);
        // A removal that was turned away: the files are still there.
        entry.state = ModelState::RemovalFailed("in use".into());
        entry.apply(&said(true, 0, Work::Idle), &failed);
        assert!(matches!(entry.state, ModelState::RemovalFailed(_)));
        // The files are gone (removed elsewhere): nothing to say any more.
        entry.apply(&said(false, 0, Work::Idle), &failed);
        assert!(matches!(entry.state, ModelState::Idle));
    }

    #[test]
    fn failed_downloads_can_retry_without_license_and_removal_failures_stay_removable() {
        let mut failed = ModelEntry::new(false, true);
        failed.state = ModelState::Failed("download failed".into());
        assert_eq!(
            failed.actions(),
            ModelActions {
                remove: true,
                retry: true,
                ..ModelActions::default()
            }
        );
        failed.partial = false;
        assert_eq!(
            failed.actions(),
            ModelActions {
                retry: true,
                ..ModelActions::default()
            }
        );

        failed.state = ModelState::RemovalFailed("remove failed".into());
        failed.partial = true;
        assert_eq!(
            failed.actions(),
            ModelActions {
                remove: true,
                download: true,
                ..ModelActions::default()
            }
        );
        failed.installed = true;
        assert_eq!(
            failed.actions(),
            ModelActions {
                remove: true,
                ..ModelActions::default()
            }
        );
    }

    #[test]
    fn server_key_status_does_not_expose_a_key() {
        let mut settings = ServerSettings::default();
        assert_eq!(settings.key_status(), ServerKeyStatus::Missing);
        settings.key = ServerKeyStatus::ForOtherUrl;
        assert_eq!(settings.key_status(), ServerKeyStatus::ForOtherUrl);
        settings.key = ServerKeyStatus::ForCurrentUrl;
        assert_eq!(settings.key_status(), ServerKeyStatus::ForCurrentUrl);
    }
}

#[cfg(test)]
mod view_tests {
    use super::*;
    use crate::kit::{ServerRows, ServerState, server_items};
    use cayenchat_ui_common::input::TextInput;
    use gpui::{
        AppContext, Context, InteractiveElement, IntoElement, Modifiers, Render,
        StatefulInteractiveElement, TestAppContext, Window, px,
    };
    use gpui_component::setting::{SettingGroup, SettingPage, Settings};
    use std::cell::Cell;
    use std::rc::Rc;

    struct TestHost(Rc<Cell<bool>>);

    impl Render for TestHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let clicked = self.0.clone();
            div().child(model_row(
                "test",
                &ModelEntry::new(false, false),
                ModelRowLabels {
                    status: "Missing".into(),
                    cancel: "Cancel".into(),
                    remove: "Remove".into(),
                    retry: "Retry".into(),
                    download: "Download".into(),
                    cancel_action: Box::new(|_, _, _| {}),
                    remove_action: Box::new(|_, _, _| {}),
                    retry_action: Box::new(|_, _, _| {}),
                    download_action: Box::new(move |_, _, _| clicked.set(true)),
                    button: test_button,
                },
                cx,
            ))
        }
    }

    fn test_button(
        id: String,
        label: SharedString,
        click: ModelActionHandler,
        _: &gpui::App,
    ) -> AnyElement {
        let selector = id.clone();
        div()
            .id(id)
            .debug_selector(move || selector.clone())
            .child(label)
            .on_click(click)
            .into_any_element()
    }

    struct ServerHost {
        url: Entity<TextInput>,
        model: Entity<TextInput>,
    }

    impl Render for ServerHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let this = cx.entity().downgrade();
            let items = server_items(
                &this,
                ServerRows {
                    url: ServerField {
                        id: "url",
                        label: "URL".into(),
                        hint: "URL hint".into(),
                        input: self.url.clone(),
                    },
                    model: ServerField {
                        id: "model",
                        label: "Model".into(),
                        hint: "Model hint".into(),
                        input: self.model.clone(),
                    },
                    key_missing: "No key".into(),
                    key_current: "Key saved".into(),
                    key_other: "Key for another address".into(),
                    key_unavailable: "Key status is unavailable".into(),
                    field_width: px(280.),
                    state: Rc::new(|_, _| ServerState {
                        settings: ServerSettings::default(),
                        warning: Some("Invalid address".into()),
                    }),
                    key_controls: Rc::new(|_, _, _, _| {
                        div()
                            .debug_selector(|| "test-key-controls".into())
                            .into_any_element()
                    }),
                },
            );
            Settings::new("test")
                .page(SettingPage::new("Translation").group(SettingGroup::new().items(items)))
        }
    }

    #[gpui::test]
    fn shared_model_row_routes_download_to_host_callback(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let called = Rc::new(Cell::new(false));
        let (view, cx) = cx.add_window_view(|_, _| TestHost(called.clone()));
        cx.run_until_parked();
        let button = cx.debug_bounds("translation-model-download-test").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(called.get());
        drop(view);
    }

    #[gpui::test]
    fn shared_server_rows_render_host_inputs_and_key_controls(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (_view, cx) = cx.add_window_view(|_, cx| ServerHost {
            url: cx
                .new(|cx| TextInput::new_settings_field("URL", "https://example.test", false, cx)),
            model: cx.new(|cx| TextInput::new_settings_field("Model", "example-model", false, cx)),
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("translation-server-url-field").is_some());
        assert!(cx.debug_bounds("translation-server-model-field").is_some());
        assert!(cx.debug_bounds("test-key-controls").is_some());
    }

    #[gpui::test]
    fn shared_server_fields_stay_inside_a_narrow_window(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (_view, cx) = cx.add_window_view(|_, cx| ServerHost {
            url: cx
                .new(|cx| TextInput::new_settings_field("URL", "https://example.test", false, cx)),
            model: cx.new(|cx| TextInput::new_settings_field("Model", "example-model", false, cx)),
        });
        let width = px(300.);
        cx.simulate_resize(gpui::size(width, px(900.)));
        cx.run_until_parked();
        for id in [
            "translation-server-url-field",
            "translation-server-model-field",
        ] {
            let bounds = cx.debug_bounds(id).unwrap();
            assert!(bounds.right() <= width, "{id} ends at {:?}", bounds.right());
        }
    }
}
