// SPDX-License-Identifier: GPL-3.0-only
//! "Restore Defaults" on the settings tabs (#134). A tab with defaults has
//! one reset that covers exactly the settings it shows; it is disabled while
//! they all have their default values.

use crate::localization::Key;
use cayenchat_storage::{Appearance, Experimental, Ircv3Preferences, Settings};
use gpui::{prelude::*, *};

use crate::{SettingsTab, SettingsWindow, os_text::WindowOsText, settings_theme};

/// The Experimental tab's defaults. That the translation's first setup is
/// over is not something the tab shows, so it stays (#1232).
fn experimental_defaults(current: &Settings) -> Experimental {
    Experimental {
        translation_set_up: current.experimental.translation_set_up,
        // The key stays in the store, and so does the note of it, with the
        // address it was saved for.
        translation_server_key_saved: current.experimental.translation_server_key_saved,
        translation_server_key_url: current.experimental.translation_server_key_url.clone(),
        ..Experimental::default()
    }
}

impl SettingsWindow {
    /// Whether everything `tab` shows already has its default value. The
    /// color palette is the user's own data and is not part of Appearance.
    pub(crate) fn tab_is_default(&self, tab: SettingsTab, cx: &App) -> bool {
        let defaults = Settings::default();
        let Ok(current) = self.settings.snapshot(cx) else {
            return false;
        };
        match tab {
            SettingsTab::Connection | SettingsTab::Credentials => true,
            // Login startup is the system's state, not a setting here, so
            // it is neither compared nor reset.
            SettingsTab::Application => {
                current.language == defaults.language
                    && current.restore_window_layout == defaults.restore_window_layout
                    && (!cfg!(target_os = "windows")
                        || current.always_on_top == defaults.always_on_top)
                    && current.confirm_quit == defaults.confirm_quit
                    && current.shorten_amazon_urls == defaults.shorten_amazon_urls
                    && current.detailed_ctcp_version == defaults.detailed_ctcp_version
                    && current.confirm_multiline_paste == defaults.confirm_multiline_paste
                    && current.confirm_server_dblclick_disconnect
                        == defaults.confirm_server_dblclick_disconnect
                    && current.confirm_channel_dblclick_part
                        == defaults.confirm_channel_dblclick_part
                    && current.unread_log_position == defaults.unread_log_position
                    && current.conversation_log == defaults.conversation_log
                    && (cfg!(target_os = "macos")
                        || current.menu_bar_auto_hide == defaults.menu_bar_auto_hide)
                    && (!cfg!(unix_desktop) || current.linux_display == defaults.linux_display)
                    && current.appearance.image_previews == defaults.appearance.image_previews
                    && current.appearance.reiwa_mode == defaults.appearance.reiwa_mode
                    && current.appearance.compact_urls == defaults.appearance.compact_urls
                    && current.appearance.decode_char_refs == defaults.appearance.decode_char_refs
            }
            SettingsTab::Appearance => {
                // The switches that live on the Application page are not
                // shown here.
                let appearance = Appearance {
                    saved_colors: current.appearance.saved_colors.clone(),
                    channel_looks: current.appearance.channel_looks.clone(),
                    image_previews: current.appearance.image_previews,
                    reiwa_mode: current.appearance.reiwa_mode,
                    compact_urls: current.appearance.compact_urls,
                    decode_char_refs: current.appearance.decode_char_refs,
                    ..defaults.appearance
                };
                current.appearance == appearance && current.theme == defaults.theme
            }
            SettingsTab::Keyboard => {
                current.send_key == defaults.send_key
                    && current.notice_key == defaults.notice_key
                    && current.translate_send_key == defaults.translate_send_key
                    && (cfg!(target_os = "macos")
                        || current.channel_number_modifier == defaults.channel_number_modifier)
                    && (!cfg!(unix_desktop) || current.text_key_theme == defaults.text_key_theme)
                    && current.keybindings.is_empty()
            }
            SettingsTab::Notifications => current.notifications == defaults.notifications,
            SettingsTab::Ircv3 => current
                .selected_profile()
                .is_none_or(|profile| profile.ircv3 == Ircv3Preferences::default()),
            // The notes of saved tokens are not a setting of the tab.
            SettingsTab::ImageUpload => {
                let (current, defaults) = (&current.image_upload, &defaults.image_upload);
                current.provider == defaults.provider
                    && current.max_long_edge == defaults.max_long_edge
                    && current.jpeg_quality == defaults.jpeg_quality
            }
            SettingsTab::Experimental => current.experimental == experimental_defaults(&current),
        }
    }

