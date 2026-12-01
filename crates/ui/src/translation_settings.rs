// SPDX-License-Identifier: GPL-3.0-only
//! The translation rows of the Experimental tab (#1162): the switch, the
//! PLaMo Community License, and the model's download and removal.
//!
//! Turning the switch on with no model asks first: the license is shown and
//! only "accept" starts the download from the publisher. The switch is on
//! while the model is being fetched, and goes off when the fetch is cancelled
//! or the model removed, so "on" always means "ready or on its way".

use cayenchat_translate::download::{self, DownloadError, Phase, Progress};
use cayenchat_translate::model::{LICENSE_URL_EN, LICENSE_URL_JA, ModelStore};
use cayenchat_translate::{CancelToken, engine_available};
use futures_util::StreamExt;
use gpui::{prelude::*, *};
use gpui_component::setting::{NumberFieldOptions, SettingField, SettingItem};

use crate::{
    SettingsWindow,
    localization::Key,
    settings_kit::{EnglishSearch as _, element_item, field_item},
    settings_theme,
};

/// What the model is doing.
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

pub(crate) struct TranslationSettings {
    pub(crate) model: Model,
    /// The license is shown and waits for the answer.
    pub(crate) consent_open: bool,
    /// The last change of the `cayenslate` link failed (macOS).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) command_failed: bool,
    installed: bool,
}

impl TranslationSettings {
    pub(crate) fn new() -> Self {
        Self {
            model: Model::Idle,
            consent_open: false,
            command_failed: false,
            installed: store().is_some_and(|store| store.is_installed()),
        }
    }
}

impl Drop for TranslationSettings {
    /// Closing the settings window stops a download (the partial file stays
    /// and is continued next time).
    fn drop(&mut self) {
        if let Model::Downloading { cancel, .. } = &self.model {
            cancel.cancel();
        }
    }
}

fn store() -> Option<ModelStore> {
    cayenchat_storage::translation_model_directory()
        .ok()
        .map(ModelStore::new)
}

/// Megabytes as shown (1 MB = 10^6 bytes, as on the model's download page).
fn megabytes(bytes: u64) -> String {
    format!("{:.0}", bytes as f64 / 1e6)
}

impl SettingsWindow {
    /// Saves the switch and tells the chat window.
    fn set_translation(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.values.experimental.translation = on;
        self.feedback = None;
        self.autosave_now(None, cx);
        cx.notify();
    }

    pub(crate) fn toggle_translation(&mut self, cx: &mut Context<Self>) {
        let t = &mut self.translation;
        if self.settings.values.experimental.translation {
            // Off stops a download in progress too.
            if let Model::Downloading { cancel, .. } = &t.model {
                cancel.cancel();
            }
            t.consent_open = false;
            self.set_translation(false, cx);
        } else if t.installed {
            self.set_translation(true, cx);
        } else {
            t.consent_open = true;
            cx.notify();
        }
    }

    fn accept_translation_license(&mut self, cx: &mut Context<Self>) {
        self.translation.consent_open = false;
        self.set_translation(true, cx);
        self.start_model_download(cx);
    }

