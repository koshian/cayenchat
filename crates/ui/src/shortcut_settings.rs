// SPDX-License-Identifier: GPL-3.0-only
//! The shortcut list on the Keyboard tab: the navigation shortcuts by action, with the keys each
//! has now. A key is changed by pressing the new combination (#114); a change
//! can be undone for one action or for all of them.

use crate::localization::Key;
use crate::translate_daemon;
use gpui::App;
use gpui_component::setting::{SettingItem, SettingPage};

use crate::{
    SettingsTab, SettingsWindow,
    key_recorder::{self, Recorded, Rejection},
    settings_items,
    settings_kit::{
        Group, add_keywords, element_item, field_item, footer_item, group, page, search_terms,
    },
    settings_theme,
    shortcuts::{self, Caution, Owner, ShortcutAction},
    tooltip::TextTooltip,
};
use gpui::{prelude::*, *};

/// The recording id of the key that opens the translation window from another
/// app (#1179), which is a setting of its own, not an action of the list.
pub(crate) const COPY_KEY: &str = "copy_helper_key";

/// A key being recorded for one action.
pub(crate) struct ShortcutRecording {
    action: &'static str,
    /// Why the last key pressed was refused, as a text key.
    notice: Option<Key>,
    /// Ends the recording when dropped.
    _subscription: Subscription,
}

impl SettingsWindow {
    /// The text of an action's name.
    fn shortcut_name(&self, id: &str) -> String {
        shortcuts::ACTIONS
            .iter()
            .find(|action| action.id == id)
            .map_or_else(|| id.to_owned(), |action| self.i18n.text(action.name))
    }

    /// Warnings for the keys `action` has now: keys shared with another action
    /// or a fixed shortcut, and combinations better avoided.
    pub(crate) fn shortcut_warnings(&self, action: &ShortcutAction, cx: &App) -> Vec<String> {
        let overrides = &self.settings.values.keybindings;
        let fixed = crate::fixed_bindings(self.settings.values.channel_number_modifier, cx);
        let mut warnings: Vec<String> = Vec::new();
        for conflict in shortcuts::conflicts(overrides, &fixed) {
            if !conflict.owners.contains(&Owner::Action(action.id)) {
                continue;
            }
            for owner in &conflict.owners {
                match owner {
                    Owner::Action(other) if *other != action.id => warnings.push(
                        self.i18n
                            .shortcut_conflict_action(&self.shortcut_name(other)),
                    ),
                    Owner::Fixed => warnings.push(self.i18n.text(Key::ShortcutConflictFixed)),
                    Owner::Action(_) => {}
                }
            }
        }
        for key in shortcuts::keys(action, overrides) {
            let Some(keystroke) = shortcuts::usable_key(&key) else {
                continue;
            };
            match shortcuts::caution(&keystroke) {
                Some(Caution::VoiceOver) => warnings.push(self.i18n.text(Key::ShortcutVoiceover)),
                Some(Caution::AltGr) => warnings.push(self.i18n.text(Key::ShortcutAltgr)),
                None => {}
            }
        }
        warnings.dedup();
        warnings
    }

    /// Starts recording a key for `action`; again on the same action stops.
    pub(crate) fn toggle_shortcut_recording(
        &mut self,
        action: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self
            .shortcut_recording
            .as_ref()
            .is_some_and(|recording| recording.action == action)
        {
            self.shortcut_recording = None;
        } else {
            let subscription = key_recorder::record(cx, move |this, recorded, _, cx| {
                this.shortcut_recorded(action, recorded, cx)
            });
            self.shortcut_recording = Some(ShortcutRecording {
                action,
                notice: None,
                _subscription: subscription,
            });
        }
        cx.notify();
    }

    /// Stops a recording when this window is no longer the active one: the
    /// recording takes keys of the whole application, so one pressed in
    /// another window would otherwise be recorded here.
    pub(crate) fn window_activation_changed(&mut self, active: bool, cx: &mut Context<Self>) {
        if !active && self.shortcut_recording.take().is_some() {
            cx.notify();
        }
    }