    /// Puts everything `tab` shows back to its default. Like any other
    /// change, it is saved and applied by the autosave.
    pub(crate) fn reset_tab(
        &mut self,
        tab: SettingsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let defaults = Settings::default();
        self.feedback = None;
        match tab {
            SettingsTab::Connection | SettingsTab::Credentials => {}
            SettingsTab::Application => {
                self.select_language(defaults.language, window, cx);
                let values = &mut self.settings.values;
                values.restore_window_layout = defaults.restore_window_layout;
                if cfg!(target_os = "windows") {
                    values.always_on_top = defaults.always_on_top;
                }
                values.confirm_quit = defaults.confirm_quit;
                values.shorten_amazon_urls = defaults.shorten_amazon_urls;
                values.detailed_ctcp_version = defaults.detailed_ctcp_version;
                values.confirm_multiline_paste = defaults.confirm_multiline_paste;
                values.confirm_server_dblclick_disconnect =
                    defaults.confirm_server_dblclick_disconnect;
                values.confirm_channel_dblclick_part = defaults.confirm_channel_dblclick_part;
                values.unread_log_position = defaults.unread_log_position;
                values.conversation_log = defaults.conversation_log;
                // Settings hidden on this platform keep their saved values.
                if !cfg!(target_os = "macos") {
                    values.menu_bar_auto_hide = defaults.menu_bar_auto_hide;
                }
                if cfg!(unix_desktop) {
                    values.linux_display = defaults.linux_display;
                }
                let appearance = &mut values.appearance;
                appearance.image_previews = defaults.appearance.image_previews;
                appearance.reiwa_mode = defaults.appearance.reiwa_mode;
                appearance.compact_urls = defaults.appearance.compact_urls;
                appearance.decode_char_refs = defaults.appearance.decode_char_refs;
            }
            SettingsTab::Appearance => {
                let current = &mut self.settings.values.appearance;
                let appearance = Appearance {
                    saved_colors: std::mem::take(&mut current.saved_colors),
                    channel_looks: std::mem::take(&mut current.channel_looks),
                    image_previews: current.image_previews,
                    reiwa_mode: current.reiwa_mode,
                    compact_urls: current.compact_urls,
                    decode_char_refs: current.decode_char_refs,
                    ..defaults.appearance
                };
                self.show_appearance(&appearance, cx);
                let values = &mut self.settings.values;
                values.appearance = appearance;
                values.theme = defaults.theme;
                self.color_picker = None;
            }
            SettingsTab::Keyboard => {
                let values = &mut self.settings.values;
                values.send_key = defaults.send_key;
                values.notice_key = defaults.notice_key;
                values.translate_send_key = defaults.translate_send_key;
                // Settings hidden on this platform keep their saved values.
                if !cfg!(target_os = "macos") {
                    values.channel_number_modifier = defaults.channel_number_modifier;
                }
                if cfg!(unix_desktop) {
                    values.text_key_theme = defaults.text_key_theme;
                }
                values.keybindings.clear();
                self.shortcut_recording = None;
            }
            SettingsTab::Notifications => {
                self.show_item_fields(crate::settings_items::NOTIFICATIONS_KEYWORDS, &defaults, cx);
                self.settings.values.notifications = defaults.notifications;
            }
            SettingsTab::Ircv3 => {
                if let Some(profile) = self.settings.values.selected_profile_mut() {
                    profile.ircv3 = Ircv3Preferences::default();
                    // Peer avatars are off again, so nothing is shared.
                    profile.peer_avatar_url.clear();
                }
            }
            SettingsTab::ImageUpload => {
                let upload = &mut self.settings.values.image_upload;
                upload.max_long_edge = defaults.image_upload.max_long_edge;
                upload.jpeg_quality = defaults.image_upload.jpeg_quality;
                self.select_upload_provider(None, cx);
            }
            SettingsTab::Experimental => {
                self.settings.values.experimental = experimental_defaults(&self.settings.values);
                // The server's fields are read into the settings again by
                // the save: they must show the defaults too.
                let values = self.settings.values.clone();
                self.show_item_fields(
                    crate::settings_items::EXPERIMENTAL_TRANSLATION_SERVER,
                    &values,
                    cx,
                );
                self.autosave_now(None, cx);
            }
        }
        cx.notify();
    }