    fn start_model_download(&mut self, cx: &mut Context<Self>) {
        let Some(store) = store() else {
            self.translation.model =
                Model::Failed(self.i18n.text(Key::TranslationModelNoDirectory));
            cx.notify();
            return;
        };
        if matches!(self.translation.model, Model::Downloading { .. }) {
            return;
        }
        let cancel = CancelToken::new();
        self.translation.model = Model::Downloading {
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
                    } = &mut this.translation.model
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
                this.model_download_finished(&finished, result, cx)
            });
        })
        .detach();
    }

    fn model_download_finished(
        &mut self,
        token: &CancelToken,
        result: Result<(), DownloadError>,
        cx: &mut Context<Self>,
    ) {
        // A download that was cancelled and started again is not this one.
        let current = matches!(
            &self.translation.model,
            Model::Downloading { cancel, .. } if cancel.same(token)
        );
        if !current {
            return;
        }
        match result {
            Ok(()) => {
                self.translation.model = Model::Idle;
                self.translation.installed = true;
            }
            Err(DownloadError::Cancelled) => {
                self.translation.model = Model::Idle;
                if self.settings.values.experimental.translation {
                    self.set_translation(false, cx);
                }
            }
            Err(error) => {
                log::warn!("translation model download failed: {error}");
                let text = match error {
                    DownloadError::Mismatch => self.i18n.text(Key::TranslationModelMismatch),
                    DownloadError::Io(_) => self.i18n.text(Key::TranslationModelIo),
                    _ => self.i18n.text(Key::TranslationModelNetwork),
                };
                self.translation.model = Model::Failed(text);
            }
        }
        let _ = self
            .owner
            .update(cx, |owner, _, cx| owner.translation_model_changed(cx));
        cx.notify();
    }

    fn remove_translation_model(&mut self, cx: &mut Context<Self>) {
        if matches!(self.translation.model, Model::Downloading { .. }) {
            return;
        }
        if let Some(store) = store()
            && let Err(error) = store.remove()
        {
            log::warn!("translation model removal failed: {error}");
            self.translation.model = Model::Failed(self.i18n.text(Key::TranslationModelIo));
            cx.notify();
            return;
        }
        self.translation.installed = false;
        self.translation.model = Model::Idle;
        if self.settings.values.experimental.translation {
            self.set_translation(false, cx);
        }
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
        if self.translation.consent_open {
            items.push(element_item(this, |this, _, cx| this.license_panel(cx)));
        }
        items.extend(self.kit_table(crate::settings_items::EXPERIMENTAL_TRANSLATION, this));
        items.extend(self.kit_table(crate::settings_items::EXPERIMENTAL_TRANSLATE_SEND, this));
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
        items.push(field_item(
            this,
            i18n.text(Key::TranslationModel),
            i18n.text(Key::TranslationModelHint),
            |this, _, cx| this.model_row(cx),
        ));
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
                    // is being typed with whatever this returns, so the step
                    // is applied where the value is used
                    // (`Experimental::animation_ms`), not here.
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

    /// The license shown before the first download: what it says that
    /// matters here, and the full text of the publisher.
    fn license_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = settings_theme::palette(cx);
        let i18n = &self.i18n;
        let spec = *ModelStore::new("").spec();
        let size = megabytes(spec.bytes);
        let url = if i18n.text(Key::TranslationLicenseLang) == "ja" {
            LICENSE_URL_JA
        } else {
            LICENSE_URL_EN
        };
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
                    .child(i18n.text(Key::TranslationLicenseTitle)),
            )
            .child(i18n.translation_license_intro(&size, spec.repo))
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
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(url))),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        settings_theme::button("translation-license-accept", true, cx)
                            .debug_selector(|| "translation-license-accept".into())
                            .child(i18n.text(Key::TranslationLicenseAccept))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.accept_translation_license(cx)),
                            ),
                    )
                    .child(
                        settings_theme::button("translation-license-decline", false, cx)
                            .debug_selector(|| "translation-license-decline".into())
                            .child(i18n.text(Key::TranslationLicenseDecline))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.translation.consent_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The model's state and the button that fits it.
    fn model_row(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = settings_theme::palette(cx);
        let i18n = &self.i18n;
        let spec = *ModelStore::new("").spec();
        let size = megabytes(spec.bytes);
        let (status, color) = match &self.translation.model {
            Model::Downloading { progress, .. } => {
                let percent = (progress.done * 100)
                    .checked_div(progress.total)
                    .unwrap_or(0)
                    .to_string();
                let text = match progress.phase {
                    Phase::Downloading => i18n.translation_model_downloading(
                        &percent,
                        &megabytes(progress.done),
                        &size,
                    ),
                    Phase::Verifying => i18n.translation_model_verifying(&percent),
                };
                (text, theme.text_secondary)
            }
            Model::Failed(text) => (text.clone(), theme.warning),
            Model::Idle if self.translation.installed => {
                (i18n.translation_model_ready(&size), theme.text_secondary)
            }
            Model::Idle => (i18n.translation_model_missing(&size), theme.text_secondary),
        };
        let downloading = matches!(self.translation.model, Model::Downloading { .. });
        let installed = self.translation.installed;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().text_color(color).child(status))
            .when(downloading, |d| {
                d.child(
                    settings_theme::button("translation-model-cancel", false, cx)
                        .child(i18n.text(Key::TranslationModelCancel))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Model::Downloading { cancel, .. } = &this.translation.model {
                                cancel.cancel();
                            }
                            cx.notify();
                        })),
                )
            })
            .when(!downloading && installed, |d| {
                d.child(
                    settings_theme::button("translation-model-remove", false, cx)
                        .debug_selector(|| "translation-model-remove".into())
                        .child(i18n.text(Key::TranslationModelRemove))
                        .on_click(cx.listener(|this, _, _, cx| this.remove_translation_model(cx))),
                )
            })
            .when(
                !downloading
                    && !installed
                    && matches!(self.translation.model, Model::Failed(_))
                    && self.settings.values.experimental.translation,
                |d| {
                    d.child(
                        settings_theme::button("translation-model-retry", false, cx)
                            .child(i18n.text(Key::TranslationModelRetry))
                            .on_click(cx.listener(|this, _, _, cx| this.start_model_download(cx))),
                    )
                },
            )
            .into_any_element()
    }
}
