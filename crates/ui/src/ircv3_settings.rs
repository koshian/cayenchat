// SPDX-License-Identifier: GPL-3.0-only
//! Settings tab for opt-in IRCv3 features, chosen per server.
//!
//! This tab is the current home of IRCv3 preferences that need an explicit
//! opt-in. Each feature is one [`Ircv3Feature`] row reading and writing its
//! own field of [`Ircv3Preferences`]; moving a feature to another tab, or
//! enabling it by default, changes only its row or storage default and never
//! the protocol code.

use crate::{file_dialog, localization::Key};
use std::{path::PathBuf, sync::Arc};

use cayenchat_app::{
    ConnectionStatus,
    attachments::{Completion, Offer, UploadFailure, UploaderReadiness},
    own_avatar::{Action, Blocked, Confirmed, Failure, Outcome, OwnAvatar},
};
use cayenchat_irc_core::{AvatarRequestFailure, MAX_PUBLISHED_AVATAR_BYTES, publishable_avatar};
use cayenchat_media::policy::{PublishProblem, publishable_avatar_url};
use cayenchat_model::NetworkId;
use cayenchat_model::attachment::{Attachment, AttachmentError, AttachmentSource};
use cayenchat_storage::{Ircv3Preferences, ServerProfile, Settings, TextEncoding};
use cayenchat_upload::ExternalUploader;
use gpui::{prelude::*, *};
use gpui_component::setting::{SettingField, SettingItem, SettingPage};

use crate::os_text::WindowOsText;

use crate::{
    ChatWindow, SettingsTab, SettingsWindow,
    image_upload::{
        acceptable_attachment, clipboard_attachment, configured_uploader, read_in_background,
        upload_failure_text, upload_in_background,
    },
    input,
    session::PeerAvatarConnection,
    settings_items::TEXT_FIELD_WIDTH,
    settings_kit::{EnglishSearch as _, Group, element_item, field_item, group, page},
    settings_theme::{self, switch_field},
    tooltip::TextTooltip,
};

/// Server descriptions shown with a rejection are cut to this many
/// characters.
const MAX_SHOWN_DESCRIPTION: usize = 200;

/// One opt-in preference as the settings window shows it.
pub(crate) struct Ircv3Feature {
    pub label_key: Key,
    pub hint_key: Key,
    pub get: fn(&Ircv3Preferences) -> bool,
    pub toggle: fn(&mut Ircv3Preferences),
    /// A warning shown under the row while it is on but cannot work yet,
    /// such as a missing prerequisite. Prerequisites are never switched on
    /// implicitly.
    pub warning: fn(&Ircv3Preferences) -> Option<Key>,
}

/// Features shown on the IRCv3 tab, in display order.
pub(crate) const IRCV3_FEATURES: [Ircv3Feature; 7] = [
    Ircv3Feature {
        label_key: Key::Ircv3ServerTime,
        hint_key: Key::Ircv3ServerTimeHint,
        get: |preferences| preferences.server_time,
        toggle: |preferences| preferences.server_time = !preferences.server_time,
        warning: |_| None,
    },
    Ircv3Feature {
        label_key: Key::Ircv3MessageTags,
        hint_key: Key::Ircv3MessageTagsHint,
        get: |preferences| preferences.message_tags,
        toggle: |preferences| preferences.message_tags = !preferences.message_tags,
        warning: |_| None,
    },
    Ircv3Feature {
        label_key: Key::Ircv3Batch,
        hint_key: Key::Ircv3BatchHint,
        get: |preferences| preferences.batch,
        toggle: |preferences| preferences.batch = !preferences.batch,
        warning: |_| None,
    },
    Ircv3Feature {
        label_key: Key::Ircv3Chathistory,
        hint_key: Key::Ircv3ChathistoryHint,
        get: |preferences| preferences.chathistory,
        toggle: |preferences| preferences.chathistory = !preferences.chathistory,
        warning: |_| None,
    },
    Ircv3Feature {
        label_key: Key::Ircv3ConfirmedSending,
        hint_key: Key::Ircv3ConfirmedSendingHint,
        get: |preferences| preferences.confirmed_sending,
        toggle: |preferences| preferences.confirmed_sending = !preferences.confirmed_sending,
        warning: |_| None,
    },
    Ircv3Feature {
        label_key: Key::Ircv3Accounts,
        hint_key: Key::Ircv3AccountsHint,
        get: |preferences| preferences.accounts,
        toggle: |preferences| preferences.accounts = !preferences.accounts,
        warning: |_| None,
    },
    Ircv3Feature {
        label_key: Key::Ircv3PeerAvatars,
        hint_key: Key::Ircv3PeerAvatarsHint,
        get: |preferences| preferences.peer_avatars,
        toggle: |preferences| preferences.peer_avatars = !preferences.peer_avatars,
        warning: |_| None,
    },
];

/// Toggles one feature of `profile`. Turning peer avatars off also stops
/// sharing, so turning them on again shares nothing until the user chooses
/// to.
pub(crate) fn toggle_feature(profile: &mut ServerProfile, toggle: fn(&mut Ircv3Preferences)) {
    toggle(&mut profile.ircv3);
    if !profile.ircv3.peer_avatars {
        profile.peer_avatar_url.clear();
    }
}

impl SettingsWindow {
    /// The IRCv3 tab as Kit groups (#622): which server is configured, the
    /// features of that server and our own avatar on it. Each row has a name
    /// and a one-sentence description; the switches and the dropdown are the
    /// Kit's, and what it has no part for (the URL field, the buttons) sits
    /// in a Kit row through `SettingField::render`.
    pub(crate) fn ircv3_page(
        &mut self,
        title: String,
        this: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> SettingPage {
        // A changed icon stops sharing the old one at once.
        if self.tab == SettingsTab::Ircv3 {
            let draft = self.settings.avatar_url.read(cx).text().trim().to_owned();
            if let Some(profile) = self.settings.values.selected_profile_mut() {
                stop_sharing_if_avatar_differs(profile, &draft);
            }
        }
        let profile = self.settings.values.selected_profile().cloned();
        let mut groups = vec![group(
            self.i18n.text(Key::GroupIrcv3Server),
            Some(self.i18n.text(Key::Ircv3Intro)),
            self.ircv3_server_items(profile.as_ref(), this),
        )];
        if let Some(profile) = &profile {
            groups.push(group(
                self.i18n.text(Key::GroupIrcv3Features),
                None,
                self.ircv3_feature_items(profile, this),
            ));
            groups.push(group(
                self.i18n.text(Key::GroupIrcv3Avatar),
                None,
                self.own_avatar_items(profile, this, cx),
            ));
            groups.push(Group::untitled(self.ircv3_footer(this)));
        }
        page(title, groups, cx)
    }

    /// Which server's settings the page shows, and a way to pick another.
    fn ircv3_server_items(
        &self,
        profile: Option<&ServerProfile>,
        this: &WeakEntity<Self>,
    ) -> Vec<SettingItem> {
        let Some(profile) = profile else {
            return vec![self.note_item(this, Key::Ircv3NoServer, false)];
        };
        let i18n = &self.i18n;
        // A server being added is left only by Save or Cancel, so it is the
        // only choice meanwhile (D097).
        let adding = self.new_server().is_some();
        let mut options: Vec<(SharedString, SharedString)> = self
            .settings
            .values
            .ordered_servers()
            .filter(|server| !adding || server.id == profile.id)
            .map(|server| {
                (
                    SharedString::from(server.id.clone()),
                    SharedString::from(server_label(server, i18n)),
                )
            })
            .collect();
        if !options.iter().any(|(id, _)| id.as_ref() == profile.id) {
            options.push((
                profile.id.clone().into(),
                server_label(profile, i18n).into(),
            ));
        }
        let current = SharedString::from(profile.id.clone());
        let target = this.clone();
        vec![
            SettingItem::new(
                i18n.text(Key::Ircv3Server),
                SettingField::scrollable_dropdown(
                    options,
                    move |_| current.clone(),
                    move |value, cx| {
                        let _ =
                            target.update(cx, |this, cx| this.select_server(value.to_string(), cx));
                    },
                ),
            )
            .english(&[
                &i18n.text(Key::Ircv3Server),
                &i18n.text(Key::Ircv3ServerDesc),
            ])
            .description(i18n.text(Key::Ircv3ServerDesc)),
        ]
    }

    /// One Kit switch for each opt-in feature, then the notes about them.
    fn ircv3_feature_items(
        &self,
        profile: &ServerProfile,
        this: &WeakEntity<Self>,
    ) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        let mut items = Vec::new();
        for feature in &IRCV3_FEATURES {
            let (toggle, on) = (feature.toggle, (feature.get)(&profile.ircv3));
            let target = this.clone();
            items.push(
                SettingItem::new(
                    i18n.text(feature.label_key),
                    switch_field(i18n.text(feature.label_key), on, move |_, cx| {
                        let _ = target.update(cx, |this, cx| {
                            if let Some(profile) = this.settings.values.selected_profile_mut() {
                                toggle_feature(profile, toggle);
                                cx.notify();
                            }
                        });
                    }),
                )
                .english(&[&i18n.text(feature.label_key), &i18n.text(feature.hint_key)])
                .description(i18n.text(feature.hint_key)),
            );
            if let Some(key) = (feature.warning)(&profile.ircv3) {
                items.push(self.note_item(this, key, true));
            }
        }
        // Notes about the options above stay with them.
        if profile.encoding != TextEncoding::Utf8 {
            let encoding = [("encoding", profile.encoding.label())];
            items.push(self.note_text_item(
                this,
                i18n.format(Key::Ircv3LegacyEncoding, &encoding),
                true,
            ));
        }
        items.push(self.note_item(this, Key::Ircv3NextConnection, false));
        items
    }