    /// Fills the appearance text fields from `appearance`.
    pub(crate) fn show_appearance(&self, appearance: &Appearance, cx: &mut Context<Self>) {
        let form = &self.settings;
        let dark = &appearance.dark;
        for (field, value) in [
            (
                &form.member_list_background,
                &appearance.member_list_background,
            ),
            (
                &form.channel_tree_background,
                &appearance.channel_tree_background,
            ),
            (
                &form.channel_log_background,
                &appearance.channel_log_background,
            ),
            (
                &form.channel_log_alternate,
                &appearance.channel_log_alternate,
            ),
            (&form.channel_event_color, &appearance.channel_event_color),
            (&form.notice_color, &appearance.notice_color),
            (&form.highlight_color, &appearance.highlight_color),
            (
                &form.combined_log_background,
                &appearance.combined_log_background,
            ),
            (
                &form.combined_log_alternate,
                &appearance.combined_log_alternate,
            ),
            (
                &form.dark_member_list_background,
                &dark.member_list_background,
            ),
            (
                &form.dark_channel_tree_background,
                &dark.channel_tree_background,
            ),
            (
                &form.dark_channel_log_background,
                &dark.channel_log_background,
            ),
            (
                &form.dark_channel_log_alternate,
                &dark.channel_log_alternate,
            ),
            (&form.dark_channel_event_color, &dark.channel_event_color),
            (&form.dark_notice_color, &dark.notice_color),
            (&form.dark_highlight_color, &dark.highlight_color),
            (
                &form.dark_combined_log_background,
                &dark.combined_log_background,
            ),
            (
                &form.dark_combined_log_alternate,
                &dark.combined_log_alternate,
            ),
            (&form.url_tooltip_color, &appearance.url_tooltip_color),
            (&form.dark_url_tooltip_color, &dark.url_tooltip_color),
            (&form.link_color, &appearance.link_color),
            (&form.dark_link_color, &dark.link_color),
            (&form.link_background, &appearance.link_background),
            (&form.dark_link_background, &dark.link_background),
            (
                &form.url_tooltip_link_color,
                &appearance.url_tooltip_link_color,
            ),
            (
                &form.dark_url_tooltip_link_color,
                &dark.url_tooltip_link_color,
            ),
            (
                &form.url_tooltip_text_color,
                &appearance.url_tooltip_text_color,
            ),
            (
                &form.dark_url_tooltip_text_color,
                &dark.url_tooltip_text_color,
            ),
        ] {
            field.update(cx, |field, cx| field.set_text(value, cx));
        }
        form.show_fonts(appearance.fonts(form.font_side_dark), cx);
    }