    /// What the recording came to. A refused key keeps recording, with the
    /// reason shown; a key or Escape ends it.
    pub(crate) fn shortcut_recorded(
        &mut self,
        action: &'static str,
        recorded: Recorded,
        cx: &mut Context<Self>,
    ) {
        if action == COPY_KEY {
            self.copy_key_recorded(recorded, cx);
            return;
        }
        match recorded {
            Recorded::Key(key) => {
                self.shortcut_recording = None;
                // The action's only default, chosen again, is no change.
                let default = shortcuts::ACTIONS
                    .iter()
                    .find(|candidate| candidate.id == action)
                    .filter(|candidate| candidate.defaults.len() == 1)
                    .and_then(|candidate| shortcuts::usable_key(candidate.defaults[0]))
                    .map(|keystroke| keystroke.unparse(crate::shortcuts::HOST_OS));
                if default.as_deref() == Some(key.as_str()) {
                    self.settings.values.keybindings.remove(action);
                } else {
                    self.settings
                        .values
                        .keybindings
                        .insert(action.to_owned(), key);
                }
            }
            Recorded::Cancelled => self.shortcut_recording = None,
            Recorded::Rejected(reason) => {
                if let Some(recording) = &mut self.shortcut_recording {
                    recording.notice = Some(match reason {
                        Rejection::NeedsModifier => Key::ShortcutNeedsModifier,
                        Rejection::TypesText => Key::ShortcutTypesText,
                    });
                }
            }
        }
        cx.notify();
    }

    /// What the recording of the translation window's key came to. A key the
    /// system cannot register as a hotkey is refused like one that types text.
    fn copy_key_recorded(&mut self, recorded: Recorded, cx: &mut Context<Self>) {
        match recorded {
            Recorded::Key(key)
                if cayenchat_translate_ui::copy_helper::Hotkey::parse(&key).is_some() =>
            {
                self.shortcut_recording = None;
                self.settings.values.experimental.copy_helper_key = Some(key);
            }
            Recorded::Key(_) => self.copy_key_notice(Key::CopyKeyUnsupported),
            Recorded::Cancelled => self.shortcut_recording = None,
            Recorded::Rejected(Rejection::NeedsModifier) => {
                self.copy_key_notice(Key::ShortcutNeedsModifier)
            }
            Recorded::Rejected(Rejection::TypesText) => {
                self.copy_key_notice(Key::ShortcutTypesText)
            }
        }
        cx.notify();
    }

    fn copy_key_notice(&mut self, key: Key) {
        if let Some(recording) = &mut self.shortcut_recording {
            recording.notice = Some(key);
        }
    }

    /// The Kit row of the key that opens the translation window from another
    /// app: the double copy until the user records a key, which is pressed
    /// once. Change records, Restore default goes back to the double copy.
    pub(crate) fn copy_key_item(&self, this: &WeakEntity<Self>) -> SettingItem {
        // Windows' double copy is Ctrl+C itself (#1271).
        let hint = if cfg!(target_os = "windows") {
            Key::CopyKeyHintWindows
        } else {
            Key::CopyKeyHint
        };
        let mut item = field_item(
            this,
            self.i18n.text(Key::CopyKey),
            self.i18n.text(hint),
            |this, _, cx| this.copy_key_control(cx).into_any_element(),
        );
        add_keywords(
            &mut item,
            &search_terms(&[&self.i18n.text(Key::ShortcutSearchKeywords)]),
        );
        item
    }