    /// Our own avatar on the shown server: the URL field, "Choose Image…"
    /// (and dropping) when an image host is set up, "Send to IRC Server" /
    /// "Remove from IRC Server" when they would change something on the
    /// connected server, and sharing with peers when that is on.
    fn own_avatar_items(
        &self,
        profile: &ServerProfile,
        this: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        let status = self
            .owner
            .read(cx)
            .map(|chat| chat.own_avatar_status(&profile.id, cx))
            .unwrap_or_default();
        let draft = self.settings.avatar_url.read(cx).text().trim().to_owned();
        let sent = match &status.confirmed {
            Confirmed::Set(url) => Some(url.as_str()),
            _ => None,
        };
        let can_send = status.can_request && !draft.is_empty() && sent != Some(draft.as_str());
        let can_remove = status.can_request && sent.is_some();
        let provider = self
            .settings
            .values
            .image_upload
            .provider
            .as_deref()
            .and_then(cayenchat_upload::provider)
            .map(|provider| provider.name);
        let accepts_drop = provider.is_some();
        let input = self.settings.avatar_url.clone();
        let mut items = vec![field_item(
            this,
            i18n.text(Key::Ircv3AvatarUrl),
            i18n.text(Key::Ircv3AvatarUrlDesc),
            move |_, _, cx| {
                avatar_drop_target(
                    div().w(px(TEXT_FIELD_WIDTH)).child(input.clone()),
                    accepts_drop,
                    cx,
                )
            },
        )];
        if shows_avatar_image_row(provider.is_some(), self.avatar_upload.uploading().is_some()) {
            items.push(field_item(
                this,
                i18n.text(Key::Ircv3AvatarImage),
                i18n.text(Key::Ircv3AvatarImageDesc),
                |this, _, cx| {
                    let uploading = this.avatar_upload.uploading().map(str::to_owned);
                    let button = |id: &'static str, key: Key| {
                        settings_theme::button(id, false, cx).child(this.i18n.text(key))
                    };
                    let row = div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .when(uploading.is_none(), |row| {
                            row.child(
                                button("ircv3-avatar-choose", Key::Ircv3AvatarChoose).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.choose_avatar_image(window, cx)
                                    }),
                                ),
                            )
                        })
                        .when_some(uploading, |row, provider| {
                            row.child(this.i18n.ircv3_avatar_uploading(&provider))
                                .child(button("ircv3-avatar-upload-cancel", Key::Cancel).on_click(
                                    cx.listener(|this, _, _, cx| this.cancel_avatar_upload(cx)),
                                ))
                        });
                    avatar_drop_target(row, true, cx)
                },
            ));
        }
        if can_send || can_remove {
            items.push(field_item(
                this,
                i18n.text(Key::Ircv3AvatarServer),
                i18n.text(Key::Ircv3AvatarServerDesc),
                move |this, _, cx| {
                    let warning = settings_theme::palette(cx).warning;
                    // Sending exposes the URL to the whole network.
                    let exposure: SharedString = this.i18n.text(Key::Ircv3AvatarExposure).into();
                    let button = |id: &'static str, key: Key, primary: bool| {
                        settings_theme::button(id, primary, cx).child(this.i18n.text(key))
                    };
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .when(can_send, |row| {
                            row.child(
                                button("ircv3-avatar-publish", Key::Ircv3AvatarPublish, true)
                                    .tooltip(move |_, cx| {
                                        let text = exposure.clone();
                                        cx.new(|_| TextTooltip(text)).into()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.request_own_avatar(Action::Publish, cx)
                                    })),
                            )
                        })
                        // Removal is in the warning color and asks first.
                        .when(can_remove, |row| {
                            row.child(
                                button("ircv3-avatar-remove", Key::Ircv3AvatarRemove, false)
                                    .text_color(warning)
                                    .border_color(warning)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_avatar_removal(window, cx)
                                    })),
                            )
                        })
                        .into_any_element()
                },
            ));
        }
        // Only what needs attention: a request in progress or a failure.
        if status.unsupported {
            items.push(self.note_item(this, Key::Ircv3AvatarUnsupported, false));
        }
        if let Some((text, failed)) = status
            .outcome
            .as_ref()
            .filter(|outcome| !matches!(outcome, Outcome::Published(_) | Outcome::Removed))
            .map(|outcome| outcome_text(i18n, outcome))
        {
            items.push(self.note_text_item(this, text, failed));
        }
        if profile.ircv3.peer_avatars {
            items.extend(self.peer_sharing_items(profile, &draft, &status, this));
        }
        if let Some(feedback) = &self.avatar_feedback {
            items.push(self.note_text_item(this, feedback_line(feedback), true));
        }
        if self.avatar_opening {
            items.push(self.note_item(this, Key::Ircv3AvatarEditLoading, false));
        }
        if let (Some(name), true) = (provider, self.avatar_editor.is_some()) {
            items.push(element_item(this, move |this, _, cx| {
                this.render_avatar_editor(name, false, cx)
                    .map(IntoElement::into_any_element)
                    .unwrap_or_else(|| div().into_any_element())
            }));
        }
        items
    }

    /// Sharing with other clients through CTCP AVATAR, separate from the
    /// server: "Share with Peers" when the draft differs from the shared URL,
    /// "Stop Sharing", which URL is shared, and a note when the realname
    /// mark of the current connection no longer matches.
    fn peer_sharing_items(
        &self,
        profile: &ServerProfile,
        draft: &str,
        status: &OwnAvatarStatus,
        this: &WeakEntity<Self>,
    ) -> Vec<SettingItem> {
        let shared = profile.peer_avatar_url.clone();
        let can_share = !draft.is_empty() && draft != shared;
        let stoppable = !shared.is_empty();
        let mut items = Vec::new();
        if can_share || stoppable {
            items.push(field_item(
                this,
                self.i18n.text(Key::Ircv3AvatarPeers),
                self.i18n.text(Key::Ircv3AvatarPeersDesc),
                move |this, _, cx| {
                    let warning: SharedString = this.i18n.text(Key::Ircv3PeerShareExposure).into();
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .when(can_share, |row| {
                            row.child(
                                settings_theme::button("ircv3-peer-share", false, cx)
                                    .child(this.i18n.text(Key::Ircv3PeerShare))
                                    .tooltip(move |_, cx| {
                                        let text = warning.clone();
                                        cx.new(|_| TextTooltip(text)).into()
                                    })
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.share_with_peers(cx)),
                                    ),
                            )
                        })
                        .when(stoppable, |row| {
                            row.child(
                                settings_theme::button("ircv3-peer-stop", false, cx)
                                    .child(this.i18n.text(Key::Ircv3PeerStop))
                                    .on_click(cx.listener(|this, _, _, cx| this.stop_sharing(cx))),
                            )
                        })
                        .into_any_element()
                },
            ));
        }
        if stoppable {
            items.push(self.note_text_item(
                this,
                self.i18n.ircv3_peer_sharing(shared.as_str()),
                false,
            ));
        }
        if peer_reconnect_needed(status, profile) {
            items.push(self.note_item(this, Key::Ircv3PeerReconnect, false));
        }
        items
    }

    /// The status message, Save for a server not yet registered (a registered
    /// one saves as it is edited, #634) and the reset button.
    fn ircv3_footer(&self, this: &WeakEntity<Self>) -> SettingItem {
        let unsaved = !self.shown_server_registered();
        element_item(this, move |this, _, cx| {
            let theme = settings_theme::palette(cx);
            div()
                .flex()
                .flex_col()
                .gap_2()
                .when_some(this.status_message(), |d, feedback| {
                    d.child(div().text_color(theme.warning).child(feedback))
                })
                .when(unsaved, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                settings_theme::button("ircv3-save-button", false, cx)
                                    .child(this.i18n.text(Key::Save))
                                    .on_click(cx.listener(|this, _, _, cx| this.save_servers(cx))),
                            )
                            .child(
                                div()
                                    .text_color(theme.text_secondary)
                                    .child(this.i18n.text(Key::UnsavedServerChanges)),
                            ),
                    )
                })
                .child(this.reset_footer(SettingsTab::Ircv3, cx))
                .into_any_element()
        })
    }
}

/// Makes `control` take image files dropped on it when `accepts` (an image
/// host is set up): they open in the avatar editor like a chosen file.
fn avatar_drop_target(control: Div, accepts: bool, cx: &mut Context<SettingsWindow>) -> AnyElement {
    let selected = settings_theme::palette(cx).selected;
    control
        .when(accepts, |control| {
            control
                .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(selected))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.drop_avatar_image(paths.paths(), paths.keep_alive(), window, cx)
                }))
        })
        .into_any_element()
}

impl SettingsWindow {
    /// "Share with Peers": the draft, checked, becomes the shared URL. It is
    /// the only way a URL reaches other clients; editing the draft never
    /// does.
    fn share_with_peers(&mut self, cx: &mut Context<Self>) {
        self.avatar_feedback = None;
        let draft = self.settings.avatar_url.read(cx).text().trim().to_owned();
        let Some(profile) = self.settings.values.selected_profile_mut() else {
            return;
        };
        if let Err(key) = share_draft_with_peers(profile, &draft) {
            let max = MAX_PUBLISHED_AVATAR_BYTES.to_string();
            self.avatar_feedback = Some(self.i18n.format(key, &[("max", &max)]));
        }
        cx.notify();
    }

    fn stop_sharing(&mut self, cx: &mut Context<Self>) {
        self.avatar_feedback = None;
        if let Some(profile) = self.settings.values.selected_profile_mut() {
            profile.peer_avatar_url.clear();
        }
        cx.notify();
    }

