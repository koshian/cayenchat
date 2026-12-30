// SPDX-License-Identifier: GPL-3.0-only
//! The quick icon section at the top of the Connection tab (#593).
//!
//! One place to register an icon: it reuses the IRCv3 tab's URL draft, image
//! chooser, square selection and upload, and "Register" applies the existing
//! switches that make an icon visible to others (Metadata, CTCP AVATAR)
//! instead of adding a setting of its own. Expanding the section is only a
//! view state: nothing is saved or sent until "Register / Update" is pressed.

use crate::localization::Key;
use cayenchat_app::own_avatar::Confirmed;
use cayenchat_irc_core::MAX_PUBLISHED_AVATAR_BYTES;
use cayenchat_storage::{ServerProfile, TextEncoding};
use gpui::{prelude::*, *};
use std::sync::Arc;

use crate::{
    SettingsTab, SettingsWindow,
    avatars::Shown,
    ircv3_settings::{
        OwnAvatarStatus, feedback_line, outcome_text, peer_avatar_url_problem,
        peer_reconnect_needed,
    },
    settings_theme,
};

/// What registering `url` as the icon of `profile` changes in its settings:
/// the icon itself, showing icons on this server, and the CTCP AVATAR
/// sharing. `Err` is a localization key (which may use `{max}`) and leaves
/// `profile` as it was. Metadata is sent separately, on the connection.
pub(crate) fn register_in_profile(profile: &mut ServerProfile, url: &str) -> Result<(), Key> {
    let utf8 = profile.encoding == TextEncoding::Utf8;
    if let Some(key) = peer_avatar_url_problem(url, utf8) {
        return Err(key);
    }
    profile.avatar_url = url.to_owned();
    profile.user_avatars = true;
    profile.ircv3.peer_avatars = true;
    profile.peer_avatar_url = url.to_owned();
    Ok(())
}

/// The localization key of the CTCP AVATAR line, from what the connection
/// answers now (not only from what was saved): `None` when not shared.
fn ctcp_state_key(status: &OwnAvatarStatus, profile: &ServerProfile, saved: bool) -> Option<Key> {
    let shared = crate::shared_peer_avatar(profile)?;
    Some(if !saved {
        Key::AvatarQuickCtcpUnsaved
    } else if peer_reconnect_needed(status, profile) {
        Key::AvatarQuickCtcpReconnect
    } else if status.connected && status.peer.answering.as_deref() != Some(&shared) {
        // The connection could not take the new URL (for example its
        // queue was full) and still answers with the old one.
        Key::AvatarQuickCtcpStale
    } else if status.connected {
        Key::AvatarQuickCtcpActive
    } else {
        Key::AvatarQuickCtcpReady
    })
}

/// Side of the icon box in logical pixels.
const ICON_SLOT: f32 = 64.;

/// The registered image to draw for `avatar_url`, or `None` for the default
/// avatar: when nothing is registered (no lookup is made), and while the
/// image loads or could not be loaded.
fn icon_content(
    avatar_url: &str,
    lookup: impl FnOnce() -> Shown,
) -> Option<Arc<gpui::RenderImage>> {
    if avatar_url.is_empty() {
        return None;
    }
    match lookup() {
        Shown::Image(image) => Some(image),
        Shown::Pending | Shown::None => None,
    }
}