    /// Asks, then resets: a reset can discard many choices at once, and the
    /// button is easy to click by mistake.
    pub(crate) fn request_reset(
        &mut self,
        tab: SettingsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.os_prompt(
            PromptLevel::Warning,
            &self.i18n.text(Key::ResetConfirmTitle),
            Some(&self.i18n.text(Key::ResetConfirmDetail)),
            &[
                PromptButton::ok(self.i18n.text(Key::ResetToDefaults)),
                PromptButton::cancel(self.i18n.text(Key::Cancel)),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update_in(cx, |this, window, cx| this.reset_tab(tab, window, cx));
            }
        })
        .detach();
    }

    /// The end of a tab with its reset at the left, apart from the setting rows, in the same place on
    /// every tab. It is disabled while everything the tab shows has its
    /// default.
    pub(crate) fn reset_footer(&self, tab: SettingsTab, cx: &mut Context<Self>) -> Div {
        let theme = settings_theme::palette(cx);
        let default = self.tab_is_default(tab, cx);
        let button = settings_theme::button("reset-defaults", false, cx)
            .debug_selector(|| "reset-defaults".into())
            .child(self.i18n.text(Key::ResetToDefaults));
        div().flex().justify_start().mt_2().child(if default {
            button
                .cursor_default()
                .opacity(0.5)
                .text_color(theme.text_secondary)
        } else {
            // A destructive action: warning color, behind a
            // confirmation.
            button
                .text_color(theme.warning)
                .border_color(theme.warning)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.request_reset(tab, window, cx);
                }))
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::localization::Key;
    use cayenchat_storage::{Appearance, Notifications, ThemeMode};

    use super::{SettingsTab, SettingsWindow};

    fn form(
        tab: SettingsTab,
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<SettingsWindow>, &mut gpui::VisualTestContext) {
        crate::support::install_test_globals(cx);
        let settings = crate::settings_with_channels("#a");
        let owner = cx.add_window(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        let (form, cx) = cx.add_window_view(|window, cx| {
            let mut form = SettingsWindow::new(owner, settings.clone(), window, cx);
            form.tab = tab;
            form
        });
        cx.run_until_parked();
        (form, cx)
    }

    #[gpui::test]
    fn declared_text_items_reach_the_snapshot(cx: &mut gpui::TestAppContext) {
        let (form, cx) = form(SettingsTab::Notifications, cx);
        form.update(cx, |form, cx| {
            let field = form.settings.item_field("exclude-keywords").unwrap();
            field.update(cx, |field, cx| field.set_text(" cat , ,dog", cx));
        });
        form.read_with(cx, |form, cx| {
            let saved = form.settings.snapshot(cx).unwrap();
            assert_eq!(saved.notifications.exclude_keywords, ["cat", "dog"]);
        });
    }

    /// The end of the translation's first setup is not shown on the tab, so a
    /// reset keeps it and it does not make the tab differ from its defaults.
    #[gpui::test]
    fn resetting_experimental_keeps_that_translation_was_set_up(cx: &mut gpui::TestAppContext) {
        let (form, cx) = form(SettingsTab::Experimental, cx);
        form.update(cx, |form, _| {
            form.settings.values.experimental.translation_set_up = true;
        });
        form.read_with(cx, |form, cx| {
            assert!(form.tab_is_default(SettingsTab::Experimental, cx));
        });
        form.update_in(cx, |form, window, cx| {
            form.settings.values.experimental.translation = true;
            form.reset_tab(SettingsTab::Experimental, window, cx);
            assert!(!form.settings.values.experimental.translation);
            assert!(form.settings.values.experimental.translation_set_up);
        });
    }

    #[gpui::test]
    fn a_tab_resets_only_what_it_shows(cx: &mut gpui::TestAppContext) {
        let (form, cx) = form(SettingsTab::Appearance, cx);
        let is_default =
            |form: &gpui::Entity<SettingsWindow>, tab, cx: &mut gpui::VisualTestContext| {
                form.read_with(cx, |form, cx| form.tab_is_default(tab, cx))
            };
        assert!(is_default(&form, SettingsTab::Appearance, cx));

        form.update(cx, |form, cx| {
            let field = form.settings.channel_log_background.clone();
            field.update(cx, |field, cx| field.set_text("#123456", cx));
            let values = &mut form.settings.values;
            values.appearance.alternate_rows = true;
            values.appearance.compact_urls = true;
            values.appearance.image_previews = true;
            values.appearance.saved_colors.push("#ABCDEF".into());
            values.theme = ThemeMode::Dark;
            values.notifications.mentions = false;
            cx.notify();
        });
        assert!(!is_default(&form, SettingsTab::Appearance, cx));
        assert!(!is_default(&form, SettingsTab::Notifications, cx));

        form.update_in(cx, |form, window, cx| {
            form.reset_tab(SettingsTab::Appearance, window, cx)
        });
        form.read_with(cx, |form, cx| {
            let defaults = Appearance::default();
            assert_eq!(
                form.settings.channel_log_background.read(cx).text(),
                defaults.channel_log_background
            );
            assert_eq!(form.settings.values.theme, ThemeMode::System);
            assert!(!form.settings.values.appearance.alternate_rows);
            // Switches shown on the Application page stay.
            assert!(form.settings.values.appearance.compact_urls);
            assert!(form.settings.values.appearance.image_previews);
            // The palette is the user's own; another tab's settings stay.
            assert_eq!(form.settings.values.appearance.saved_colors, ["#ABCDEF"]);
            assert!(!form.settings.values.notifications.mentions);
        });
        assert!(is_default(&form, SettingsTab::Appearance, cx));

        form.update_in(cx, |form, window, cx| {
            form.settings
                .item_field("keywords")
                .unwrap()
                .update(cx, |field, cx| field.set_text("cat", cx));
            form.settings.values.notifications.keyword_alerts = false;
            form.reset_tab(SettingsTab::Notifications, window, cx);
        });
        form.read_with(cx, |form, cx| {
            assert!(form.settings.values.notifications.keyword_alerts);
            assert_eq!(form.settings.values.notifications, Notifications::default());
            assert_eq!(
                form.settings
                    .item_field("keywords")
                    .unwrap()
                    .read(cx)
                    .text(),
                ""
            );
        });
        assert!(is_default(&form, SettingsTab::Notifications, cx));
    }

    /// Moving a setting between pages must move it between resets too: each
    /// reset leaves exactly its own page default and the others untouched.
    #[gpui::test]
    fn each_page_reset_covers_its_own_items_and_no_others(cx: &mut gpui::TestAppContext) {
        use cayenchat_storage::{
            ChannelNumberModifier, Language, LinuxDisplay, Settings, UnreadLogPosition,
        };

        type Change = fn(&mut Settings);

        // Each page's items, changed from their defaults.
        let dirty: [(SettingsTab, Change); 7] = [
            (SettingsTab::Application, |values| {
                values.language = Language::English;
                values.restore_window_layout = !values.restore_window_layout;
                if cfg!(target_os = "windows") {
                    values.always_on_top = !values.always_on_top;
                }
                values.confirm_quit = !values.confirm_quit;
                values.shorten_amazon_urls = !values.shorten_amazon_urls;
                values.detailed_ctcp_version = !values.detailed_ctcp_version;
                values.confirm_multiline_paste = !values.confirm_multiline_paste;
                values.confirm_server_dblclick_disconnect =
                    !values.confirm_server_dblclick_disconnect;
                values.confirm_channel_dblclick_part = !values.confirm_channel_dblclick_part;
                values.unread_log_position = UnreadLogPosition::Latest;
                values.conversation_log.channels = !values.conversation_log.channels;
                values.menu_bar_auto_hide = !values.menu_bar_auto_hide;
                values.linux_display = LinuxDisplay::X11;
                values.appearance.compact_urls = !values.appearance.compact_urls;
                values.appearance.image_previews = !values.appearance.image_previews;
            }),
            (SettingsTab::Appearance, |values| {
                values.theme = ThemeMode::Dark;
                values.appearance.alternate_rows = !values.appearance.alternate_rows;
            }),
            (SettingsTab::Keyboard, |values| {
                values.send_key = cayenchat_storage::SendKey::CtrlEnter;
                values.channel_number_modifier = ChannelNumberModifier::Alt;
                values.keybindings.insert("a".into(), "b".into());
            }),
            (SettingsTab::Notifications, |values| {
                values.notifications.mentions = !values.notifications.mentions;
            }),
            (SettingsTab::Ircv3, |values| {
                let profile = values.selected_profile_mut().unwrap();
                profile.ircv3.message_tags = !profile.ircv3.message_tags;
            }),
            (SettingsTab::ImageUpload, |values| {
                values.image_upload.provider = Some("provider".into());
                values.image_upload.max_long_edge = None;
                values.image_upload.jpeg_quality = 50;
            }),
            (SettingsTab::Experimental, |values| {
                values.experimental.debug_logging = !values.experimental.debug_logging;
            }),
        ];
        let (form, cx) = form(SettingsTab::Application, cx);
        let is_default =
            |form: &gpui::Entity<SettingsWindow>, tab, cx: &mut gpui::VisualTestContext| {
                form.read_with(cx, |form, cx| form.tab_is_default(tab, cx))
            };

        for (reset, _) in dirty {
            form.update(cx, |form, cx| {
                for (_, change) in dirty {
                    change(&mut form.settings.values);
                }
                cx.notify();
            });
            for (tab, _) in dirty {
                assert!(!is_default(&form, tab, cx), "dirty before reset");
            }

            form.update_in(cx, |form, window, cx| form.reset_tab(reset, window, cx));
            for (tab, _) in dirty {
                assert_eq!(
                    is_default(&form, tab, cx),
                    tab == reset,
                    "only the reset page returns to its default"
                );
            }

            // Back to defaults for the next round.
            form.update_in(cx, |form, window, cx| {
                for (tab, _) in dirty {
                    form.reset_tab(tab, window, cx);
                }
            });
        }

        // Login startup is the system's state: the reset neither starts a
        // change of it nor re-reads it.
        let startup = form.read_with(cx, |form, _| form.autostart.clone());
        form.update_in(cx, |form, window, cx| {
            form.reset_tab(SettingsTab::Application, window, cx);
            assert!(!form.autostart_busy);
        });
        assert_eq!(
            form.read_with(cx, |form, _| form.autostart.clone()),
            startup
        );
    }

    /// Settings the platform does not show are not part of that page's reset.
    #[gpui::test]
    fn reset_keeps_settings_hidden_on_this_platform(cx: &mut gpui::TestAppContext) {
        use cayenchat_storage::{LinuxDisplay, Settings, TextKeyTheme};

        let (form, cx) = form(SettingsTab::Application, cx);
        form.update_in(cx, |form, window, cx| {
            let values = &mut form.settings.values;
            values.menu_bar_auto_hide = !values.menu_bar_auto_hide;
            values.linux_display = LinuxDisplay::X11;
            values.text_key_theme = TextKeyTheme::Emacs;
            form.reset_tab(SettingsTab::Application, window, cx);
            form.reset_tab(SettingsTab::Keyboard, window, cx);
            let (values, defaults) = (&form.settings.values, Settings::default());
            assert_eq!(
                values.menu_bar_auto_hide == defaults.menu_bar_auto_hide,
                !cfg!(target_os = "macos")
            );
            assert_eq!(
                values.linux_display == defaults.linux_display,
                cfg!(unix_desktop)
            );
            assert_eq!(
                values.text_key_theme == defaults.text_key_theme,
                cfg!(unix_desktop)
            );
        });
    }

    #[gpui::test]
    fn the_button_is_inert_until_something_differs(cx: &mut gpui::TestAppContext) {
        let (form, cx) = form(SettingsTab::Notifications, cx);
        let click = |cx: &mut gpui::VisualTestContext| {
            let center = cx.debug_bounds("reset-defaults").unwrap().center();
            cx.simulate_click(center, gpui::Modifiers::default());
        };
        // A reset clears the feedback line; a click that does nothing leaves it.
        let marked = |form: &gpui::Entity<SettingsWindow>, cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, _| form.feedback.is_some())
        };
        form.update(cx, |form, cx| {
            form.feedback = Some("marker".into());
            cx.notify();
        });
        cx.run_until_parked();
        click(cx);
        assert!(
            !cx.has_pending_prompt() && marked(&form, cx),
            "nothing differs, so the click is ignored"
        );

        form.update(cx, |form, cx| {
            form.settings.values.notifications.mentions = false;
            cx.notify();
        });
        cx.run_until_parked();
        let mentions = |form: &gpui::Entity<SettingsWindow>, cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, _| form.settings.values.notifications.mentions)
        };

        // The reset waits for an answer; cancelling leaves everything.
        click(cx);
        assert!(cx.has_pending_prompt());
        let cancel = form.read_with(cx, |form, _| form.i18n.text(Key::Cancel));
        cx.simulate_prompt_answer(&cancel);
        cx.run_until_parked();
        assert!(!mentions(&form, cx) && marked(&form, cx));

        click(cx);
        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::ResetToDefaults));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        assert!(mentions(&form, cx) && !marked(&form, cx));
    }

    #[gpui::test]
    fn changing_the_category_ends_a_key_recording(cx: &mut gpui::TestAppContext) {
        let (form, cx) = form(SettingsTab::Keyboard, cx);
        cx.update(|window, _| window.activate_window());
        form.update_in(cx, |form, _, cx| {
            form.toggle_shortcut_recording("next_channel", cx);
        });
        cx.run_until_parked();
        assert!(form.read_with(cx, |form, _| form.shortcut_recording.is_some()));

        // Choosing another category ends the recording.
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Notifications, cx));
        form.read_with(cx, |form, _| {
            assert!(form.tab == SettingsTab::Notifications);
            assert!(form.shortcut_recording.is_none());
        });
    }

    #[gpui::test]
    fn the_connection_page_has_no_connect_or_disconnect_button(cx: &mut gpui::TestAppContext) {
        crate::support::install_test_globals(cx);
        let settings = crate::settings_with_channels("#a");
        let owner = cx.add_window(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        let (form, cx) = cx.add_window_view(|window, cx| {
            let mut form = SettingsWindow::new(owner, settings.clone(), window, cx);
            form.tab = SettingsTab::Connection;
            form
        });
        cx.run_until_parked();
        crate::support::scroll_settings_to(cx, "connection-footer");
        assert!(cx.debug_bounds("connection-footer").is_some());
        assert!(cx.debug_bounds("connection-button").is_none());
        assert!(!form.read_with(cx, |form, _| form.connected_shown));

        // A reconnect scheduled for the shown server counts as connected.
        owner
            .update(cx, |chat, _, cx| {
                let network = chat
                    .network_of_profile(&settings.selected_server)
                    .expect("a session for the server");
                chat.sessions
                    .get_mut(&network)
                    .unwrap()
                    .lifecycle
                    .schedule_retry(true);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        assert!(form.read_with(cx, |form, _| form.connected_shown));
        // A connection does not add one either.
        assert!(cx.debug_bounds("connection-button").is_none());
    }

    #[gpui::test]
    fn the_chat_window_opens_the_settings_from_its_own_update(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;

        crate::support::install_test_globals(cx);
        let settings = crate::settings_with_channels("#a");
        let owner = cx.add_window(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        // As at startup without servers and on Ctrl+,: the settings window
        // is made while the chat window's update is running.
        let form = owner
            .update(cx, |_, _, cx| {
                cx.open_window(gpui::WindowOptions::default(), |window, cx| {
                    cx.new(|cx| SettingsWindow::new(owner, settings.clone(), window, cx))
                })
            })
            .unwrap()
            .expect("the settings window opens");
        cx.run_until_parked();
        let shown = |cx: &mut gpui::TestAppContext| {
            form.update(cx, |form, _, _| form.connected_shown).unwrap()
        };
        assert!(!shown(cx));
        let entity = form.update(cx, |_, _, cx| cx.entity()).unwrap();
        let notified = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = notified.clone();
        cx.update(|cx| cx.observe(&entity, move |_, _| flag.set(true)).detach());

        // The window still follows the chat window: a reconnect scheduled
        // for the shown server turns the flag on.
        owner
            .update(cx, |chat, _, cx| {
                let network = chat
                    .network_of_profile(&settings.selected_server)
                    .expect("a session for the server");
                chat.sessions
                    .get_mut(&network)
                    .unwrap()
                    .lifecycle
                    .schedule_retry(true);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        assert!(
            notified.get(),
            "the chat window's change reaches the settings window"
        );
        assert!(shown(cx));
    }
}