    fn confirm_avatar_removal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.os_prompt(
            PromptLevel::Warning,
            &self.i18n.text(Key::Ircv3AvatarRemoveTitle),
            Some(&self.i18n.text(Key::Ircv3AvatarRemoveDetail)),
            &[
                PromptButton::ok(self.i18n.text(Key::Ircv3AvatarRemoveConfirm)),
                PromptButton::cancel(self.i18n.text(Key::Cancel)),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.request_own_avatar(Action::Remove, cx));
            }
        })
        .detach();
    }

    /// Publish or Remove, only when clicked. The draft is checked here;
    /// success is shown only once the server answers.
    pub(crate) fn request_own_avatar(&mut self, action: Action, cx: &mut Context<Self>) {
        self.avatar_feedback = None;
        let Some(profile) = self.settings.values.selected_profile().cloned() else {
            return;
        };
        let url = match action {
            Action::Remove => None,
            Action::Publish => {
                let text = self.settings.avatar_url.read(cx).text().trim().to_owned();
                let utf8 = profile.encoding == TextEncoding::Utf8;
                if let Some(key) = avatar_url_problem(&text, utf8) {
                    let max = MAX_PUBLISHED_AVATAR_BYTES.to_string();
                    self.avatar_feedback = Some(self.i18n.format(key, &[("max", &max)]));
                    cx.notify();
                    return;
                }
                Some(text)
            }
        };
        let result = self.owner.update(cx, |owner, _, cx| {
            owner.request_own_avatar(&profile.id, url, cx)
        });
        self.avatar_feedback = match result {
            Ok(Ok(())) => None,
            Ok(Err(key)) => Some(self.i18n.text(key)),
            Err(error) => Some(self.i18n.chat_closed(&error.to_string())),
        };
        cx.notify();
    }
}

/// Avatar images: uploaded through the configured image host into the
/// selected server's avatar URL draft, with the same confirmation and
/// attachment flow as chat drafts. Uploading never publishes.
impl SettingsWindow {
    /// Whether an avatar image can be taken now: any server can have one,
    /// connected, without avatar support or not.
    fn avatar_images_accepted(&self) -> bool {
        self.settings.values.selected_profile().is_some()
    }

    pub(crate) fn paste_avatar_image(
        &mut self,
        item: &gpui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Otherwise an image paste in the field does nothing, like in any
        // other text field.
        if !self.avatar_images_accepted() {
            return;
        }
        if let Some(attachment) = clipboard_attachment(item) {
            let profile = self.selected_profile_id(cx);
            self.offer_avatar_image(attachment, profile, window, cx);
        } else if let Some(files) = crate::paste_hooks::clipboard_image_file(item) {
            self.read_avatar_image(
                files.paths().to_vec(),
                files.keep_alive(),
                AttachmentSource::Clipboard,
                window,
                cx,
            );
        }
    }