    fn copy_key_control(&self, cx: &mut Context<Self>) -> Div {
        let theme = settings_theme::palette(cx);
        let key = self.settings.values.experimental.copy_helper_key.as_deref();
        let recording = self
            .shortcut_recording
            .as_ref()
            .filter(|recording| recording.action == COPY_KEY);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .when(key.is_some() && recording.is_none(), |d| {
                        d.font_weight(FontWeight::BOLD)
                    })
                    .child(match recording {
                        Some(recording) => {
                            div()
                                .text_color(theme.text_secondary)
                                .child(match recording.notice {
                                    Some(notice) => self.i18n.text(notice),
                                    None => self.i18n.text(Key::ShortcutPress),
                                })
                        }
                        None => div().child(match key {
                            Some(key) => key_recorder::describe(key),
                            None => self.i18n.text(if cfg!(target_os = "windows") {
                                Key::CopyKeyDefaultWindows
                            } else {
                                Key::CopyKeyDefault
                            }),
                        }),
                    }),
            )
            .child(
                settings_theme::button("copy-key-change", recording.is_some(), cx)
                    .debug_selector(|| "copy-key-change".to_owned())
                    .child(self.i18n.text(Key::ShortcutChange))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.toggle_shortcut_recording(COPY_KEY, cx)),
                    ),
            )
            .when(key.is_some(), |row| {
                row.child(
                    settings_theme::button("copy-key-reset", false, cx)
                        .debug_selector(|| "copy-key-reset".to_owned())
                        .child(self.i18n.text(Key::CopyKeyReset))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.values.experimental.copy_helper_key = None;
                            if this
                                .shortcut_recording
                                .as_ref()
                                .is_some_and(|recording| recording.action == COPY_KEY)
                            {
                                this.shortcut_recording = None;
                            }
                            cx.notify();
                        })),
                )
            })
    }

    /// The control of an action's Kit row: its keys (or the prompt while a
    /// key is recorded), a warning mark, Change and Reset. The Kit draws the
    /// name and the description.
    fn shortcut_control(
        &self,
        index: usize,
        action: &'static ShortcutAction,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = settings_theme::palette(cx);
        let overrides = &self.settings.values.keybindings;
        let changed = overrides.contains_key(action.id);
        let keys = shortcuts::keys(action, overrides)
            .iter()
            .map(|key| key_recorder::describe(key))
            .collect::<Vec<_>>()
            .join(", ");
        let recording = self
            .shortcut_recording
            .as_ref()
            .filter(|recording| recording.action == action.id);
        let warnings = self.shortcut_warnings(action, cx);
        let id = action.id;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .when(changed && recording.is_none(), |d| {
                        d.font_weight(FontWeight::BOLD)
                    })
                    .child(match recording {
                        Some(recording) => {
                            div()
                                .text_color(theme.text_secondary)
                                .child(match recording.notice {
                                    Some(key) => self.i18n.text(key),
                                    // A new key replaces every key the action has now.
                                    None if shortcuts::keys(action, overrides).len() > 1 => {
                                        self.i18n.text(Key::ShortcutPressReplaces)
                                    }
                                    None => self.i18n.text(Key::ShortcutPress),
                                })
                        }
                        None => div().child(keys),
                    }),
            )
            .when(!warnings.is_empty(), |row| {
                let text: SharedString = warnings.join("\n").into();
                row.child(
                    div()
                        .id(("shortcut-warning", index))
                        .flex_shrink_0()
                        .text_color(theme.warning)
                        .child("⚠")
                        .tooltip(move |_, cx| {
                            let text = text.clone();
                            cx.new(|_| TextTooltip(text)).into()
                        }),
                )
            })
            .child(
                settings_theme::button(("shortcut-change", index), recording.is_some(), cx)
                    .debug_selector(move || format!("shortcut-change-{id}"))
                    .child(self.i18n.text(Key::ShortcutChange))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_shortcut_recording(id, cx)),
                    ),
            )
            .child(div().w(px(90.)).flex_shrink_0().when(changed, |slot| {
                slot.child(
                    settings_theme::button(("shortcut-reset", index), false, cx)
                        .debug_selector(move || format!("shortcut-reset-{id}"))
                        .child(self.i18n.text(Key::ShortcutReset))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings.values.keybindings.remove(id);
                            if this
                                .shortcut_recording
                                .as_ref()
                                .is_some_and(|recording| recording.action == id)
                            {
                                this.shortcut_recording = None;
                            }
                            cx.notify();
                        })),
                )
            }))
    }

    /// The Kit rows of the shortcut list: the action's name, a one-sentence
    /// description and the control.
    fn shortcut_items(&self, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        shortcuts::ACTIONS
            .iter()
            .enumerate()
            .map(|(index, action)| {
                field_item(
                    this,
                    self.i18n.text(action.name),
                    self.i18n.text(action.hint),
                    move |this, _, cx| this.shortcut_control(index, action, cx).into_any_element(),
                )
            })
            .collect()
    }

    /// The Keyboard tab: the keys that send, the keys of the channel numbers
    /// and of draft editing (where the system has a choice), then the
    /// shortcut list.
    pub(crate) fn keyboard_page(
        &self,
        title: String,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> SettingPage {
        let i18n = &self.i18n;
        let values = &self.settings.values;
        let mut sending = self.kit_table(settings_items::KEYBOARD_SEND, this);
        let translate_send = values.experimental.translation
            && (translate_daemon::available()
                || values.experimental.translation_backend
                    == cayenchat_storage::TranslationBackend::External);
        if translate_send {
            // Right under the NOTICE key (#1167).
            sending.extend(self.kit_table(settings_items::KEYBOARD_TRANSLATE_SEND, this));
        }
        if translate_send
            && values
                .translate_send_key
                .clashes_with(values.send_key, values.notice_key)
        {
            sending.push(element_item(this, |this, _, cx| {
                div()
                    .text_color(settings_theme::palette(cx).warning)
                    .child(this.i18n.text(Key::TranslateSendKeyClash))
                    .into_any_element()
            }));
        }
        if values.notice_key.clashes_with(values.send_key) {
            sending.push(element_item(this, |this, _, cx| {
                div()
                    .text_color(settings_theme::palette(cx).warning)
                    .child(this.i18n.text(Key::NoticeKeyClash))
                    .into_any_element()
            }));
        }
        let mut groups = vec![group(i18n.text(Key::GroupKeysSend), None, sending)];
        let editing = self.kit_table(settings_items::KEYBOARD_MODIFIERS, this);
        if !editing.is_empty() {
            groups.push(group(i18n.text(Key::GroupKeysEditing), None, editing));
        }
        groups.push(
            group(
                i18n.text(Key::GroupKeysShortcuts),
                Some(i18n.text(Key::ShortcutListHint)),
                self.shortcut_items(this),
            )
            .search_also(&[&i18n.text(Key::ShortcutSearchKeywords)]),
        );
        groups.push(Group::untitled(footer_item(this, SettingsTab::Keyboard)));
        page(title, groups, cx)
    }
}

