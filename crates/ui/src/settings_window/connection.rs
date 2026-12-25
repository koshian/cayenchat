// SPDX-License-Identifier: GPL-3.0-only
//! The Connection tab as Kit groups (#622): the server, how to sign in, who
//! you are, the messages, the character encoding, what happens on connect,
//! the avatars and the FILEHOST uploads (#1395). Each row has a name and a
//! one-sentence description; the
//! switches are `widgets::Switch` (#1237), the dropdowns the Kit's. What the
//! Kit has no part for (the
//! password and key controls, the auto-join summary, the
//! avatar section and the Cancel/Save buttons) sits in a Kit row
//! through `SettingField::render` / `SettingItem::render`. Saving,
//! validation and the secrets stay with the form, as before.

use crate::localization::Key;
use gpui::{Axis, EntityInputHandler};
use gpui_component::setting::{SettingField, SettingItem, SettingPage};
use gpui_component::{
    Sizable,
    input::{Input, InputEvent, InputState},
};

use super::*;
use crate::settings_kit::{EnglishSearch as _, Group, element_item, field_item, group, page};
use crate::settings_theme::switch_field;

/// Value of the dropdown entry that adds a server.
const ADD_SERVER: &str = "\u{1}add";

impl SettingsWindow {
    /// The Connection tab: the shown server's settings in groups.
    pub(crate) fn connection_page(
        &mut self,
        title: String,
        this: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> SettingPage {
        let connected = self.selected_connected(cx);
        self.connected_shown = connected;
        let profile = self.settings.values.selected_profile().cloned();
        // A server not in the saved list is a draft being added: only Save
        // registers it, and only a registered server can be connected. A
        // registered server's changes are saved as they are made (#634).
        let adding = profile
            .as_ref()
            .is_some_and(|profile| self.saved.profile(&profile.id).is_none());
        let intro = self.i18n.text(if adding {
            Key::AddingServerIntro
        } else {
            Key::ConnectionIntro
        });
        let mut groups = vec![group(
            self.i18n.text(Key::GroupConnServer),
            Some(intro),
            self.server_items(profile.as_ref(), adding, this, cx),
        )];
        if let Some(profile) = &profile {
            groups.extend([
                group(
                    self.i18n.text(Key::GroupConnAuth),
                    None,
                    self.auth_items(profile, this),
                ),
                group(
                    self.i18n.text(Key::GroupConnIdentity),
                    None,
                    self.identity_items(profile, this),
                ),
                group(
                    self.i18n.text(Key::GroupConnMessages),
                    None,
                    vec![
                        self.text_item(this, Key::QuitMessage, Key::QuitMessageDesc, |form| {
                            &form.quit_message
                        }),
                        self.text_item(
                            this,
                            Key::SleepQuitMessage,
                            Key::SleepQuitMessageDesc,
                            |form| &form.sleep_quit_message,
                        ),
                        self.text_item(this, Key::PartMessage, Key::PartMessageDesc, |form| {
                            &form.part_message
                        }),
                    ],
                ),
                group(
                    self.i18n.text(Key::GroupConnEncoding),
                    None,
                    self.encoding_items(profile, this),
                ),
                group(
                    self.i18n.text(Key::GroupConnBehavior),
                    None,
                    self.behavior_items(profile, this, cx),
                ),
                group(
                    self.i18n.text(Key::GroupConnAvatars),
                    None,
                    self.avatar_items(profile, this),
                ),
                group(
                    self.i18n.text(Key::GroupConnFilehost),
                    None,
                    self.filehost_items(profile, this),
                ),
            ]);
        }
        groups.push(Group::untitled(
            self.connection_footer(adding, connected, this),
        ));
        page(title, groups, cx)
    }

    /// A row with the Kit's input for a text field of the form, with the Kit's
    /// layout (beside the name, below it in a narrow window). The form's field keeps the text (saving and Reset read
    /// it): the input shows it and a change is written to it.
    ///
    /// This is the Kit's `Input` with the sync of `SettingField::input` done
    /// here, for two reasons. The Kit keeps its getter and setter from the
    /// first draw on, while a reload of the settings file replaces the form's
    /// fields: `field` is looked up in the window's current form each time.
    /// And the Kit resets the input to the form's text on every draw, which
    /// ends an IME composition (marked text raises no change event, so the
    /// form still holds the old text): a composing input is left alone.
    fn text_item(
        &self,
        this: &WeakEntity<Self>,
        key: Key,
        desc: Key,
        field: fn(&SettingsForm) -> &Entity<TextInput>,
    ) -> SettingItem {
        let title = self.i18n.text(key);
        let aria = title.clone();
        let window_entity = this.clone();
        let id = SharedString::from(format!("kit-text-{key}"));
        SettingItem::new(
            title,
            SettingField::render(move |options, window, cx| {
                let shown = window_entity
                    .read_with(cx, |this, cx| {
                        field(&this.settings).read(cx).text().to_owned()
                    })
                    .unwrap_or_default();
                let state = window.use_keyed_state(id.clone(), cx, {
                    let (shown, target) = (shown.clone(), window_entity.clone());
                    move |window, cx| {
                        let input = cx.new(|cx| InputState::new(window, cx).default_value(shown));
                        let _subscription = cx.subscribe_in(
                            &input,
                            window,
                            move |_, input, event: &InputEvent, window, cx| {
                                if !matches!(event, InputEvent::Change) {
                                    return;
                                }
                                let value = input.read(cx).value();
                                let handle = input.read(cx).focus_handle(cx);
                                let _ = target.update(cx, |this, cx| {
                                    let field = field(&this.settings).clone();
                                    if field.read(cx).text() == value.as_ref() {
                                        return;
                                    }
                                    field.update(cx, |field, cx| field.set_text(&value, cx));
                                    this.watch_kit_input(handle, window, cx);
                                });
                            },
                        );
                        KitTextState {
                            input,
                            _subscription,
                        }
                    }
                });
                let input = state.read(cx).input.clone();
                input.update(cx, |input, cx| {
                    if input.value() != shown && input.marked_text_range(window, cx).is_none() {
                        input.set_value(shown, window, cx);
                    }
                });
                let input = Input::new(&input)
                    .aria_label(aria.clone())
                    .disabled(options.is_disabled())
                    .with_size(options.size());
                // One width for every text field of a row (a Kit row would squeeze a
                // wider one when its description is long).
                if options.layout() == Axis::Horizontal {
                    input
                        .w(px(crate::settings_items::TEXT_FIELD_WIDTH))
                        .into_any_element()
                } else {
                    input.w_full().into_any_element()
                }
            }),
        )
        .english(&[&self.i18n.text(key), &self.i18n.text(desc)])
        .description(self.i18n.text(desc))
    }

    /// A line of text under a row, in the warning color or not.
    pub(crate) fn note_item(
        &self,
        this: &WeakEntity<Self>,
        key: Key,
        warning: bool,
    ) -> SettingItem {
        self.note_text_item(this, self.i18n.text(key), warning)
    }

    /// A line of already localized text under a row.
    pub(crate) fn note_text_item(
        &self,
        this: &WeakEntity<Self>,
        text: String,
        warning: bool,
    ) -> SettingItem {
        element_item(this, move |_, _, cx| {
            let theme = settings_theme::palette(cx);
            div()
                .text_color(if warning {
                    theme.warning
                } else {
                    theme.text_secondary
                })
                .child(text.clone())
                .into_any_element()
        })
    }

    /// A Kit switch that sets one field of the shown server.
    fn profile_switch(
        &self,
        this: &WeakEntity<Self>,
        key: Key,
        desc: Key,
        on: bool,
        set: fn(&mut ServerProfile, bool),
    ) -> SettingItem {
        let target = this.clone();
        SettingItem::new(
            self.i18n.text(key),
            switch_field(self.i18n.text(key), on, move |value, cx| {
                let _ = target.update(cx, |this, cx| {
                    if let Some(profile) = this.settings.values.selected_profile_mut() {
                        set(profile, value);
                    }
                    cx.notify();
                });
            }),
        )
        .english(&[&self.i18n.text(key), &self.i18n.text(desc)])
        .description(self.i18n.text(desc))
    }

    /// A Kit switch whose change is made by `toggle` (a flip that may refuse).
    fn toggle_switch(
        &self,
        this: &WeakEntity<Self>,
        key: Key,
        desc: Key,
        on: bool,
        toggle: fn(&mut Self, &mut Context<Self>),
    ) -> SettingItem {
        let target = this.clone();
        SettingItem::new(
            self.i18n.text(key),
            switch_field(self.i18n.text(key), on, move |_, cx| {
                let _ = target.update(cx, toggle);
            }),
        )
        .english(&[&self.i18n.text(key), &self.i18n.text(desc)])
        .description(self.i18n.text(desc))
    }

    /// A Kit dropdown over `labels`; `pick` gets the index chosen.
    fn index_dropdown(
        &self,
        this: &WeakEntity<Self>,
        key: Key,
        desc: Key,
        labels: Vec<String>,
        current: usize,
        pick: impl Fn(&mut Self, usize, &mut Context<Self>) + 'static,
    ) -> SettingItem {
        let target = this.clone();
        let options = labels
            .into_iter()
            .enumerate()
            .map(|(index, label)| {
                (
                    SharedString::from(index.to_string()),
                    SharedString::from(label),
                )
            })
            .collect::<Vec<_>>();
        SettingItem::new(
            self.i18n.text(key),
            SettingField::dropdown(
                options,
                move |_| current.to_string().into(),
                move |value, cx| {
                    if let Ok(index) = value.parse::<usize>() {
                        let _ = target.update(cx, |this, cx| pick(this, index, cx));
                    }
                },
            ),
        )
        .english(&[&self.i18n.text(key), &self.i18n.text(desc)])
        .description(self.i18n.text(desc))
    }

    /// The server to edit, and its address.
    fn server_items(
        &self,
        profile: Option<&ServerProfile>,
        adding: bool,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        let current_host = self.settings.custom_host.read(cx).text().trim().to_owned();
        let (options, current): (Vec<(SharedString, SharedString)>, SharedString) = if adding {
            // Adding offers only suggestions; existing servers stay out of
            // the way so the list cannot be mistaken for editing one.
            let options = cayenchat_storage::PRESETS
                .iter()
                .map(|preset| {
                    (
                        SharedString::from(preset.host),
                        SharedString::from(i18n.preset_option(preset.name, preset.host)),
                    )
                })
                .collect();
            let known = cayenchat_storage::PRESETS
                .iter()
                .any(|preset| preset.host == current_host);
            (
                options,
                if known {
                    current_host.into()
                } else {
                    SharedString::default()
                },
            )
        } else {
            let mut options: Vec<_> = self
                .saved
                .ordered_servers()
                .map(|server| {
                    (
                        SharedString::from(server.id.clone()),
                        SharedString::from(
                            display::neutralize_bidi(&ircv3_settings::server_label(server, i18n))
                                .into_owned(),
                        ),
                    )
                })
                .collect();
            options.push((ADD_SERVER.into(), i18n.text(Key::AddServer).into()));
            (
                options,
                profile
                    .map(|profile| SharedString::from(profile.id.clone()))
                    .unwrap_or_default(),
            )
        };
        let target = this.clone();
        let mut items = vec![
            SettingItem::new(
                i18n.text(Key::Destination),
                SettingField::scrollable_dropdown(
                    options,
                    move |_| current.clone(),
                    move |value, cx| {
                        let _ = target.update(cx, |this, cx| {
                            if adding {
                                this.choose_preset(&value, cx);
                            } else if value.as_ref() == ADD_SERVER {
                                this.add_server(cayenchat_storage::PRESETS[0].host, cx);
                            } else {
                                this.select_server(value.to_string(), cx);
                            }
                        });
                    },
                ),
            )
            .english(&[
                &i18n.text(Key::Destination),
                &i18n.text(Key::DestinationDesc),
            ])
            .description(i18n.text(Key::DestinationDesc)),
        ];
        let Some(profile) = profile else {
            items.push(self.note_item(this, Key::NoServersHint, false));
            return items;
        };
        items.push(
            self.text_item(this, Key::DisplayName, Key::DisplayNameDesc, |form| {
                &form.display_name
            }),
        );
        items.push(self.text_item(this, Key::Host, Key::HostDesc, |form| &form.custom_host));
        items.push(self.text_item(this, Key::Port, Key::PortDesc, |form| &form.port));
        items.push(self.toggle_switch(
            this,
            Key::Tls,
            Key::TlsDesc,
            profile.use_tls,
            Self::toggle_tls,
        ));
        if profile.use_tls {
            items.push(self.toggle_switch(
                this,
                Key::VerifyCertificates,
                Key::VerifyCertificatesDesc,
                profile.verify_tls_certificates,
                Self::toggle_certificate_verification,
            ));
            if !profile.verify_tls_certificates {
                items.push(self.note_item(this, Key::CertificateWarning, true));
            }
        }
        let registered = self.saved.profile(&profile.id).is_some();
        items.push(field_item(
            this,
            i18n.text(if registered {
                Key::RemoveServer
            } else {
                Key::CancelAddServer
            }),
            i18n.text(if registered {
                Key::RemoveServerDesc
            } else {
                Key::CancelAddServerDesc
            }),
            move |this, _, cx| {
                settings_theme::button("remove-server", false, cx)
                    .text_color(settings_theme::palette(cx).warning)
                    .child(this.i18n.text(if registered {
                        Key::RemoveServerButton
                    } else {
                        Key::Cancel
                    }))
                    .on_click(cx.listener(|this, _, window, cx| this.remove_server(window, cx)))
                    .into_any_element()
            },
        ));
        items
    }

    /// The server password and SASL.
    fn auth_items(&self, profile: &ServerProfile, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        let mut items = vec![self.credential_item(
            this,
            Credential::Server,
            Key::ServerPassword,
            Key::ServerPasswordDesc,
        )];
        if !profile.use_tls {
            let target = this.clone();
            let window = self.window;
            items.push(
                SettingItem::new(
                    i18n.text(Key::PlaintextPass),
                    switch_field(
                        i18n.text(Key::PlaintextPass),
                        profile.allow_plaintext_pass,
                        move |_, cx| {
                            // Turning it on asks first, which needs the window.
                            let target = target.clone();
                            cx.defer(move |cx| {
                                let _ = window.update(cx, |_, window, cx| {
                                    let _ = target.update(cx, |this, cx| {
                                        this.toggle_plaintext_pass(window, cx)
                                    });
                                });
                            });
                        },
                    ),
                )
                .english(&[
                    &i18n.text(Key::PlaintextPass),
                    &i18n.text(Key::PlaintextPassDesc),
                ])
                .description(i18n.text(Key::PlaintextPassDesc)),
            );
            if profile.allow_plaintext_pass {
                items.push(self.note_item(this, Key::PlaintextPassWarning, true));
            }
        }
        items.push(self.toggle_switch(
            this,
            Key::Sasl,
            Key::SaslDesc,
            profile.sasl_enabled,
            Self::toggle_sasl,
        ));
        let mechanisms = SaslMechanism::ALL;
        items.push(
            self.index_dropdown(
                this,
                Key::SaslMechanism,
                Key::SaslMechanismDesc,
                mechanisms
                    .iter()
                    .map(|mechanism| mechanism.name().to_owned())
                    .collect(),
                mechanisms
                    .iter()
                    .position(|mechanism| *mechanism == profile.sasl_mechanism)
                    .unwrap_or(0),
                move |this, index, cx| {
                    if let Some(mechanism) = mechanisms.get(index) {
                        this.choose_sasl_mechanism(*mechanism, cx);
                    }
                },
            ),
        );
        if profile.sasl_enabled {
            items.push(self.note_item(this, Key::SaslTlsNote, false));
            items.push(
                self.text_item(this, Key::SaslAccount, Key::SaslAccountDesc, |form| {
                    &form.sasl_username
                }),
            );
            if profile.sasl_mechanism.uses_key() {
                items.extend(self.sasl_key_items(profile.sasl_key_saved, this));
            } else {
                items.push(self.credential_item(
                    this,
                    Credential::Sasl,
                    Key::SaslPassword,
                    Key::SaslPasswordDesc,
                ));
            }
        }
        items
    }

    /// Where FILEHOST uploads go and what they carry (#1395). An announced
    /// endpoint gets only SASL credentials whose kind HTTP has; the manual
    /// endpoint gets its own, which never go to an announced one.
    fn filehost_items(&self, profile: &ServerProfile, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let i18n = &self.i18n;
        let settings = &profile.filehost;
        let modes = FileHostMode::ALL;
        let mut items = vec![
            self.index_dropdown(
                this,
                Key::FilehostMode,
                Key::FilehostModeDesc,
                modes
                    .iter()
                    .map(|mode| {
                        i18n.text(match mode {
                            FileHostMode::Automatic => Key::FilehostModeAutomatic,
                            FileHostMode::Manual => Key::FilehostModeManual,
                            FileHostMode::Disabled => Key::FilehostModeDisabled,
                        })
                    })
                    .collect(),
                modes
                    .iter()
                    .position(|mode| *mode == settings.mode)
                    .unwrap_or(0),
                move |this, index, cx| {
                    if let Some(mode) = modes.get(index) {
                        this.choose_filehost_mode(*mode, cx);
                    }
                },
            ),
            self.profile_switch(
                this,
                Key::FilehostPreferImages,
                Key::FilehostPreferImagesDesc,
                settings.prefer_for_images,
                |profile, value| profile.filehost.prefer_for_images = value,
            ),
            self.profile_switch(
                this,
                Key::FilehostStripMetadata,
                Key::FilehostStripMetadataDesc,
                settings.strip_image_metadata,
                |profile, value| profile.filehost.strip_image_metadata = value,
            ),
        ];
        match settings.mode {
            FileHostMode::Disabled => {}
            FileHostMode::Automatic => {
                items.push(self.note_item(this, Key::FilehostAutomaticNote, false));
                if profile.sasl_enabled
                    && cayenchat_storage::sasl_http_auth(profile.sasl_mechanism).is_none()
                {
                    items.push(self.note_text_item(
                        this,
                        i18n.format(
                            Key::FilehostSaslUnsupported,
                            &[("mechanism", profile.sasl_mechanism.name())],
                        ),
                        true,
                    ));
                }
            }
            FileHostMode::Manual => {
                items.push(
                    self.text_item(this, Key::FilehostUrl, Key::FilehostUrlDesc, |form| {
                        &form.filehost_url
                    }),
                );
                // What loading kept of a URL with credentials still has the
                // `removed` user name, so it gets the reason and the fix.
                if settings.url.contains("://removed@") {
                    items.push(self.note_item(this, Key::FilehostUrlCredentials, true));
                } else if !cayenchat_upload::is_filehost_endpoint(settings.url.trim()) {
                    items.push(self.note_item(this, Key::FilehostUrlInvalid, true));
                }
                let auths = FileHostAuth::ALL;
                items.push(
                    self.index_dropdown(
                        this,
                        Key::FilehostAuth,
                        Key::FilehostAuthDesc,
                        auths
                            .iter()
                            .map(|auth| {
                                i18n.text(match auth {
                                    FileHostAuth::None => Key::FilehostAuthNone,
                                    FileHostAuth::Basic => Key::FilehostAuthBasic,
                                    FileHostAuth::Bearer => Key::FilehostAuthBearer,
                                })
                            })
                            .collect(),
                        auths
                            .iter()
                            .position(|auth| *auth == settings.auth)
                            .unwrap_or(0),
                        move |this, index, cx| {
                            if let Some(auth) = auths.get(index) {
                                this.choose_filehost_auth(*auth, cx);
                            }
                        },
                    ),
                );
                match settings.auth {
                    FileHostAuth::None => {}
                    FileHostAuth::Basic => items.extend([
                        self.text_item(
                            this,
                            Key::FilehostUsername,
                            Key::FilehostUsernameDesc,
                            |form| &form.filehost_username,
                        ),
                        self.credential_item(
                            this,
                            Credential::FileHostBasic,
                            Key::FilehostBasicPassword,
                            Key::FilehostBasicPasswordDesc,
                        ),
                    ]),
                    FileHostAuth::Bearer => items.push(self.credential_item(
                        this,
                        Credential::FileHostBearer,
                        Key::FilehostBearerToken,
                        Key::FilehostBearerTokenDesc,
                    )),
                }
            }
        }
        items
    }

    /// The nickname, the nicknames to fall back on, the USER and real name.
    fn identity_items(&self, profile: &ServerProfile, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let collisions = NickCollision::ALL;
        vec![
            self.text_item(this, Key::Nickname, Key::NicknameDesc, |form| {
                &form.nickname
            }),
            self.index_dropdown(
                this,
                Key::NickCollision,
                Key::NickCollisionDesc,
                collisions
                    .iter()
                    .map(|choice| self.i18n.text(nick_collision_key(*choice)))
                    .collect(),
                collisions
                    .iter()
                    .position(|choice| *choice == profile.nick_collision)
                    .unwrap_or(0),
                move |this, index, cx| {
                    if let (Some(choice), Some(profile)) = (
                        collisions.get(index),
                        this.settings.values.selected_profile_mut(),
                    ) {
                        profile.nick_collision = *choice;
                    }
                    cx.notify();
                },
            ),
            self.text_item(this, Key::AltNicks, Key::AltNicksDesc, |form| {
                &form.alt_nicks
            }),
            self.note_item(this, Key::NickCollisionHint, false),
            self.text_item(this, Key::Username, Key::UsernameDesc, |form| {
                &form.username
            }),
            self.text_item(this, Key::Realname, Key::RealnameDesc, |form| {
                &form.realname
            }),
        ]
    }

    /// The server's encoding, and the character references of ISO-2022-JP.
    fn encoding_items(&self, profile: &ServerProfile, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let encodings = TextEncoding::ALL;
        vec![
            self.index_dropdown(
                this,
                Key::Encoding,
                Key::EncodingDesc,
                encodings
                    .iter()
                    .map(|encoding| encoding.label().to_owned())
                    .collect(),
                encodings
                    .iter()
                    .position(|encoding| *encoding == profile.encoding)
                    .unwrap_or(0),
                move |this, index, cx| {
                    if let (Some(encoding), Some(profile)) = (
                        encodings.get(index),
                        this.settings.values.selected_profile_mut(),
                    ) {
                        profile.encoding = *encoding;
                    }
                    cx.notify();
                },
            ),
            self.note_item(this, Key::EncodingHint, false),
            self.index_dropdown(
                this,
                Key::Iso2022jpCharRefs,
                Key::Iso2022jpCharRefsDesc,
                CHAR_REF_CHOICES
                    .iter()
                    .map(|(_, key)| self.i18n.text(*key))
                    .collect(),
                CHAR_REF_CHOICES
                    .iter()
                    .position(|(mode, _)| *mode == profile.char_refs)
                    .unwrap_or(0),
                |this, index, cx| {
                    if let (Some((mode, _)), Some(profile)) = (
                        CHAR_REF_CHOICES.get(index),
                        this.settings.values.selected_profile_mut(),
                    ) {
                        profile.char_refs = *mode;
                    }
                    cx.notify();
                },
            ),
            self.note_item(this, Key::Iso2022jpCharRefsHint, false),
        ]
    }

    /// What happens when the app starts and when the server is joined.
    fn behavior_items(
        &self,
        profile: &ServerProfile,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> Vec<SettingItem> {
        let summary = self.auto_join_summary(cx);
        vec![
            field_item(
                this,
                self.i18n.text(Key::AutoJoinChannels),
                self.i18n.text(Key::AutoJoinChannelsDesc),
                move |this, _, cx| {
                    // The list has a width of its own and cuts long names, so
                    // the Edit button, kept below it at its own size, always fits.
                    let list = summary.iter().enumerate().fold(
                        div()
                            .id("auto-join-summary")
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .max_w(px(SUMMARY_MAX_WIDTH)),
                        |list, (index, line)| {
                            list.child(
                                div()
                                    .id(("auto-join-line", index))
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(line.clone()),
                            )
                        },
                    );
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap_2()
                        .child(list)
                        .child(
                            settings_theme::button("auto-join-edit", false, cx)
                                .flex_none()
                                .child(this.i18n.text(Key::AutoJoinEdit))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_auto_join(window, cx)
                                })),
                        )
                        .into_any_element()
                },
            ),
            self.profile_switch(
                this,
                Key::ConnectOnStartup,
                Key::ConnectOnStartupDesc,
                profile.connect_on_startup,
                |profile, on| profile.connect_on_startup = on,
            ),
            self.profile_switch(
                this,
                Key::RegainOps,
                Key::RegainOpsDesc,
                profile.regain_ops,
                |profile, on| profile.regain_ops = on,
            ),
            self.note_item(this, Key::RegainOpsHint, false),
        ]
    }

    /// The server's avatars, the icon this client publishes and the style of
    /// the log.
    fn avatar_items(&self, profile: &ServerProfile, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let reiwa = self.settings.values.appearance.reiwa_mode;
        let target = this.clone();
        vec![
            self.profile_switch(
                this,
                Key::UserAvatars,
                Key::UserAvatarsDesc,
                profile.user_avatars,
                |profile, on| profile.user_avatars = on,
            ),
            self.note_item(this, Key::UserAvatarsHint, false),
            element_item(this, |this, window, cx| {
                let profile = this.settings.values.selected_profile().cloned();
                match profile {
                    Some(profile) => this
                        .render_quick_avatar(&profile, window, cx)
                        .into_any_element(),
                    None => div().into_any_element(),
                }
            }),
            // App-wide, so outside what belongs to this server alone.
            SettingItem::new(
                self.i18n.text(Key::ReiwaMode),
                switch_field(self.i18n.text(Key::ReiwaMode), reiwa, move |value, cx| {
                    let _ = target.update(cx, |this, cx| {
                        this.settings.values.appearance.reiwa_mode = value;
                        cx.notify();
                    });
                }),
            )
            .english(&[
                &self.i18n.text(Key::ReiwaMode),
                &self.i18n.text(Key::ReiwaModeGlobalDesc),
            ])
            .description(self.i18n.text(Key::ReiwaModeGlobalDesc)),
        ]
    }

    /// The note about a connected server, and Cancel and Save for a server
    /// being added (a registered server has no buttons here).
    fn connection_footer(
        &self,
        adding: bool,
        connected: bool,
        this: &WeakEntity<Self>,
    ) -> SettingItem {
        element_item(this, move |this, _, cx| {
            let theme = settings_theme::palette(cx);
            div()
                .flex()
                .flex_col()
                .gap_2()
                .when(connected && !adding, |d| {
                    d.child(
                        div()
                            .text_color(theme.text_secondary)
                            .child(this.i18n.text(Key::Ircv3NextConnection)),
                    )
                })
                .when(adding, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                settings_theme::button("cancel-server-button", false, cx)
                                    .debug_selector(|| "cancel-server-button".into())
                                    .child(this.i18n.text(Key::Cancel))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        // Not while a save of this draft is on its way.
                                        if !this.store_busy() {
                                            this.cancel_new_server(cx);
                                        }
                                    })),
                            )
                            .child(
                                settings_theme::button("save-button", false, cx)
                                    .debug_selector(|| "save-button".into())
                                    .child(this.i18n.text(Key::Save))
                                    .on_click(cx.listener(|this, _, _, cx| this.save_servers(cx))),
                            ),
                    )
                })
                .debug_selector(|| "connection-footer".into())
                .into_any_element()
        })
    }

    /// A password of the shown server as one row: a "save password" box
    /// beside the field of a draft server (its own Save writes it). Of a
    /// registered server: Save beside an empty field while none is saved;
    /// Change and Delete beside "Saved" once one is; Save and Cancel beside a
    /// field while it is being changed. A saved value is never shown.
    fn credential_item(
        &self,
        this: &WeakEntity<Self>,
        which: Credential,
        key: Key,
        desc: Key,
    ) -> SettingItem {
        field_item(
            this,
            self.i18n.text(key),
            self.i18n.text(desc),
            move |this, _, cx| this.credential_controls(which, cx).into_any_element(),
        )
    }

    fn credential_controls(&self, which: Credential, cx: &mut Context<Self>) -> Div {
        let (saved, changing) = self.settings.credential_state(which);
        let slot = which as usize;
        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap_2();
        if saved && !changing {
            return row
                .child(self.i18n.text(Key::CredentialSaved))
                .child(
                    settings_theme::button(("credential-change", slot), false, cx)
                        .child(self.i18n.text(Key::CredentialChange))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.change_credential(which, window, cx)
                        })),
                )
                .child(
                    settings_theme::button(("credential-delete", slot), false, cx)
                        .child(self.i18n.text(Key::CredentialDelete))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.delete_credential(which, cx)),
                        ),
                );
        }
        let row = row.child(
            div()
                .w(px(crate::settings_items::TEXT_FIELD_WIDTH))
                .child(self.settings.credential_field(which).clone()),
        );
        // A FILEHOST credential has no box: it is not used to connect, and
        // its Save asks for the server to be saved first.
        if !changing
            && !self.shown_server_registered()
            && matches!(which, Credential::Server | Credential::Sasl)
        {
            // A draft server: the box makes its own Save write the password.
            return row.child(
                div()
                    .id(("credential-remember", slot))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .child(settings_theme::checkbox(
                        ("credential-remember-box", slot),
                        self.i18n.text(Key::CredentialRemember),
                        self.settings.remember(which),
                        cx,
                    ))
                    .child(self.i18n.text(Key::CredentialRemember))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_remember(which, window, cx)
                    })),
            );
        }
        row.child(
            settings_theme::button(("credential-save", slot), true, cx)
                .child(self.i18n.text(Key::CredentialSave))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.save_credential(which, window, cx)),
                ),
        )
        .when(changing, |row| {
            row.child(
                settings_theme::button(("credential-cancel", slot), false, cx)
                    .child(self.i18n.text(Key::Cancel))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.cancel_credential_change(which, cx)),
                    ),
            )
        })
    }

    /// The key management that takes the place of the password row for
    /// ECDSA-NIST256P-CHALLENGE: make, load, show and delete. The private key
    /// is never shown, copied or exported.
    fn sasl_key_items(&self, saved: bool, this: &WeakEntity<Self>) -> Vec<SettingItem> {
        let mut items = vec![field_item(
            this,
            self.i18n.text(Key::SaslKey),
            self.i18n.text(Key::SaslKeyDesc),
            move |this, _, cx| {
                let button = |id: &'static str, label: Key, cx: &mut Context<Self>| {
                    settings_theme::button(id, false, cx).child(this.i18n.text(label))
                };
                let mut actions =
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(this.i18n.text(if saved {
                            Key::CredentialSaved
                        } else {
                            Key::SaslKeyNone
                        }))
                        .child(
                            button("sasl-key-generate", Key::SaslKeyGenerate, cx).on_click(
                                cx.listener(|this, _, window, cx| this.generate_key(window, cx)),
                            ),
                        )
                        .child(button("sasl-key-import", Key::SaslKeyImport, cx).on_click(
                            cx.listener(|this, _, window, cx| this.import_key(window, cx)),
                        ));
                if saved {
                    actions = actions
                        .child(
                            button("sasl-key-show", Key::SaslKeyShowPublic, cx)
                                .on_click(cx.listener(|this, _, _, cx| this.show_public_key(cx))),
                        )
                        .child(
                            button("sasl-key-delete", Key::CredentialDelete, cx).on_click(
                                cx.listener(|this, _, window, cx| this.delete_key(window, cx)),
                            ),
                        );
                }
                actions.into_any_element()
            },
        )];
        if self.settings.sasl_public_key.is_some() {
            items.push(element_item(this, |this, _, cx| {
                let theme = settings_theme::palette(cx);
                let Some(public) = this.settings.sasl_public_key.clone() else {
                    return div().into_any_element();
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_color(theme.text_secondary)
                            .child(this.i18n.text(Key::SaslKeyPublic)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(div().min_w_0().child(public))
                            .child(
                                settings_theme::button("sasl-key-copy", false, cx)
                                    .child(this.i18n.text(Key::SaslKeyCopy))
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.copy_public_key(cx)),
                                    ),
                            ),
                    )
                    .into_any_element()
            }));
        }
        items.push(self.note_item(this, Key::SaslKeyNote, false));
        items
    }
}