    pub(crate) fn paste_avatar_image_action(
        &mut self,
        _: &input::Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.selected_profile_id(cx) else {
            return;
        };
        let read = cx.read_from_clipboard_async();
        cx.spawn_in(window, async move |this, cx| {
            let item = read.await.ok().flatten();
            let _ = this.update_in(cx, |this, window, cx| {
                if this.selected_profile_id(cx).as_deref() == Some(&profile)
                    && let Some(item) = item
                {
                    this.paste_avatar_image(&item, window, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn drop_avatar_image(
        &mut self,
        paths: &[PathBuf],
        keep: Option<Arc<PromisedFiles>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.avatar_images_accepted() {
            return;
        }
        self.read_avatar_image(paths.to_vec(), keep, AttachmentSource::Drop, window, cx);
    }

    fn selected_profile_id(&self, _: &App) -> Option<String> {
        self.settings
            .values
            .selected_profile()
            .map(|p| p.id.clone())
    }

    /// Reads the file off the UI thread, then offers it. A newer read
    /// replaces one still running. The profile is fixed now; if another one
    /// is selected when the read ends, the result is discarded.
    fn read_avatar_image(
        &mut self,
        paths: Vec<PathBuf>,
        keep: Option<Arc<PromisedFiles>>,
        source: AttachmentSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let profile = self.selected_profile_id(cx);
        let read = read_in_background(paths, keep, source, cx);
        self.avatar_file_read = Some(cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |this, window, cx| match read {
                Ok(attachment) => this.offer_avatar_image(attachment, profile, window, cx),
                Err(error) => {
                    this.avatar_feedback = Some(error.text(&this.i18n));
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn choose_avatar_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.i18n.text(Key::Ircv3AvatarChoosePrompt).into()),
            filter: Some(crate::image_upload::image_file_filter(&self.i18n)),
        };
        file_dialog::choose_paths(
            window.window_handle(),
            options,
            cx,
            |this, paths, window, cx| {
                if let Some(paths) = paths {
                    this.read_avatar_image(paths, None, AttachmentSource::Chooser, window, cx)
                }
            },
        );
    }

    /// An image for the avatar: checked, then opened in the square
    /// selection editor. Nothing leaves the computer yet.
    fn offer_avatar_image(
        &mut self,
        attachment: Result<Attachment, AttachmentError>,
        expected_profile: Option<String>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.avatar_feedback = None;
        self.avatar_setup_link = false;
        let Some(profile) = self.selected_profile_id(cx) else {
            return;
        };
        if expected_profile.as_deref() != Some(&profile) {
            return;
        }
        if self.avatar_upload.uploading().is_some() {
            self.avatar_feedback = Some(self.i18n.text(Key::UploadBusy));
            cx.notify();
            return;
        }
        let attachment = match acceptable_attachment(attachment, None, &self.i18n) {
            Ok(attachment) => attachment,
            Err(error) => {
                self.avatar_feedback = Some(error);
                cx.notify();
                return;
            }
        };
        let provider = self.settings.values.image_upload.provider.clone();
        let configured = configured_uploader(provider.as_deref(), None, &self.i18n, cx);
        cx.spawn(async move |this, cx| {
            let configured = configured.await;
            let _ = this.update(cx, |this, cx| {
                // Only for the server the image was chosen for.
                if this.selected_profile_id(cx).as_ref() == Some(&profile) {
                    this.open_checked_avatar(profile, attachment, configured, cx);
                }
            });
        })
        .detach();
    }

    /// The avatar image once the upload service's state is known.
    fn open_checked_avatar(
        &mut self,
        profile: String,
        attachment: Attachment,
        configured: Result<crate::image_upload::ConfiguredUploader, String>,
        cx: &mut Context<Self>,
    ) {
        match configured {
            Ok(crate::image_upload::ConfiguredUploader {
                readiness: UploaderReadiness::Ready { .. },
                uploader: Some(_),
                ..
            }) => {
                self.open_avatar_editor(profile, attachment.bytes.clone(), attachment.source, cx);
            }
            Ok(_) => self.warn_avatar_upload(Key::Ircv3AvatarUploadNeedsSetup, None, cx),

            Err(error) => self.avatar_feedback = Some(error),
        }
        cx.notify();
    }

    /// The editor's upload button: encode the selected square off the UI
    /// thread, then upload it (the button was the confirmation).
    pub(crate) fn upload_edited_avatar(&mut self, registers: bool, cx: &mut Context<Self>) {
        let Some(editor) = self.avatar_editor.take() else {
            return;
        };
        let (source, crop) = (editor.source(cx), editor.crop(cx));
        let (profile, kind) = (editor.profile, editor.source_kind);
        self.avatar_opening = true;
        cx.notify();
        let encoding = cx.background_spawn(async move { source.encode(crop) });
        cx.spawn(async move |this, cx| {
            let encoded = encoding.await;
            let _ = this.update(cx, |this, cx| {
                this.avatar_opening = false;
                match encoded {
                    Ok(encoded) => {
                        let attachment = Attachment::avatar(encoded.bytes, kind);
                        this.upload_avatar_attachment(profile, attachment, registers, cx);
                    }
                    Err(error) => {
                        this.avatar_feedback =
                            Some(this.i18n.text(crate::avatar_editor::open_error_key(&error)));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn upload_avatar_attachment(
        &mut self,
        profile: String,
        attachment: Result<Attachment, AttachmentError>,
        registers: bool,
        cx: &mut Context<Self>,
    ) {
        let provider = self.settings.values.image_upload.provider.clone();
        let attachment = match acceptable_attachment(attachment, None, &self.i18n) {
            Ok(attachment) => attachment,
            Err(error) => {
                self.avatar_feedback = Some(error);
                return;
            }
        };
        let configured = configured_uploader(provider.as_deref(), None, &self.i18n, cx);
        cx.spawn(async move |this, cx| {
            let configured = configured.await;
            let _ = this.update(cx, |this, cx| {
                this.offer_avatar_upload(profile, attachment, configured, registers, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The avatar upload once the upload service's state is known.
    fn offer_avatar_upload(
        &mut self,
        profile: String,
        attachment: Attachment,
        configured: Result<crate::image_upload::ConfiguredUploader, String>,
        registers: bool,
        cx: &mut Context<Self>,
    ) {
        let checked = configured.and_then(|configured| {
            let attachment =
                acceptable_attachment(Ok(attachment), configured.uploader.as_ref(), &self.i18n)?;
            Ok((attachment, configured.readiness, configured.uploader))
        });
        let (attachment, readiness, uploader) = match checked {
            Ok(checked) => checked,
            Err(error) => {
                self.avatar_feedback = Some(error);
                return;
            }
        };
        match self.avatar_upload.offer(attachment, profile, readiness) {
            // The editor's upload button, which names the host, was the
            // confirmation.
            Offer::Confirm { .. } => match uploader {
                Some(uploader) => self.start_avatar_upload(uploader, registers, cx),
                None => self.avatar_upload.decline(),
            },
            Offer::Configure | Offer::Reconnect { .. } => {
                self.warn_avatar_upload(Key::Ircv3AvatarUploadNeedsSetup, None, cx)
            }
            Offer::Busy => self.avatar_feedback = Some(self.i18n.text(Key::UploadBusy)),
        }
    }

    fn start_avatar_upload(
        &mut self,
        uploader: Arc<dyn ExternalUploader>,
        registers: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self.avatar_upload.confirm() else {
            return;
        };
        let id = job.id;
        // The editor's upload button in the quick icon section also
        // registers the icon. The intent belongs to this job: a stale
        // completion of another job never reads or clears it.
        self.avatar_upload_registers = registers.then_some(id);
        let wanted = move |this: &Self| this.avatar_upload.is_uploading(id);
        // The editor has already made the avatar its size.
        let options = Default::default();
        let to_jpeg =
            |bytes: &[u8], options| crate::heic::to_jpeg(bytes, options).map(|(jpeg, _)| jpeg);
        let upload = upload_in_background(uploader, job, options, to_jpeg, wanted, cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(result) = upload.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let completion = this.avatar_upload.finish(id, result);
                let registers = take_registration(
                    &mut this.avatar_upload_registers,
                    id,
                    matches!(completion, Completion::Ignored),
                );
                this.complete_avatar_upload(completion, registers, cx);
            });
        })
        .detach();
    }

    fn complete_avatar_upload(
        &mut self,
        completion: Completion<String>,
        registers: bool,
        cx: &mut Context<Self>,
    ) {
        match completion {
            Completion::InsertLink { target, url } => {
                match place_uploaded_avatar(&mut self.settings.values, &target, &url) {
                    Ok(shown) => {
                        if shown {
                            self.settings
                                .avatar_url
                                .update(cx, |field, cx| field.set_text(&url, cx));
                        }
                        if registers {
                            self.register_avatar(&target, &url, cx);
                            return;
                        }
                        // Uploading an image means "use it": send it to
                        // the server now, when it is connected.
                        let sent = self.owner.update(cx, |owner, _, cx| {
                            owner.request_own_avatar(&target, Some(url), cx)
                        });
                        self.avatar_feedback = match sent {
                            Ok(Ok(())) => None,
                            Ok(Err(Key::Ircv3AvatarUnavailable)) => {
                                Some(self.i18n.text(Key::Ircv3AvatarUploadedNotSent))
                            }
                            Ok(Err(key)) => Some(self.i18n.text(key)),
                            Err(error) => Some(self.i18n.chat_closed(&error.to_string())),
                        };
                    }
                    Err(key) => self.avatar_feedback = Some(self.i18n.text(key)),
                }
            }
            Completion::Failed {
                provider,
                failure: UploadFailure::Authentication,
            } => {
                self.warn_avatar_upload(Key::Ircv3AvatarUploadRejected, Some(&provider), cx);
            }
            Completion::Failed { provider, failure } => {
                let text = upload_failure_text(&provider, failure, &self.i18n);
                self.avatar_feedback = Some(text.clone());
                self.open_avatar_warning(text, cx);
            }
            Completion::Ignored => {}
        }
        cx.notify();
    }

    /// Missing or rejected upload account (`key`): shown in the section, in a
    /// dialog so it is not overlooked, and with the way to the Image Upload tab.
    fn warn_avatar_upload(&mut self, key: Key, provider: Option<&str>, cx: &mut Context<Self>) {
        self.avatar_setup_link = true;
        let text = match provider {
            Some(provider) => self.i18n.format(key, &[("provider", provider)]),
            None => self.i18n.text(key),
        };
        self.avatar_feedback = Some(text.clone());
        self.open_avatar_warning(text, cx);
    }

    /// The warning dialog of a failed avatar upload.
    fn open_avatar_warning(&self, detail: String, cx: &mut Context<Self>) {
        let handle = self.window;
        let title = self.i18n.text(Key::Ircv3AvatarUploadFailedTitle);
        let close = self.i18n.text(Key::UploadFailedClose);
        cx.spawn(async move |_, cx| {
            let _ = cx.update_window(handle, |_, window, cx| {
                drop(window.os_prompt(
                    PromptLevel::Warning,
                    &title,
                    Some(&detail),
                    &[PromptButton::cancel(close)],
                    cx,
                ));
            });
        })
        .detach();
    }

    pub(crate) fn cancel_avatar_upload(&mut self, cx: &mut Context<Self>) {
        if self.avatar_upload.cancel_upload() {
            self.avatar_upload_registers = None;
            self.avatar_feedback = Some(self.i18n.text(Key::Ircv3AvatarUploadCancelled));
        }
        cx.notify();
    }
}

/// The image row appears when an image host is set up, and also while an
/// upload runs so it can still be cancelled after the host was cleared.
fn shows_avatar_image_row(has_provider: bool, uploading: bool) -> bool {
    has_provider || uploading
}

/// Whether the finished upload `id` registers the icon. Only the job that
/// recorded the intent consumes it: the late completion of an ignored
/// (cancelled) upload leaves another job's intent alone.
fn take_registration(slot: &mut Option<u64>, id: u64, ignored: bool) -> bool {
    if ignored || *slot != Some(id) {
        return false;
    }
    *slot = None;
    true
}

/// Puts an uploaded image's URL into the avatar URL draft of `profile_id`
/// (never publishing it). Returns whether that server is the one shown, so
/// its field must show the URL too; `Err` is a localization key.
pub(crate) fn place_uploaded_avatar(
    values: &mut Settings,
    profile_id: &str,
    url: &str,
) -> Result<bool, Key> {
    if publishable_avatar_url(url).is_err() || url.len() > MAX_PUBLISHED_AVATAR_BYTES {
        return Err(Key::Ircv3AvatarUploadBadUrl);
    }
    let shown = values.selected_server == profile_id;
    let profile = values
        .servers
        .iter_mut()
        .find(|profile| profile.id == profile_id)
        .ok_or(Key::Ircv3AvatarUploadServerGone)?;
    profile.avatar_url = url.to_owned();
    stop_sharing_if_avatar_differs(profile, url);
    Ok(shown)
}

/// A server's own avatar that is not the URL shared with peers ends the
/// sharing (the old picture would otherwise stay with them); only choosing
/// "Share with Peers" again shares the new one. Returns whether it stopped.
pub(crate) fn stop_sharing_if_avatar_differs(profile: &mut ServerProfile, avatar: &str) -> bool {
    let differs = !profile.peer_avatar_url.is_empty() && profile.peer_avatar_url != avatar.trim();
    if differs {
        profile.peer_avatar_url.clear();
    }
    differs
}

/// What the IRCv3 tab shows about our own avatar on one server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct OwnAvatarStatus {
    /// Registered on the server's current connection.
    pub connected: bool,
    /// How that connection exchanges avatars with other clients.
    pub peer: PeerAvatarConnection,
    pub can_request: bool,
    /// Registered after asking for avatar metadata, which the server did
    /// not enable.
    pub unsupported: bool,
    pub waiting: bool,
    pub confirmed: Confirmed,
    pub outcome: Option<Outcome>,
}

impl ChatWindow {
    /// Applies a change to a server's own-avatar state. The caller redraws
    /// the settings window ([`ChatWindow::refresh_settings`]).
    pub(crate) fn update_own_avatar(
        &mut self,
        network: NetworkId,
        change: impl FnOnce(&mut OwnAvatar),
    ) {
        if let Some(session) = self.sessions.get_mut(&network) {
            change(&mut session.own_avatar);
        }
    }

    pub(crate) fn refresh_settings(&self, cx: &mut App) {
        if let Some(handle) = self.settings_window {
            let _ = handle.update(cx, |_, _, cx| cx.notify());
        }
    }

    pub(crate) fn own_avatar_status(&self, profile_id: &str, cx: &App) -> OwnAvatarStatus {
        let Some(network) = self.network_of_profile(profile_id) else {
            return OwnAvatarStatus::default();
        };
        let session = &self.sessions[&network];
        let connected = session.irc.is_some()
            && self.state.read(cx).status(network) == Some(&ConnectionStatus::Online);
        let own = &session.own_avatar;
        OwnAvatarStatus {
            connected,
            peer: session.peer_avatars.clone(),
            can_request: connected && own.can_request(),
            unsupported: connected && session.metadata_requested && !own.ready(),
            waiting: own.waiting(),
            confirmed: own.confirmed().clone(),
            outcome: own.outcome().cloned(),
        }
    }

    /// Sends Publish (`Some`) or Remove (`None`) on the server's current
    /// connection. `Err` is a localization key for why nothing was sent.
    pub(crate) fn request_own_avatar(
        &mut self,
        profile_id: &str,
        url: Option<String>,
        cx: &App,
    ) -> Result<(), Key> {
        let network = self
            .network_of_profile(profile_id)
            .ok_or(Key::Ircv3AvatarUnavailable)?;
        let registered = self.state.read(cx).status(network) == Some(&ConnectionStatus::Online);
        let session = self
            .sessions
            .get_mut(&network)
            .ok_or(Key::Ircv3AvatarUnavailable)?;
        let Some(connection) = session.irc.as_ref().filter(|_| registered) else {
            return Err(Key::Ircv3AvatarUnavailable);
        };
        let action = if url.is_some() {
            Action::Publish
        } else {
            Action::Remove
        };
        let request = session
            .own_avatar
            .begin(action)
            .map_err(|blocked| match blocked {
                Blocked::NotReady => Key::Ircv3AvatarUnavailable,
                Blocked::Busy => Key::Ircv3AvatarBusy,
            })?;
        if let Err(error) = connection.set_own_avatar(request, url.as_deref()) {
            session.own_avatar.failed(request, Failure::NotSent(error));
        }
        Ok(())
    }
}

/// Why `text` cannot be published, as a localization key (which may use
/// `{max}`), or `None`.
pub(crate) fn avatar_url_problem(text: &str, utf8: bool) -> Option<Key> {
    if text.is_empty() {
        return Some(Key::Ircv3AvatarEmpty);
    }
    if let Err(problem) = publishable_avatar_url(text) {
        return Some(match problem {
            PublishProblem::Invalid => Key::Ircv3AvatarInvalid,
            PublishProblem::Credentials => Key::Ircv3AvatarCredentials,
            PublishProblem::Blocked => Key::Ircv3AvatarBlocked,
        });
    }
    if text.len() > MAX_PUBLISHED_AVATAR_BYTES {
        return Some(Key::Ircv3AvatarTooLong);
    }
    if !utf8 && !text.is_ascii() {
        return Some(Key::Ircv3AvatarAsciiOnly);
    }
    publishable_avatar(text, utf8)
        .is_err()
        .then_some(Key::Ircv3AvatarInvalid)
}

/// Why `text` cannot be shared with other clients, as a localization key
/// (which may use `{max}`), or `None`: the rules for publishing, and no
/// `{size}`, which other clients would request literally.
pub(crate) fn peer_avatar_url_problem(text: &str, utf8: bool) -> Option<Key> {
    avatar_url_problem(text, utf8)
        .or_else(|| {
            text.contains(cayenchat_media::policy::AVATAR_SIZE_PLACEHOLDER)
                .then_some(Key::Ircv3PeerSizePlaceholder)
        })
        // The connection refuses anything else, so it is never saved.
        .or_else(|| {
            cayenchat_irc_core::shareable_avatar(text, utf8)
                .is_err()
                .then_some(Key::Ircv3AvatarInvalid)
        })
}

/// Whether the connected server's realname mark (or peer exchange itself)
/// no longer matches the settings, so a reconnect is needed to apply them.
pub(crate) fn peer_reconnect_needed(status: &OwnAvatarStatus, profile: &ServerProfile) -> bool {
    let shared = crate::shared_peer_avatar(profile).is_some();
    status.connected
        && (status.peer.enabled != profile.ircv3.peer_avatars || status.peer.advertised != shared)
}

/// Makes `draft` the URL `profile` shares with other clients. `Err` is a
/// localization key.
pub(crate) fn share_draft_with_peers(profile: &mut ServerProfile, draft: &str) -> Result<(), Key> {
    let utf8 = profile.encoding == TextEncoding::Utf8;
    if let Some(key) = peer_avatar_url_problem(draft, utf8) {
        return Err(key);
    }
    profile.peer_avatar_url = draft.to_owned();
    Ok(())
}

pub(crate) fn own_avatar_failure(failure: AvatarRequestFailure) -> Failure {
    match failure {
        AvatarRequestFailure::Unavailable => Failure::Unavailable,
        AvatarRequestFailure::Busy => Failure::Busy,
        AvatarRequestFailure::Rejected { code, description } => Failure::Rejected {
            code,
            description: description.chars().take(MAX_SHOWN_DESCRIPTION).collect(),
        },
        AvatarRequestFailure::RateLimited { retry_after } => Failure::RateLimited { retry_after },
        AvatarRequestFailure::NoReply => Failure::NoReply,
        AvatarRequestFailure::CapabilityLost => Failure::CapabilityLost,
    }
}

/// A line of settings feedback that may carry text from a server or an upload
/// service, made safe where it is drawn: controls (including line breaks)
/// become spaces and bidirectional controls are neutralized.
pub(crate) fn feedback_line(text: &str) -> String {
    cayenchat_model::display::shown_line(text, None)
}

/// The line describing `outcome`, and whether it is a failure.
pub(crate) fn outcome_text(
    i18n: &crate::localization::Localizer,
    outcome: &Outcome,
) -> (String, bool) {
    match outcome {
        Outcome::Waiting(Action::Publish) => (i18n.text(Key::Ircv3AvatarWaitingPublish), false),
        Outcome::Waiting(Action::Remove) => (i18n.text(Key::Ircv3AvatarWaitingRemove), false),
        Outcome::Published(url) => (i18n.ircv3_avatar_published(url), false),
        Outcome::Removed => (i18n.text(Key::Ircv3AvatarRemoved), false),
        Outcome::Failed(_, failure) => {
            let text = match failure {
                Failure::Unavailable => i18n.text(Key::Ircv3AvatarUnavailable),
                Failure::Busy => i18n.text(Key::Ircv3AvatarBusy),
                Failure::Rejected { code, description } => {
                    i18n.ircv3_avatar_rejected(code, description)
                }
                Failure::RateLimited {
                    retry_after: Some(seconds),
                } => i18n.ircv3_avatar_rate_limited(&seconds.to_string()),
                Failure::RateLimited { retry_after: None } => {
                    i18n.text(Key::Ircv3AvatarRateLimitedLater)
                }
                Failure::NoReply => i18n.text(Key::Ircv3AvatarNoReply),
                Failure::CapabilityLost => i18n.text(Key::Ircv3AvatarCapabilityLost),
                Failure::ConnectionLost => i18n.text(Key::Ircv3AvatarConnectionLost),
                Failure::NotSent(error) => i18n.ircv3_avatar_not_sent(error),
            };
            (feedback_line(&text), true)
        }
    }
}

/// The display name when there is one, else `host:port`.
pub(crate) fn server_label(
    profile: &ServerProfile,
    i18n: &crate::localization::Localizer,
) -> String {
    let label = if !profile.display_name.is_empty() {
        profile.display_name.clone()
    } else if profile.host.is_empty() {
        i18n.text(Key::NewServer)
    } else {
        format!("{}:{}", profile.host, profile.port)
    };
    cayenchat_model::display::neutralize_bidi(&label).into_owned()
}

#[cfg(test)]
mod tests {
    use crate::localization::Key;
    #[test]
    fn image_row_stays_while_uploading_without_a_host() {
        assert!(super::shows_avatar_image_row(true, false));
        assert!(super::shows_avatar_image_row(false, true));
        assert!(!super::shows_avatar_image_row(false, false));
    }

    use super::{
        IRCV3_FEATURES, OwnAvatarStatus, avatar_url_problem, peer_avatar_url_problem,
        peer_reconnect_needed, place_uploaded_avatar, share_draft_with_peers,
        stop_sharing_if_avatar_differs, toggle_feature,
    };
    use crate::session::PeerAvatarConnection;
    use cayenchat_storage::{Ircv3Preferences, Language, ServerProfile, Settings};

    #[test]
    fn rejected_outcome_shows_no_bidi_or_control_characters() {
        use cayenchat_app::own_avatar::{Action, Failure, Outcome};
        let i18n = crate::localization::Localizer::new(Language::System);
        let spoofed = |code: &str, description: &str| {
            let outcome = Outcome::Failed(
                Action::Publish,
                Failure::Rejected {
                    code: code.into(),
                    description: description.into(),
                },
            );
            super::outcome_text(&i18n, &outcome)
        };
        let (text, failed) = spoofed("BAD\u{202E}", "no\u{2066}pe\x07\r\nx");
        assert!(failed);
        assert!(
            !text
                .chars()
                .any(|ch| ch.is_control() || cayenchat_model::display::is_bidi_control(ch)),
            "{text:?}"
        );
        assert!(text.contains("no\u{200B}pe"));
        let (plain, _) = spoofed("INVALID", "Too large");
        assert!(plain.contains("INVALID") && plain.contains("Too large"));
    }

    #[test]
    fn server_label_prefers_the_display_name_over_host_and_port() {
        let i18n = crate::localization::Localizer::new(Language::System);
        let mut profile = ServerProfile {
            host: "tiarra.example".into(),
            port: 6667,
            ..Default::default()
        };
        assert_eq!(super::server_label(&profile, &i18n), "tiarra.example:6667");
        profile.display_name = "Tiarra".into();
        assert_eq!(super::server_label(&profile, &i18n), "Tiarra");
    }

    #[test]
    fn server_label_neutralizes_bidi_controls_in_display_names_and_hosts() {
        let i18n = crate::localization::Localizer::new(Language::System);
        let mut profile = ServerProfile {
            host: "irc\u{202e}.evil.example".into(),
            port: 6667,
            ..Default::default()
        };
        assert_eq!(
            super::server_label(&profile, &i18n),
            "irc\u{200b}.evil.example:6667"
        );

        profile.display_name = "日本語\u{202e} Network".into();
        assert_eq!(
            super::server_label(&profile, &i18n),
            "日本語\u{200b} Network"
        );
    }

    #[test]
    fn peers_get_only_a_url_shared_explicitly_while_the_option_is_on() {
        let mut settings = Settings::default();
        let id = settings.add_server("irc.example.org").id.clone();
        let peer = IRCV3_FEATURES
            .iter()
            .find(|feature| feature.label_key == Key::Ircv3PeerAvatars)
            .unwrap();
        let profile = settings.servers.iter_mut().find(|p| p.id == id).unwrap();
        // Off by default; a draft alone shares nothing.
        profile.avatar_url = "https://example.com/me.png".into();
        assert_eq!(crate::shared_peer_avatar(profile), None);
        toggle_feature(profile, peer.toggle);
        assert!(profile.ircv3.peer_avatars);
        assert_eq!(crate::shared_peer_avatar(profile), None, "not shared yet");
        // Share with Peers takes the draft.
        assert_eq!(
            share_draft_with_peers(profile, "https://example.com/me.png"),
            Ok(())
        );
        assert_eq!(
            crate::shared_peer_avatar(profile).as_deref(),
            Some("https://example.com/me.png")
        );
        // The same icon keeps sharing; a different one stops it, and
        // sharing the new one is up to the user.
        assert!(!stop_sharing_if_avatar_differs(
            profile,
            "https://example.com/me.png"
        ));
        assert!(stop_sharing_if_avatar_differs(
            profile,
            "https://example.com/other.png"
        ));
        assert_eq!(crate::shared_peer_avatar(profile), None);
        assert!(!stop_sharing_if_avatar_differs(profile, "anything"));
        share_draft_with_peers(profile, "https://example.com/me.png").unwrap();
        // An uploaded image is a different icon too.
        settings.selected_server = id.clone();
        place_uploaded_avatar(&mut settings, &id, "https://i.ibb.co/x/new.png").unwrap();
        let profile = settings.servers.iter_mut().find(|p| p.id == id).unwrap();
        assert!(profile.peer_avatar_url.is_empty());
        assert_eq!(profile.avatar_url, "https://i.ibb.co/x/new.png");
        share_draft_with_peers(profile, "https://example.com/me.png").unwrap();
        // Unacceptable drafts are refused and keep the shared URL.
        for (draft, key) in [
            ("", Key::Ircv3AvatarEmpty),
            ("avatar.png", Key::Ircv3AvatarInvalid),
            (
                "https://example.com/{size}.png",
                Key::Ircv3PeerSizePlaceholder,
            ),
            (
                "https://me:pw@example.com/a.png",
                Key::Ircv3AvatarCredentials,
            ),
            ("http://192.168.1.2/a.png", Key::Ircv3AvatarBlocked),
        ] {
            assert_eq!(share_draft_with_peers(profile, draft), Err(key), "{draft}");
        }
        assert_eq!(profile.peer_avatar_url, "https://example.com/me.png");
        // A saved value that is no longer acceptable is not shared.
        profile.peer_avatar_url = "https://localhost/a.png".into();
        assert_eq!(crate::shared_peer_avatar(profile), None);
        profile.peer_avatar_url = "https://example.com/me.png".into();
        // Turning the option off stops sharing for good: turning it on
        // again shares nothing until chosen again.
        toggle_feature(profile, peer.toggle);
        assert!(profile.peer_avatar_url.is_empty());
        toggle_feature(profile, peer.toggle);
        assert_eq!(crate::shared_peer_avatar(profile), None);
        // Other options leave sharing alone.
        share_draft_with_peers(profile, "https://example.com/me.png").unwrap();
        toggle_feature(profile, IRCV3_FEATURES[0].toggle);
        assert_eq!(profile.peer_avatar_url, "https://example.com/me.png");
        assert_eq!(
            peer_avatar_url_problem("https://example.com/me.png", true),
            None
        );
    }

    #[test]
    fn a_stale_completion_keeps_another_uploads_registration() {
        // Upload 1 was cancelled, upload 2 (quick section) is running.
        let mut slot = Some(2);
        assert!(!super::take_registration(&mut slot, 1, true));
        assert!(!super::take_registration(&mut slot, 1, false));
        assert_eq!(slot, Some(2));
        assert!(super::take_registration(&mut slot, 2, false));
        assert_eq!(slot, None);
        // An upload started from the IRCv3 tab never registers.
        assert!(!super::take_registration(&mut slot, 3, false));
    }

    #[test]
    fn a_reconnect_is_asked_for_when_the_realname_mark_would_change() {
        let mut settings = Settings::default();
        let profile = settings.add_server("irc.example.org");
        let connected = |enabled: bool, advertised: bool| OwnAvatarStatus {
            connected: true,
            peer: PeerAvatarConnection {
                enabled,
                advertised,
                answering: None,
            },
            ..OwnAvatarStatus::default()
        };
        // Disconnected: nothing to reconnect.
        profile.ircv3.peer_avatars = true;
        assert!(!peer_reconnect_needed(&OwnAvatarStatus::default(), profile));
        // Connected without the option, then turned on.
        assert!(peer_reconnect_needed(&connected(false, false), profile));
        assert!(!peer_reconnect_needed(&connected(true, false), profile));
        // Shared after connecting: the mark is missing until reconnecting.
        profile.peer_avatar_url = "https://example.com/me.png".into();
        assert!(peer_reconnect_needed(&connected(true, false), profile));
        assert!(!peer_reconnect_needed(&connected(true, true), profile));
        // Stopped: the mark stays until reconnecting.
        profile.peer_avatar_url.clear();
        assert!(peer_reconnect_needed(&connected(true, true), profile));
        // ISO-2022-JP carries the invisible mark, so it is the same.
        profile.peer_avatar_url = "https://example.com/me.png".into();
        profile.encoding = cayenchat_storage::TextEncoding::Iso2022Jp;
        assert!(peer_reconnect_needed(&connected(true, false), profile));
        assert!(!peer_reconnect_needed(&connected(true, true), profile));
    }

    #[test]
    fn uploaded_images_fill_the_draft_of_the_server_they_were_for() {
        let mut settings = Settings::default();
        let first = settings.add_server("irc.one.example").id.clone();
        let second = settings.add_server("irc.two.example").id.clone();
        settings.selected_server = first.clone();
        let url = "https://i.ibb.co/abc/me.png";
        // The shown server: its field must show the URL too.
        assert_eq!(place_uploaded_avatar(&mut settings, &first, url), Ok(true));
        // The user switched servers while uploading: the draft of the
        // server the image was for changes, the shown one does not.
        assert_eq!(
            place_uploaded_avatar(&mut settings, &second, "https://i.ibb.co/x/b.png"),
            Ok(false)
        );
        assert_eq!(settings.servers[0].avatar_url, url);
        assert_eq!(settings.servers[1].avatar_url, "https://i.ibb.co/x/b.png");
        // Removed meanwhile, or a URL we would refuse to publish.
        assert_eq!(
            place_uploaded_avatar(&mut settings, "gone", url),
            Err(Key::Ircv3AvatarUploadServerGone)
        );
        for bad in [
            "http://localhost/a.png".to_owned(),
            "https://i.ibb.co/a.png?token=x".to_owned(),
            format!("https://i.ibb.co/{}.png", "a".repeat(400)),
        ] {
            assert_eq!(
                place_uploaded_avatar(&mut settings, &first, &bad),
                Err(Key::Ircv3AvatarUploadBadUrl),
                "{bad}"
            );
        }
        assert_eq!(settings.servers[0].avatar_url, url, "unchanged");
        // Only the draft changes: nothing about publishing is stored.
    }

    #[test]
    fn avatar_upload_texts_exist_in_both_languages() {
        let catalogs = [
            include_str!("../../../locales/en.json"),
            include_str!("../../../locales/ja.json"),
        ];
        for key in [
            Key::Ircv3AvatarChoose,
            Key::Ircv3AvatarChoosePrompt,
            Key::Ircv3AvatarEditLoading,
            Key::Ircv3AvatarEditResult,
            Key::Ircv3AvatarEditReset,
            Key::Ircv3AvatarEditUpload,
            Key::Ircv3AvatarEditUnsupported,
            Key::Ircv3AvatarEditTooLarge,
            Key::Ircv3AvatarEditUnreadable,
            Key::Ircv3AvatarUploading,
            Key::Ircv3AvatarUploadedNotSent,
            Key::Ircv3AvatarUploadBadUrl,
            Key::Ircv3AvatarUploadServerGone,
            Key::Ircv3AvatarUploadNeedsSetup,
            Key::Ircv3AvatarUploadRejected,
            Key::Ircv3AvatarUploadFailedTitle,
            Key::Ircv3AvatarUploadCancelled,
            Key::UploadBusy,
            Key::Ircv3AvatarExposure,
            Key::Ircv3AvatarUnsupported,
            Key::Ircv3AvatarRemoveTitle,
            Key::Ircv3AvatarRemoveDetail,
            Key::Ircv3AvatarRemoveConfirm,
            Key::Ircv3PeerShare,
            Key::Ircv3PeerShareExposure,
            Key::Ircv3PeerStop,
            Key::Ircv3PeerSharing,
            Key::Ircv3PeerReconnect,
            Key::Ircv3PeerSizePlaceholder,
        ] {
            for catalog in catalogs {
                assert!(catalog.contains(&format!("\"{key}\"")), "{key}");
            }
        }
    }

    #[test]
    fn drafts_are_checked_before_anything_is_sent() {
        assert_eq!(avatar_url_problem("https://example.com/me.png", true), None);
        assert_eq!(
            avatar_url_problem("https://example.com/{size}/me", true),
            None
        );
        for (url, key) in [
            ("", Key::Ircv3AvatarEmpty),
            ("example.com/me.png", Key::Ircv3AvatarInvalid),
            ("https://example.com/a\r\nQUIT", Key::Ircv3AvatarInvalid),
            (
                "https://me:pw@example.com/a.png",
                Key::Ircv3AvatarCredentials,
            ),
            (
                "https://example.com/a.png?access_token=x",
                Key::Ircv3AvatarCredentials,
            ),
            ("https://10.0.0.1/a.png", Key::Ircv3AvatarBlocked),
            ("https://例え.jp/a.png", Key::Ircv3AvatarAsciiOnly),
        ] {
            let utf8 = !url.contains("例え");
            assert_eq!(avatar_url_problem(url, utf8), Some(key), "{url}");
        }
        let long = format!("https://example.com/{}", "a".repeat(400));
        assert_eq!(
            avatar_url_problem(&long, true),
            Some(Key::Ircv3AvatarTooLong)
        );
        let catalogs = [
            include_str!("../../../locales/en.json"),
            include_str!("../../../locales/ja.json"),
        ];
        for key in [
            Key::Ircv3AvatarEmpty,
            Key::Ircv3AvatarInvalid,
            Key::Ircv3AvatarCredentials,
            Key::Ircv3AvatarBlocked,
            Key::Ircv3AvatarTooLong,
            Key::Ircv3AvatarAsciiOnly,
        ] {
            for catalog in catalogs {
                assert!(catalog.contains(&format!("\"{key}\"")), "{key}");
            }
        }
    }

    /// Every row of the Kit page has a name and a one-sentence description in
    /// both languages (#622).
    #[test]
    fn every_row_of_the_page_has_a_one_sentence_description_in_both_languages() {
        use crate::localization::Localizer;
        let mut rows: Vec<(Key, Key)> = IRCV3_FEATURES
            .iter()
            .map(|feature| (feature.label_key, feature.hint_key))
            .collect();
        rows.extend([
            (Key::Ircv3Server, Key::Ircv3ServerDesc),
            (Key::Ircv3AvatarUrl, Key::Ircv3AvatarUrlDesc),
            (Key::Ircv3AvatarImage, Key::Ircv3AvatarImageDesc),
            (Key::Ircv3AvatarServer, Key::Ircv3AvatarServerDesc),
            (Key::Ircv3AvatarPeers, Key::Ircv3AvatarPeersDesc),
        ]);
        for language in [Language::Japanese, Language::English] {
            let i18n = Localizer::new(language);
            for key in [
                Key::GroupIrcv3Server,
                Key::GroupIrcv3Features,
                Key::GroupIrcv3Avatar,
            ] {
                assert_ne!(i18n.text(key), key.as_str(), "{key}");
            }
            for (name, description) in &rows {
                assert_ne!(i18n.text(*name), name.as_str(), "{name}");
                let text = i18n.text(*description);
                assert_ne!(text, description.as_str(), "{description}");
                // One sentence: the only full stop (a dot followed by a space
                // or the end, so "znc.in" does not count) is the last character.
                let chars: Vec<char> = text.chars().collect();
                let stops = chars
                    .iter()
                    .enumerate()
                    .filter(|&(at, &c)| {
                        c == '。'
                            || (c == '.' && chars.get(at + 1).is_none_or(|n| n.is_whitespace()))
                    })
                    .count();
                assert!(
                    stops == 1 && text.ends_with(['。', '.']),
                    "{description}: {text}"
                );
            }
        }
    }

    #[test]
    fn each_feature_row_toggles_only_its_own_preference() {
        let catalogs = [
            include_str!("../../../locales/en.json"),
            include_str!("../../../locales/ja.json"),
        ];
        for (index, feature) in IRCV3_FEATURES.iter().enumerate() {
            let mut preferences = Ircv3Preferences::default();
            assert!(!(feature.get)(&preferences), "off by default");
            (feature.toggle)(&mut preferences);
            assert!((feature.get)(&preferences));
            for (other_index, other) in IRCV3_FEATURES.iter().enumerate() {
                if other_index != index {
                    assert!(
                        !(other.get)(&preferences),
                        "{} is independent",
                        other.label_key
                    );
                }
            }
            for catalog in catalogs {
                let warning = (feature.warning)(&preferences);
                for key in [feature.label_key, feature.hint_key]
                    .into_iter()
                    .chain(warning)
                {
                    assert!(catalog.contains(&format!("\"{key}\"")), "{key}");
                }
            }
        }
    }
}

#[cfg(test)]
mod own_avatar_tests {
    use crate::localization::Key;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
        time::{Duration, Instant},
    };

    use cayenchat_app::own_avatar::{Confirmed, Outcome};
    use cayenchat_irc_core::{Connection, ConnectionConfig, Event, Ircv3Options};
    use cayenchat_model::NetworkId;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use crate::{ChatWindow, Worker};

    const URL: &str = "https://example.com/me.png";

    fn read_line(reader: &mut BufReader<std::net::TcpStream>) -> String {
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if !line.starts_with("PING ") {
                break line.trim_end().to_owned();
            }
        }
    }

    /// Feeds the real connection's events to the window until `until`
    /// has been seen, as the window's event pump would.
    fn pump(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext, until: impl Fn(&Event) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < deadline, "event did not arrive");
            let event = chat.update(cx, |chat, _| {
                chat.sessions
                    .get_mut(&NetworkId(1))
                    .and_then(|session| session.irc.as_mut())
                    .and_then(Connection::try_recv)
            });
            let Some(event) = event else {
                thread::sleep(Duration::from_millis(10));
                continue;
            };
            let done = until(&event);
            chat.update(cx, |chat, cx| {
                chat.handle_events(NetworkId(1), vec![event], Worker::Running, cx);
            });
            if done {
                break;
            }
        }
    }

    /// Queues `/msg <peer> x` behind what was sent to the worker so far;
    /// the test server waits for that line before it goes on.
    fn sync_after_changes(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext, peer: &str) {
        chat.update(cx, |chat, _| {
            let connection = chat.sessions[&NetworkId(1)].irc.as_ref().unwrap();
            connection
                .send_command(&format!("/msg {peer} x"), None)
                .unwrap();
        });
    }

    fn status(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> super::OwnAvatarStatus {
        chat.read_with(cx, |chat, cx| {
            let id = chat.saved.servers[0].id.clone();
            chat.own_avatar_status(&id, cx)
        })
    }

    #[gpui::test]
    fn servers_that_never_enable_avatars_are_reported_as_unsupported(cx: &mut TestAppContext) {
        crate::support::install_test_globals(cx);
        let settings = crate::settings_with_channels("");
        let (chat, cx) = cx.add_window_view(|window, cx| {
            ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        // A connection object only; nothing is pumped from it.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec![]);
        config.port = port;
        config.use_tls = false;
        let connection = Connection::connect(config).unwrap();
        let registered = || {
            Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                nickname: "me".into(),
            })
        };
        let unsupported =
            |chat: &Entity<ChatWindow>, cx: &mut VisualTestContext| status(chat, cx).unsupported;
        chat.update(cx, |chat, cx| {
            let session = chat.sessions.get_mut(&NetworkId(1)).unwrap();
            session.irc = Some(connection);
            // Asked for avatars, registered, never enabled.
            session.metadata_requested = true;
            chat.handle_events(NetworkId(1), vec![registered()], Worker::Running, cx);
        });
        assert!(unsupported(&chat, cx));
        // Enabled: supported.
        chat.update(cx, |chat, cx| {
            chat.handle_events(
                NetworkId(1),
                vec![Event::Metadata(
                    cayenchat_irc_core::MetadataEvent::MetadataReady,
                )],
                Worker::Running,
                cx,
            );
        });
        let ready = status(&chat, cx);
        assert!(!ready.unsupported && ready.can_request);
        // Not asked for on this connection (options change next time):
        // nothing is claimed about the server.
        chat.update(cx, |chat, cx| {
            let session = chat.sessions.get_mut(&NetworkId(1)).unwrap();
            session.own_avatar.connection_ended();
            session.metadata_requested = false;
            chat.handle_events(NetworkId(1), vec![registered()], Worker::Running, cx);
        });
        assert!(!unsupported(&chat, cx));
    }

    #[gpui::test]
    fn peers_are_answered_only_with_an_explicitly_shared_url(cx: &mut TestAppContext) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (step_tx, step_rx) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut lines = BufReader::new(socket.try_clone().unwrap());
            let mut send = |text: &str| socket.write_all(text.as_bytes()).unwrap();
            assert_eq!(read_line(&mut lines), "CAP END");
            assert_eq!(read_line(&mut lines), "NICK me");
            // Connected with nothing shared: no mark.
            assert!(read_line(&mut lines).ends_with(" CayenChat"));
            send(":srv.example 001 me :Welcome\r\n:srv.example 376 me :End\r\n");
            // A query before sharing, then a line the test waits for.
            send(":early!u@h PRIVMSG me :\x01AVATAR\x01\r\n:early!u@h PRIVMSG me :hi\r\n");
            // After an autosaved draft and an explicit Share. The worker
            // takes commands and server lines in no fixed order, so the
            // query waits for a line queued after the change: once it
            // arrives, the change has been applied.
            step_rx.recv().unwrap();
            while read_line(&mut lines) != "PRIVMSG sync1 x" {}
            send(":kv!u@h PRIVMSG me :\x01AVATAR\x01\r\n");
            assert_eq!(
                read_line(&mut lines),
                format!("NOTICE kv :\x01AVATAR {URL}\x01"),
                "the shared URL, not an answer to the early query"
            );
            // After turning the option off: not answered.
            step_rx.recv().unwrap();
            while read_line(&mut lines) != "PRIVMSG sync2 x" {}
            send(":kv2!u@h PRIVMSG me :\x01AVATAR\x01\r\n:kv2!u@h PRIVMSG me :still there?\r\n");
            assert!(read_line(&mut lines).starts_with("QUIT"));
        });

        crate::support::install_test_globals(cx);
        let mut settings = crate::settings_with_channels("");
        settings.servers[0].nickname = "me".into();
        settings.servers[0].ircv3.peer_avatars = true;
        let (chat, cx) = cx.add_window_view(|window, cx| {
            ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec![]);
        config.port = port;
        config.use_tls = false;
        config.ircv3 = Ircv3Options {
            peer_avatars: true,
            ..Ircv3Options::default()
        };
        config.shared_avatar = crate::shared_peer_avatar(&settings.servers[0]);
        assert_eq!(config.shared_avatar, None);
        let connection = Connection::connect(config.clone()).unwrap();
        // The answer is checked on the wire.
        connection.set_transcript(true);
        chat.update(cx, |chat, _| {
            let session = chat.sessions.get_mut(&NetworkId(1)).unwrap();
            session.connection_starting(&config);
            session.active_config = Some(config);
            session.irc = Some(connection);
        });
        pump(&chat, cx, |event| {
            matches!(
                event,
                Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage { .. })
            )
        });
        let answering = |chat: &Entity<ChatWindow>, cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, _| {
                chat.sessions[&NetworkId(1)].peer_avatars.answering.clone()
            })
        };
        // Autosaving a typed draft shares nothing.
        chat.update(cx, |chat, cx| {
            let mut next = chat.saved.clone();
            next.servers[0].avatar_url = URL.into();
            chat.apply_servers(next, cx);
        });
        assert_eq!(answering(&chat, cx), None);
        // Share with Peers: answered from now on; the mark waits for the
        // next connection, which will carry it.
        chat.update(cx, |chat, cx| {
            let mut next = chat.saved.clone();
            super::share_draft_with_peers(&mut next.servers[0], URL).unwrap();
            chat.apply_servers(next, cx);
        });
        assert_eq!(answering(&chat, cx).as_deref(), Some(URL));
        chat.read_with(cx, |chat, _| {
            let session = &chat.sessions[&NetworkId(1)];
            assert!(!session.peer_avatars.advertised);
            assert!(session.active_config.as_ref().unwrap().advertises_avatar());
        });
        sync_after_changes(&chat, cx, "sync1");
        step_tx.send(()).unwrap();
        // The answer goes out before anything else changes.
        pump(
            &chat,
            cx,
            |event| matches!(event, Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Wire { line, .. }) if line.starts_with("NOTICE kv ")),
        );
        // Turning the option off stops answering at once.
        chat.update(cx, |chat, cx| {
            let mut next = chat.saved.clone();
            let peer = super::IRCV3_FEATURES
                .iter()
                .find(|feature| feature.label_key == Key::Ircv3PeerAvatars)
                .unwrap();
            super::toggle_feature(&mut next.servers[0], peer.toggle);
            chat.apply_servers(next, cx);
        });
        assert_eq!(answering(&chat, cx), None);
        chat.read_with(cx, |chat, _| {
            let config = chat.sessions[&NetworkId(1)].active_config.clone().unwrap();
            assert!(!config.ircv3.peer_avatars && config.shared_avatar.is_none());
        });
        sync_after_changes(&chat, cx, "sync2");
        step_tx.send(()).unwrap();
        pump(
            &chat,
            cx,
            |event| matches!(event, Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage { text, .. }) if text == "still there?"),
        );
        chat.update(cx, |chat, _| {
            chat.sessions.get_mut(&NetworkId(1)).unwrap().close();
        });
        server.join().unwrap();
    }

    #[gpui::test]
    fn publish_and_remove_are_explicit_and_wait_for_the_server(cx: &mut TestAppContext) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut lines = BufReader::new(socket.try_clone().unwrap());
            let mut send = |text: &str| socket.write_all(text.as_bytes()).unwrap();
            assert_eq!(read_line(&mut lines), "CAP LS 302");
            send(":srv CAP * LS :batch draft/metadata-2\r\n");
            let _: Vec<String> = (0..3).map(|_| read_line(&mut lines)).collect();
            send(":srv CAP * ACK :batch\r\n");
            assert_eq!(read_line(&mut lines), "CAP REQ draft/metadata-2");
            send(":srv CAP * ACK :draft/metadata-2\r\n");
            assert_eq!(read_line(&mut lines), "CAP END");
            send(":srv 001 me :Welcome\r\n:srv 376 me :End\r\n");
            assert_eq!(read_line(&mut lines), "METADATA * SUB avatar");
            assert_eq!(read_line(&mut lines), "METADATA * GET avatar");
            send(":srv 766 me me avatar :not set\r\n");
            // Saving the draft and turning display off send nothing: the
            // next lines are the explicit Publish and Remove.
            assert_eq!(
                read_line(&mut lines),
                format!("METADATA * SET avatar {URL}")
            );
            send(&format!(":srv 761 me me avatar * :{URL}\r\n"));
            assert_eq!(read_line(&mut lines), "METADATA * SET avatar");
            send(":srv 766 me me avatar :Key deleted\r\n");
            assert!(read_line(&mut lines).starts_with("QUIT"));
        });

        crate::support::install_test_globals(cx);
        let mut settings = crate::settings_with_channels("");
        settings.servers[0].user_avatars = true;
        settings.servers[0].nickname = "me".into();
        settings.servers[0].ircv3.batch = true;
        let (chat, cx) = cx.add_window_view(|window, cx| {
            ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        let id = settings.servers[0].id.clone();
        // Nothing to send on before a connection exists.
        chat.update(cx, |chat, cx| {
            assert_eq!(
                chat.request_own_avatar(&id, Some(URL.into()), cx),
                Err(Key::Ircv3AvatarUnavailable)
            );
        });

        let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec![]);
        config.port = port;
        config.use_tls = false;
        config.ircv3 = Ircv3Options {
            batch: true,
            metadata: true,
            ..Ircv3Options::default()
        };
        let connection = Connection::connect(config).unwrap();
        chat.update(cx, |chat, _| {
            chat.sessions.get_mut(&NetworkId(1)).unwrap().irc = Some(connection);
        });
        pump(&chat, cx, |event| {
            matches!(
                event,
                Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar { request: None, .. })
            )
        });
        let ready = status(&chat, cx);
        assert!(ready.can_request, "{ready:?}");
        assert_eq!(ready.confirmed, Confirmed::NotSet);

        // Editing and saving the draft (autosave) publishes nothing.
        chat.update(cx, |chat, cx| {
            let mut next = chat.saved.clone();
            next.servers[0].avatar_url = URL.into();
            chat.apply_servers(next, cx);
        });
        assert_eq!(status(&chat, cx).outcome, None);

        chat.update(cx, |chat, cx| {
            assert_eq!(chat.request_own_avatar(&id, Some(URL.into()), cx), Ok(()));
            // Repeated clicks do not queue more.
            assert_eq!(
                chat.request_own_avatar(&id, Some(URL.into()), cx),
                Err(Key::Ircv3AvatarBusy)
            );
        });
        let waiting = status(&chat, cx);
        assert_eq!(
            waiting.outcome,
            Some(Outcome::Waiting(cayenchat_app::own_avatar::Action::Publish)),
            "queued is not published"
        );
        assert_eq!(waiting.confirmed, Confirmed::NotSet);
        pump(&chat, cx, |event| {
            matches!(
                event,
                Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar {
                    request: Some(_),
                    ..
                })
            )
        });
        let published = status(&chat, cx);
        assert_eq!(published.outcome, Some(Outcome::Published(URL.into())));
        assert_eq!(published.confirmed, Confirmed::Set(URL.into()));

        // Hiding avatars does not remove the published one.
        chat.update(cx, |chat, cx| {
            let mut settings = chat.saved.clone();
            settings.servers[0].user_avatars = false;
            chat.apply_servers(settings, cx);
        });
        assert_eq!(status(&chat, cx).confirmed, Confirmed::Set(URL.into()));

        chat.update(cx, |chat, cx| {
            assert_eq!(chat.request_own_avatar(&id, None, cx), Ok(()));
        });
        pump(&chat, cx, |event| {
            matches!(
                event,
                Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar {
                    request: Some(_),
                    ..
                })
            )
        });
        let removed = status(&chat, cx);
        assert_eq!(removed.outcome, Some(Outcome::Removed));
        assert_eq!(removed.confirmed, Confirmed::NotSet);

        // Disconnecting ends what the server confirmed; nothing waits to be
        // republished.
        chat.update(cx, |chat, _| {
            chat.sessions[&NetworkId(1)]
                .irc
                .as_ref()
                .unwrap()
                .disconnect()
                .unwrap();
        });
        pump(&chat, cx, |event| {
            matches!(
                event,
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Closed(_))
            )
        });
        let offline = status(&chat, cx);
        assert!(!offline.can_request && !offline.waiting);
        assert_eq!(offline.confirmed, Confirmed::Unknown);
        server.join().unwrap();
    }
}

#[cfg(test)]
mod avatar_upload_tests {
    use cayenchat_app::attachments::Completion;
    use gpui::TestAppContext;