#[cfg(test)]
mod tests {
    use crate::localization::Key;
    use gpui::{Entity, Keystroke};

    use super::{Recorded, SettingsWindow, shortcuts};
    use crate::SettingsTab;

    #[test]
    fn every_shortcut_row_has_a_description_in_both_languages() {
        use cayenchat_storage::Language;
        for language in [Language::Japanese, Language::English] {
            let i18n = crate::localization::Localizer::new(language);
            for action in shortcuts::ACTIONS {
                for key in [action.name, action.hint] {
                    assert_ne!(i18n.text(key), key.as_str(), "{language:?} lacks {key}");
                }
            }
        }
    }

    #[gpui::test]
    fn the_translation_key_is_recorded_and_restored(cx: &mut gpui::TestAppContext) {
        use super::COPY_KEY;
        crate::support::install_test_globals(cx);
        let settings = crate::settings_with_channels("#a");
        let owner = cx.add_window(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        let (form, cx) = cx
            .add_window_view(|window, cx| SettingsWindow::new(owner, settings.clone(), window, cx));
        cx.run_until_parked();
        let key = |form: &Entity<SettingsWindow>, cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, _| {
                form.settings.values.experimental.copy_helper_key.clone()
            })
        };
        // The default is the double copy: no key.
        assert_eq!(key(&form, cx), None);

        // A key pressed after Change is kept, and it is not an action of the
        // list.
        form.update(cx, |form, cx| form.toggle_shortcut_recording(COPY_KEY, cx));
        cx.simulate_keystrokes("ctrl-shift-t");
        let recorded = Keystroke::parse("ctrl-shift-t")
            .unwrap()
            .unparse(crate::shortcuts::HOST_OS);
        assert_eq!(key(&form, cx), Some(recorded));
        assert!(form.read_with(cx, |form, _| form.shortcut_recording.is_none()));
        assert!(form.read_with(cx, |form, _| form.settings.values.keybindings.is_empty()));

        // A key the system cannot register keeps recording, with the reason.
        form.update(cx, |form, cx| form.toggle_shortcut_recording(COPY_KEY, cx));
        form.update(cx, |form, cx| {
            form.shortcut_recorded(COPY_KEY, Recorded::Key("ctrl-escape".into()), cx)
        });
        assert!(form.read_with(cx, |form, _| {
            form.shortcut_recording
                .as_ref()
                .is_some_and(|recording| recording.notice == Some(Key::CopyKeyUnsupported))
        }));
        // Escape leaves it as it was.
        cx.simulate_keystrokes("escape");
        assert!(key(&form, cx).is_some());

