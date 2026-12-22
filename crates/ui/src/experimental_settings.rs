// SPDX-License-Identifier: GPL-3.0-only
//! Application-wide experimental diagnostics, independent of IRC wire traces.
//! Drawn as Kit groups (#622); the debug log rows are built here because the
//! switch may first ask for a file and the file row holds a chooser.

use crate::localization::Key;
use gpui::{prelude::*, *};
use gpui_component::setting::{SettingItem, SettingPage};

use crate::{
    SettingsTab, SettingsWindow, diagnostics, file_dialog,
    path_entry::Saving,
    settings_items,
    settings_kit::{
        EnglishSearch as _, Group, element_item, footer_item, group, page, wide_field_item,
    },
    settings_theme::{self, switch_field},
};

impl SettingsWindow {
    fn choose_stderr_file(&mut self, enable: bool, cx: &mut Context<Self>) {
        let current = self.settings.values.experimental.stderr_file.as_deref();
        let directory = current
            .and_then(std::path::Path::parent)
            .map(std::path::Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(std::env::temp_dir);
        let name = current
            .and_then(std::path::Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap_or("cayenchat-debug.log");
        file_dialog::choose_new_path(
            self.window,
            &directory,
            Some(name),
            None,
            // The log is opened for appending (`diagnostics::open_log`).
            Saving::Appends,
            cx,
            move |this, path, _, cx| {
                let Some(path) = path else {
                    return;
                };
                this.settings.values.experimental.stderr_file = Some(path);
                if enable {
                    this.settings.values.experimental.debug_logging = true;
                }
                this.feedback = None;
                this.autosave_now(None, cx);
                cx.notify();
            },
        );
    }

    /// The debug log switch. Turning it on with no file chosen asks for one
    /// first, and the log is on only once one is chosen.
    fn toggle_debug_logging(&mut self, cx: &mut Context<Self>) {
        let settings = &mut self.settings.values.experimental;
        if !settings.debug_logging && settings.stderr_file.is_none() {
            self.choose_stderr_file(true, cx);
            return;
        }
        settings.debug_logging = !settings.debug_logging;
        self.feedback = None;
        self.autosave_now(None, cx);
        cx.notify();
    }

    /// The Experimental tab: the automatic phrase switch, then the debug log.
    pub(crate) fn experimental_page(
        &mut self,
        title: String,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> SettingPage {
        let i18n = &self.i18n;
        let settings = &self.settings.values.experimental;
        let enabled = settings.debug_logging;
        let path = settings
            .stderr_file
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| i18n.text(Key::DebugLogNoFile));
        let active = diagnostics::configuration();
        let status = match active.stderr_file {
            Some(path) => i18n.debug_log_active(&path.display().to_string()),
            None => i18n.text(Key::DebugLogInactive),
        };
        let toggle_target = this.clone();
        let switch = SettingItem::new(
            i18n.text(Key::DebugLogging),
            switch_field(i18n.text(Key::DebugLogging), enabled, move |_, cx| {
                let _ = toggle_target.update(cx, |this, cx| this.toggle_debug_logging(cx));
            }),
        )
        .english(&[
            &i18n.text(Key::DebugLogging),
            &i18n.text(Key::DebugLoggingHint),
        ])
        .description(i18n.text(Key::DebugLoggingHint));
        let file = wide_field_item(
            this,
            i18n.text(Key::DebugLogFile),
            i18n.text(Key::DebugLogFileHint),
            move |this, _, cx| {
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    // A full path wraps within the page, above the button.
                    .child(
                        div()
                            .id("debug-log-path")
                            .debug_selector(|| "debug-log-path".into())
                            .w_full()
                            .min_w_0()
                            .child(path.clone()),
                    )
                    .child(
                        settings_theme::button("choose-stderr-file", false, cx)
                            .debug_selector(|| "choose-stderr-file".into())
                            .child(this.i18n.text(Key::DebugLogChoose))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.choose_stderr_file(false, cx)),
                            ),
                    )
                    .into_any_element()
            },
        );
        let status = element_item(this, move |_, _, cx| {
            div()
                .text_color(settings_theme::palette(cx).text_secondary)
                .child(status.clone())
                .into_any_element()
        });
        let webui_status = element_item(this, move |this, _, cx| {
            use crate::webui::Status;
            let status = this
                .owner
                .read_with(cx, |chat, _| chat.webui.status)
                .unwrap_or_default();
            let text = match status {
                Status::Disabled => this.i18n.text(Key::WebuiStatusDisabled),
                Status::Starting => this.i18n.text(Key::WebuiStatusStarting),
                Status::Failed => this.i18n.text(Key::WebuiStatusFailed),
                Status::Listening { address, screen } => {
                    let path = if screen { "/" } else { "/api/snapshot" };
                    this.i18n.format(
                        Key::WebuiStatusListening,
                        &[("url", &format!("http://localhost:{}{path}", address.port()))],
                    )
                }
            };
            let palette = settings_theme::palette(cx);
            let mut row = div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .text_color(if status == Status::Failed {
                    palette.warning
                } else {
                    palette.text_secondary
                })
                .child(text);
            if let Status::Listening {
                address,
                screen: true,
            } = status
            {
                row = row.child(
                    settings_theme::button("open-webui", false, cx)
                        .child(this.i18n.text(Key::WebuiOpen))
                        .on_click(move |_, _, cx| {
                            cx.open_url(&format!("http://localhost:{}/", address.port()))
                        }),
                );
            }
            row.into_any_element()
        });
        let mut webui_items = self.kit_table(crate::settings_items::EXPERIMENTAL_WEBUI, this);
        webui_items.push(webui_status);
        page(
            title,
            [
                group(
                    i18n.text(Key::GroupExpDisplay),
                    None,
                    self.kit_table(settings_items::EXPERIMENTAL, this),
                ),
                group(
                    i18n.text(Key::GroupExpTranslation),
                    // "Nothing is sent" holds only for the local model.
                    Some(i18n.text(
                        if self.settings.values.experimental.translation_backend
                            == cayenchat_storage::TranslationBackend::External
                        {
                            Key::TranslationGroupHintExternal
                        } else {
                            Key::TranslationGroupHint
                        },
                    )),
                    self.translation_items(this),
                ),
                group(
                    i18n.text(Key::GroupExpDebugLog),
                    Some(i18n.text(Key::DebugLogHint)),
                    vec![switch, file, status],
                ),
                group(
                    i18n.text(Key::GroupExpWebui),
                    Some(i18n.text(Key::WebuiGroupHint)),
                    webui_items,
                ),
                Group::untitled(footer_item(this, SettingsTab::Experimental)),
            ],
            cx,
        )
    }
}