    use crate::ChatWindow;

    const URL: &str = "https://i.ibb.co/x/new.png";

    /// A finished avatar upload puts its URL into the shown server's avatar
    /// URL field, both from the IRCv3 tab and from the quick icon section.
    #[gpui::test]
    fn a_finished_upload_fills_the_avatar_url_field(cx: &mut TestAppContext) {
        crate::support::install_test_globals(cx);
        for registers in [false, true] {
            let settings = crate::settings_with_channels("#a");
            let id = settings.servers[0].id.clone();
            let owner = cx.add_window(|window, cx| {
                ChatWindow::with_settings(settings.clone(), None, window, cx)
            });
            let (form, cx) = cx.add_window_view(|window, cx| {
                crate::SettingsWindow::new(owner, settings.clone(), window, cx)
            });
            form.update(cx, |form, cx| {
                form.complete_avatar_upload(
                    Completion::InsertLink {
                        target: id.clone(),
                        url: URL.to_owned(),
                    },
                    registers,
                    cx,
                )
            });
            let (field, draft) = form.read_with(cx, |form, cx| {
                (
                    form.settings.avatar_url.read(cx).text().to_owned(),
                    form.settings.values.servers[0].avatar_url.clone(),
                )
            });
            assert_eq!(field, URL, "registers={registers}");
            assert_eq!(draft, URL, "registers={registers}");
        }
    }
}

#[cfg(test)]
mod avatar_editor_upload_tests {
    use std::sync::Arc;