impl SettingsWindow {
    /// The explicit register / update step: puts `url` into the settings of
    /// server `profile_id` and tries to publish it on its connection. Which
    /// of the ways worked is shown by the status lines, not assumed here.
    pub(crate) fn register_avatar(&mut self, profile_id: &str, url: &str, cx: &mut Context<Self>) {
        self.avatar_feedback = None;
        self.avatar_setup_link = false;
        let shown = self.settings.values.selected_server == profile_id;
        let Some(profile) = self
            .settings
            .values
            .servers
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.avatar_feedback = Some(self.i18n.text(Key::Ircv3AvatarUploadServerGone));
            cx.notify();
            return;
        };
        if let Err(key) = register_in_profile(profile, url) {
            let max = MAX_PUBLISHED_AVATAR_BYTES.to_string();
            self.avatar_feedback = Some(self.i18n.format(key, &[("max", &max)]));
            cx.notify();
            return;
        }
        if shown {
            self.settings
                .avatar_url
                .update(cx, |field, cx| field.set_text(url, cx));
        }
        if !self.avatar_refresh.iter().any(|id| id == profile_id) {
            self.avatar_refresh.push(profile_id.to_owned());
        }
        let sent = self.owner.update(cx, |owner, _, cx| {
            owner.request_own_avatar(profile_id, Some(url.to_owned()), cx)
        });
        self.avatar_feedback = match sent {
            Ok(Ok(())) => None,
            // Not connected or without Metadata: the status lines say so.
            Ok(Err(Key::Ircv3AvatarUnavailable)) => None,
            Ok(Err(key)) => Some(self.i18n.text(key)),
            Err(error) => Some(self.i18n.chat_closed(&error.to_string())),
        };
        cx.notify();
    }

    /// One line for the collapsed section: whether an icon is registered.
    fn quick_avatar_summary(&self, profile: &ServerProfile) -> String {
        if profile.avatar_url.is_empty() {
            self.i18n.text(Key::AvatarQuickSummaryNone)
        } else {
            self.i18n.format(
                if profile.user_avatars {
                    Key::AvatarQuickSummaryShown
                } else {
                    Key::AvatarQuickSummaryHidden
                },
                &[("url", &profile.avatar_url)],
            )
        }
    }

    /// The separate states of the two ways of publishing, for the section's
    /// footer: `(text, is a failure)`.
    fn quick_avatar_status(
        &self,
        profile: &ServerProfile,
        status: &OwnAvatarStatus,
    ) -> Vec<(String, bool)> {
        if profile.avatar_url.is_empty() {
            return Vec::new();
        }
        let mut lines = Vec::new();
        let published =
            matches!(&status.confirmed, Confirmed::Set(url) if *url == profile.avatar_url);
        let metadata = if let Some(outcome) = status.outcome.as_ref().filter(|_| !published) {
            let (text, failed) = outcome_text(&self.i18n, outcome);
            Some((self.i18n.avatar_quick_metadata(&text), failed))
        } else {
            let key = if published {
                Key::AvatarQuickMetadataPublished
            } else if !status.connected {
                Key::AvatarQuickMetadataOffline
            } else if status.unsupported {
                Key::AvatarQuickMetadataUnsupported
            } else {
                Key::AvatarQuickMetadataUnsent
            };
            Some((self.i18n.text(key), false))
        };
        lines.extend(metadata);
        let saved = self.saved.profile(&profile.id);
        let applied = saved.is_some_and(|saved| {
            saved.ircv3.peer_avatars == profile.ircv3.peer_avatars
                && saved.peer_avatar_url == profile.peer_avatar_url
        });
        if let Some(key) = ctcp_state_key(status, profile, applied) {
            lines.push((self.i18n.text(key), key == Key::AvatarQuickCtcpStale));
        }
        lines
    }

    /// The icon box: the registered image, or the default avatar of the
    /// nick typed in the nick field now. Only draws; nothing is saved or sent.
    fn quick_avatar_icon(
        &mut self,
        profile: &ServerProfile,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = settings_theme::palette(cx);
        let nick = self.settings.nickname.read(cx).text().trim().to_owned();
        let pixels = crate::avatars::pixels_for(ICON_SLOT, window.scale_factor());
        let mut pending = false;
        let mut wanted = true;
        let mut registered = None;
        let mut fallback = None;
        if let Ok(chat) = self.owner.read(cx) {
            wanted = chat.avatars.icon_wanted();
            registered = icon_content(&profile.avatar_url, || {
                let shown = chat.avatars.rows.lookup_icon(&profile.avatar_url, pixels);
                pending = matches!(shown, Shown::Pending);
                shown
            });
            if registered.is_none() {
                fallback = Some(chat.avatars.rows.default_sized(&nick, pixels));
            }
        }
        // Holds the one registered image this window draws, and queues a
        // replaced one for release in this window's own atlas (the chat
        // window's release does not reach it).
        let changed = match (&self.icon_image, &registered) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.icon_retired
                .extend(std::mem::replace(&mut self.icon_image, registered.clone()));
            if !self.icon_retired.is_empty() {
                cx.notify();
            }
        }
        let image = registered.map(img).or_else(|| fallback.map(img));
        if pending || !wanted {
            // The cache is made live and the load is started by the owner,
            // which a draw cannot update.
            let owner = self.owner;
            cx.defer(move |cx| {
                let _ = owner.update(cx, |chat, _, cx| {
                    chat.avatars.set_icon_wanted(true);
                    chat.pump_avatars(cx);
                });
            });
        }
        div()
            .id("avatar-quick-icon")
            .debug_selector(|| "avatar-quick-icon".into())
            .size(px(ICON_SLOT))
            .flex_shrink_0()
            .overflow_hidden()
            .rounded_md()
            .border_2()
            .border_color(theme.text_secondary)
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border_color(theme.text).bg(theme.selected)
            })
            .children(image.map(|image| image.size_full()))
    }

    pub(crate) fn render_quick_avatar(
        &mut self,
        profile: &ServerProfile,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = settings_theme::palette(cx);
        let open = self.avatar_quick_open;
        let registered = !profile.avatar_url.is_empty();
        // A flat disclosure item like the other settings: the whole header
        // row toggles, the chevron shows the fold and the state word says what
        // is registered. The label sits in the label column like any other
        // setting; the fold mark, state and all content use the right column.
        // The row does not change with hover or with the fold: only the
        // chevron direction shows the state. A mouse press does not move the
        // focus here (GPUI would focus it on mouse down), so the keyboard focus
        // underline shows only when Tab reaches the header.
        let text = theme.text;
        let toggle = |this: &mut Self, cx: &mut Context<Self>| {
            this.avatar_quick_open = !this.avatar_quick_open;
            cx.notify();
        };
        let section = div().flex().flex_col().gap_2().child(
            div()
                .id("avatar-quick-toggle")
                .debug_selector(|| "avatar-quick-toggle".into())
                .track_focus(&self.avatar_toggle_focus)
                .relative()
                .child({
                    // Tells the settings pane where the header is, so Tab can
                    // scroll it into view.
                    let focus = self.avatar_toggle_focus.clone();
                    canvas(
                        move |bounds, window, cx| {
                            cayenchat_ui_common::focus_reveal::note(&focus, bounds, window, cx)
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full()
                })
                .flex()
                .items_center()
                .gap_2()
                // As tall as a row with an input, so the item spacing matches.
                .min_h(px(35.))
                .cursor_pointer()
                .border_b_1()
                .border_color(gpui::transparent_black())
                .focus(move |s| s.border_color(text))
                .child(settings_theme::label_column().child(self.i18n.text(Key::AvatarQuickToggle)))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(
                            div()
                                .w_4()
                                .flex_shrink_0()
                                .child(if open { "▾" } else { "▸" }),
                        )
                        .child(div().text_color(theme.text_secondary).child(self.i18n.text(
                            if registered {
                                Key::AvatarQuickStateSet
                            } else {
                                Key::AvatarQuickStateUnset
                            },
                        ))),
                )
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| toggle(this, cx))),
        );
        if !open {
            return section;
        }
        // Everything under the header starts in the right column.
        let right = || {
            div()
                .ml(settings_theme::LABEL_INDENT)
                .min_w_0()
                .flex()
                .flex_col()
                .gap_2()
        };
        let section = section.child(
            div()
                .id("avatar-quick-summary")
                .ml(settings_theme::LABEL_INDENT)
                .min_w_0()
                .text_color(theme.text_secondary)
                .child(self.quick_avatar_summary(profile)),
        );

        let status = self
            .owner
            .read(cx)
            .map(|chat| chat.own_avatar_status(&profile.id, cx))
            .unwrap_or_default();
        let draft = self.settings.avatar_url.read(cx).text().trim().to_owned();
        let uploading = self.avatar_upload.uploading().map(str::to_owned);
        let lines = self.quick_avatar_status(profile, &status);
        let icon = self.quick_avatar_icon(profile, window, cx);
        let provider = self
            .settings
            .values
            .image_upload
            .provider
            .as_deref()
            .and_then(cayenchat_upload::provider)
            .map(|provider| provider.name);
        let button = |id: &'static str, key: Key, primary: bool| {
            settings_theme::button(id, primary, cx).child(self.i18n.text(key))
        };
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            // Choosing an image works without an image host; the missing
            // setup is explained when an image is chosen.
            .when(uploading.is_none(), |row| {
                row.child(
                    button("avatar-quick-choose", Key::Ircv3AvatarChoose, false).on_click(
                        cx.listener(|this, _, window, cx| this.choose_avatar_image(window, cx)),
                    ),
                )
            })
            .when_some(uploading, |row, provider| {
                row.child(self.i18n.ircv3_avatar_uploading(&provider))
                    .child(
                        button("avatar-quick-upload-cancel", Key::Cancel, false)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_avatar_upload(cx))),
                    )
            })
            .when(!draft.is_empty(), |row| {
                let id = profile.id.clone();
                let url = draft.clone();
                row.child(
                    button("avatar-quick-register", Key::AvatarQuickRegister, true).on_click(
                        cx.listener(move |this, _, _, cx| this.register_avatar(&id, &url, cx)),
                    ),
                )
            })
            .when(self.avatar_setup_link, |row| {
                let id = profile.id.clone();
                row.child(
                    button("avatar-quick-setup", Key::AvatarQuickOpenUpload, false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.avatar_return = Some(id.clone());
                            this.show_tab(SettingsTab::ImageUpload, cx);
                            cx.notify();
                        }),
                    ),
                )
            });
        section.child(
            div()
                .id("avatar-quick-body")
                .flex()
                .flex_col()
                .gap_2()
                .on_action(cx.listener(Self::paste_avatar_image_action))
                .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(theme.selected))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.drop_avatar_image(paths.paths(), paths.keep_alive(), window, cx)
                }))
                .child(
                    right()
                        .child(
                            div().flex().items_center().gap_3().child(icon).child(
                                div()
                                    .text_color(theme.text_secondary)
                                    .child(self.i18n.text(Key::AvatarQuickDropHint)),
                            ),
                        )
                        .child(
                            div()
                                .text_color(theme.warning)
                                .child(self.i18n.text(Key::AvatarQuickNotice)),
                        )
                        .child(
                            div()
                                .text_color(theme.text_secondary)
                                .child(self.i18n.text(Key::AvatarQuickLocalNote)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_color(theme.text_secondary)
                                        .child(self.i18n.text(Key::Ircv3AvatarUrl)),
                                )
                                .child(self.settings.avatar_url.clone()),
                        )
                        .child(buttons)
                        .children(lines.into_iter().map(|(text, failed)| {
                            div()
                                .when(failed, |d| d.text_color(theme.warning))
                                .when(!failed, |d| d.text_color(theme.text_secondary))
                                .child(text)
                        }))
                        .when_some(self.avatar_feedback.clone(), |d, feedback| {
                            d.child(
                                div()
                                    .text_color(theme.warning)
                                    .child(feedback_line(&feedback)),
                            )
                        })
                        .when(self.avatar_opening, |d| {
                            d.child(
                                div()
                                    .text_color(theme.text_secondary)
                                    .child(self.i18n.text(Key::Ircv3AvatarEditLoading)),
                            )
                        }),
                )
                // The editor sets its own right-column margin.
                .children(provider.and_then(|name| self.render_avatar_editor(name, true, cx))),
        )
    }

    /// On the Image Upload tab: back to the icon section of the server that
    /// sent the user here.
    pub(crate) fn render_avatar_return(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let id = self.avatar_return.clone()?;
        let profile = self.settings.values.servers.iter().find(|p| p.id == id)?;
        let label = crate::ircv3_settings::server_label(profile, &self.i18n);
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    settings_theme::button("avatar-return", false, cx)
                        .child(self.i18n.text(Key::AvatarQuickReturn))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.settings.values.selected_server != id {
                                this.select_server(id.clone(), cx);
                            }
                            this.avatar_quick_open = true;
                            this.show_tab(SettingsTab::Connection, cx);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .text_color(settings_theme::palette(cx).text_secondary)
                        .child(label),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{ctcp_state_key, icon_content, register_in_profile};
    use crate::ircv3_settings::OwnAvatarStatus;
    use crate::localization::Key;
    use crate::session::PeerAvatarConnection;
    use crate::{SettingsTab, SettingsWindow};
    use cayenchat_storage::{ServerProfile, Settings, TextEncoding};
    use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use std::sync::Arc;

    const URL: &str = "https://img.example/me.png";

    #[test]
    fn registering_turns_on_display_and_both_publishing_ways() {
        let mut profile = ServerProfile {
            user_avatars: false,
            ircv3: cayenchat_storage::Ircv3Preferences {
                peer_avatars: false,
                ..Default::default()
            },
            ..Default::default()
        };
        register_in_profile(&mut profile, URL).unwrap();
        assert_eq!(profile.avatar_url, URL);
        assert_eq!(profile.peer_avatar_url, URL);
        assert!(profile.user_avatars && profile.ircv3.peer_avatars);
    }

    #[test]
    fn a_rejected_url_changes_nothing() {
        let mut profile = ServerProfile {
            user_avatars: false,
            ..Default::default()
        };
        let before = profile.clone();
        for bad in ["", "not a url", "https://user:pw@img.example/a.png"] {
            assert!(register_in_profile(&mut profile, bad).is_err(), "{bad}");
            assert_eq!(profile, before);
        }
        // A legacy encoding cannot carry a non-ASCII URL.
        profile.encoding = TextEncoding::Iso2022Jp;
        let before = profile.clone();
        assert!(register_in_profile(&mut profile, "https://img.example/ア.png").is_err());
        assert_eq!(profile, before);
    }

    #[test]
    fn ctcp_state_follows_what_the_connection_answers() {
        let mut profile = ServerProfile::default();
        register_in_profile(&mut profile, URL).unwrap();
        let connected = |answering: Option<&str>| OwnAvatarStatus {
            connected: true,
            peer: PeerAvatarConnection {
                enabled: true,
                advertised: true,
                answering: answering.map(str::to_owned),
            },
            ..OwnAvatarStatus::default()
        };
        let p = profile.clone();
        let key = |status: &OwnAvatarStatus| ctcp_state_key(status, &p, true);
        // Updated normally.
        assert_eq!(key(&connected(Some(URL))), Some(Key::AvatarQuickCtcpActive));
        // The update failed: the connection still answers with the old URL.
        let old = Some("https://img.example/old.png");
        assert_eq!(key(&connected(old)), Some(Key::AvatarQuickCtcpStale));
        assert_eq!(key(&connected(None)), Some(Key::AvatarQuickCtcpStale));
        // Not connected, not saved, not shared.
        assert_eq!(
            key(&OwnAvatarStatus::default()),
            Some(Key::AvatarQuickCtcpReady)
        );
        assert_eq!(
            ctcp_state_key(&connected(Some(URL)), &profile, false),
            Some(Key::AvatarQuickCtcpUnsaved)
        );
        profile.ircv3.peer_avatars = false;
        assert_eq!(ctcp_state_key(&connected(None), &profile, true), None);
    }

    fn open(
        cx: &mut TestAppContext,
        settings: Settings,
    ) -> (Entity<SettingsWindow>, &mut VisualTestContext) {
        open_with(cx, settings, None)
    }

    /// Serves every URL with a small PNG, never touching the network.
    struct PngFetcher;

    impl cayenchat_media::Fetcher for PngFetcher {
        fn fetch(
            &self,
            _: &cayenchat_media::MediaRef,
            _: &cayenchat_media::Limits,
            _: &cayenchat_media::CancelFlag,
        ) -> Result<Vec<u8>, cayenchat_media::LoadError> {
            let mut bytes = Vec::new();
            image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 20, 20, 255]))
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            Ok(bytes)
        }
    }

    fn open_with(
        cx: &mut TestAppContext,
        settings: Settings,
        fetcher: Option<Arc<dyn cayenchat_media::Fetcher>>,
    ) -> (Entity<SettingsWindow>, &mut VisualTestContext) {
        crate::support::install_test_globals(cx);
        let owner = cx.add_window({
            let settings = settings.clone();
            move |window, cx| {
                let mut chat = crate::ChatWindow::with_settings(settings, None, window, cx);
                if let Some(fetcher) = fetcher {
                    chat.avatars.use_fetcher(fetcher);
                }
                chat
            }
        });
        let (form, vcx) = cx.add_window_view(|window, cx| {
            let form = SettingsWindow::new(owner, settings.clone(), window, cx);
            let handle = window.window_handle().downcast::<SettingsWindow>().unwrap();
            owner
                .update(cx, |chat, _, _| chat.settings_window = Some(handle))
                .unwrap();
            form
        });
        vcx.run_until_parked();
        (form, vcx)
    }

    fn two_servers() -> Settings {
        let mut settings = crate::settings_with_channels("");
        let mut other = settings.servers[0].clone();
        other.id = "other".into();
        other.host = "other.example".into();
        other.user_avatars = false;
        settings.servers[0].user_avatars = false;
        settings.servers.push(other);
        settings
    }

    #[gpui::test]
    fn the_section_starts_folded_and_folding_changes_no_value(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, two_servers());
        let before = form.read_with(cx, |form, _| form.settings.values.clone());
        assert!(form.read_with(cx, |form, _| !form.avatar_quick_open));
        form.update(cx, |form, cx| {
            form.avatar_quick_open = true;
            cx.notify();
        });
        cx.run_until_parked();
        form.update(cx, |form, cx| {
            form.avatar_quick_open = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            form.read_with(cx, |form, _| form.settings.values.clone()),
            before
        );
    }

    #[gpui::test]
    fn a_mouse_click_on_the_heading_toggles_without_focusing_it(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, two_servers());
        let focus = form.read_with(cx, |form, _| form.avatar_toggle_focus.clone());
        crate::support::scroll_settings_to(cx, "avatar-quick-toggle");
        let at = cx.debug_bounds("avatar-quick-toggle").unwrap().center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        // Between press and release the heading must not show the focus mark.
        assert!(!cx.update(|window, _| focus.is_focused(window)));
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        assert!(form.read_with(cx, |form, _| form.avatar_quick_open));
        assert!(!cx.update(|window, _| focus.is_focused(window)));
    }

    #[gpui::test]
    fn registering_affects_only_the_target_server_and_not_reiwa_mode(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, two_servers());
        let reiwa = form.read_with(cx, |form, _| form.settings.values.appearance.reiwa_mode);
        let selected = form.read_with(cx, |form, _| form.settings.values.selected_server.clone());
        form.update(cx, |form, cx| form.register_avatar(&selected, URL, cx));
        form.read_with(cx, |form, cx| {
            let values = &form.settings.values;
            let target = values.profile(&selected).unwrap();
            assert!(target.user_avatars && target.ircv3.peer_avatars);
            assert_eq!(
                (&target.avatar_url[..], &target.peer_avatar_url[..]),
                (URL, URL)
            );
            assert_eq!(form.settings.avatar_url.read(cx).text(), URL);
            let other = values.profile("other").unwrap();
            assert!(!other.user_avatars && other.avatar_url.is_empty());
            assert_eq!(values.appearance.reiwa_mode, reiwa);
            // Not connected: nothing was sent, and it is not shown as done.
            assert!(form.avatar_feedback.is_none());
        });

        // A later switch-off stays off until the next registration.
        form.update(cx, |form, cx| {
            form.settings
                .values
                .selected_profile_mut()
                .unwrap()
                .user_avatars = false;
            form.avatar_quick_open = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(form.read_with(cx, |form, _| {
            !form
                .settings
                .values
                .profile(&selected)
                .unwrap()
                .user_avatars
        }));
        form.update(cx, |form, cx| form.register_avatar(&selected, URL, cx));
        assert!(form.read_with(cx, |form, _| {
            form.settings
                .values
                .profile(&selected)
                .unwrap()
                .user_avatars
        }));
    }

    #[gpui::test]
    fn a_bad_url_is_reported_and_nothing_is_registered(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, two_servers());
        let selected = form.read_with(cx, |form, _| form.settings.values.selected_server.clone());
        let before = form.read_with(cx, |form, _| form.settings.values.clone());
        form.update(cx, |form, cx| form.register_avatar(&selected, "nope", cx));
        form.read_with(cx, |form, _| {
            assert!(form.avatar_feedback.is_some());
            assert_eq!(form.settings.values, before);
        });
    }

    #[test]
    fn the_icon_shows_the_default_unless_a_registered_image_is_ready() {
        use crate::avatars::Shown;
        // Nothing registered: the default, and no lookup is made.
        assert!(icon_content("", || panic!("looked up")).is_none());
        // Registered and ready: that image.
        let ready = Arc::new(gpui::RenderImage::new(Vec::new()));
        let shown = icon_content(URL, || Shown::Image(ready.clone())).unwrap();
        assert!(Arc::ptr_eq(&shown, &ready));
        // Loading or failed: the default again.
        assert!(icon_content(URL, || Shown::Pending).is_none());
        assert!(icon_content(URL, || Shown::None).is_none());
    }

    #[gpui::test]
    fn the_registered_icon_shows_with_chat_avatars_off_and_keeps_one_image(
        cx: &mut TestAppContext,
    ) {
        let mut settings = two_servers();
        settings.servers[0].avatar_url = URL.into();
        let (form, cx) = open_with(cx, settings, Some(Arc::new(PngFetcher)));
        form.update(cx, |form, cx| {
            form.avatar_quick_open = true;
            cx.notify();
        });
        crate::support::scroll_settings_to(cx, "avatar-quick-toggle");
        let wait_for_icon = |cx: &mut VisualTestContext| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                cx.run_until_parked();
                if form.read_with(cx, |form, _| form.icon_image.is_some()) {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "registered avatar fetch did not render in the settings window"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        wait_for_icon(cx);
        let owner = form.read_with(cx, |form, _| form.owner);
        let (chat_on, icon_on) = owner
            .read_with(cx, |chat, _| {
                (chat.avatars.enabled(), chat.avatars.icon_wanted())
            })
            .unwrap();
        assert!(!chat_on && icon_on, "the chat setting must stay off");
        let first = form.read_with(cx, |form, _| form.icon_image.clone().unwrap());
        // Fetching it again replaces the image; the window frees the old
        // texture and keeps only the new one.
        for _ in 0..3 {
            let previous = form.read_with(cx, |form, _| form.icon_image.clone().unwrap());
            owner
                .update(cx, |chat, _, cx| {
                    chat.avatars.refresh(URL);
                    cx.notify();
                })
                .unwrap();
            form.update(cx, |_, cx| cx.notify());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                cx.run_until_parked();
                let now = form.read_with(cx, |form, _| form.icon_image.clone());
                if now.is_some_and(|now| !Arc::ptr_eq(&now, &previous)) {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "refreshed avatar fetch did not render in the settings window"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            cx.run_until_parked();
            form.read_with(cx, |form, _| {
                let now = form.icon_image.clone().unwrap();
                assert!(!Arc::ptr_eq(&now, &previous), "not fetched again");
                assert!(form.icon_retired.is_empty(), "replaced image not freed");
            });
        }
        assert!(!Arc::ptr_eq(
            &first,
            &form.read_with(cx, |form, _| form.icon_image.clone().unwrap())
        ));
    }

    #[gpui::test]
    fn the_default_icon_follows_the_nick_field_and_a_drop_on_it_starts_the_flow(
        cx: &mut TestAppContext,
    ) {
        let (form, cx) = open(cx, two_servers());
        form.update(cx, |form, cx| {
            form.avatar_quick_open = true;
            cx.notify();
        });
        crate::support::scroll_settings_to(cx, "avatar-quick-toggle");
        cx.run_until_parked();
        let nick = form.read_with(cx, |form, _| form.settings.nickname.clone());
        let state = |form: &SettingsWindow, cx: &gpui::App| {
            (
                form.owner.read(cx).unwrap().avatars.rows.defaults_made(),
                form.settings.values.clone(),
            )
        };
        let before = form.read_with(cx, state);
        // A different nick (unsaved) draws a different default avatar.
        nick.update(cx, |field, cx| field.set_text("zzz-another-nick", cx));
        cx.run_until_parked();
        let after = form.read_with(cx, state);
        assert!(after.0 > before.0, "no new default avatar was drawn");
        assert_eq!(after.1, before.1, "drawing the icon changed a setting");

        // Dropping an image on the icon starts the same flow as choosing
        // one; with no upload service set up it says so.
        let dir = std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../target/tmp/avatar-drop"
        ));
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("a.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([9, 9, 9, 255]))
            .save(&path)
            .unwrap();
        let at = cx.debug_bounds("avatar-quick-icon").unwrap().center();
        let paths = gpui::ExternalPaths(
            std::iter::once(path.canonicalize().unwrap()).collect(),
            None,
        );
        cx.simulate_event(gpui::FileDropEvent::Entered {
            position: at,
            paths,
        });
        cx.simulate_event(gpui::FileDropEvent::Submit { position: at });
        for _ in 0..40 {
            cx.run_until_parked();
            if form.read_with(cx, |form, _| form.avatar_setup_link) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(form.read_with(cx, |form, _| form.avatar_setup_link));
    }

    #[gpui::test]
    fn the_way_back_from_the_upload_tab_lasts_until_the_connection_tab(cx: &mut TestAppContext) {
        let (form, cx) = open(cx, two_servers());
        let selected = form.read_with(cx, |form, _| form.settings.values.selected_server.clone());
        form.update(cx, |form, cx| {
            form.avatar_return = Some(selected.clone());
            form.show_tab(SettingsTab::ImageUpload, cx);
        });
        assert_eq!(
            form.read_with(cx, |form, _| form.avatar_return.clone()),
            Some(selected)
        );
        form.update(cx, |form, cx| form.show_tab(SettingsTab::Connection, cx));
        assert_eq!(
            form.read_with(cx, |form, _| form.avatar_return.clone()),
            None
        );
    }
}
