// SPDX-License-Identifier: GPL-3.0-only
//! Translation settings state shared by GPUI front ends.
//!
//! The host owns persistence, model files and credentials. This module keeps
//! the state shown by shared translation settings independent of those host
//! facilities.

use cayenchat_translate::{CancelToken, download::Progress};
use cayenchat_ui_common::input::TextInput;
use gpui::{
    AnyElement, App, ClickEvent, Entity, Hsla, InteractiveElement, IntoElement, ParentElement,
    Pixels, SharedString, StatefulInteractiveElement, Styled, Window, div,
};

/// Button callbacks supplied by the host that owns model operations.
pub type ModelActionHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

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
    pub status_color: Hsla,
    pub text_color: Hsla,
    pub border_color: Hsla,
    pub button_color: Hsla,
}

/// Draws a model state and the actions permitted by that state.
pub fn model_row(code: &'static str, entry: &ModelEntry, labels: ModelRowLabels) -> AnyElement {
    let actions = entry.actions();
    let button = |id: String, label: SharedString, click: ModelActionHandler| {
        let selector = id.clone();
        div()
            .id(id)
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .px_3()
            .py_1()
            .border_1()
            .border_color(labels.border_color)
            .bg(labels.button_color)
            .text_color(labels.text_color)
            .cursor_pointer()
            .child(label)
            .on_click(click)
    };
    let mut row = div().flex().flex_wrap().items_center().gap_2().child(
        div()
            .min_w_0()
            .text_color(labels.status_color)
            .child(labels.status),
    );
    if actions.cancel {
        row = row.child(button(
            format!("translation-model-cancel-{code}"),
            labels.cancel,
            labels.cancel_action,
        ));
    }
    if actions.remove {
        row = row.child(button(
            format!("translation-model-remove-{code}"),
            labels.remove,
            labels.remove_action,
        ));
    }
    if actions.retry {
        row = row.child(button(
            format!("translation-model-retry-{code}"),
            labels.retry,
            labels.retry_action,
        ));
    }
    if actions.download {
        row = row.child(button(
            format!("translation-model-download-{code}"),
            labels.download,
            labels.download_action,
        ));
    }
    row.into_any_element()
}

/// One editable server field supplied by its host settings form.
pub struct ServerField {
    pub id: &'static str,
    pub label: SharedString,
    pub hint: SharedString,
    pub input: Entity<TextInput>,
}

/// Localized presentation for the shared external-server settings section.
pub struct ServerSettingsView {
    pub url: ServerField,
    pub model: ServerField,
    pub key_missing: SharedString,
    pub key_current: SharedString,
    pub key_other: SharedString,
    pub warning: Option<SharedString>,
    /// Host-owned API-key input and save/delete controls.
    pub key_controls: AnyElement,
    pub warning_color: Hsla,
    pub secondary_color: Hsla,
    pub field_width: Pixels,
}

/// Draws the external server fields and safe API-key status snapshot. Key
/// input and persistence are provided by the host and remain outside this crate.
pub fn server_settings_view(settings: &ServerSettings, view: ServerSettingsView) -> AnyElement {
    let field = |field: ServerField| {
        let selector = format!("translation-server-{}-field", field.id);
        div()
            .flex()
            .items_center()
            .gap_1()
            .w_full()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().child(field.label))
                    .child(div().text_color(view.secondary_color).child(field.hint)),
            )
            .child(
                div()
                    .id(selector.clone())
                    .debug_selector(move || selector.clone())
                    .w(view.field_width)
                    .flex_shrink_0()
                    .child(field.input),
            )
    };
    let key_status = match settings.key_status() {
        ServerKeyStatus::Missing => view.key_missing,
        ServerKeyStatus::ForCurrentUrl => view.key_current,
        ServerKeyStatus::ForOtherUrl => view.key_other,
    };
    let mut section = div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .child(field(view.url))
        .child(field(view.model))
        .child(div().text_color(view.secondary_color).child(key_status))
        .child(view.key_controls);
    if let Some(warning) = view.warning {
        section = section.child(div().text_color(view.warning_color).child(warning));
    }
    section.into_any_element()
}

/// Work shown for one local model.
pub enum ModelState {
    Idle,
    Downloading {
        progress: Progress,
        cancel: CancelToken,
    },
    /// A failed download can be resumed without asking for the license again.
    Failed(String),
    /// Removal failed; a future download still needs license consent.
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

    pub fn cancel_download(&self) {
        if let ModelState::Downloading { cancel, .. } = &self.state {
            cancel.cancel();
        }
    }
}

/// Values that can be shared with translation settings without exposing the
/// host's credential store or serialized settings type.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerSettings {
    pub url: String,
    pub model: String,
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
            cancel: CancelToken::new(),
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
    use cayenchat_ui_common::input::TextInput;
    use gpui::{
        AppContext, Context, IntoElement, Modifiers, Render, TestAppContext, Window, px, rgb,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    struct TestHost(Rc<Cell<bool>>);

    impl Render for TestHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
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
                    status_color: rgb(0x000000).into(),
                    text_color: rgb(0x000000).into(),
                    border_color: rgb(0x000000).into(),
                    button_color: rgb(0xffffff).into(),
                },
            ))
        }
    }

    struct ServerHost;

    impl Render for ServerHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let url = cx
                .new(|cx| TextInput::new_settings_field("URL", "https://example.test", false, cx));
            let model =
                cx.new(|cx| TextInput::new_settings_field("Model", "example-model", false, cx));
            server_settings_view(
                &ServerSettings::default(),
                ServerSettingsView {
                    url: ServerField {
                        id: "url",
                        label: "URL".into(),
                        hint: "URL hint".into(),
                        input: url,
                    },
                    model: ServerField {
                        id: "model",
                        label: "Model".into(),
                        hint: "Model hint".into(),
                        input: model,
                    },
                    key_missing: "No key".into(),
                    key_current: "Key saved".into(),
                    key_other: "Key for another address".into(),
                    warning: Some("Invalid address".into()),
                    key_controls: div().into_any_element(),
                    warning_color: rgb(0xff0000).into(),
                    secondary_color: rgb(0x666666).into(),
                    field_width: px(280.),
                },
            )
        }
    }

    #[gpui::test]
    fn shared_model_row_routes_download_to_host_callback(cx: &mut TestAppContext) {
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
    fn shared_server_section_renders_host_url_and_model_inputs(cx: &mut TestAppContext) {
        let (_view, cx) = cx.add_window_view(|_, _| ServerHost);
        cx.run_until_parked();
        assert!(cx.debug_bounds("translation-server-url-field").is_some());
        assert!(cx.debug_bounds("translation-server-model-field").is_some());
    }
}