    use cayenchat_app::attachments::UploaderReadiness;
    use cayenchat_model::attachment::{Attachment, AttachmentSource};
    use cayenchat_upload::{ExternalUploader, testing::FakeUploader};
    use gpui::TestAppContext;

    use crate::ChatWindow;

    const URL: &str = "https://i.ibb.co/x/new.png";

    /// From the editor's square to the URL field: the cut picture goes to
    /// the uploader and the returned URL ends up in the avatar URL field,
    /// from the IRCv3 tab and from the quick icon section.
    #[gpui::test]
    fn an_edited_avatar_is_uploaded_and_its_url_shown(cx: &mut TestAppContext) {
        crate::support::install_test_globals(cx);
        for registers in [false, true] {
            let settings = crate::settings_with_channels("#a");
            let id = settings.servers[0].id.clone();
            let owner = cx.add_window(|window, cx| {
                ChatWindow::with_settings(settings.clone(), None, window, cx)
            });
            let (form, cx) = cx.add_window_view(|window, cx| {
                crate::SettingsWindow::new(owner, settings.clone(), window, cx)
            });
            let mut png = Vec::new();
            image::RgbImage::from_pixel(8, 4, image::Rgb([30, 120, 200]))
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            form.update(cx, |form, cx| {
                form.open_avatar_editor(id.clone(), Arc::from(png), AttachmentSource::Drop, cx)
            });
            cx.run_until_parked();
            // The editor's own steps, with a scripted uploader in place of
            // the configured one.
            let fake = Arc::new(FakeUploader::succeeding(URL));
            let uploader: Arc<dyn ExternalUploader> = fake.clone();
            form.update(cx, |form, cx| {
                let editor = form.avatar_editor.take().expect("editor open");
                let encoded = editor.source(cx).encode(editor.crop(cx)).expect("encodes");
                assert!(!encoded.bytes.is_empty());
                // The scripted host takes 64 bytes at most; the encoded
                // picture is checked above, a small stand-in is sent.
                let stand_in = b"\x89PNG\r\n\x1a\n\
                    \0\0\0\x0dIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0\0\0\0\0\
                    \0\0\0\0IEND\0\0\0\0";
                let attachment = Attachment::avatar(stand_in.to_vec(), editor.source_kind);
                let readiness = UploaderReadiness::Ready {
                    provider: "Fake Host".into(),
                };
                form.offer_avatar_upload(
                    editor.profile.clone(),
                    attachment.unwrap(),
                    Ok(crate::image_upload::ConfiguredUploader {
                        readiness,
                        uploader: Some(uploader),
                        filehost: None,
                    }),
                    registers,
                    cx,
                );
            });
            cx.run_until_parked();
            let seen = form.read_with(cx, |f, _| f.avatar_feedback.clone());
            assert_eq!(fake.calls(), 1, "registers={registers} feedback={seen:?}");
            let (field, draft, feedback) = form.read_with(cx, |form, cx| {
                (
                    form.settings.avatar_url.read(cx).text().to_owned(),
                    form.settings.values.servers[0].avatar_url.clone(),
                    form.avatar_feedback.clone(),
                )
            });
            assert_eq!(field, URL, "registers={registers} feedback={feedback:?}");
            assert_eq!(draft, URL, "registers={registers}");
        }
    }
}