        // Restoring the default clears the key.
        form.update(cx, |form, cx| {
            form.settings.values.experimental.copy_helper_key = None;
            cx.notify();
        });
        assert_eq!(key(&form, cx), None);
    }

    #[test]
    fn the_translation_key_texts_exist_in_both_languages() {
        use cayenchat_storage::Language;
        for language in [Language::Japanese, Language::English] {
            let i18n = crate::localization::Localizer::new(language);
            for key in [
                Key::CopyKey,
                Key::CopyKeyHint,
                Key::CopyKeyDefault,
                Key::CopyKeyHintWindows,
                Key::CopyKeyDefaultWindows,
                Key::CopyHelperHintWindows,
                Key::CopyKeyReset,
                Key::CopyKeyUnsupported,
            ] {
                assert_ne!(i18n.text(key), key.as_str(), "{language:?} lacks {key}");
            }
        }
    }

    #[gpui::test]
    fn shortcuts_are_changed_by_keys(cx: &mut gpui::TestAppContext) {
        crate::support::install_test_globals(cx);
        let settings = crate::settings_with_channels("#a");
        let owner = cx.add_window(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        let (form, cx) = cx.add_window_view(|window, cx| {
            let mut form = SettingsWindow::new(owner, settings.clone(), window, cx);
            form.tab = SettingsTab::Keyboard;
            form
        });
        cx.run_until_parked();
        let overrides = |form: &Entity<SettingsWindow>, cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, _| form.settings.values.keybindings.clone())
        };
        let key = Keystroke::parse("cmd-ctrl-j")
            .unwrap()
            .unparse(crate::shortcuts::HOST_OS);

        // Press the key after choosing Change: it is kept for that action.
        form.update(cx, |form, cx| {
            form.toggle_shortcut_recording("next_channel", cx)
        });
        cx.simulate_keystrokes("a");
        assert!(form.read_with(cx, |form, _| form.shortcut_recording.is_some()));
        cx.simulate_keystrokes("cmd-ctrl-j");
        assert_eq!(overrides(&form, cx)["next_channel"], key);
        assert!(form.read_with(cx, |form, _| form.shortcut_recording.is_none()));

        // Escape cancels and changes nothing.
        form.update(cx, |form, cx| {
            form.toggle_shortcut_recording("previous_channel", cx)
        });
        cx.simulate_keystrokes("escape");
        assert_eq!(overrides(&form, cx).len(), 1);

        // Sharing a key with another action is warned about on both.
        form.update(cx, |form, cx| {
            form.shortcut_recorded("previous_channel", Recorded::Key(key.clone()), cx)
        });
        let warned = |form: &Entity<SettingsWindow>, id: &str, cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, cx| {
                let action = shortcuts::ACTIONS.iter().find(|a| a.id == id).unwrap();
                !form.shortcut_warnings(action, cx).is_empty()
            })
        };
        assert!(warned(&form, "next_channel", cx));
        assert!(warned(&form, "previous_channel", cx));
        assert!(!warned(&form, "next_server", cx));

        // Undo one, then all.
        form.update(cx, |form, cx| {
            form.settings.values.keybindings.remove("previous_channel");
            cx.notify();
        });
        assert!(!warned(&form, "next_channel", cx));
        // The page is taller than the test window, so the button is below the
        // fold; ask for the reset as the button does.
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.request_reset(SettingsTab::Keyboard, window, cx)
            })
        });
        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::ResetToDefaults));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        assert!(overrides(&form, cx).is_empty());

        // Leaving the window ends a recording, so keys pressed elsewhere are
        // not taken. This goes through the window's own activation change, so
        // it also fails if that is no longer observed.
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        form.update(cx, |form, cx| {
            form.toggle_shortcut_recording("next_channel", cx)
        });
        cx.run_until_parked();
        assert!(form.read_with(cx, |form, _| form.shortcut_recording.is_some()));
        cx.deactivate_window();
        assert!(form.read_with(cx, |form, _| form.shortcut_recording.is_none()));
    }
}