/// The text of a way to react when the nickname is in use.
fn nick_collision_key(choice: NickCollision) -> Key {
    match choice {
        NickCollision::Underscore => Key::NickCollisionUnderscore,
        NickCollision::Underscores => Key::NickCollisionUnderscores,
        NickCollision::Digits => Key::NickCollisionDigits,
        NickCollision::Alternates => Key::NickCollisionAlternates,
        NickCollision::Dialog => Key::NickCollisionDialog,
    }
}

/// The Kit input of a text row (`text_item`), kept across draws.
struct KitTextState {
    input: Entity<InputState>,
    _subscription: Subscription,
}
#[cfg(test)]
mod tests {
    use gpui::Entity;

    use super::{SettingsTab, SettingsWindow};

    /// Settings with one server shown on the Connection tab, with the
    /// production Tab bindings.
    fn connection_form(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<SettingsWindow>, &mut gpui::VisualTestContext) {
        crate::support::install_test_globals(cx);
        cx.update(|cx| {
            crate::input::bind_keys(false, cx);
            cx.bind_keys(crate::shortcut_bindings(
                cayenchat_storage::ChannelNumberModifier::Ctrl,
                &Default::default(),
                cx,
            ));
        });
        let mut settings = crate::settings_with_channels("#a");
        // No FILEHOST note below the last control: in a language with a
        // long note, Tab to that control would leave the footer unpainted.
        for profile in &mut settings.servers {
            profile.filehost.mode = cayenchat_storage::FileHostMode::Disabled;
        }
        let owner = cx.add_window(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        let (form, cx) = cx.add_window_view(|window, cx| {
            let mut form = SettingsWindow::new(owner, settings.clone(), window, cx);
            form.tab = SettingsTab::Connection;
            form
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (form, cx)
    }

    /// Draws frames until the Tab being followed has settled.
    fn settle(cx: &mut gpui::VisualTestContext) {
        for _ in 0..40 {
            // The test platform asks for no further frame; the app does.
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn tab_goes_on_into_the_groups_the_page_has_not_painted(cx: &mut gpui::TestAppContext) {
        let (form, cx) = connection_form(cx);
        form.update_in(cx, |form, window, cx| window.focus(&form.nav_focus, cx));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("connection-footer").is_none(),
            "the last group is already painted"
        );
        // Tab until the last group is painted: focus is then on a control
        // in the groups below. A press may only scroll, so focus can stay.
        let forward = press_until(cx, "tab", |cx| {
            cx.debug_bounds("connection-footer").is_some()
        })
        .unwrap_or_else(|stops| panic!("Tab never reached the groups below: {stops}"));

        // From there, Shift+Tab goes back up through the groups above.
        if let Err(stops) = press_until(cx, "shift-tab", |cx| {
            cx.debug_bounds("connection-footer").is_none()
        }) {
            panic!("Shift+Tab never left the groups below: {stops} (Tab: {forward})");
        }
    }

    /// Presses `key` until `done`, at most 300 times, and tells how many
    /// presses it took, how many different controls had the focus and which
    /// had it last.
    fn press_until(
        cx: &mut gpui::VisualTestContext,
        key: &str,
        done: impl Fn(&mut gpui::VisualTestContext) -> bool,
    ) -> Result<String, String> {
        let mut seen = Vec::new();
        let mut report = String::new();
        for presses in 1..=300 {
            cx.simulate_keystrokes(key);
            settle(cx);
            let focused = cx.update(|window, cx| window.focused(cx));
            if !seen.contains(&focused) {
                seen.push(focused.clone());
            }
            report = format!(
                "{presses} presses, {} controls, last focus {focused:?}",
                seen.len()
            );
            if done(cx) {
                return Ok(report);
            }
        }
        Err(report)
    }
}
