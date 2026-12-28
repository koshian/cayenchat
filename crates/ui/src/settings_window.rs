// SPDX-License-Identifier: GPL-3.0-only
//! The settings window and the form it edits.

use crate::channel_settings_dialog::CHAR_REF_CHOICES;
use crate::localization::Key;
use crate::os_text::WindowOsText;
use crate::{
    ChatWindow, Connect, Disconnect, FocusNextField, FocusPreviousField, OpenSettings, Reconnect,
    ShortcutPrefs, ToggleDebug, apply_shortcuts, autostart, avatar_editor, color_picker,
    decorations, delete_secrets, diagnostics, file_dialog, focus_reveal, i18n_error,
    input::TextInput, ircv3_settings, localization::Localizer, notification_rules,
    removed_secret_keys, secrets, settings_file, settings_theme, shortcut_settings, theme,
};
use cayenchat_app::attachments::AttachmentFlow;
use cayenchat_irc_core::{ConnectionConfig, KeyError};
use cayenchat_model::display;
use cayenchat_runtime::connection::{delete_secret_for, same_secret_destination, set_secret_for};
use cayenchat_storage::merge::merge;
use cayenchat_storage::{
    Appearance, AutoJoinEntry, CredentialBackendKind, DarkColors, FileHostAuth, FileHostMode,
    FontSet, Language, NickCollision, SaslMechanism, Secret, SecretKey, ServerProfile, Settings,
    TextEncoding, color_value,
};
use gpui::{prelude::*, *};

use std::{collections::HashMap, time::Duration};

mod connection;

/// What was typed for a server that is not shown: its unsaved passwords and
/// whether each is to be saved with the settings.
#[derive(Clone, Default)]
pub(crate) struct Draft {
    server: String,
    sasl: String,
    save_server: bool,
    save_sasl: bool,
}

impl Draft {
    /// The typed text and "save" box of a connection password. The FILEHOST
    /// credentials are not used to connect, so none is kept for them.
    fn parts_mut(&mut self, which: Credential) -> Option<(&mut String, &mut bool)> {
        match which {
            Credential::Server => Some((&mut self.server, &mut self.save_server)),
            Credential::Sasl => Some((&mut self.sasl, &mut self.save_sasl)),
            Credential::FileHostBasic | Credential::FileHostBearer => None,
        }
    }
}

pub(crate) struct SettingsForm {
    pub(crate) values: Settings,
    /// The server shown is not the one the file selects: another client
    /// selected a different one. Saves then keep the file's selection, until
    /// the user picks a server here.
    selected_elsewhere: bool,
    server_list_open: bool,
    encoding_list_open: bool,
    sasl_list_open: bool,
    pub(crate) custom_host: Entity<TextInput>,
    pub(crate) port: Entity<TextInput>,
    pub(crate) nickname: Entity<TextInput>,
    username: Entity<TextInput>,
    realname: Entity<TextInput>,
    quit_message: Entity<TextInput>,
    sleep_quit_message: Entity<TextInput>,
    part_message: Entity<TextInput>,
    alt_nicks: Entity<TextInput>,
    display_name: Entity<TextInput>,
    pub(crate) channels: Entity<TextInput>,
    /// Password fields start empty and are shown while the password is not
    /// saved or is being changed; a saved value is never shown again (#635).
    pub(crate) server_password: Entity<TextInput>,
    sasl_username: Entity<TextInput>,
    sasl_password: Entity<TextInput>,
    pub(crate) saved_server_password: bool,
    saved_sasl_password: bool,
    /// "Change" was pressed: the field takes the new value of a saved password.
    changing_server_password: bool,
    changing_sasl_password: bool,
    /// The "save password" boxes of the shown server: a typed password is
    /// written to the credential store when the settings are saved, only if
    /// its box is checked (#635).
    remember_server_password: bool,
    remember_sasl_password: bool,
    /// The manual FILEHOST endpoint and Basic user name (#1395).
    filehost_url: Entity<TextInput>,
    filehost_username: Entity<TextInput>,
    /// The manual FILEHOST Basic password and Bearer token, shown like the
    /// passwords above. They have no "save" box: only their Save button,
    /// on a registered server, writes them.
    filehost_basic: Entity<TextInput>,
    filehost_bearer: Entity<TextInput>,
    saved_filehost_basic: bool,
    saved_filehost_bearer: bool,
    changing_filehost_basic: bool,
    changing_filehost_bearer: bool,
    /// The public key of the shown server's SASL key, once the user made,
    /// loaded or asked for it. It is no secret; the private key is never in
    /// the form.
    sasl_public_key: Option<String>,
    /// Typed passwords of servers not being shown, by server ID. They are
    /// used by Connect, and stored at a save only where the box is checked;
    /// closing the window drops them.
    pub(crate) drafts: HashMap<String, Draft>,
    pub(crate) member_list_background: Entity<TextInput>,
    pub(crate) channel_tree_background: Entity<TextInput>,
    pub(crate) channel_log_background: Entity<TextInput>,
    pub(crate) channel_log_alternate: Entity<TextInput>,
    pub(crate) channel_event_color: Entity<TextInput>,
    pub(crate) notice_color: Entity<TextInput>,
    pub(crate) highlight_color: Entity<TextInput>,
    pub(crate) combined_log_background: Entity<TextInput>,
    pub(crate) combined_log_alternate: Entity<TextInput>,
    pub(crate) dark_member_list_background: Entity<TextInput>,
    pub(crate) dark_channel_tree_background: Entity<TextInput>,
    pub(crate) dark_channel_log_background: Entity<TextInput>,
    pub(crate) dark_channel_log_alternate: Entity<TextInput>,
    pub(crate) dark_channel_event_color: Entity<TextInput>,
    pub(crate) dark_notice_color: Entity<TextInput>,
    pub(crate) dark_highlight_color: Entity<TextInput>,
    pub(crate) dark_combined_log_background: Entity<TextInput>,
    pub(crate) dark_combined_log_alternate: Entity<TextInput>,
    pub(crate) url_tooltip_color: Entity<TextInput>,
    pub(crate) dark_url_tooltip_color: Entity<TextInput>,
    pub(crate) link_color: Entity<TextInput>,
    pub(crate) dark_link_color: Entity<TextInput>,
    /// Empty is automatic.
    pub(crate) link_background: Entity<TextInput>,
    pub(crate) dark_link_background: Entity<TextInput>,
    pub(crate) url_tooltip_link_color: Entity<TextInput>,
    pub(crate) dark_url_tooltip_link_color: Entity<TextInput>,
    pub(crate) url_tooltip_text_color: Entity<TextInput>,
    pub(crate) dark_url_tooltip_text_color: Entity<TextInput>,
    pub(crate) channel_log_font: Entity<TextInput>,
    pub(crate) combined_log_font: Entity<TextInput>,
    pub(crate) member_list_font: Entity<TextInput>,
    pub(crate) channel_tree_font: Entity<TextInput>,
    pub(crate) input_font: Entity<TextInput>,
    pub(crate) time_font: Entity<TextInput>,
    /// Pixel sizes as typed, one per [`FontTarget`] in its order; empty is
    /// the area's standard size.
    pub(crate) font_sizes: [Entity<TextInput>; 6],
    /// The theme whose fonts the inputs above show while the light and dark
    /// fonts are separate (`values.appearance.split_fonts`).
    pub(crate) font_side_dark: bool,
    /// Text fields of the items declared in `settings_items`, by item id.
    pub(crate) item_fields: Vec<(&'static str, Entity<TextInput>)>,
    /// Draft URL of our own avatar for the selected server (IRCv3 tab).
    /// Editing it saves the draft; only Publish sends it.
    pub(crate) avatar_url: Entity<TextInput>,
}

impl SettingsForm {
    pub(crate) fn new(values: Settings, i18n: &Localizer, cx: &mut App) -> Self {
        let (saved_server_password, saved_sasl_password) = values
            .selected_profile()
            .map_or((false, false), saved_passwords);
        let empty = ServerProfile::default();
        let profile = values.selected_profile().unwrap_or(&empty);
        let field = |placeholder: &str, value: &str, secret: bool, cx: &mut App| {
            cx.new(|cx| crate::input::settings_field(placeholder, value, secret, cx))
        };
        let form = Self {
            custom_host: field(
                &i18n.text(Key::ServerHostPlaceholder),
                &profile.host,
                false,
                cx,
            ),
            port: field("6667", &profile.port.to_string(), false, cx),
            nickname: field(&i18n.text(Key::Nickname), &profile.nickname, false, cx),
            username: field(
                &i18n.text(Key::UsernamePlaceholder),
                &profile.username,
                false,
                cx,
            ),
            realname: field(
                &i18n.text(Key::RealnamePlaceholder),
                &profile.realname,
                false,
                cx,
            ),
            quit_message: field(
                &i18n.text(Key::QuitMessagePlaceholder),
                &profile.quit_message,
                false,
                cx,
            ),
            sleep_quit_message: field(
                &i18n.text(Key::SleepQuitMessagePlaceholder),
                &profile.sleep_quit_message,
                false,
                cx,
            ),
            part_message: field(
                &i18n.text(Key::PartMessagePlaceholder),
                &profile.part_message,
                false,
                cx,
            ),
            alt_nicks: field(
                &i18n.text(Key::AltNicksPlaceholder),
                &profile.alt_nicks,
                false,
                cx,
            ),
            display_name: field(
                &i18n.text(Key::DisplayNamePlaceholder),
                &profile.display_name,
                false,
                cx,
            ),
            channels: field("#first,#second", &profile.channels, false, cx),
            server_password: field(
                &i18n.text(if saved_server_password {
                    Key::CredentialNewPlaceholder
                } else {
                    Key::ServerPasswordPlaceholder
                }),
                "",
                true,
                cx,
            ),
            sasl_username: field(
                &i18n.text(Key::SaslAccountPlaceholder),
                &profile.sasl_username,
                false,
                cx,
            ),
            sasl_password: field(
                &i18n.text(if saved_sasl_password {
                    Key::CredentialNewPlaceholder
                } else {
                    Key::SaslPassword
                }),
                "",
                true,
                cx,
            ),
            saved_server_password,
            saved_sasl_password,
            changing_server_password: false,
            changing_sasl_password: false,
            remember_server_password: false,
            remember_sasl_password: false,
            filehost_url: field(
                "https://files.example/upload",
                &profile.filehost.url,
                false,
                cx,
            ),
            filehost_username: field(
                &i18n.text(Key::FilehostUsername),
                &profile.filehost.username,
                false,
                cx,
            ),
            filehost_basic: field(
                &i18n.text(Credential::FileHostBasic.placeholder(profile.filehost.basic_saved)),
                "",
                true,
                cx,
            ),
            filehost_bearer: field(
                &i18n.text(Credential::FileHostBearer.placeholder(profile.filehost.bearer_saved)),
                "",
                true,
                cx,
            ),
            saved_filehost_basic: profile.filehost.basic_saved,
            saved_filehost_bearer: profile.filehost.bearer_saved,
            changing_filehost_basic: false,
            changing_filehost_bearer: false,
            sasl_public_key: None,
            drafts: HashMap::new(),
            selected_elsewhere: false,
            member_list_background: field(
                "#FFFFFF",
                &values.appearance.member_list_background,
                false,
                cx,
            ),
            channel_tree_background: field(
                "#EAF3FF",
                &values.appearance.channel_tree_background,
                false,
                cx,
            ),
            channel_log_background: field(
                "#FFFFFF",
                &values.appearance.channel_log_background,
                false,
                cx,
            ),
            channel_log_alternate: field(
                "#F2F5FF",
                &values.appearance.channel_log_alternate,
                false,
                cx,
            ),
            channel_event_color: field(
                "#007D00",
                &values.appearance.channel_event_color,
                false,
                cx,
            ),
            notice_color: field("#7A838C", &values.appearance.notice_color, false, cx),
            highlight_color: field("#D46A8E", &values.appearance.highlight_color, false, cx),
            combined_log_background: field(
                "#F9FAFB",
                &values.appearance.combined_log_background,
                false,
                cx,
            ),
            combined_log_alternate: field(
                "#F2F5FF",
                &values.appearance.combined_log_alternate,
                false,
                cx,
            ),
            dark_member_list_background: field(
                "#1F2124",
                &values.appearance.dark.member_list_background,
                false,
                cx,
            ),
            dark_channel_tree_background: field(
                "#1D2630",
                &values.appearance.dark.channel_tree_background,
                false,
                cx,
            ),
            dark_channel_log_background: field(
                "#1F2124",
                &values.appearance.dark.channel_log_background,
                false,
                cx,
            ),
            dark_channel_log_alternate: field(
                "#272B31",
                &values.appearance.dark.channel_log_alternate,
                false,
                cx,
            ),
            dark_channel_event_color: field(
                "#6CC46C",
                &values.appearance.dark.channel_event_color,
                false,
                cx,
            ),
            dark_notice_color: field("#8C949C", &values.appearance.dark.notice_color, false, cx),
            dark_highlight_color: field(
                "#EFA0BE",
                &values.appearance.dark.highlight_color,
                false,
                cx,
            ),
            dark_combined_log_background: field(
                "#24272B",
                &values.appearance.dark.combined_log_background,
                false,
                cx,
            ),
            dark_combined_log_alternate: field(
                "#2C3036",
                &values.appearance.dark.combined_log_alternate,
                false,
                cx,
            ),
            url_tooltip_color: field("#1B1D20", &values.appearance.url_tooltip_color, false, cx),
            dark_url_tooltip_color: field(
                "#1B1D20",
                &values.appearance.dark.url_tooltip_color,
                false,
                cx,
            ),
            link_color: field("#0645AD", &values.appearance.link_color, false, cx),
            dark_link_color: field("#78AAFF", &values.appearance.dark.link_color, false, cx),
            link_background: field(
                &i18n.text(Key::LinkBackgroundAuto),
                &values.appearance.link_background,
                false,
                cx,
            ),
            dark_link_background: field(
                &i18n.text(Key::LinkBackgroundAuto),
                &values.appearance.dark.link_background,
                false,
                cx,
            ),
            url_tooltip_link_color: field(
                "#78AAFF",
                &values.appearance.url_tooltip_link_color,
                false,
                cx,
            ),
            dark_url_tooltip_link_color: field(
                "#78AAFF",
                &values.appearance.dark.url_tooltip_link_color,
                false,
                cx,
            ),
            url_tooltip_text_color: field(
                "#E3E6EA",
                &values.appearance.url_tooltip_text_color,
                false,
                cx,
            ),
            dark_url_tooltip_text_color: field(
                "#E3E6EA",
                &values.appearance.dark.url_tooltip_text_color,
                false,
                cx,
            ),
            channel_log_font: field(
                &i18n.text(Key::FontSystemPlaceholder),
                &values.appearance.fonts(false).channel_log_font,
                false,
                cx,
            ),
            combined_log_font: field(
                &i18n.text(Key::FontSystemPlaceholder),
                &values.appearance.fonts(false).combined_log_font,
                false,
                cx,
            ),
            member_list_font: field(
                &i18n.text(Key::FontSystemPlaceholder),
                &values.appearance.fonts(false).member_list_font,
                false,
                cx,
            ),
            channel_tree_font: field(
                &i18n.text(Key::FontSystemPlaceholder),
                &values.appearance.fonts(false).channel_tree_font,
                false,
                cx,
            ),
            input_font: field(
                &i18n.text(Key::FontSystemPlaceholder),
                &values.appearance.fonts(false).input_font,
                false,
                cx,
            ),
            time_font: field(
                &i18n.text(Key::FontMonospacePlaceholder),
                &values.appearance.fonts(false).time_font,
                false,
                cx,
            ),
            font_sizes: font_size_texts(values.appearance.fonts(false))
                .map(|text| field(&i18n.text(Key::FontSizePlaceholder), &text, false, cx)),
            font_side_dark: false,
            item_fields: Self::item_fields(&values, i18n, cx),
            avatar_url: {
                let input = field(
                    &i18n.text(Key::Ircv3AvatarUrlPlaceholder),
                    &profile.avatar_url,
                    false,
                    cx,
                );
                // A pasted image goes to the avatar upload (IRCv3 tab).
                input.update(cx, |input, _| input.accept_pasted_images());
                input
            },
            server_list_open: false,
            encoding_list_open: false,
            sasl_list_open: false,
            values,
        };
        for input in form.color_inputs() {
            input.update(cx, |input, _| input.select_all_on_double_click());
        }
        for input in form.direct_input_fields() {
            input.update(cx, |input, _| input.prefer_direct_input());
        }
        form
    }

    /// Fields that mostly take ASCII, so the IME is detached while they have
    /// focus. Real name, messages, display name and passwords stay out.
    fn direct_input_fields(&self) -> impl Iterator<Item = &Entity<TextInput>> {
        [
            &self.nickname,
            &self.username,
            &self.custom_host,
            &self.port,
            &self.channels,
            &self.sasl_username,
            &self.filehost_url,
            &self.filehost_username,
        ]
        .into_iter()
        .chain(self.color_inputs())
    }

    /// The `#RRGGBB` code fields shown in the colors tab.
    fn color_inputs(&self) -> [&Entity<TextInput>; 28] {
        [
            &self.member_list_background,
            &self.dark_member_list_background,
            &self.channel_tree_background,
            &self.dark_channel_tree_background,
            &self.channel_log_background,
            &self.dark_channel_log_background,
            &self.channel_log_alternate,
            &self.dark_channel_log_alternate,
            &self.channel_event_color,
            &self.dark_channel_event_color,
            &self.notice_color,
            &self.dark_notice_color,
            &self.highlight_color,
            &self.dark_highlight_color,
            &self.combined_log_background,
            &self.dark_combined_log_background,
            &self.combined_log_alternate,
            &self.dark_combined_log_alternate,
            &self.link_color,
            &self.dark_link_color,
            &self.link_background,
            &self.dark_link_background,
            &self.url_tooltip_color,
            &self.dark_url_tooltip_color,
            &self.url_tooltip_link_color,
            &self.dark_url_tooltip_link_color,
            &self.url_tooltip_text_color,
            &self.dark_url_tooltip_text_color,
        ]
    }

    /// Writes the shown server's host, port and display name back to the
    /// values, so tabs that list servers show what was typed before saving.
    /// Nothing else is read, and an unusable port is left as it was.
    /// Only for a draft: the text is not validated, and only a draft in
    /// `values` is left out of the autosave.
    pub(crate) fn sync_shown_server(&mut self, cx: &App) {
        let value = |field: &Entity<TextInput>| field.read(cx).text().trim().to_owned();
        let port = self.port.read(cx).text().trim().parse().ok();
        let (host, display_name) = (value(&self.custom_host), value(&self.display_name));
        if let Some(profile) = self.values.selected_profile_mut() {
            profile.host = host;
            profile.display_name = display_name;
            if let Some(port) = port.filter(|port| *port != 0) {
                profile.port = port;
            }
        }
    }

    pub(crate) fn snapshot(&self, cx: &App) -> Result<Settings, String> {
        self.snapshot_with(cx, true)
    }

    /// The form as settings. Without `with_servers`, the shown server's
    /// fields are not read (and not validated), so an unfinished connection
    /// entry does not stop other settings from being saved; the server list
    /// and selection are then the form's earlier values.
    pub(crate) fn snapshot_with(&self, cx: &App, with_servers: bool) -> Result<Settings, String> {
        let mut settings = self.values.clone();
        let value = |field: &Entity<TextInput>| field.read(cx).text().trim().to_owned();
        if with_servers {
            self.read_server_text(&mut settings, cx)?;
        }
        let (fonts, light_fonts, dark_fonts) = self.font_sets_with(self.typed_fonts(cx, true)?);
        settings.appearance = Appearance {
            member_list_background: value(&self.member_list_background),
            channel_tree_background: value(&self.channel_tree_background),
            channel_log_background: value(&self.channel_log_background),
            channel_log_alternate: value(&self.channel_log_alternate),
            channel_event_color: value(&self.channel_event_color),
            notice_color: value(&self.notice_color),
            highlight_color: value(&self.highlight_color),
            combined_log_background: value(&self.combined_log_background),
            combined_log_alternate: value(&self.combined_log_alternate),
            url_tooltip_color: value(&self.url_tooltip_color),
            link_color: value(&self.link_color),
            link_background: value(&self.link_background),
            url_tooltip_link_color: value(&self.url_tooltip_link_color),
            url_tooltip_text_color: value(&self.url_tooltip_text_color),
            url_tooltip_opacity: self.values.appearance.url_tooltip_opacity,
            member_list_opacity: self.values.appearance.member_list_opacity,
            channel_tree_opacity: self.values.appearance.channel_tree_opacity,
            channel_log_opacity: self.values.appearance.channel_log_opacity,
            combined_log_opacity: self.values.appearance.combined_log_opacity,
            background_blur: self.values.appearance.background_blur,
            background_blur_radius: self.values.appearance.background_blur_radius,
            alternate_rows: self.values.appearance.alternate_rows,
            image_previews: self.values.appearance.image_previews,
            compact_urls: self.values.appearance.compact_urls,
            decode_char_refs: self.values.appearance.decode_char_refs,
            reiwa_mode: self.values.appearance.reiwa_mode,
            fonts,
            split_fonts: self.values.appearance.split_fonts,
            light_fonts,
            dark_fonts,
            channel_log_line_height: self.values.appearance.channel_log_line_height,
            combined_log_line_height: self.values.appearance.combined_log_line_height,
            dark: DarkColors {
                member_list_background: value(&self.dark_member_list_background),
                channel_tree_background: value(&self.dark_channel_tree_background),
                channel_log_background: value(&self.dark_channel_log_background),
                channel_log_alternate: value(&self.dark_channel_log_alternate),
                channel_event_color: value(&self.dark_channel_event_color),
                notice_color: value(&self.dark_notice_color),
                highlight_color: value(&self.dark_highlight_color),
                combined_log_background: value(&self.dark_combined_log_background),
                combined_log_alternate: value(&self.dark_combined_log_alternate),
                url_tooltip_color: value(&self.dark_url_tooltip_color),
                link_color: value(&self.dark_link_color),
                link_background: value(&self.dark_link_background),
                url_tooltip_link_color: value(&self.dark_url_tooltip_link_color),
                url_tooltip_text_color: value(&self.dark_url_tooltip_text_color),
                // Not text fields: changed by the wallpaper and theme buttons.
                wallpapers: self.values.appearance.dark.wallpapers.clone(),
                origin: self.values.appearance.dark.origin.clone(),
            },
            wallpapers: self.values.appearance.wallpapers.clone(),
            split_wallpapers: self.values.appearance.split_wallpapers,
            shared_wallpapers: self.values.appearance.shared_wallpapers.clone(),
            light_wallpapers_own: self.values.appearance.light_wallpapers_own,
            dark_wallpapers_own: self.values.appearance.dark_wallpapers_own,
            shared_wallpapers_unset: self.values.appearance.shared_wallpapers_unset,
            origin: self.values.appearance.origin.clone(),
            saved_colors: self.values.appearance.saved_colors.clone(),
            channel_looks: self.values.appearance.channel_looks.clone(),
        };
        settings.appearance.validate()?;
        self.read_item_fields(&mut settings, cx)?;
        Ok(settings)
    }

    /// Reads the shown server's text fields into `settings`. A port that is
    /// not a number leaves `settings` untouched.
    fn read_server_text(&self, settings: &mut Settings, cx: &App) -> Result<(), String> {
        let value = |field: &Entity<TextInput>| field.read(cx).text().trim().to_owned();
        let host = value(&self.custom_host);
        // An empty host is left to `commit_server_text`, which knows whether
        // the server is a draft.
        if !host.is_empty() && !ConnectionConfig::host_is_valid(&host) {
            return Err(i18n_error(settings.language, Key::HostInvalid));
        }
        // Without a server the host and port fields are hidden and unused.
        let port = match self.port.read(cx).text().trim().parse() {
            Ok(port) if port != 0 => port,
            _ if settings.servers.is_empty() => 6667,
            _ => return Err(i18n_error(settings.language, Key::PortInvalid)),
        };
        let filehost_url = value(&self.filehost_url);
        if cayenchat_model::uri::without_credentials(&filehost_url).is_some() {
            return Err(i18n_error(settings.language, Key::FilehostUrlCredentials));
        }
        if let Some(profile) = settings.selected_profile_mut() {
            profile.host = host;
            profile.port = port;
            profile.nickname = value(&self.nickname);
            profile.username = value(&self.username);
            profile.realname = value(&self.realname);
            profile.quit_message = value(&self.quit_message);
            profile.sleep_quit_message = value(&self.sleep_quit_message);
            profile.part_message = value(&self.part_message);
            profile.alt_nicks = value(&self.alt_nicks);
            profile.display_name = value(&self.display_name);
            profile.channels = value(&self.channels);
            profile.sasl_username = value(&self.sasl_username);
            profile.filehost.url = filehost_url;
            profile.filehost.username = value(&self.filehost_username);
            let avatar = value(&self.avatar_url);
            profile.stop_sharing_unless(&avatar);
            profile.avatar_url = avatar;
        }
        Ok(())
    }

    /// Takes the shown server's text fields into `values` when they are
    /// valid; otherwise `values` (and so the saved server) stays as it was
    /// and the fields keep what was typed. With `require_host` an empty
    /// hostname is invalid too, since saving it would drop the server.
    pub(crate) fn commit_server_text(
        &mut self,
        require_host: bool,
        cx: &App,
    ) -> Result<(), String> {
        let mut settings = self.values.clone();
        self.read_server_text(&mut settings, cx)?;
        if require_host
            && settings
                .selected_profile()
                .is_some_and(|profile| profile.host.is_empty())
        {
            return Err(i18n_error(settings.language, Key::ServerRequired));
        }
        self.values.servers = settings.servers;
        Ok(())
    }

    /// The text fields of a server profile. Edits to them are committed when
    /// the field loses focus, not while typing.
    fn server_text_fields(&self) -> [&Entity<TextInput>; 15] {
        [
            &self.custom_host,
            &self.port,
            &self.nickname,
            &self.username,
            &self.realname,
            &self.quit_message,
            &self.sleep_quit_message,
            &self.part_message,
            &self.alt_nicks,
            &self.display_name,
            &self.channels,
            &self.sasl_username,
            &self.avatar_url,
            &self.filehost_url,
            &self.filehost_username,
        ]
    }

    /// What [`Self::server_text_fields`] show of `profile`, in their order.
    fn server_texts(profile: &ServerProfile) -> [String; 15] {
        [
            profile.host.clone(),
            profile.port.to_string(),
            profile.nickname.clone(),
            profile.username.clone(),
            profile.realname.clone(),
            profile.quit_message.clone(),
            profile.sleep_quit_message.clone(),
            profile.part_message.clone(),
            profile.alt_nicks.clone(),
            profile.display_name.clone(),
            profile.channels.clone(),
            profile.sasl_username.clone(),
            profile.avatar_url.clone(),
            profile.filehost.url.clone(),
            profile.filehost.username.clone(),
        ]
    }

    /// Shows `now`, merged from `base` and `mine`, in the server's fields.
    /// Text that is neither, and so still being typed, stays; for a server
    /// that was `moved` only the host does.
    fn follow_server_text(
        &self,
        base: &ServerProfile,
        mine: &ServerProfile,
        now: &ServerProfile,
        moved: bool,
        cx: &mut App,
    ) {
        let texts = [base, mine, now].map(Self::server_texts);
        for (at, field) in self.server_text_fields().into_iter().enumerate() {
            let [base, mine, now] = texts.each_ref().map(|texts| texts[at].as_str());
            let text = field.read(cx).text().trim();
            let bound_to_host = [
                &self.port,
                &self.sasl_username,
                &self.filehost_url,
                &self.filehost_username,
            ]
            .contains(&field);
            let typed = text != base.trim() && text != mine.trim();
            if text != now.trim() && (!typed || (moved && bound_to_host)) {
                field.update(cx, |field, cx| field.set_text(now, cx));
            }
        }
    }

    /// The color and font fields with what they show of `appearance`.
    pub(crate) fn appearance_texts(
        &self,
        appearance: &Appearance,
    ) -> Vec<(&Entity<TextInput>, String)> {
        let dark = &appearance.dark;
        let colors = [
            (
                &self.member_list_background,
                &appearance.member_list_background,
            ),
            (
                &self.channel_tree_background,
                &appearance.channel_tree_background,
            ),
            (
                &self.channel_log_background,
                &appearance.channel_log_background,
            ),
            (
                &self.channel_log_alternate,
                &appearance.channel_log_alternate,
            ),
            (&self.channel_event_color, &appearance.channel_event_color),
            (&self.notice_color, &appearance.notice_color),
            (&self.highlight_color, &appearance.highlight_color),
            (
                &self.combined_log_background,
                &appearance.combined_log_background,
            ),
            (
                &self.combined_log_alternate,
                &appearance.combined_log_alternate,
            ),
            (
                &self.dark_member_list_background,
                &dark.member_list_background,
            ),
            (
                &self.dark_channel_tree_background,
                &dark.channel_tree_background,
            ),
            (
                &self.dark_channel_log_background,
                &dark.channel_log_background,
            ),
            (
                &self.dark_channel_log_alternate,
                &dark.channel_log_alternate,
            ),
            (&self.dark_channel_event_color, &dark.channel_event_color),
            (&self.dark_notice_color, &dark.notice_color),
            (&self.dark_highlight_color, &dark.highlight_color),
            (
                &self.dark_combined_log_background,
                &dark.combined_log_background,
            ),
            (
                &self.dark_combined_log_alternate,
                &dark.combined_log_alternate,
            ),
            (&self.url_tooltip_color, &appearance.url_tooltip_color),
            (&self.dark_url_tooltip_color, &dark.url_tooltip_color),
            (&self.link_color, &appearance.link_color),
            (&self.dark_link_color, &dark.link_color),
            (&self.link_background, &appearance.link_background),
            (&self.dark_link_background, &dark.link_background),
            (
                &self.url_tooltip_link_color,
                &appearance.url_tooltip_link_color,
            ),
            (
                &self.dark_url_tooltip_link_color,
                &dark.url_tooltip_link_color,
            ),
            (
                &self.url_tooltip_text_color,
                &appearance.url_tooltip_text_color,
            ),
            (
                &self.dark_url_tooltip_text_color,
                &dark.url_tooltip_text_color,
            ),
        ];
        let fonts = self.font_texts(appearance.fonts(self.font_side_dark));
        let colors = colors.map(|(field, color)| (field, color.clone()));
        colors.into_iter().chain(fonts).collect()
    }

    /// Shows the colors, fonts and other texts `now` changed since `base`,
    /// in the fields that still show the ones of `base`.
    fn follow_other_text(&self, base: &Settings, now: &Settings, cx: &mut App) {
        let texts = |settings: &Settings| {
            let mut texts = self.appearance_texts(&settings.appearance);
            texts.extend(self.item_texts(settings));
            texts
        };
        for ((field, base), (_, now)) in texts(base).into_iter().zip(texts(now)) {
            if now != base && field.read(cx).text().trim() == base.trim() {
                field.update(cx, |field, cx| field.set_text(&now, cx));
            }
        }
    }

    /// Every text field, so edits to any of them can trigger an autosave.
    fn text_fields(&self) -> Vec<&Entity<TextInput>> {
        [
            &self.custom_host,
            &self.port,
            &self.nickname,
            &self.username,
            &self.realname,
            &self.quit_message,
            &self.sleep_quit_message,
            &self.part_message,
            &self.alt_nicks,
            &self.display_name,
            &self.channels,
            &self.server_password,
            &self.sasl_username,
            &self.sasl_password,
            &self.filehost_url,
            &self.filehost_username,
            &self.filehost_basic,
            &self.filehost_bearer,
            &self.member_list_background,
            &self.channel_tree_background,
            &self.channel_log_background,
            &self.channel_log_alternate,
            &self.channel_event_color,
            &self.notice_color,
            &self.highlight_color,
            &self.combined_log_background,
            &self.combined_log_alternate,
            &self.dark_member_list_background,
            &self.dark_channel_tree_background,
            &self.dark_channel_log_background,
            &self.dark_channel_log_alternate,
            &self.dark_channel_event_color,
            &self.dark_notice_color,
            &self.dark_highlight_color,
            &self.dark_combined_log_background,
            &self.dark_combined_log_alternate,
            &self.url_tooltip_color,
            &self.dark_url_tooltip_color,
            &self.link_color,
            &self.dark_link_color,
            &self.link_background,
            &self.dark_link_background,
            &self.url_tooltip_link_color,
            &self.dark_url_tooltip_link_color,
            &self.url_tooltip_text_color,
            &self.dark_url_tooltip_text_color,
            &self.channel_log_font,
            &self.combined_log_font,
            &self.member_list_font,
            &self.channel_tree_font,
            &self.input_font,
            &self.time_font,
            &self.font_sizes[0],
            &self.font_sizes[1],
            &self.font_sizes[2],
            &self.font_sizes[3],
            &self.font_sizes[4],
            &self.font_sizes[5],
            &self.avatar_url,
        ]
        .into_iter()
        .chain(self.item_fields.iter().map(|(_, field)| field))
        .collect()
    }

    /// Moves the typed passwords of the shown server into `drafts`. A value
    /// typed to change a saved password is dropped instead of kept.
    pub(crate) fn stash_typed_passwords(&mut self, cx: &App) {
        let Some(id) = self
            .values
            .selected_profile()
            .map(|profile| profile.id.clone())
        else {
            return;
        };
        let mut draft = Draft::default();
        for which in [Credential::Server, Credential::Sasl] {
            let (saved, _) = self.credential_state(which);
            let remember = self.remember(which);
            if !saved && let Some((text, save)) = draft.parts_mut(which) {
                *text = self.credential_field(which).read(cx).text().to_owned();
                *save = remember;
            }
        }
        if draft.server.is_empty() && draft.sasl.is_empty() {
            self.drafts.remove(&id);
        } else {
            self.drafts.insert(id, draft);
        }
    }
}

impl SettingsForm {
    /// Shows another server: `change` selects it (or adds it). The shown
    /// server's edits are kept in `values` first and its typed passwords in
    /// `drafts`, so nothing typed for one server can end up in the next.
    /// Nothing is written until Save (D021).
    fn switch_server(
        &mut self,
        change: impl FnOnce(&mut Settings),
        i18n: &Localizer,
        cx: &mut App,
    ) -> Result<(), String> {
        let mut settings = self.snapshot(cx)?;
        self.stash_typed_passwords(cx);
        change(&mut settings);
        self.values = settings;
        // Picked here, so it is saved.
        self.selected_elsewhere = false;
        self.show_selected(i18n, cx);
        Ok(())
    }

    /// Fills the server fields from the selected profile alone; password
    /// fields are emptied and say whether that server has saved passwords.
    pub(crate) fn show_selected(&mut self, i18n: &Localizer, cx: &mut App) {
        let profile = self.values.selected_profile().cloned().unwrap_or_default();
        self.custom_host
            .update(cx, |field, cx| field.set_text(&profile.host, cx));
        self.port.update(cx, |field, cx| {
            field.set_text(&profile.port.to_string(), cx)
        });
        for (field, value) in [
            (&self.nickname, &profile.nickname),
            (&self.username, &profile.username),
            (&self.realname, &profile.realname),
            (&self.quit_message, &profile.quit_message),
            (&self.sleep_quit_message, &profile.sleep_quit_message),
            (&self.part_message, &profile.part_message),
            (&self.alt_nicks, &profile.alt_nicks),
            (&self.display_name, &profile.display_name),
            (&self.channels, &profile.channels),
            (&self.sasl_username, &profile.sasl_username),
            (&self.avatar_url, &profile.avatar_url),
        ] {
            field.update(cx, |field, cx| field.set_text(value, cx));
        }
        let (saved_server, saved_sasl) = saved_passwords(&profile);
        self.saved_server_password = saved_server;
        self.saved_sasl_password = saved_sasl;
        self.changing_server_password = false;
        self.changing_sasl_password = false;
        self.sasl_public_key = None;
        let draft = self.drafts.get(&profile.id).cloned().unwrap_or_default();
        // An unfinished change of a saved password is dropped on a switch.
        let (draft_server, draft_sasl) = (
            if saved_server {
                String::new()
            } else {
                draft.server
            },
            if saved_sasl {
                String::new()
            } else {
                draft.sasl
            },
        );
        self.remember_server_password = !saved_server && draft.save_server;
        self.remember_sasl_password = !saved_sasl && draft.save_sasl;
        for (field, saved, key, draft) in [
            (
                &self.server_password,
                saved_server,
                Key::ServerPasswordPlaceholder,
                draft_server,
            ),
            (
                &self.sasl_password,
                saved_sasl,
                Key::SaslPassword,
                draft_sasl,
            ),
        ] {
            let placeholder = i18n.text(if saved {
                Key::CredentialNewPlaceholder
            } else {
                key
            });
            field.update(cx, |field, cx| {
                field.set_text(&draft, cx);
                field.set_placeholder(&placeholder, cx);
            });
        }
        self.filehost_url
            .update(cx, |field, cx| field.set_text(&profile.filehost.url, cx));
        self.filehost_username.update(cx, |field, cx| {
            field.set_text(&profile.filehost.username, cx)
        });
        // Nothing typed for a FILEHOST credential is kept across a switch.
        for (which, saved) in [
            (Credential::FileHostBasic, profile.filehost.basic_saved),
            (Credential::FileHostBearer, profile.filehost.bearer_saved),
        ] {
            self.set_saved(which, saved, i18n, cx);
        }
        self.server_list_open = false;
        self.sasl_list_open = false;
        self.encoding_list_open = false;
    }
}

/// Why a key file could not be used.
enum KeyFileError {
    /// The file was read but is not an unencrypted P-256 PEM key.
    Key(KeyError),
    /// The file could not be read (the system's wording).
    Io(String),
}

/// The most of a key file that is read; a P-256 PEM key is a few hundred
/// bytes, so anything near this size is not one.
const MAX_KEY_FILE_BYTES: u64 = 16 * 1024;

/// The pane font sizes as shown in their fields, in [`FontTarget`] order.
pub(crate) fn font_size_texts(fonts: &FontSet) -> [String; 6] {
    [
        fonts.channel_log_font_size,
        fonts.combined_log_font_size,
        fonts.member_list_font_size,
        fonts.channel_tree_font_size,
        fonts.input_font_size,
        fonts.time_font_size,
    ]
    .map(|size| size.to_string())
}

impl SettingsForm {
    /// The fonts the inputs hold. An empty or invalid size is the standard
    /// one, or an error when `strict`, which snapshots use; unfinished text
    /// while switching sides is not worth refusing.
    pub(crate) fn typed_fonts(&self, cx: &App, strict: bool) -> Result<FontSet, String> {
        let value = |field: &Entity<TextInput>| field.read(cx).text().trim().to_owned();
        let standard = FontSet::default();
        let size = |index: usize, standard: u16| -> Result<u16, String> {
            let text = value(&self.font_sizes[index]);
            match font_size_text_value(&text) {
                Some(size) => Ok(size),
                None if text.is_empty() || !strict => Ok(standard),
                None => Err(i18n_error(self.values.language, Key::FontSizeInvalid)),
            }
        };
        Ok(FontSet {
            channel_log_font: value(&self.channel_log_font),
            combined_log_font: value(&self.combined_log_font),
            member_list_font: value(&self.member_list_font),
            channel_tree_font: value(&self.channel_tree_font),
            input_font: value(&self.input_font),
            time_font: value(&self.time_font),
            channel_log_font_size: size(0, standard.channel_log_font_size)?,
            combined_log_font_size: size(1, standard.combined_log_font_size)?,
            member_list_font_size: size(2, standard.member_list_font_size)?,
            channel_tree_font_size: size(3, standard.channel_tree_font_size)?,
            input_font_size: size(4, standard.input_font_size)?,
            time_font_size: size(5, standard.time_font_size)?,
        })
    }

    /// The shared, light and dark font sets with `typed` in the place the
    /// inputs show: the shared ones, or the shown theme's own when they are
    /// separate.
    pub(crate) fn font_sets_with(
        &self,
        typed: FontSet,
    ) -> (FontSet, Option<FontSet>, Option<FontSet>) {
        let appearance = &self.values.appearance;
        let mut sets = (
            appearance.fonts.clone(),
            appearance.light_fonts.clone(),
            appearance.dark_fonts.clone(),
        );
        if !appearance.split_fonts {
            sets.0 = typed;
        } else if self.font_side_dark {
            sets.2 = Some(typed);
        } else {
            sets.1 = Some(typed);
        }
        sets
    }

    /// Puts the typed fonts into `values`, so what the inputs show next is
    /// the stored state.
    pub(crate) fn stash_fonts(&mut self, cx: &App) {
        if let Ok(typed) = self.typed_fonts(cx, false) {
            let (fonts, light, dark) = self.font_sets_with(typed);
            let appearance = &mut self.values.appearance;
            (
                appearance.fonts,
                appearance.light_fonts,
                appearance.dark_fonts,
            ) = (fonts, light, dark);
        }
    }

    /// The font inputs with what they show of `fonts`.
    fn font_texts(&self, fonts: &FontSet) -> impl Iterator<Item = (&Entity<TextInput>, String)> {
        let names = [
            (&self.channel_log_font, fonts.channel_log_font.clone()),
            (&self.combined_log_font, fonts.combined_log_font.clone()),
            (&self.member_list_font, fonts.member_list_font.clone()),
            (&self.channel_tree_font, fonts.channel_tree_font.clone()),
            (&self.input_font, fonts.input_font.clone()),
            (&self.time_font, fonts.time_font.clone()),
        ];
        let sizes = self.font_sizes.iter().zip(font_size_texts(fonts));
        names.into_iter().chain(sizes)
    }

    /// Shows `fonts` in the inputs.
    pub(crate) fn show_fonts(&self, fonts: &FontSet, cx: &mut App) {
        for (field, text) in self.font_texts(fonts) {
            field.update(cx, |field, cx| field.set_text(&text, cx));
        }
    }

    /// Switches between shared and separate light and dark fonts. The first
    /// time on, both start as the shared fonts; turning it off keeps the
    /// separate ones for the next time.
    pub(crate) fn set_split_fonts(&mut self, on: bool, cx: &mut App) {
        self.stash_fonts(cx);
        self.values.appearance.set_split_fonts(on);
        let fonts = self.values.appearance.fonts(self.font_side_dark).clone();
        self.show_fonts(&fonts, cx);
    }

    /// Shows the fonts of the light or dark theme.
    pub(crate) fn select_font_side(&mut self, dark: bool, cx: &mut App) {
        self.stash_fonts(cx);
        self.font_side_dark = dark;
        let fonts = self.values.appearance.fonts(dark).clone();
        self.show_fonts(&fonts, cx);
    }

    /// The size of a font as the form holds it: the typed whole number of
    /// px, or the standard size while the text is not one.
    pub(crate) fn font_size(&self, target: FontTarget, cx: &App) -> u16 {
        let standard = FontSet::default();
        font_size_text_value(self.font_sizes[target as usize].read(cx).text()).unwrap_or(
            match target {
                FontTarget::ChannelLog => standard.channel_log_font_size,
                FontTarget::CombinedLog => standard.combined_log_font_size,
                FontTarget::MemberList => standard.member_list_font_size,
                FontTarget::ChannelTree => standard.channel_tree_font_size,
                FontTarget::Input => standard.input_font_size,
                FontTarget::Time => standard.time_font_size,
            },
        )
    }

    /// Changes a size by `delta` px, within the allowed range.
    #[cfg(test)]
    pub(crate) fn step_font_size(&self, target: FontTarget, delta: i32, cx: &mut App) {
        let next = i32::from(self.font_size(target, cx)) + delta;
        self.set_font_size(target, next.clamp(0, i32::from(u16::MAX)) as u16, cx);
    }

    /// Sets a size, within the allowed range.
    pub(crate) fn set_font_size(&self, target: FontTarget, size: u16, cx: &mut App) {
        let size = size.clamp(
            cayenchat_storage::MIN_FONT_SIZE,
            cayenchat_storage::MAX_FONT_SIZE,
        );
        self.font_sizes[target as usize]
            .update(cx, |field, cx| field.set_text(&size.to_string(), cx));
    }
}

/// A font size field's text as a size, when it is a whole number of px within
/// the allowed range.
fn font_size_text_value(text: &str) -> Option<u16> {
    text.trim().parse().ok().filter(|size| {
        (cayenchat_storage::MIN_FONT_SIZE..=cayenchat_storage::MAX_FONT_SIZE).contains(size)
    })
}

/// Reads `path` as an unencrypted PKCS#8 or SEC1 PEM key. Only the first
/// [`MAX_KEY_FILE_BYTES`] + 1 bytes are read, so a huge file is refused
/// without being loaded.
fn read_key_file(path: &std::path::Path) -> Result<cayenchat_irc_core::SecretText, KeyFileError> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|error| KeyFileError::Io(error.to_string()))?;
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    file.take(MAX_KEY_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| KeyFileError::Io(error.to_string()))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| KeyFileError::Key(KeyError::NotPem))?;
    cayenchat_irc_core::import_sasl_key_pem(text).map_err(KeyFileError::Key)
}

/// A saved server whose host the settings change (#973).
struct HostChange {
    /// The saved profile the change was found against: the old host, and
    /// what the deletion compares with the settings file (#1888).
    shown: ServerProfile,
    new: String,
}

/// What follows once a host change's old passwords are deleted (#973).
#[derive(Clone, Copy)]
enum AfterHostChange {
    /// Save the new host in the background.
    Autosave,
    /// Save the servers as shown (the Save button).
    Save,
}

/// Which of a server's passwords: the two it connects with, and the manual
/// FILEHOST credentials (#1395).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Credential {
    Server,
    Sasl,
    FileHostBasic,
    FileHostBearer,
}

impl Credential {
    const ALL: [Self; 4] = [
        Self::Server,
        Self::Sasl,
        Self::FileHostBasic,
        Self::FileHostBearer,
    ];

    /// Whether `profile` notes that this password is saved.
    fn noted(self, profile: &ServerProfile) -> bool {
        match self {
            Self::Server => profile.server_password_saved(),
            Self::Sasl => profile.sasl_password_saved(),
            Self::FileHostBasic => profile.filehost.basic_saved,
            Self::FileHostBearer => profile.filehost.bearer_saved,
        }
    }

    /// Notes in the profile that this password is saved or gone.
    pub(crate) fn note(self, profile: &mut ServerProfile, saved: bool) {
        match self {
            Self::Server => profile.set_server_password_saved(saved),
            Self::Sasl => profile.set_sasl_password_saved(saved),
            Self::FileHostBasic => profile.filehost.basic_saved = saved,
            Self::FileHostBearer => profile.filehost.bearer_saved = saved,
        }
    }

    fn key(self, profile: &str) -> SecretKey {
        match self {
            Self::Server => SecretKey::server_password(profile),
            Self::Sasl => SecretKey::sasl_password(profile),
            Self::FileHostBasic => SecretKey::filehost_basic(profile),
            Self::FileHostBearer => SecretKey::filehost_bearer(profile),
        }
    }

    /// The text of the empty field.
    fn placeholder(self, saved: bool) -> Key {
        match (self, saved) {
            (_, true) => Key::CredentialNewPlaceholder,
            (Self::Server, false) => Key::ServerPasswordPlaceholder,
            (Self::Sasl, false) => Key::SaslPassword,
            (Self::FileHostBasic, false) => Key::FilehostBasicPassword,
            (Self::FileHostBearer, false) => Key::FilehostBearerToken,
        }
    }
}

impl SettingsForm {
    pub(crate) fn credential_field(&self, which: Credential) -> &Entity<TextInput> {
        match which {
            Credential::Server => &self.server_password,
            Credential::Sasl => &self.sasl_password,
            Credential::FileHostBasic => &self.filehost_basic,
            Credential::FileHostBearer => &self.filehost_bearer,
        }
    }

    fn changing_mut(&mut self, which: Credential) -> &mut bool {
        match which {
            Credential::Server => &mut self.changing_server_password,
            Credential::Sasl => &mut self.changing_sasl_password,
            Credential::FileHostBasic => &mut self.changing_filehost_basic,
            Credential::FileHostBearer => &mut self.changing_filehost_bearer,
        }
    }

    /// Whether the password is shown as saved (Change, Delete), as being
    /// changed (a field, Save and Cancel), or neither (a field and the
    /// "save password" box).
    pub(crate) fn credential_state(&self, which: Credential) -> (bool, bool) {
        match which {
            Credential::Server => (self.saved_server_password, self.changing_server_password),
            Credential::Sasl => (self.saved_sasl_password, self.changing_sasl_password),
            Credential::FileHostBasic => (self.saved_filehost_basic, self.changing_filehost_basic),
            Credential::FileHostBearer => {
                (self.saved_filehost_bearer, self.changing_filehost_bearer)
            }
        }
    }

    /// Whether the unsaved password is to be saved with the settings. A
    /// FILEHOST credential has no such box.
    pub(crate) fn remember(&self, which: Credential) -> bool {
        match which {
            Credential::Server => self.remember_server_password,
            Credential::Sasl => self.remember_sasl_password,
            Credential::FileHostBasic | Credential::FileHostBearer => false,
        }
    }

    pub(crate) fn set_remember(&mut self, which: Credential, remember: bool) {
        match which {
            Credential::Server => self.remember_server_password = remember,
            Credential::Sasl => self.remember_sasl_password = remember,
            Credential::FileHostBasic | Credential::FileHostBearer => {}
        }
    }

    /// Records that the password is now saved or gone, and empties its field
    /// so what was typed does not stay in the form.
    fn set_saved(&mut self, which: Credential, saved: bool, i18n: &Localizer, cx: &mut App) {
        match which {
            Credential::Server => self.saved_server_password = saved,
            Credential::Sasl => self.saved_sasl_password = saved,
            Credential::FileHostBasic => self.saved_filehost_basic = saved,
            Credential::FileHostBearer => self.saved_filehost_bearer = saved,
        }
        self.set_remember(which, false);
        *self.changing_mut(which) = false;
        let placeholder = i18n.text(which.placeholder(saved));
        self.credential_field(which).update(cx, |field, cx| {
            field.set_text("", cx);
            field.set_placeholder(&placeholder, cx);
        });
    }
}

/// Writes a saved note of the server `id` to the file at once, like a
/// connection's note, so that the file is the newer one when a save follows
/// its notes. `deleted` is the key of a delete and the server as it was when
/// Delete was asked for. False, with nothing to be noted anywhere, when the
/// file now sends that key elsewhere: the note stands for the new
/// destination's entry, which may have been saved since (#1889). After an
/// error nothing is to be noted either: the window keeps showing what the
/// file says, so the user can do the same again (#2014).
fn note_in_file(
    id: &str,
    deleted: Option<(&ServerProfile, SecretKey)>,
    note: impl FnOnce(&mut ServerProfile),
) -> Result<bool, String> {
    let (_, moved) = settings_file::update(|file| {
        let mut moved = false;
        if let Some(server) = file.profile_mut(id) {
            moved =
                deleted.is_some_and(|(shown, key)| !same_secret_destination(server, shown, &key));
            if !moved {
                note(server);
            }
        }
        Ok(moved)
    })?;
    Ok(!moved)
}

/// Whether the profile is noted as having saved server and SASL passwords.
/// Showing a server never reads the credential store, which can ask the user
/// for permission; the note is corrected when a connection reads the store.
fn saved_passwords(profile: &ServerProfile) -> (bool, bool) {
    (
        profile.server_password_saved(),
        profile.sasl_password_saved(),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    Connection,
    Application,
    Appearance,
    Keyboard,
    Notifications,
    Ircv3,
    ImageUpload,
    Credentials,
    Experimental,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FontTarget {
    ChannelLog,
    CombinedLog,
    MemberList,
    ChannelTree,
    Input,
    Time,
}

/// The auto-join dialog of the selected server: one row per entry, in JOIN
/// order. The rows are a draft: only Save writes them to the form's
/// `channels` field; closing any other way drops them.
pub(crate) struct AutoJoinDialog {
    pub(crate) rows: Vec<AutoJoinRow>,
    /// Why the last Save could not write the file.
    pub(crate) error: Option<String>,
    /// Holds the keyboard focus while no row is being edited, so typing and
    /// Tab never reach the form behind the dialog.
    pub(crate) focus: FocusHandle,
    /// Scroll position of the row list, which follows Tab like the pane does.
    pub(crate) scroll: ScrollHandle,
}

pub(crate) struct AutoJoinRow {
    pub(crate) name: Entity<TextInput>,
    pub(crate) enabled: bool,
}

impl AutoJoinDialog {
    /// The draft as the `channels` field writes it.
    fn channels(&self, cx: &App) -> String {
        let entries: Vec<AutoJoinEntry> = self
            .rows
            .iter()
            .map(|row| AutoJoinEntry {
                name: row.name.read(cx).text().to_owned(),
                enabled: row.enabled,
            })
            .collect();
        cayenchat_storage::format_auto_join(&entries)
    }
}

/// The color picker open under one color row of the appearance settings.
pub(crate) struct OpenColorPicker {
    /// The `#RRGGBB` field the picker edits.
    pub(crate) field: Entity<TextInput>,
    pub(crate) picker: Entity<color_picker::ColorPicker>,
    /// Keep the picker and the field in step while this exists.
    _subscriptions: Vec<Subscription>,
}

pub(crate) struct SettingsWindow {
    pub(crate) owner: WindowHandle<ChatWindow>,
    pub(crate) settings: SettingsForm,
    pub(crate) feedback: Option<String>,
    /// The translation rows of the Experimental tab (#1162).
    pub(crate) translation: crate::translation_settings::TranslationSettings,
    pub(crate) tab: SettingsTab,
    /// Where the focus waits while no field has it, so Escape still reaches
    /// the window.
    pub(crate) nav_focus: FocusHandle,
    /// Counts the times the tab was changed from outside the Kit's sidebar;
    /// a new value gives the Kit's `Settings` a new state that opens on `tab`.
    pub(crate) kit_generation: u32,
    /// Frames still allowed to scroll to the field Tab moved to: the first
    /// renders before the field is painted at its new place, the second after.
    reveal_focus: u8,
    /// Where the Kit's `Settings` was last painted, and the direction of the
    /// Tab being followed there (see `reveal_focused`).
    kit_bounds: Option<Bounds<Pixels>>,
    reveal_forward: bool,
    tab_wrap: Option<TabWrap>,
    /// Imported themes and the state of the theme actions (#962).
    pub(crate) themes: crate::theme_settings::ThemeUi,
    /// Whether this window's platform can blur what lies behind it, read
    /// from the window on each render (#1018).
    pub(crate) blur_supported: bool,
    /// Whether the blur strength can be chosen there (macOS only), with the
    /// strength slider's painted track and keyboard focus (#1018).
    pub(crate) blur_radius_supported: bool,
    pub(crate) color_picker: Option<OpenColorPicker>,
    /// A key being recorded for a shortcut (the Keyboard tab).
    pub(crate) shortcut_recording: Option<shortcut_settings::ShortcutRecording>,
    /// The system's font names, listed when a font dropdown is first drawn.
    pub(crate) fonts: Vec<SharedString>,
    /// The dropdown of each font name with the default label it was built with
    /// (the language may change); the form's text field holds the value.
    pub(crate) font_selects: [Option<(crate::settings_kit::FontSelect, String)>; 6],
    pub(crate) i18n: Localizer,
    /// Result of probing the system credential store; `None` while checking.
    pub(crate) system_store: Option<Result<(), String>>,
    /// Originals a switch of the credential backend could not delete, as the
    /// record file says (#1208); an error when it cannot be read.
    pub(crate) leftovers: Result<cayenchat_storage::credentials::leftovers::Leftovers, String>,
    /// Access token being entered to connect an image hosting account.
    pub(crate) upload_token: Entity<TextInput>,
    /// API key of the external translation server being entered (#1390).
    /// Emptied once saved; a saved key is never shown.
    pub(crate) translation_key: Entity<TextInput>,
    pub(crate) upload_connected: bool,
    pub(crate) upload_token_open: bool,
    /// What the settings file last received from this window; edits that
    /// differ from it are saved after a short pause.
    pub(crate) saved: Settings,
    pub(crate) window: AnyWindowHandle,
    autosave: Option<Task<()>>,
    /// The Kit input being typed in, with the subscription that commits the
    /// shown server's text when it loses focus (see `watch_kit_input`).
    kit_input_blur: Option<(FocusHandle, Subscription)>,
    /// Set by the capture of an Escape that reached a Kit input holding
    /// uncommitted IME text: the input ends the composition before the key
    /// reaches `escape_key_down`, which must still leave the window alone.
    kit_escape_composing: bool,
    /// Why the latest edits could not be saved, shown until they can be.
    pub(crate) autosave_error: Option<String>,
    /// Secrets of removed servers that could not be deleted yet; every save
    /// tries them again.
    forget_pending: Vec<SecretKey>,
    /// A host change waits for its confirmation or for the deletion of the
    /// passwords that belong to the old host (#973).
    host_change_open: bool,
    /// Credential writes, deletions and moves of the store thread that this
    /// window waits for (passwords, SASL keys, a switch of the store). While
    /// any is pending the window neither closes nor shows another server:
    /// what finishes them is bound to this window and the server shown (D087).
    store_waits: usize,
    /// A question whether to discard what is not saved (a new server's
    /// draft, or edits a save failed for) is open; closing again meanwhile
    /// does not ask a second time.
    pub(crate) leave_prompt_open: bool,
    /// This window has read or written the settings file. If the file is
    /// missing after that, it was moved away, and saving the form would bring
    /// back what it held (#1938).
    pub(crate) file_seen: bool,
    /// Why the shown server's typed text was not taken over (a bad port, no
    /// hostname). The text stays in its fields and the saved server is left
    /// as it was, until the text is valid.
    pub(crate) field_error: Option<String>,
    /// A file chooser could not be opened; said above the page until closed
    /// or a chooser opens.
    pub(crate) chooser_failed: bool,
    /// Why Publish or Remove could not be started for our own avatar, or
    /// how an avatar image upload went.
    pub(crate) avatar_feedback: Option<String>,
    /// Servers whose icon was registered or updated and not yet saved; once
    /// the servers are saved, the chat window fetches those icons again.
    pub(crate) avatar_refresh: Vec<String>,
    /// The avatar image file being read off the UI thread; a newer drop or
    /// choice replaces it.
    pub(crate) avatar_file_read: Option<Task<()>>,
    /// Avatar images on their way to the image host; the target is the
    /// server profile whose avatar URL draft receives the link.
    pub(crate) avatar_upload: AttachmentFlow<String>,
    /// The square selection for an avatar image, before uploading it.
    pub(crate) avatar_editor: Option<avatar_editor::AvatarEditor>,
    /// The auto-join list being edited in its own dialog.
    pub(crate) auto_join: Option<AutoJoinDialog>,
    /// An avatar image is being decoded or encoded.
    pub(crate) avatar_opening: bool,
    /// The quick icon section at the top of the Connection tab is expanded.
    /// Only a view state: it is never saved and sends nothing.
    pub(crate) avatar_quick_open: bool,
    /// The registered icon the quick section draws, the only one this
    /// window keeps; a replaced one waits in `icon_retired` for the next
    /// render to free its texture.
    pub(crate) icon_image: Option<std::sync::Arc<gpui::RenderImage>>,
    pub(crate) icon_retired: Vec<std::sync::Arc<gpui::RenderImage>>,
    /// Keyboard focus of that section's disclosure header.
    pub(crate) avatar_toggle_focus: FocusHandle,
    /// Id of the running upload that was started in the quick
    /// section, so finishing it registers the icon.
    pub(crate) avatar_upload_registers: Option<u64>,
    /// The latest feedback is about the image host, so the quick section
    /// offers the way to the Image Upload tab.
    pub(crate) avatar_setup_link: bool,
    /// The server whose quick icon section sent the user to the Image
    /// Upload tab, to return to.
    pub(crate) avatar_return: Option<String>,
    /// Observers of `settings`' fields; replaced with the form.
    _field_subscriptions: Vec<Subscription>,
    /// Whether the connection button was last drawn as Disconnect, so the window is
    /// redrawn only when a connection comes up or goes down.
    pub(crate) connected_shown: bool,
    /// The conversation log status as last drawn, so a failure that comes
    /// by itself redraws the window.
    pub(crate) log_status_shown: Option<cayenchat_storage::chatlog::Status>,
    /// The system's login-startup registration as last read; never stored in
    /// the settings file (#153).
    /// `None` until the first read finishes.
    pub(crate) autostart: Option<Result<autostart::AutostartStatus, String>>,
    /// A change is being made; the checkbox ignores clicks until it ends.
    pub(crate) autostart_busy: bool,
    /// Counts reads and changes, so an older answer never replaces a newer one.
    autostart_generation: u64,
    _subscriptions: Vec<Subscription>,
}

/// What a save writes of the server list (#634).
///
/// A write starts from a copy of `SettingsForm::values`, which holds choices
/// and the server text already taken over. Colors, fonts and declared text
/// items are read from their `TextInput`s into that copy (`snapshot_with`)
/// without going back to `values`. The copy goes to the file and
/// `SettingsWindow::saved` (`write_form`), and from `saved` alone to the chat
/// window (`apply_to_chat_window`). D021 lists what commits each kind of
/// setting.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveMode {
    /// The registered servers as committed so far. A draft and text still
    /// being typed are left out, and no password is stored.
    Committed,
    /// The servers as shown, including a draft, and the typed passwords.
    Explicit,
}

/// See `SettingsWindow::reveal_focus`.
const REVEAL_FRAMES: u8 = 2;

/// Frames the Kit's page may take to scroll to a field Tab moved to: the list
/// paints only the rows near its view, so a far field is approached a view at
/// a time.
const KIT_REVEAL_FRAMES: u8 = 12;

/// The top of the Kit's page that its title covers, which is not the view of
/// the rows below it.
const KIT_PAGE_HEADER: Pixels = px(72.);

/// The widest the Kit's sidebar can be dragged (see `settings_kit`); what
/// lies to the right of it is the page.
pub(crate) const KIT_SIDEBAR_MAX: Pixels = px(300.);

/// How often a Tab that wrapped out of the page is tried again after the page
/// scrolled, and the frames each try waits for the scrolled page to paint.
const TAB_WRAP_RETRIES: u8 = 8;
const TAB_WRAP_FRAMES: u8 = 3;

/// A Tab that started in the Kit's page, followed until it lands in the page
/// again or the page cannot scroll any further.
struct TabWrap {
    /// The field the Tab started at, and where its top was painted.
    from: FocusHandle,
    from_top: Pixels,
    forward: bool,
    left: u8,
    /// Frames still to wait for the page to paint after a scroll.
    wait: u8,
}

/// Pause after the last edit before settings are written.
pub(crate) const AUTOSAVE_DELAY: Duration = Duration::from_millis(500);

pub(crate) fn settings_field(label: &str, input: Entity<TextInput>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(settings_theme::label_column().child(label.to_owned()))
        .child(div().flex_1().min_w_0().child(input))
}

/// Width of the `#RRGGBB` field of a color row: seven characters and padding.
const COLOR_FIELD_WIDTH: f32 = 76.;
/// Width of a font name field.
pub(crate) const FONT_FIELD_WIDTH: f32 = 200.;
/// Width of one color cell: the swatch, the gap and the field.
pub(crate) const COLOR_CELL_WIDTH: f32 = 24. + 4. + COLOR_FIELD_WIDTH;

impl SettingsWindow {
    pub(crate) fn select_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.settings.values.language = language;
        self.show_language(cx);
        self.feedback = None;
        cx.notify();
    }

    /// Shows the window in the language of the form's values.
    fn show_language(&mut self, cx: &mut Context<Self>) {
        self.i18n = Localizer::new(self.settings.values.language);
        let (window, title) = (self.window, self.i18n.text(Key::SettingsTitle));
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, _| window.os_set_title(&title));
        });
        for (field, key) in [
            (&self.settings.custom_host, Key::ServerHostPlaceholder),
            (&self.settings.nickname, Key::Nickname),
            (&self.settings.username, Key::UsernamePlaceholder),
            (&self.settings.realname, Key::RealnamePlaceholder),
            (&self.settings.quit_message, Key::QuitMessagePlaceholder),
            (
                &self.settings.sleep_quit_message,
                Key::SleepQuitMessagePlaceholder,
            ),
            (&self.settings.part_message, Key::PartMessagePlaceholder),
            (&self.settings.alt_nicks, Key::AltNicksPlaceholder),
            (&self.settings.display_name, Key::DisplayNamePlaceholder),
            (
                &self.settings.server_password,
                if self.settings.saved_server_password {
                    Key::CredentialNewPlaceholder
                } else {
                    Key::ServerPasswordPlaceholder
                },
            ),
            (&self.settings.sasl_username, Key::SaslAccountPlaceholder),
            (
                &self.settings.sasl_password,
                if self.settings.saved_sasl_password {
                    Key::CredentialNewPlaceholder
                } else {
                    Key::SaslPassword
                },
            ),
            (&self.settings.filehost_username, Key::FilehostUsername),
            (
                &self.settings.filehost_basic,
                Credential::FileHostBasic.placeholder(self.settings.saved_filehost_basic),
            ),
            (
                &self.settings.filehost_bearer,
                Credential::FileHostBearer.placeholder(self.settings.saved_filehost_bearer),
            ),
            (&self.settings.channel_log_font, Key::FontSystemPlaceholder),
            (&self.settings.combined_log_font, Key::FontSystemPlaceholder),
            (&self.settings.member_list_font, Key::FontSystemPlaceholder),
            (&self.settings.channel_tree_font, Key::FontSystemPlaceholder),
            (&self.settings.input_font, Key::FontSystemPlaceholder),
            (&self.settings.time_font, Key::FontMonospacePlaceholder),
        ] {
            let placeholder = self.i18n.text(key);
            field.update(cx, |field, cx| field.set_placeholder(&placeholder, cx));
        }
        let placeholder = self.i18n.text(Key::FontSizePlaceholder);
        self.translate_item_fields(cx);
        for field in &self.settings.font_sizes {
            field.update(cx, |field, cx| field.set_placeholder(&placeholder, cx));
        }
    }

    pub(crate) fn new(
        owner: WindowHandle<ChatWindow>,
        values: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The title given at window creation reaches X11 only as Latin-1 `WM_NAME`;
        // setting it again also writes the UTF-8 `_NET_WM_NAME` (issue #143).
        let i18n = Localizer::new(values.language);
        window.os_set_title(&i18n.text(Key::SettingsTitle));
        settings_theme::refresh(cx);
        let settings = SettingsForm::new(values, &i18n, cx);
        let upload_token = cx.new(|cx| {
            crate::input::settings_field(&i18n.text(Key::ImageTokenPlaceholder), "", true, cx)
        });
        let translation_key = cx.new(|cx| {
            crate::input::settings_field(
                &i18n.text(Key::TranslationServerKeyPlaceholder),
                "",
                true,
                cx,
            )
        });
        let mut subscriptions = vec![cx.observe_self(|this, cx| this.schedule_autosave(cx))];
        let field_subscriptions = Self::observe_fields(&settings, window, cx);
        // The connection button follows the chat window's connections. The
        // chat window opens this window from its own update, when its window
        // cannot be read yet, so subscribe once that update has returned.
        cx.defer_in(window, |this, _, cx| {
            if let Ok(chat) = this.owner.entity(cx) {
                let mut webui = chat.read(cx).webui.status;
                this._subscriptions
                    .push(cx.observe(&chat, move |this, chat, cx| {
                        let status = chat.read(cx).webui.status;
                        if status != webui
                            || this.selected_connected(cx) != this.connected_shown
                            || chat.read(cx).conversation_logs.status() != this.log_status_shown
                        {
                            webui = status;
                            cx.notify();
                        }
                    }));
            }
        });
        subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            this.window_activation_changed(active, cx);
            // Another process may write the settings while this window is in
            // the background, so leaving saves what is pending and coming
            // back reads what changed (#147).
            if active {
                this.reload_changed_settings(cx);
                this.sync_translation_models(cx);
            } else {
                this.autosave_now(None, cx);
            }
        }));
        // Leaving saves everything, including a password field that still
        // has focus.
        let view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            view.update(cx, |this, cx| {
                this.draft_allows_leaving(window, cx) && this.save_or_discard(false, window, cx)
            })
            .unwrap_or(true)
        });
        subscriptions.push(cx.on_app_quit(|this, cx| {
            this.autosave_now(None, cx);
            secrets::flush(cx, std::time::Duration::from_secs(2));
            async {}
        }));
        // The registered icon needs the chat's avatar cache even while avatars
        // are off; it is released again when this window closes.
        cx.defer(move |cx| {
            let _ = owner.update(cx, |chat, _, _| chat.avatars.set_icon_wanted(true));
        });
        subscriptions.push(cx.on_release(move |_, cx| {
            cx.defer(move |cx| {
                let _ = owner.update(cx, |chat, _, _| chat.avatars.set_icon_wanted(false));
            });
        }));
        let saved = settings.values.clone();
        let mut this = Self {
            owner,
            settings,
            feedback: None,
            translation: crate::translation_settings::TranslationSettings::new(),
            tab: SettingsTab::Connection,
            nav_focus: cx.focus_handle(),
            kit_generation: 0,
            reveal_focus: 0,
            kit_bounds: None,
            reveal_forward: true,
            tab_wrap: None,
            themes: crate::theme_settings::ThemeUi::new(crate::theme::current(cx).dark, cx),
            blur_supported: true,
            blur_radius_supported: false,
            color_picker: None,
            shortcut_recording: None,
            fonts: Vec::new(),
            font_selects: Default::default(),
            i18n,
            system_store: None,
            leftovers: settings_file::load_leftovers(),
            upload_token,
            translation_key,
            upload_connected: false,
            upload_token_open: false,
            saved,
            window: window.window_handle(),
            autosave: None,
            kit_input_blur: None,
            kit_escape_composing: false,
            autosave_error: None,
            forget_pending: Vec::new(),
            host_change_open: false,
            store_waits: 0,
            leave_prompt_open: false,
            file_seen: false,
            field_error: None,
            chooser_failed: false,
            avatar_feedback: None,
            avatar_refresh: Vec::new(),
            avatar_file_read: None,
            avatar_upload: AttachmentFlow::default(),
            avatar_editor: None,
            auto_join: None,
            avatar_opening: false,
            avatar_quick_open: false,
            icon_image: None,
            icon_retired: Vec::new(),
            avatar_toggle_focus: cx.focus_handle().tab_stop(true),
            avatar_upload_registers: None,
            avatar_setup_link: false,
            avatar_return: None,
            _field_subscriptions: field_subscriptions,
            connected_shown: false,
            log_status_shown: None,
            autostart: None,
            autostart_busy: false,
            autostart_generation: 0,
            _subscriptions: subscriptions,
        };
        let avatar_url = this.settings.avatar_url.clone();
        this._subscriptions.push(cx.subscribe_in(
            &avatar_url,
            window,
            |this, _, paste: &crate::input::ClipboardImagePaste, window, cx| {
                this.paste_avatar_image(&paste.0, window, cx);
            },
        ));
        // The Kit paints the form's fields lazily and as its own inputs, so
        // the focus waits on the page itself and Escape still reaches the
        // window.
        window.focus(&this.nav_focus, cx);
        this.refresh_autostart(cx);
        this.probe_system_store(cx);
        this.refresh_upload_account(cx);
        this
    }

    /// Schedules the autosave after an edit to any text field and refreshes
    /// the pending-changes notes. A server field is only saved once it loses
    /// focus (or the window is left or the server is connected), so a value
    /// still being typed is never applied.
    fn observe_fields(
        settings: &SettingsForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let mut subscriptions = Vec::new();
        for field in settings.server_text_fields() {
            let handle = field.focus_handle(cx);
            subscriptions.push(cx.on_focus_out(&handle, window, |this, _, window, cx| {
                this.autosave_now(Some(window), cx)
            }));
        }
        for field in settings.text_fields() {
            subscriptions.push(cx.observe(field, |this, _, cx| {
                this.schedule_autosave(cx);
                // Shows or hides the unsaved-changes note.
                cx.notify();
            }));
        }
        for field in [&settings.server_password, &settings.sasl_password] {
            subscriptions.push(cx.observe(field, |_, _, cx| cx.notify()));
        }
        subscriptions
    }

    /// The settings file, or `None` while there has been none. A file that
    /// cannot be read or is gone is an error: nothing may be saved for it.
    fn load_file(&self) -> Result<Option<Settings>, String> {
        let file = settings_file::load()?;
        if file.is_none() && self.file_seen {
            return Err(self.i18n.text(Key::SettingsFileMissing));
        }
        Ok(file)
    }

    /// Takes over what others (another client, the chat window) saved since
    /// this window last read or wrote the file, so that saving the form
    /// changes only what was edited here. `saved` is then what the file holds;
    /// the caller hands the chat window the difference
    /// ([`Self::apply_to_chat_window`]). Text being typed stays.
    ///
    /// An error means that the file cannot be read, or that it was there and
    /// is gone, and must not be written.
    fn follow_file(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(mut file) = self.load_file()? else {
            return Ok(());
        };
        self.file_seen = true;
        // Notes the chat window corrected and has not written are newer.
        let _ = self
            .owner
            .update(cx, |owner, _, _| owner.overlay_pending_notes(&mut file));
        if file == self.saved {
            return Ok(());
        }
        let mut edited = self.settings.values.clone();
        self.keep_selection_elsewhere(&mut edited);
        let mut merged = merge(&self.saved, &edited, &file)?;
        let base = std::mem::replace(&mut self.saved, file);
        let shown = self.settings.values.selected_server.clone();
        // Another client's selection does not switch the server shown here,
        // and showing this one is not an edit.
        let kept = merged.profile(&shown).is_some();
        self.settings.selected_elsewhere = kept && merged.selected_server != shown;
        if kept {
            merged.selected_server = shown;
        }
        let mine = std::mem::replace(&mut self.settings.values, merged);
        if self.settings.values.language != mine.language {
            self.show_language(cx);
        }
        self.follow_moved_servers(&base, &mine.selected_server, cx);
        if self.settings.values.selected_server == mine.selected_server {
            self.follow_shown_server(&base, &mine, cx);
        } else {
            // It was removed elsewhere.
            self.settings.show_selected(&self.i18n, cx);
            self.auto_join = None;
        }
        self.settings.follow_other_text(&base, &self.saved, cx);
        if self.settings.values.image_upload != mine.image_upload {
            self.refresh_upload_account(cx);
        }
        cx.notify();
        Ok(())
    }

    /// Puts the file's selection into `settings`, taken from the form, when
    /// the server shown here was not picked over it.
    fn keep_selection_elsewhere(&self, settings: &mut Settings) {
        if self.settings.selected_elsewhere {
            settings
                .selected_server
                .clone_from(&self.saved.selected_server);
        }
    }

    /// Compare the two file versions, so a local edit does not discard input.
    /// Drafts hold only IRC secrets. The fields still belong to the server
    /// shown before the merge, even if the file removed it (#1901, #1910).
    fn follow_moved_servers(&mut self, base: &Settings, shown: &str, cx: &mut Context<Self>) {
        let before = self.settings.drafts.len();
        self.settings.drafts.retain(|id, _| {
            self.settings.values.profile(id).is_some()
                && base
                    .profile(id)
                    .zip(self.saved.profile(id))
                    .is_none_or(|(was, now)| now.same_destination(was))
        });
        let mut dropped = self.settings.drafts.len() != before;
        if let Some((was, now)) = base.profile(shown).zip(self.saved.profile(shown)) {
            if !now.same_destination(was) {
                self.settings.sasl_public_key = None;
            }
            for which in Credential::ALL {
                let mode_changed = matches!(
                    which,
                    Credential::FileHostBasic | Credential::FileHostBearer
                ) && now.filehost.mode != was.filehost.mode;
                if !mode_changed && same_secret_destination(now, was, &which.key(shown)) {
                    continue;
                }
                dropped |= !self
                    .settings
                    .credential_field(which)
                    .read(cx)
                    .text()
                    .is_empty();
                let (saved, _) = self.settings.credential_state(which);
                self.settings.set_saved(which, saved, &self.i18n, cx);
            }
        }
        if dropped {
            self.feedback = Some(self.i18n.text(Key::CredentialInputDropped));
        }
    }

    /// Shows the merged values of the server on screen in its fields.
    fn follow_shown_server(&mut self, base: &Settings, mine: &Settings, cx: &mut Context<Self>) {
        let Some(now) = self.settings.values.selected_profile().cloned() else {
            return;
        };
        let (Some(base), Some(mine)) = (base.profile(&now.id), mine.profile(&now.id)) else {
            return;
        };
        for which in Credential::ALL {
            let (shown, changing) = self.settings.credential_state(which);
            if shown != which.noted(&now) && !changing {
                self.settings
                    .set_saved(which, which.noted(&now), &self.i18n, cx);
            }
        }
        // A port or an account typed for one host is not for another.
        let moved = mine.host_differs(&now.host);
        self.settings
            .follow_server_text(base, mine, &now, moved, cx);
        // A dialog with no edit follows the file; an edited draft is kept
        // and replaces the whole list on Save.
        let unedited = |dialog: &AutoJoinDialog| {
            let base = cayenchat_storage::parse_auto_join(&mine.channels);
            dialog.channels(cx) == cayenchat_storage::format_auto_join(&base)
        };
        if now.channels != mine.channels && self.auto_join.as_ref().is_some_and(unedited) {
            let rows = cayenchat_storage::parse_auto_join(&now.channels)
                .iter()
                .map(|entry| self.auto_join_row(&entry.name, entry.enabled, cx))
                .collect();
            if let Some(dialog) = &mut self.auto_join {
                dialog.rows = rows;
            }
        }
    }

    /// Shows what others saved, without waiting for a save of this window.
    pub(crate) fn reload_changed_settings(&mut self, cx: &mut Context<Self>) {
        // A file that cannot be read is reported by the next save.
        let _ = self.follow_file(cx);
        self.apply_to_chat_window(cx);
    }

    /// Forgets the passwords of profiles removed since `previous` (what this
    /// window last saved, not the file, which another process may have added
    /// servers to), and writes the settings file. Passwords are stored only
    /// by their own Save (#635), never here.
    fn commit_settings(
        &mut self,
        previous: &Settings,
        mut settings: Settings,
        cx: &mut Context<Self>,
    ) -> Result<Settings, String> {
        settings.servers.retain(|server| !server.host.is_empty());
        let previous_logging = diagnostics::configuration();
        diagnostics::configure(&settings.experimental)
            .map_err(|error| self.i18n.debug_log_error(&error))?;
        // The notes the chat window corrected without writing ride along.
        let _ = self
            .owner
            .update(cx, |owner, _, _| owner.overlay_pending_notes(&mut settings));
        let removed = removed_secret_keys(previous, &settings);
        if let Err(error) = settings_file::save(&settings) {
            let _ = diagnostics::configure(&previous_logging);
            return Err(error);
        }
        self.file_seen = true;
        let _ = self.owner.update(cx, |owner, _, _| owner.notes_written());
        // After the save: a failed save must not cost the secrets of profiles
        // the file still holds (#760). The deletion is done by the store
        // thread; one that fails is tried again by the next Save.
        self.forget_removed(removed, cx);
        Ok(settings)
    }

    /// The saved servers whose host `settings` changes while passwords sent
    /// as they are may still be stored for the old one (#973).
    fn host_changes(&self, settings: &Settings) -> Vec<HostChange> {
        settings
            .servers
            .iter()
            .filter_map(|server| {
                let saved = self.saved.profile(&server.id)?;
                (saved.host_differs(&server.host)
                    && (saved.has_host_bound_secrets() || saved.channel_key_scan_pending()))
                .then(|| HostChange {
                    shown: saved.clone(),
                    new: server.host.clone(),
                })
            })
            .collect()
    }

    /// Asks (when passwords are saved), deletes the old host's passwords and
    /// then saves again, which writes the new host. Cancelling, or a password
    /// that cannot be deleted, keeps the old host.
    fn start_host_change(
        &mut self,
        changes: Vec<HostChange>,
        then: AfterHostChange,
        cx: &mut Context<Self>,
    ) {
        if std::mem::replace(&mut self.host_change_open, true) {
            return;
        }
        let window = self.window;
        let title = self.i18n.text(Key::HostChangeTitle);
        let confirm = self.i18n.text(Key::HostChangeConfirm);
        let cancel = self.i18n.text(Key::Cancel);
        // A change whose notes do not tell yet (first channel key scan
        // pending) is asked about when the store holds one of its entries.
        let probe: Vec<Vec<SecretKey>> = changes
            .iter()
            .filter(|change| !change.shown.has_host_bound_secrets())
            .map(|change| change.shown.host_bound_secret_keys())
            .collect();
        let detail_of = |i18n: &Localizer, change: &HostChange| {
            i18n.host_change_detail(&change.shown.host, &change.new)
        };
        let asked = changes
            .iter()
            .find(|change| change.shown.has_host_bound_secrets())
            .map(|change| detail_of(&self.i18n, change));
        let probed_detail: Vec<String> = changes
            .iter()
            .filter(|change| !change.shown.has_host_bound_secrets())
            .map(|change| detail_of(&self.i18n, change))
            .collect();
        self.store_wait(cx);
        cx.spawn(async move |this, cx| {
            let mut detail = asked;
            if detail.is_none() && !probe.is_empty() {
                let found = this
                    .update(cx, |_, cx| {
                        secrets::run(cx, move |store| {
                            probe.into_iter().position(|keys| {
                                // A key that cannot be read counts as saved.
                                keys.iter().any(|key| !matches!(store.get(key), Ok(None)))
                            })
                        })
                    })
                    .ok();
                if let Some(found) = found {
                    // The store thread stopped: nothing is deleted, so ask.
                    let at = found.await.unwrap_or(Some(0));
                    detail = at.and_then(|at| probed_detail.get(at).cloned());
                }
            }
            let confirmed = match detail {
                None => true,
                Some(detail) => {
                    let answer = cx
                        .update_window(window, |_, window, cx| {
                            window.os_prompt(
                                PromptLevel::Warning,
                                &title,
                                Some(&detail),
                                &[PromptButton::ok(confirm), PromptButton::cancel(cancel)],
                                cx,
                            )
                        })
                        .ok();
                    match answer {
                        Some(answer) => answer.await == Ok(0),
                        None => false,
                    }
                }
            };
            let shown: Vec<ServerProfile> =
                changes.iter().map(|change| change.shown.clone()).collect();
            let deleting = if confirmed {
                this.update(cx, |_, cx| {
                    // Another client may have moved a server while the dialog
                    // was open: its entries then hold the new one's secrets.
                    secrets::run(cx, move |store| {
                        let mut failed = Vec::new();
                        for shown in &shown {
                            for key in shown.host_bound_secret_keys() {
                                if let Err(error) =
                                    delete_secret_for(store, shown, &key, settings_file::load)
                                {
                                    failed.push((key, error));
                                }
                            }
                        }
                        failed
                    })
                })
                .ok()
            } else {
                None
            };
            let failed =
                match deleting {
                    Some(deleting) => Some(deleting.await.unwrap_or_else(|| {
                        vec![(SecretKey::server_password(""), secrets::stopped())]
                    })),
                    None => None,
                };
            let _ = cx.update_window(window, |_, _, cx| {
                this.update(cx, |this, cx| {
                    this.store_done(cx);
                    this.host_change_done(&changes, confirmed, failed, then, cx);
                })
            });
        })
        .detach();
    }

    /// The end of [`Self::start_host_change`].
    fn host_change_done(
        &mut self,
        changes: &[HostChange],
        confirmed: bool,
        failed: Option<Vec<(SecretKey, cayenchat_storage::CredentialError)>>,
        then: AfterHostChange,
        cx: &mut Context<Self>,
    ) {
        self.host_change_open = false;
        let failure = failed.and_then(|failed| failed.into_iter().next());
        if confirmed && failure.is_none() {
            for change in changes {
                let forget = |profile: &mut ServerProfile| profile.forget_host_bound_secrets();
                if let Some(profile) = self.settings.values.profile_mut(&change.shown.id) {
                    forget(profile);
                }
                if let Some(profile) = self.saved.profile_mut(&change.shown.id) {
                    forget(profile);
                }
                let _ = self.owner.update(cx, |owner, _, _| {
                    owner.forget_host_bound_notes(&change.shown.id);
                });
            }
            // Written at once: a restart must not find notes of passwords
            // that are gone.
            let _ = self
                .owner
                .update(cx, |owner, _, _| owner.write_pending_notes());
            self.autosave_error = None;
            match then {
                AfterHostChange::Save => self.save_servers(cx),
                AfterHostChange::Autosave => {
                    self.autosave_committed(cx);
                }
            }
            return;
        }
        // The saved destination stays, in the form too. It is not always the
        // one asked about: another client may have moved the server meanwhile.
        for change in changes {
            let id = &change.shown.id;
            let Some(saved) = self.saved.profile(id).cloned() else {
                continue;
            };
            let Some(profile) = self.settings.values.profile_mut(id) else {
                continue;
            };
            let edited = profile.clone();
            profile.take_destination(&saved);
            let now = profile.clone();
            if self.settings.values.selected_server == *id {
                self.settings
                    .follow_server_text(&edited, &edited, &now, true, cx);
            }
        }
        self.autosave_error = None;
        self.feedback = Some(match failure {
            Some((_, error)) => self
                .i18n
                .host_change_failed(&secrets::error_text(&self.i18n, &error)),
            None => self.i18n.text(Key::HostChangeCancelled),
        });
        cx.notify();
    }

    /// Queues the deletion of the secrets of removed servers (and those a
    /// earlier deletion failed for) on the store thread.
    fn forget_removed(&mut self, keys: Vec<SecretKey>, cx: &mut Context<Self>) {
        self.forget_pending.extend(keys);
        self.forget_pending.sort();
        self.forget_pending.dedup();
        if self.forget_pending.is_empty() {
            return;
        }
        let keys = std::mem::take(&mut self.forget_pending);
        let retry = keys.clone();
        let deleting = secrets::run(cx, move |store| delete_secrets(keys, store));
        cx.spawn(async move |this, cx| {
            let failed = deleting.await;
            let _ = this.update(cx, |this, cx| match failed {
                Some(failed) => {
                    if let Some((_, error)) = failed.first() {
                        this.autosave_error = Some(
                            this.i18n
                                .credential_delete_failed(&secrets::error_text(&this.i18n, error)),
                        );
                        cx.notify();
                    }
                    this.forget_pending
                        .extend(failed.into_iter().map(|(key, _)| key));
                }
                None => this.forget_pending.extend(retry),
            });
        })
        .detach();
    }

    /// The latest action's feedback, or why edits are not being saved.
    pub(crate) fn status_message(&self) -> Option<String> {
        self.feedback
            .clone()
            .or_else(|| self.field_error.clone())
            .or_else(|| self.autosave_error.clone())
    }

    /// Restarts the pause before edited settings are saved.
    fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        let window = self.window;
        self.autosave = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTOSAVE_DELAY).await;
            let _ = cx.update_window(window, |_, _, cx| {
                this.update(cx, |this, cx| this.autosave_pause_elapsed(cx))
            });
        }));
    }

    /// Called when the Kit input of a text field changes: the text is
    /// committed and saved once that input loses focus, as the form's
    /// own fields were, so a value still being typed is never applied. The
    /// handle is the input's own: a Tab may be handled before anything
    /// deferred, and the focused handle would then be the next field's.
    pub(crate) fn watch_kit_input(
        &mut self,
        handle: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .kit_input_blur
            .as_ref()
            .is_some_and(|(held, _)| *held == handle)
        {
            return;
        }
        let subscription = cx.on_focus_out(&handle, window, |this, _, window, cx| {
            this.kit_input_blur = None;
            this.autosave_now(Some(window), cx);
        });
        self.kit_input_blur = Some((handle, subscription));
    }

    /// Whether the shown server is in the saved list. One that is not is a
    /// draft: it is saved by the Save button only and cannot be connected.
    pub(crate) fn shown_server_registered(&self) -> bool {
        self.saved
            .profile(&self.settings.values.selected_server)
            .is_some()
    }

    /// Takes the shown server's typed text over once it is valid. While it
    /// is not, the fields keep what was typed, the saved server stays as it
    /// was and the reason is shown.
    fn commit_shown_server(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let result = self
            .settings
            .commit_server_text(self.shown_server_registered(), cx);
        let error = result.clone().err();
        if self.field_error != error {
            self.field_error = error;
            cx.notify();
        }
        result
    }

    /// The pause after the last edit is over: saves the settings, with the
    /// servers as already committed. Server text still being typed waits
    /// until its field loses focus.
    pub(crate) fn autosave_pause_elapsed(&mut self, cx: &mut Context<Self>) {
        self.autosave = None;
        self.autosave_committed(cx);
    }

    /// A text field was left, the window loses activation or is closed, or
    /// the app quits: commits the shown server's text and saves everything
    /// that is pending.
    pub(crate) fn autosave_now(&mut self, _window: Option<&Window>, cx: &mut Context<Self>) {
        self.autosave = None;
        let _ = self.commit_shown_server(cx);
        self.autosave_committed(cx);
    }

    /// Saves before the window closes or the app quits. Returns whether
    /// everything is saved: when saving fails, the form and the error stay so
    /// the edits can be retried ([`Self::save_or_discard`]).
    ///
    /// Every way out passes here (the title bar, Escape, a quit): a
    /// Save or a credential change that waits for the store thread ends in
    /// this window, so leaving before it is in would lose its result (a
    /// server registration, the note that a password or key is saved). The
    /// attempt is refused and can be made again a moment later.
    pub(crate) fn save_before_leaving(&mut self, cx: &mut Context<Self>) -> bool {
        if self.store_busy() {
            return false;
        }
        self.autosave = None;
        let _ = self.commit_shown_server(cx);
        self.autosave_committed(cx)
    }

    /// Whether the window may be left: everything is saved, or a save failed
    /// with nothing to lose. With unsaved edits it asks whether to discard
    /// them or keep editing and returns `false`; discarding closes the window
    /// and, when `quitting`, goes on with the quit.
    pub(crate) fn save_or_discard(
        &mut self,
        quitting: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.save_before_leaving(cx) {
            return true;
        }
        // The store thread's result, or the host change it waits on, still
        // finishes the save.
        if self.store_busy() {
            return false;
        }
        if !self.has_unsaved_edits(cx) {
            return true;
        }
        self.ask_discard(
            Key::DiscardChangesTitle,
            window,
            cx,
            move |_, window, cx| {
                window.remove_window();
                if quitting {
                    cx.defer(crate::quit_app);
                }
            },
        );
        false
    }

    /// Whether closing now would lose something that was entered. A secret
    /// typed but not saved counts: a failed save may be what kept it from
    /// being stored.
    fn has_unsaved_edits(&self, cx: &App) -> bool {
        let form = &self.settings;
        let typed = [
            &form.server_password,
            &form.sasl_password,
            &self.upload_token,
            &self.translation_key,
        ]
        .iter()
        .any(|field| !field.read(cx).text().is_empty())
            || form
                .drafts
                .values()
                .any(|draft| !draft.server.is_empty() || !draft.sasl.is_empty());
        let Ok(mut settings) = form.snapshot(cx) else {
            return true;
        };
        self.keep_selection_elsewhere(&mut settings);
        typed || settings != self.saved
    }

    /// Asks whether to discard what is not saved and close, or keep editing;
    /// `discard` runs on the former unless the store thread got busy.
    fn ask_discard(
        &mut self,
        title: Key,
        window: &mut Window,
        cx: &mut Context<Self>,
        discard: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if std::mem::replace(&mut self.leave_prompt_open, true) {
            return;
        }
        let answer = window.os_prompt(
            PromptLevel::Warning,
            &self.i18n.text(title),
            Some(&self.i18n.text(Key::DiscardServerDetail)),
            &[
                PromptButton::ok(self.i18n.text(Key::DiscardServerConfirm)),
                PromptButton::cancel(self.i18n.text(Key::DiscardServerKeep)),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let confirmed = answer.await == Ok(0);
            let _ = this.update_in(cx, |this, window, cx| {
                this.leave_prompt_open = false;
                // The store may have started a save while the question was
                // open; then nothing is dropped.
                if confirmed && !this.store_busy() {
                    discard(this, window, cx);
                }
            });
        })
        .detach();
    }

    /// Whether the store thread still owes this window a result.
    pub(crate) fn store_busy(&self) -> bool {
        self.store_waits > 0
    }

    /// Starts waiting for a store job; `store_done` ends it.
    pub(crate) fn store_wait(&mut self, cx: &mut Context<Self>) {
        self.store_waits += 1;
        cx.notify();
    }

    pub(crate) fn store_done(&mut self, cx: &mut Context<Self>) {
        self.store_waits = self.store_waits.saturating_sub(1);
        cx.notify();
    }

    pub(crate) fn autosave_committed(&mut self, cx: &mut Context<Self>) -> bool {
        // A job of the store thread may still change what the form holds
        // (the credential backend a move records in the file before the form
        // learns of it). Saving now could write the old value back, so the
        // save waits until the store thread is done.
        if self.store_busy() {
            self.schedule_autosave(cx);
            return false;
        }
        match self.save_settings(SaveMode::Committed, cx) {
            Ok(()) => {
                if self.autosave_error.take().is_some() {
                    cx.notify();
                }
                true
            }
            Err(error) => {
                if self.autosave_error.as_ref() != Some(&error) {
                    self.autosave_error = Some(error);
                    cx.notify();
                }
                false
            }
        }
    }

    /// Whether a draft server has not been written yet. Edits to a
    /// registered server are saved as they are made, so they are never
    /// pending for long.
    pub(crate) fn servers_unsaved(&self, cx: &App) -> bool {
        let Ok(mut settings) = self.settings.snapshot(cx) else {
            return true;
        };
        self.keep_selection_elsewhere(&mut settings);
        settings.servers != self.saved.servers
            || settings.selected_server != self.saved.selected_server
    }

    /// The Save button of a new server: writes the servers along with everything else. A draft
    /// becomes a registered server once this succeeds; if it fails, it stays
    /// a draft.
    pub(crate) fn save_servers(&mut self, cx: &mut Context<Self>) {
        // A second click waits for the first.
        if self.store_busy() {
            return;
        }
        self.autosave = None;
        // Taken while the server is still a draft, and stored only once it is
        // registered: nothing is left behind for one that never is (#2006).
        let marked = self.marked_passwords(cx);
        match self.save_settings(SaveMode::Explicit, cx) {
            Ok(()) => {
                self.autosave_error = None;
                self.field_error = None;
                self.feedback = None;
                self.write_marked_passwords(marked, cx);
            }
            Err(error) => self.feedback = Some(error),
        }
        cx.notify();
    }

    /// Removes the drafts other than the shown server from `settings`: the
    /// Save button registers the server it belongs to and nothing else.
    fn drop_other_drafts(&self, settings: &mut Settings) {
        let shown = settings.selected_server.clone();
        settings
            .servers
            .retain(|server| server.id == shown || self.saved.profile(&server.id).is_some());
    }

    /// Writes the form. `Committed` leaves out the shown draft server and
    /// whatever is only typed into the server fields, and stores no
    /// passwords; `Explicit` writes the servers as shown.
    fn save_settings(&mut self, mode: SaveMode, cx: &mut Context<Self>) -> Result<(), String> {
        let result = self.write_form(mode, cx);
        // Also after a refused save: what others saved was taken over.
        self.apply_to_chat_window(cx);
        if result.is_ok() {
            // Registering the same URL again asks for its image to be
            // fetched again, even with nothing to write.
            self.refresh_registered_avatars(cx);
        }
        result
    }

    /// Brings the form up to date with the file and writes it.
    fn write_form(&mut self, mode: SaveMode, cx: &mut Context<Self>) -> Result<(), String> {
        // From what is taken over from the file to the write of the whole
        // form, no other program writes the file (#1907).
        let _writing = settings_file::writing()?;
        self.follow_file(cx)?;
        let explicit = mode == SaveMode::Explicit;
        let mut settings = self.settings.snapshot_with(cx, explicit)?;
        if explicit {
            self.drop_other_drafts(&mut settings);
            if settings
                .selected_profile()
                .is_some_and(|profile| profile.host.is_empty())
            {
                return Err(self.i18n.text(Key::ServerRequired));
            }
        } else {
            // Registered servers as committed, with the removals and
            // choices made since; a draft is not among them. A hostless
            // server would be dropped from the file along with its
            // passwords, so it is never written.
            settings
                .servers
                .retain(|server| self.saved.profile(&server.id).is_some());
            if settings.servers.iter().any(|server| server.host.is_empty()) {
                return Err(self.i18n.text(Key::ServerRequired));
            }
        }
        self.keep_selection_elsewhere(&mut settings);
        if settings.profile(&settings.selected_server).is_none() {
            let kept = &self.saved.selected_server;
            settings.selected_server = settings
                .profile(kept)
                .or(settings.servers.first())
                .map(|server| server.id.clone())
                .unwrap_or_default();
        }
        let host_changes = self.host_changes(&settings);
        if !host_changes.is_empty() {
            // The old host's passwords go first; the host is written after.
            let then = if explicit {
                AfterHostChange::Save
            } else {
                AfterHostChange::Autosave
            };
            self.start_host_change(host_changes, then, cx);
            return Err(self.i18n.text(Key::HostChangeTitle));
        }
        if settings != self.saved || (explicit && self.servers_unsaved(cx)) {
            let previous = self.saved.clone();
            self.saved = self.commit_settings(&previous, settings, cx)?;
        }
        Ok(())
    }

    /// After the servers were saved, has the chat window fetch again the
    /// icons registered or updated since the last save. A failed save, or a
    /// server that is still a draft, keeps them pending.
    fn refresh_registered_avatars(&mut self, cx: &mut Context<Self>) {
        let (ready, pending): (Vec<_>, Vec<_>) = std::mem::take(&mut self.avatar_refresh)
            .into_iter()
            .partition(|id| self.saved.profile(id).is_some());
        self.avatar_refresh = pending;
        for id in ready {
            let _ = self
                .owner
                .update(cx, |owner, _, cx| owner.refresh_own_avatar(&id, cx));
        }
    }

    /// Compare with the form's own base. A channel edit can bring in a
    /// newer file before the settings window has read it.
    fn editing_real_name(&self, id: &str, cx: &App) -> bool {
        let Some(base) = self.saved.profile(id) else {
            return false;
        };
        if self.settings.values.selected_server == id {
            self.settings.realname.read(cx).text().trim() != base.realname
        } else {
            self.settings
                .values
                .profile(id)
                .is_some_and(|ours| ours.realname != base.realname)
        }
    }

    /// Has the chat window take over `saved`, the settings now in the file:
    /// after this window's own saves and for what another process wrote.
    fn apply_to_chat_window(&self, cx: &mut Context<Self>) {
        let device_changed = self.owner.update(cx, |owner, window, cx| {
            let saved = &self.saved;
            // Committing the draft can release a deferred SETNAME even
            // when another client already saved exactly that spelling.
            owner.apply_real_names(saved, Some(self), cx);
            if *saved == owner.saved {
                return false;
            }
            let changed = owner.saved.experimental.translation_device
                != saved.experimental.translation_device;
            owner.apply_merged_settings(saved.clone(), window, cx);
            changed
        });
        // The row of the device in use (D122) was last drawn before the
        // translator was given this choice, and the worker says nothing of it.
        if device_changed.unwrap_or(false) {
            cx.notify();
        }
    }
}

impl ChatWindow {
    /// A live connection follows the saved name only for its own host.
    /// Compare with the connection, since the file may have visited another
    /// host in between. Never substitute an older name in the saved copy.
    fn apply_real_names(
        &mut self,
        saved: &Settings,
        form: Option<&SettingsWindow>,
        cx: &mut Context<Self>,
    ) {
        for (&id, session) in &mut self.sessions {
            let Some(config) = &mut session.active_config else {
                continue;
            };
            let Some(profile) = saved.profile(&session.profile_id) else {
                continue;
            };
            if config.realname == profile.realname || profile.host_differs(&config.host) {
                continue;
            }
            // A save from the form supplies it directly. Other writers
            // (e.g. a channel edit) can read the open settings window.
            let form = form.or_else(|| self.settings_window?.read(cx).ok());
            if form.is_some_and(|form| form.editing_real_name(&profile.id, cx)) {
                continue;
            }
            config.realname.clone_from(&profile.realname);
            if let Some(connection) = &session.irc
                && let Err(error) = connection.set_real_name(&profile.realname)
            {
                self.state.as_mut(cx).append_server_message(id, error);
            }
        }
    }

    pub(crate) fn apply_settings_change(
        &mut self,
        saved: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_real_names(&saved, None, cx);
        self.apply_merged_settings(saved, window, cx);
    }

    /// Applies what differs between this window's `saved` and `saved` to it:
    /// shortcuts, appearance, language, layout, servers and the rest. The
    /// settings window's saves, the import of a settings file and this
    /// window's own writes (a channel edit, the server order) all end here.
    /// What to apply is decided against what this window has, never against
    /// another window's copy, which may not hold what it was given. A file
    /// written here may hold what another program saved: taking it into
    /// `saved` without applying it would hide the difference from later
    /// changes (#1943).
    fn apply_merged_settings(
        &mut self,
        saved: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.saved.clone();
        let servers_changed =
            previous.servers != saved.servers || previous.selected_server != saved.selected_server;
        let owner = self;
        let appearance_changed =
            previous.appearance != saved.appearance || previous.theme != saved.theme;
        let language_changed = previous.language != saved.language;
        let layout_changed = previous.restore_window_layout != saved.restore_window_layout;
        #[cfg(target_os = "windows")]
        let topmost_changed = previous.always_on_top != saved.always_on_top;
        let restore_layout = saved.restore_window_layout;
        let confirm_quit = saved.confirm_quit;
        let shortcuts = ShortcutPrefs::from(&saved);
        let shortcuts_changed = ShortcutPrefs::from(&previous) != shortcuts;
        let menu_bar_changed = previous.menu_bar_auto_hide != saved.menu_bar_auto_hide;
        let menu_bar_always = !saved.menu_bar_auto_hide;
        let toolbar_changed = previous.show_toolbar != saved.show_toolbar;
        let show_toolbar = saved.show_toolbar;
        let provider = saved.image_upload.provider.clone();
        let upload_options = crate::image_upload::saved_options(&saved.image_upload);
        let shorten_amazon_urls = saved.shorten_amazon_urls;
        let confirm_multiline_paste = saved.confirm_multiline_paste;
        let rules = notification_rules(&saved.notifications);
        {
            owner.image_provider = provider;
            owner.upload_options = upload_options;
            owner.confirm_quit = confirm_quit;
            owner.set_detailed_ctcp_version(saved.detailed_ctcp_version);
            owner.confirm_server_dblclick_disconnect = saved.confirm_server_dblclick_disconnect;
            owner.confirm_channel_dblclick_part = saved.confirm_channel_dblclick_part;
            owner.set_send_key(saved.send_key, cx);
            owner.unread_log_position = saved.unread_log_position;
            owner.apply_conversation_log(&saved.conversation_log);
            cx.set_global(crate::input::ShortenPastedAmazon(shorten_amazon_urls));
            cx.set_global(crate::input::ConfirmMultilinePaste(confirm_multiline_paste));
            owner.notification_rules = rules;
            #[cfg(target_os = "windows")]
            if topmost_changed {
                owner.apply_always_on_top(saved.always_on_top, window, cx);
            }
            if shortcuts_changed {
                apply_shortcuts(shortcuts, cx);
            }
            if menu_bar_changed {
                owner.set_menu_bar_auto_hide(!menu_bar_always, cx);
            }
            if toolbar_changed {
                owner.set_toolbar_shown(show_toolbar, cx);
            }
            if layout_changed {
                owner.restore_layout = restore_layout;
                // Turning it on remembers where the window is shortly, in the
                // background like any other layout change.
                owner.note_window_bounds(window, cx);
                owner.schedule_layout_save(cx);
            }
            if owner.auto_phrase != saved.experimental.auto_phrase {
                // Shown rows are laid out again on the next draw.
                owner.auto_phrase = saved.experimental.auto_phrase;
                cx.notify();
            }
            let mut previous_without_webui = previous.experimental.clone();
            previous_without_webui.webui_enabled = saved.experimental.webui_enabled;
            previous_without_webui.webui_port = saved.experimental.webui_port;
            previous_without_webui.webui_proxy_origins =
                saved.experimental.webui_proxy_origins.clone();
            if previous_without_webui != saved.experimental {
                owner.apply_translation_settings(&saved.experimental, cx);
            }
            if previous.experimental.webui_enabled != saved.experimental.webui_enabled
                || previous.experimental.webui_port != saved.experimental.webui_port
                || previous.experimental.webui_proxy_origins
                    != saved.experimental.webui_proxy_origins
            {
                owner.apply_webui_settings(&saved.experimental, cx);
            }
            if appearance_changed {
                // The channel settings dialog previews and takes back looks
                // from the saved appearance: it must be the one just saved,
                // or opening that dialog would show the older appearance
                // (without the standard wallpapers set since) (#989).
                owner.saved.appearance = saved.appearance.clone();
                owner.saved.theme = saved.theme;
                owner.apply_appearance(saved.appearance.clone(), saved.theme, cx);
            }
            if language_changed {
                owner.apply_language(saved.language, window, cx);
            }
            if servers_changed {
                owner.apply_servers(saved, cx);
            } else {
                owner.saved = saved;
            }
        }
    }
}

impl SettingsWindow {
    /// Closes the window once everything is saved; returns whether it did.
    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let saved =
            self.draft_allows_leaving(window, cx) && self.save_or_discard(false, window, cx);
        if saved {
            window.remove_window();
        }
        saved
    }

    /// The server being added, if one is shown: a profile that is not
    /// registered. There is only ever one (D097).
    pub(crate) fn new_server(&self) -> Option<&ServerProfile> {
        self.settings
            .values
            .selected_profile()
            .filter(|profile| self.saved.profile(&profile.id).is_none())
    }

    /// Whether the new server's draft differs from how it started (blank, or
    /// filled in from a preset): anything typed or switched, or a password.
    pub(crate) fn new_server_modified(&self, cx: &App) -> bool {
        let Some(shown) = self.new_server() else {
            return false;
        };
        let Ok(settings) = self.settings.snapshot(cx) else {
            // Text that does not parse was typed.
            return true;
        };
        let Some(profile) = settings.profile(&shown.id) else {
            return false;
        };
        let preset = cayenchat_storage::PRESETS
            .iter()
            .any(|preset| preset.host == profile.host);
        let host = if preset { profile.host.as_str() } else { "" };
        let mut initial = Settings::default();
        initial.add_server(host).id.clone_from(&profile.id);
        let typed = |field: &Entity<TextInput>| !field.read(cx).text().is_empty();
        (!preset && !profile.host.is_empty())
            || *profile != initial.servers[0]
            || self.settings.drafts.contains_key(&profile.id)
            || typed(&self.settings.server_password)
            || typed(&self.settings.sasl_password)
    }

    /// Drops the new server's draft and shows the registered server chosen
    /// before it (the first one, or the empty state). Nothing was written
    /// for a draft, so there is nothing to undo in the files or the store.
    pub(crate) fn cancel_new_server(&mut self, cx: &mut Context<Self>) {
        if self.store_busy() {
            return;
        }
        let Some(id) = self.new_server().map(|profile| profile.id.clone()) else {
            return;
        };
        self.settings.drafts.remove(&id);
        self.settings
            .values
            .servers
            .retain(|server| server.id != id);
        let kept = &self.saved.selected_server;
        self.settings.values.selected_server = self
            .settings
            .values
            .profile(kept)
            .or(self.settings.values.servers.first())
            .map(|server| server.id.clone())
            .unwrap_or_default();
        self.avatar_feedback = None;
        self.avatar_setup_link = false;
        self.avatar_editor = None;
        self.auto_join = None;
        self.field_error = None;
        self.show_selected_server(cx);
    }

    /// Whether closing may go on as far as a new server's draft is
    /// concerned. An untouched draft is dropped at once; a changed one asks
    /// to discard it and close, or to keep editing, and the window closes
    /// from the answer (a close request meanwhile is refused).
    pub(crate) fn draft_allows_leaving(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.new_server().is_none() {
            return true;
        }
        // A save of the draft is waiting for the store: dropping it now would
        // leave its passwords stored for a server that is never registered.
        if self.store_busy() {
            return false;
        }
        if !self.new_server_modified(cx) {
            self.cancel_new_server(cx);
            return true;
        }
        self.ask_discard(Key::DiscardServerTitle, window, cx, |this, window, cx| {
            if this.new_server().is_some() {
                this.cancel_new_server(cx);
                this.close_settings(window, cx);
            }
        });
        false
    }

    /// Whether any field holds uncommitted IME text. GPUI never marks an
    /// Escape keystroke as IME input, so the fields are asked directly.
    fn is_composing(&self, cx: &App) -> bool {
        self.settings
            .text_fields()
            .into_iter()
            .chain([&self.upload_token])
            .chain(
                self.auto_join
                    .iter()
                    .flat_map(|d| d.rows.iter().map(|r| &r.name)),
            )
            .any(|field| field.read(cx).is_composing())
    }

    /// Escape closes what is open inside the window, one layer per press
    /// (a dialog, the avatar editor, a picker, a server list), and only
    /// then the window itself, saved like the close button. A key that is
    /// part of an IME composition, or a recording of a shortcut, is theirs.
    fn escape_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let kit_composing = std::mem::take(&mut self.kit_escape_composing);
        if keystroke.key != "escape"
            || kit_composing
            || keystroke.modifiers.modified()
            || keystroke.is_ime_in_progress()
            || self.shortcut_recording.is_some()
            || self.is_composing(cx)
        {
            return;
        }
        cx.stop_propagation();
        if self.auto_join.is_some() {
            self.close_auto_join(window, cx);
        } else if self.avatar_editor.is_some() {
            self.avatar_editor = None;
            cx.notify();
        } else if self.color_picker.is_some() {
            self.color_picker = None;
            cx.notify();
        } else if self.settings.server_list_open
            || self.settings.encoding_list_open
            || self.settings.sasl_list_open
        {
            self.settings.server_list_open = false;
            self.settings.sasl_list_open = false;
            self.settings.encoding_list_open = false;
            cx.notify();
        } else {
            // When saving failed the window stays, with its error in front.
            if self.close_settings(window, cx) {
                // The chat window takes the keyboard back.
                let _ = self
                    .owner
                    .update(cx, |_, chat_window, _| chat_window.activate_window());
            }
        }
    }

    fn open_settings_action(
        &mut self,
        _: &OpenSettings,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.activate_window();
    }

    fn disconnect_action(&mut self, _: &Disconnect, _: &mut Window, cx: &mut Context<Self>) {
        let _ = self.owner.update(cx, |owner, _, cx| {
            if let Some(network) = owner.selected_network_id(cx) {
                owner.disconnect(network, cx);
            }
        });
        cx.notify();
    }

    fn connect_action(&mut self, _: &Connect, _: &mut Window, cx: &mut Context<Self>) {
        let _ = self.owner.update(cx, |owner, window, cx| {
            if let Some(network) = owner.selected_network_id(cx) {
                owner.reconnect(network, window, cx)
            }
        });
        cx.notify();
    }

    fn reconnect_action(&mut self, _: &Reconnect, _: &mut Window, cx: &mut Context<Self>) {
        let _ = self.owner.update(cx, |owner, window, cx| {
            if let Some(network) = owner.selected_network_id(cx) {
                owner.reconnect(network, window, cx)
            }
        });
        cx.notify();
    }

    fn toggle_debug_action(&mut self, _: &ToggleDebug, _: &mut Window, cx: &mut Context<Self>) {
        let _ = self.owner.update(cx, |owner, window, cx| {
            owner.toggle_debug(&ToggleDebug, window, cx)
        });
    }

    /// The Save button of a password: the only way (besides the same choice
    /// in the dialog that asks for it at connect time) a password reaches
    /// the credential store. Autosave and Save of the server never do.
    pub(crate) fn save_credential(
        &mut self,
        which: Credential,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self
            .settings
            .credential_field(which)
            .read(cx)
            .text()
            .to_owned();
        if text.is_empty() {
            self.feedback = Some(self.i18n.text(Key::CredentialEnter));
            cx.notify();
            return;
        }
        // The password belongs to a saved server: a server that is not
        // saved yet may never be, which would leave the password behind.
        // Taken from `saved` as it is now: what the password is typed for,
        // which the write compares with the file (#1874).
        let Some(profile) = self
            .saved
            .profile(&self.settings.values.selected_server)
            .cloned()
        else {
            self.feedback = Some(self.i18n.text(Key::CredentialServerUnsaved));
            cx.notify();
            return;
        };
        if secrets::store(cx).kind() == CredentialBackendKind::System {
            self.store_credential(which, profile, Secret::new(text), cx);
            return;
        }
        let answer = self.ask_plaintext_storage(window, cx);
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    // What is typed now is what was agreed to only if the
                    // same server is still shown.
                    if this.settings.values.selected_server == profile.id {
                        let text = this
                            .settings
                            .credential_field(which)
                            .read(cx)
                            .text()
                            .to_owned();
                        if !text.is_empty() {
                            this.store_credential(which, profile, Secret::new(text), cx);
                        }
                    }
                });
            }
        })
        .detach();
    }

    /// The local file holds a password unencrypted; the choice of that
    /// storage was the user's, but each password asks once more.
    fn ask_plaintext_storage(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> futures_channel::oneshot::Receiver<usize> {
        window.os_prompt(
            PromptLevel::Warning,
            &self.i18n.text(Key::PasswordWarningTitle),
            Some(
                &self
                    .i18n
                    .password_warning_detail(&secrets::local_path_text()),
            ),
            &[
                PromptButton::ok(self.i18n.text(Key::SavePasswords)),
                PromptButton::cancel(self.i18n.text(Key::Cancel)),
            ],
            cx,
        )
    }

    /// The "save password" box of an unsaved password. Checking it only
    /// marks the password: the settings' save writes it (#635). With the
    /// local file as the storage, checking asks for confirmation first.
    pub(crate) fn toggle_remember(
        &mut self,
        which: Credential,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.remember(which) {
            self.settings.set_remember(which, false);
        } else if secrets::store(cx).kind() == CredentialBackendKind::System {
            self.settings.set_remember(which, true);
            self.schedule_autosave(cx);
        } else {
            let profile = self.settings.values.selected_server.clone();
            let answer = self.ask_plaintext_storage(window, cx);
            cx.spawn(async move |this, cx| {
                if answer.await == Ok(0) {
                    let _ = this.update(cx, |this, cx| {
                        if this.settings.values.selected_server == profile {
                            this.settings.set_remember(which, true);
                            this.schedule_autosave(cx);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// The passwords whose box is checked on the shown server when it is a
    /// draft that its own Save or Connect is about to register. A registered
    /// server has no box: its passwords are written by the Save button only,
    /// never by an autosave.
    fn marked_passwords(&self, cx: &App) -> Vec<(Credential, Secret)> {
        if self.shown_server_registered() {
            return Vec::new();
        }
        let Some(profile) = self
            .settings
            .values
            .profile(&self.settings.values.selected_server)
        else {
            return Vec::new();
        };
        [Credential::Server, Credential::Sasl]
            .into_iter()
            .filter(|which| *which != Credential::Sasl || profile.sasl_enabled)
            .filter_map(|which| {
                let (saved, changing) = self.settings.credential_state(which);
                let text = self.settings.credential_field(which).read(cx).text();
                (!(saved || changing || text.is_empty() || !self.settings.remember(which)))
                    .then(|| (which, Secret::new(text)))
            })
            .collect()
    }

    /// Stores `marked` for the shown server, just registered, in order up to
    /// the first failure. Each outcome is taken like that of the password's
    /// Save button: a failed one keeps what was typed beside that button.
    fn write_marked_passwords(
        &mut self,
        marked: Vec<(Credential, Secret)>,
        cx: &mut Context<Self>,
    ) {
        if marked.is_empty() {
            return;
        }
        let Some(typed_for) = self
            .saved
            .profile(&self.settings.values.selected_server)
            .cloned()
        else {
            return;
        };
        let id = typed_for.id.clone();
        self.store_wait(cx);
        let writing = secrets::run(cx, move |store| {
            let mut written = Vec::new();
            for (which, secret) in marked {
                let key = which.key(&typed_for.id);
                let result = set_secret_for(store, &typed_for, &key, &secret, settings_file::load);
                let failed = result.is_err();
                written.push((which, result));
                if failed {
                    break;
                }
            }
            written
        });
        cx.spawn(async move |this, cx| {
            let written = writing.await;
            let _ = this.update(cx, |this, cx| {
                this.store_done(cx);
                let Some(written) = written else {
                    let error = secrets::error_text(&this.i18n, &secrets::stopped());
                    this.feedback = Some(this.i18n.credential_save_failed(&error));
                    return;
                };
                for (which, result) in written {
                    this.credential_done(which, &id, result, None, cx);
                }
            });
        })
        .detach();
    }

    /// Refuses to store `key` of the server `id` while the form shows it
    /// connecting somewhere not saved yet (a save that failed, or text not
    /// taken over): the secret is meant for what is shown, and would be
    /// stored for the saved destination (#1907). The save is asked for again.
    fn refuse_unsaved_destination(
        &mut self,
        id: &str,
        key: &SecretKey,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut shown = self.settings.values.clone();
        let read =
            shown.selected_server != id || self.settings.read_server_text(&mut shown, cx).is_ok();
        let saved = self.saved.profile(id);
        if read
            && shown
                .profile(id)
                .zip(saved)
                .is_none_or(|(shown, saved)| same_secret_destination(shown, saved, key))
        {
            return false;
        }
        self.feedback = Some(self.i18n.text(Key::CredentialDestinationUnsaved));
        self.schedule_autosave(cx);
        cx.notify();
        true
    }

    /// Writes the password. A failure is reported and leaves a saved
    /// password as it was.
    fn store_credential(
        &mut self,
        which: Credential,
        typed_for: ServerProfile,
        secret: Secret,
        cx: &mut Context<Self>,
    ) {
        let profile = typed_for.id.clone();
        let key = which.key(&profile);
        if self.refuse_unsaved_destination(&profile, &key, cx) {
            return;
        }
        let writing = secrets::run(cx, move |store| {
            set_secret_for(store, &typed_for, &key, &secret, settings_file::load)
        });
        self.store_wait(cx);
        cx.spawn(async move |this, cx| {
            let result = writing.await.unwrap_or_else(|| Err(secrets::stopped()));
            let _ = this.update(cx, |this, cx| {
                this.store_done(cx);
                this.credential_done(which, &profile, result, None, cx)
            });
        })
        .detach();
    }

    /// The store took a change that the settings file could not note. The
    /// error may quote the file, so it is drawn through the one-line gate.
    fn note_failed_text(&self, key: Key, error: &str) -> String {
        let error = display::shown_line(error, Some(NOTE_ERROR_LIMIT));
        self.i18n.format(key, &[("error", &error)])
    }

    /// Shows the outcome of a store write, or with `deleted` (the server as
    /// it was when Delete was asked for) of a delete.
    pub(crate) fn credential_done(
        &mut self,
        which: Credential,
        profile: &str,
        result: Result<(), cayenchat_storage::CredentialError>,
        deleted: Option<&ServerProfile>,
        cx: &mut Context<Self>,
    ) {
        let saved = deleted.is_none();
        let (done, failed) = if saved {
            (Key::CredentialSavedDone, Key::CredentialSaveFailed)
        } else {
            (Key::CredentialDeletedDone, Key::CredentialDeleteFailed)
        };
        match result {
            Ok(()) => {
                // The settings file notes it, so showing the server later
                // needs no read of the store.
                let deleted = deleted.map(|shown| (shown, which.key(profile)));
                match note_in_file(profile, deleted, |server| {
                    which.note(server, saved);
                }) {
                    Ok(noted) => {
                        if noted {
                            if self.settings.values.selected_server == profile {
                                self.settings.set_saved(which, saved, &self.i18n, cx);
                            }
                            if let Some(server) = self.settings.values.profile_mut(profile) {
                                which.note(server, saved);
                            }
                            if let Some(server) = self.saved.profile_mut(profile) {
                                which.note(server, saved);
                            }
                            let _ = self.owner.update(cx, |owner, _, _| {
                                owner.follow_credential_note(profile, which, saved)
                            });
                            self.schedule_autosave(cx);
                        }
                        self.feedback = Some(self.i18n.text(done));
                    }
                    Err(error) => {
                        self.feedback =
                            Some(self.note_failed_text(Key::CredentialNoteFailed, &error));
                    }
                }
            }
            Err(error) => {
                self.feedback = Some(self.i18n.format(
                    failed,
                    &[("error", &secrets::error_text(&self.i18n, &error))],
                ));
            }
        }
        cx.notify();
    }

    /// Change: the field takes the new password; the saved one is kept
    /// until Save succeeds and is never shown.
    pub(crate) fn change_credential(
        &mut self,
        which: Credential,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        *self.settings.changing_mut(which) = true;
        window.focus(&self.settings.credential_field(which).focus_handle(cx), cx);
        self.feedback = None;
        cx.notify();
    }

    pub(crate) fn cancel_credential_change(&mut self, which: Credential, cx: &mut Context<Self>) {
        // The note may have left the file while the new one was typed (#1928).
        let saved = self
            .settings
            .values
            .selected_profile()
            .is_some_and(|profile| which.noted(profile));
        self.settings.set_saved(which, saved, &self.i18n, cx);
        self.feedback = None;
        cx.notify();
    }

    /// Delete: removes the saved password. A failure keeps it.
    pub(crate) fn delete_credential(&mut self, which: Credential, cx: &mut Context<Self>) {
        let Some(selected) = self.settings.values.selected_profile() else {
            return;
        };
        // What the server was saved as when the delete was asked for, which
        // the delete and its result compare with the file (#1879, #1889).
        // A server that is not saved yet has an ID of its own.
        let saved = self.saved.profile(&selected.id);
        let unsaved = saved.is_none();
        let shown = saved.unwrap_or(selected).clone();
        let key = which.key(&shown.id);
        let asked_for = shown.clone();
        let deleting = secrets::run(cx, move |store| {
            if unsaved {
                store.delete(&key)
            } else {
                delete_secret_for(store, &asked_for, &key, settings_file::load)
            }
        });
        self.store_wait(cx);
        cx.spawn(async move |this, cx| {
            let result = deleting.await.unwrap_or_else(|| Err(secrets::stopped()));
            let _ = this.update(cx, |this, cx| {
                this.store_done(cx);
                this.credential_done(which, &shown.id, result, Some(&shown), cx)
            });
        })
        .detach();
    }

    /// The saved server the key buttons act on. A server that is not saved
    /// yet may never be, which would leave its key behind.
    fn key_profile(&mut self, cx: &mut Context<Self>) -> Option<ServerProfile> {
        // As saved, not as typed: what a new key is made or chosen for, and
        // what Delete compares with the file.
        let profile = self
            .saved
            .profile(&self.settings.values.selected_server)
            .cloned();
        if profile.is_none() {
            self.feedback = Some(self.i18n.text(Key::SaslKeyServerUnsaved));
            cx.notify();
        }
        profile
    }

    /// The text for a key that could not be made or read.
    fn key_error_text(&self, error: KeyError) -> String {
        self.i18n.text(match error {
            KeyError::Random => Key::SaslKeyErrorRandom,
            KeyError::NotPem => Key::SaslKeyErrorNotPem,
            KeyError::Encrypted => Key::SaslKeyErrorEncrypted,
            KeyError::OpenSsh => Key::SaslKeyErrorOpenssh,
            KeyError::Rsa => Key::SaslKeyErrorRsa,
            KeyError::PublicOnly => Key::SaslKeyErrorPublicOnly,
            KeyError::UnsupportedBlock => Key::SaslKeyErrorUnsupported,
            KeyError::NotP256 => Key::SaslKeyErrorNotP256,
            KeyError::Stored => Key::SaslKeyErrorStored,
        })
    }

    /// Generate: a new key from the operating system's random numbers.
    fn generate_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.feedback = None;
        let Some(typed_for) = self.key_profile(cx) else {
            return;
        };
        match cayenchat_irc_core::generate_sasl_key() {
            Ok(secret) => self.offer_key(typed_for, secret, window, cx),
            Err(error) => {
                self.feedback = Some(self.key_error_text(error));
                cx.notify();
            }
        }
    }

    /// Import: an unencrypted PEM file chosen by the user. The file is read
    /// off the UI thread and only its first 16 KiB; what it holds is never
    /// shown, only why it was refused.
    fn import_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.feedback = None;
        // The server the import was started for, and where it connected then:
        // the selection or the saved settings may change while the dialog is
        // open or the file is read.
        let Some(typed_for) = self.key_profile(cx) else {
            return;
        };
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.i18n.text(Key::SaslKeyImportPrompt).into()),
            filter: None,
        };
        file_dialog::choose_paths(
            window.window_handle(),
            options,
            cx,
            move |_, paths, window, cx| {
                let Some(path) = paths.and_then(|mut paths| paths.pop()) else {
                    return;
                };
                cx.spawn_in(window, async move |this, cx| {
                    let result = cx
                        .background_spawn(async move { read_key_file(&path) })
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.imported_key(typed_for, result, window, cx)
                    });
                })
                .detach();
            },
        );
    }

    fn imported_key(
        &mut self,
        typed_for: ServerProfile,
        result: Result<cayenchat_irc_core::SecretText, KeyFileError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(secret) => self.offer_key(typed_for, secret, window, cx),
            Err(KeyFileError::Key(error)) => {
                self.feedback = Some(self.key_error_text(error));
                cx.notify();
            }
            Err(KeyFileError::Io(error)) => {
                self.feedback = Some(self.i18n.sasl_key_file_failed(&error));
                cx.notify();
            }
        }
    }

    /// The saved profile a key made for `typed_for` may still be stored for:
    /// not a removed one, nor one that now connects somewhere else (#1881).
    fn key_target(
        &mut self,
        typed_for: &ServerProfile,
        cx: &mut Context<Self>,
    ) -> Option<&ServerProfile> {
        let refused = match self.saved.profile(&typed_for.id) {
            None => Key::SaslKeyServerUnsaved,
            Some(now) if !now.same_destination(typed_for) => Key::CredentialDestinationChanged,
            Some(_) => return self.saved.profile(&typed_for.id),
        };
        self.feedback = Some(self.i18n.text(refused));
        cx.notify();
        None
    }

    /// Stores a new key for the server `typed_for` the import was started for,
    /// not the one shown now (see [`Self::key_target`]). Replacing a key asks
    /// first (the old one cannot be got back, and its public key is
    /// registered with the network); so does the local file as storage, as
    /// for a password. A saved note is enough to ask: this process's copy of
    /// the store may be older than the note (#2017). Without one the store
    /// is read, as a failed write leaves a stored key unnoted (#2014).
    fn offer_key(
        &mut self,
        typed_for: ServerProfile,
        secret: cayenchat_irc_core::SecretText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(noted) = self
            .key_target(&typed_for, cx)
            .map(|now| now.sasl_key_saved)
        else {
            return;
        };
        if noted {
            self.confirm_key(typed_for, secret, true, window, cx);
            return;
        }
        let key = SecretKey::sasl_key(&typed_for.id);
        let reading = secrets::run(cx, move |store| store.get(&key));
        cx.spawn_in(window, async move |this, cx| {
            // A store that cannot tell may hold a key, so that asks too.
            let absent = matches!(reading.await, Some(Ok(None)));
            let _ = this.update_in(cx, |this, window, cx| {
                // The note may have arrived while the store was read.
                let now = this.saved.profile(&typed_for.id);
                let replaces = !absent || now.is_some_and(|now| now.sasl_key_saved);
                this.confirm_key(typed_for, secret, replaces, window, cx)
            });
        })
        .detach();
    }

    fn confirm_key(
        &mut self,
        typed_for: ServerProfile,
        secret: cayenchat_irc_core::SecretText,
        replaces: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = if replaces {
            self.confirm(
                window,
                Key::SaslKeyReplaceTitle,
                self.i18n.text(Key::SaslKeyReplaceDetail),
                Key::SaslKeyReplaceConfirm,
                cx,
            )
        } else if secrets::store(cx).kind() != CredentialBackendKind::System {
            self.confirm(
                window,
                Key::SaslKeyPlaintextTitle,
                self.i18n
                    .sasl_key_plaintext_detail(&secrets::local_path_text()),
                Key::SavePasswords,
                cx,
            )
        } else {
            self.store_key(typed_for, &secret, cx);
            return;
        };
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.store_key(typed_for, &secret, cx));
            }
        })
        .detach();
    }

    fn confirm(
        &self,
        window: &mut Window,
        title: Key,
        detail: String,
        confirm: Key,
        cx: &mut Context<Self>,
    ) -> futures_channel::oneshot::Receiver<usize> {
        window.os_prompt(
            PromptLevel::Warning,
            &self.i18n.text(title),
            Some(&detail),
            &[
                PromptButton::ok(self.i18n.text(confirm)),
                PromptButton::cancel(self.i18n.text(Key::Cancel)),
            ],
            cx,
        )
    }

    pub(crate) fn store_key(
        &mut self,
        typed_for: ServerProfile,
        secret: &cayenchat_irc_core::SecretText,
        cx: &mut Context<Self>,
    ) {
        // Checked here too: the settings may have changed during a prompt.
        if self.key_target(&typed_for, cx).is_none() {
            return;
        }
        let profile = typed_for.id.clone();
        let key = SecretKey::sasl_key(&profile);
        if self.refuse_unsaved_destination(&profile, &key, cx) {
            return;
        }
        let secret_text = Secret::new(secret.as_str());
        let writing = secrets::run(cx, move |store| {
            set_secret_for(store, &typed_for, &key, &secret_text, settings_file::load)
        });
        let public = cayenchat_irc_core::sasl_public_key(secret).ok();
        self.store_wait(cx);
        cx.spawn(async move |this, cx| {
            let result = writing.await.unwrap_or_else(|| Err(secrets::stopped()));
            let _ = this.update(cx, |this, cx| {
                this.store_done(cx);
                if this.key_done(&profile, result, None, cx)
                    && this.settings.values.selected_server == profile
                {
                    this.settings.sasl_public_key = public;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Delete: removes the key from the store, after a confirmation.
    fn delete_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.feedback = None;
        let Some(profile) = self.key_profile(cx) else {
            return;
        };
        let answer = self.confirm(
            window,
            Key::SaslKeyDeleteTitle,
            self.i18n.text(Key::SaslKeyDeleteDetail),
            Key::SaslKeyDeleteConfirm,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let key = SecretKey::sasl_key(&profile.id);
                let deleting = this
                    .update(cx, |this, cx| {
                        this.store_wait(cx);
                        let asked_for = profile.clone();
                        secrets::run(cx, move |store| {
                            delete_secret_for(store, &asked_for, &key, settings_file::load)
                        })
                    })
                    .ok();
                let Some(deleting) = deleting else {
                    return;
                };
                let result = deleting.await.unwrap_or_else(|| Err(secrets::stopped()));
                let _ = this.update(cx, |this, cx| {
                    this.store_done(cx);
                    if this.key_done(&profile.id, result, Some(&profile), cx)
                        && this.settings.values.selected_server == profile.id
                    {
                        this.settings.sasl_public_key = None;
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Notes the outcome of a store write or delete of a key like a
    /// password's (see [`Self::credential_done`]): in the form, the saved
    /// settings and the file, so showing the server later needs no read of
    /// the store. True when the store took it, noted or not: the shown public
    /// key follows the stored key.
    pub(crate) fn key_done(
        &mut self,
        profile: &str,
        result: Result<(), cayenchat_storage::CredentialError>,
        deleted: Option<&ServerProfile>,
        cx: &mut Context<Self>,
    ) -> bool {
        let saved = deleted.is_none();
        let succeeded = result.is_ok();
        match result {
            Ok(()) => {
                let deleted = deleted.map(|shown| (shown, SecretKey::sasl_key(profile)));
                match note_in_file(profile, deleted, |server| {
                    server.sasl_key_saved = saved;
                }) {
                    Ok(noted) => {
                        if noted {
                            if let Some(server) = self.settings.values.profile_mut(profile) {
                                server.sasl_key_saved = saved;
                            }
                            if let Some(server) = self.saved.profile_mut(profile) {
                                server.sasl_key_saved = saved;
                            }
                            let _ = self
                                .owner
                                .update(cx, |owner, _, _| owner.follow_key_note(profile, saved));
                            self.schedule_autosave(cx);
                        }
                        self.feedback = Some(self.i18n.text(if saved {
                            Key::SaslKeySavedDone
                        } else {
                            Key::SaslKeyDeletedDone
                        }));
                    }
                    Err(error) => {
                        // Generating again makes another key, so say which
                        // one to register.
                        let text = if saved {
                            Key::SaslKeyNoteFailed
                        } else {
                            Key::CredentialNoteFailed
                        };
                        self.feedback = Some(self.note_failed_text(text, &error));
                    }
                }
            }
            Err(error) => {
                self.feedback = Some(self.i18n.format(
                    if saved {
                        Key::SaslKeySaveFailed
                    } else {
                        Key::SaslKeyDeleteFailed
                    },
                    &[("error", &secrets::error_text(&self.i18n, &error))],
                ));
            }
        }
        succeeded
    }

    /// Reads the stored key (the user asked) and shows its public key.
    fn show_public_key(&mut self, cx: &mut Context<Self>) {
        self.feedback = None;
        let Some(profile) = self.key_profile(cx) else {
            return;
        };
        let key = SecretKey::sasl_key(&profile.id);
        let reading = secrets::run(cx, move |store| store.get(&key));
        cx.spawn(async move |this, cx| {
            let stored = reading.await.unwrap_or_else(|| Err(secrets::stopped()));
            let _ = this.update(cx, |this, cx| {
                let public = match stored {
                    Ok(Some(secret)) => cayenchat_irc_core::sasl_public_key(secret.expose())
                        .map_err(|error| this.key_error_text(error)),
                    Ok(None) => Err(this.i18n.text(Key::SaslKeyMissing)),
                    Err(error) => Err(this
                        .i18n
                        .sasl_key_read_failed(&secrets::error_text(&this.i18n, &error))),
                };
                // Only for the server it was asked for.
                if this.settings.values.selected_server == profile.id {
                    match public {
                        Ok(public) => this.settings.sasl_public_key = Some(public),
                        Err(text) => this.feedback = Some(text),
                    }
                } else if let Err(text) = public {
                    this.feedback = Some(text);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Copy: the public key only.
    fn copy_public_key(&mut self, cx: &mut Context<Self>) {
        if let Some(public) = self.settings.sasl_public_key.clone() {
            cx.write_to_clipboard(ClipboardItem::new_string(public));
            self.feedback = Some(self.i18n.text(Key::SaslKeyCopied));
            cx.notify();
        }
    }

    /// Sending PASS without TLS is never turned on without a confirmation.
    fn toggle_plaintext_pass(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.settings.values.selected_profile_mut() else {
            return;
        };
        if profile.allow_plaintext_pass {
            profile.allow_plaintext_pass = false;
            cx.notify();
            return;
        }
        let id = profile.id.clone();
        let answer = window.os_prompt(
            PromptLevel::Warning,
            &self.i18n.text(Key::PlaintextPassTitle),
            Some(&self.i18n.text(Key::PlaintextPassDetail)),
            &[
                PromptButton::ok(self.i18n.text(Key::PlaintextPassConfirm)),
                PromptButton::cancel(self.i18n.text(Key::Cancel)),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    if let Some(profile) = this.settings.values.selected_profile_mut()
                        && profile.id == id
                    {
                        profile.allow_plaintext_pass = true;
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn toggle_tls(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.settings.values.selected_profile_mut() else {
            return;
        };
        if profile.use_tls && profile.sasl_enabled {
            self.feedback = Some(self.i18n.text(Key::DisableSaslFirst));
            cx.notify();
            return;
        }
        let use_tls = !profile.use_tls;
        profile.use_tls = use_tls;
        if !use_tls {
            profile.verify_tls_certificates = true;
        }
        self.feedback = None;
        let port = self.settings.port.read(cx).text().to_owned();
        let swapped = match (port.as_str(), use_tls) {
            ("6667", true) => Some(6697),
            ("6697", false) => Some(6667),
            _ => None,
        };
        if let Some(swapped) = swapped {
            // The port follows the choice, so it is committed with it.
            if let Some(profile) = self.settings.values.selected_profile_mut() {
                profile.port = swapped;
            }
            self.settings
                .port
                .update(cx, |field, cx| field.set_text(&swapped.to_string(), cx));
        }
        cx.notify();
    }

    fn toggle_certificate_verification(&mut self, cx: &mut Context<Self>) {
        if let Some(profile) = self.settings.values.selected_profile_mut()
            && profile.use_tls
        {
            profile.verify_tls_certificates = !profile.verify_tls_certificates;
            cx.notify();
        }
    }

    /// Whether SASL is used is independent of the mechanism. Every mechanism
    /// needs TLS, so turning SASL on turns TLS on, and TLS stays on while
    /// SASL is.
    fn toggle_sasl(&mut self, cx: &mut Context<Self>) {
        self.feedback = None;
        let Some(profile) = self.settings.values.selected_profile_mut() else {
            return;
        };
        profile.sasl_enabled = !profile.sasl_enabled;
        if profile.sasl_enabled && !profile.use_tls {
            self.toggle_tls(cx);
        }
        cx.notify();
    }

    /// Only picks the mechanism; it leaves SASL on or off as it was.
    fn choose_sasl_mechanism(&mut self, mechanism: SaslMechanism, cx: &mut Context<Self>) {
        self.feedback = None;
        self.settings.sasl_list_open = false;
        if let Some(profile) = self.settings.values.selected_profile_mut() {
            profile.sasl_mechanism = mechanism;
        }
        cx.notify();
    }

    fn choose_filehost_mode(&mut self, mode: FileHostMode, cx: &mut Context<Self>) {
        self.feedback = None;
        if let Some(profile) = self.settings.values.selected_profile_mut() {
            profile.filehost.mode = mode;
        }
        cx.notify();
    }

    fn choose_filehost_auth(&mut self, auth: FileHostAuth, cx: &mut Context<Self>) {
        self.feedback = None;
        if let Some(profile) = self.settings.values.selected_profile_mut() {
            profile.filehost.auth = auth;
        }
        cx.notify();
    }

    pub(crate) fn show_selected_server(&mut self, cx: &mut Context<Self>) {
        self.settings.show_selected(&self.i18n, cx);
        self.feedback = None;
        self.field_error = None;
        cx.notify();
    }

    pub(crate) fn select_server(&mut self, id: String, cx: &mut Context<Self>) {
        // A new server is left only by Save or Cancel (D097).
        if self.new_server().is_some_and(|draft| draft.id != id) {
            return;
        }
        self.switch_server(move |settings| settings.selected_server = id, cx);
    }

    fn auto_join_row(&self, name: &str, enabled: bool, cx: &mut Context<Self>) -> AutoJoinRow {
        let input = cx.new(|cx| crate::input::settings_field("#channel", name, false, cx));
        AutoJoinRow {
            name: input,
            enabled,
        }
    }

    /// The enabled channels in JOIN order, for the Connection tab.
    fn auto_join_summary(&self, cx: &App) -> Vec<String> {
        let names: Vec<String> =
            cayenchat_storage::parse_auto_join(self.settings.channels.read(cx).text())
                .into_iter()
                .filter(|entry| entry.enabled)
                .map(|entry| entry.name)
                .collect();
        join_summary(&names, self.i18n.text(Key::AutoJoinNone), |count| {
            self.i18n
                .format(Key::AutoJoinMore, &[("count", &count.to_string())])
        })
    }

    fn render_auto_join_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.auto_join.as_ref()?;
        let theme = settings_theme::palette(cx);
        let last = dialog.rows.len().saturating_sub(1);
        let mut list = div().flex().flex_col().gap_1();
        for (index, row) in dialog.rows.iter().enumerate() {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(("auto-join-enabled", index))
                            .cursor_pointer()
                            .child(settings_theme::checkbox(
                                ("auto-join-box", index),
                                auto_join_box_label(&self.i18n, row.name.read(cx).text()),
                                row.enabled,
                                cx,
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit_auto_join(
                                    |rows| rows[index].enabled = !rows[index].enabled,
                                    cx,
                                );
                            })),
                    )
                    .child(div().flex_1().min_w_0().child(row.name.clone()))
                    .child(
                        settings_theme::button(("auto-join-settings", index), false, cx)
                            .child(self.i18n.text(Key::ChannelSettingsButton))
                            .when(
                                !cayenchat_storage::valid_charset_channel(row.name.read(cx).text()),
                                |d| d.opacity(0.4),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_auto_join_channel_settings(index, cx);
                            })),
                    )
                    .child(
                        settings_theme::button(("auto-join-up", index), false, cx)
                            .child(self.i18n.text(Key::AutoJoinMoveUp))
                            .when(index == 0, |d| d.opacity(0.4))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if index > 0 {
                                    this.edit_auto_join(|rows| rows.swap(index - 1, index), cx);
                                }
                            })),
                    )
                    .child(
                        settings_theme::button(("auto-join-down", index), false, cx)
                            .child(self.i18n.text(Key::AutoJoinMoveDown))
                            .when(index == last, |d| d.opacity(0.4))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit_auto_join(
                                    |rows| {
                                        if index + 1 < rows.len() {
                                            rows.swap(index, index + 1);
                                        }
                                    },
                                    cx,
                                );
                            })),
                    )
                    .child(
                        settings_theme::button(("auto-join-delete", index), false, cx)
                            .child(self.i18n.text(Key::AutoJoinDelete))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_auto_join(
                                    |rows| {
                                        rows.remove(index);
                                    },
                                    cx,
                                );
                                if let Some(dialog) = &this.auto_join {
                                    window.focus(&dialog.focus, cx);
                                }
                            })),
                    ),
            );
        }
        let panel = div()
            .id("auto-join-dialog")
            .track_focus(&dialog.focus)
            .on_action(cx.listener(|this, _: &FocusNextField, window, cx| {
                this.auto_join_traverse(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusPreviousField, window, cx| {
                this.auto_join_traverse(false, window, cx)
            }))
            .occlude()
            .w(px(560.))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .child(self.i18n.text(Key::AutoJoinTitle)),
            )
            .child(
                div()
                    .text_color(theme.text_secondary)
                    .child(self.i18n.text(Key::AutoJoinHint)),
            )
            .child(
                div()
                    .id("auto-join-list")
                    .track_scroll(&dialog.scroll)
                    .flex_1()
                    .min_h_0()
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .child(list),
            )
            .when_some(dialog.error.clone(), |d, error| {
                d.child(div().text_color(theme.warning).child(error))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(
                        settings_theme::button("auto-join-add", false, cx)
                            .child(self.i18n.text(Key::AutoJoinAdd))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_auto_join_row(window, cx)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                settings_theme::button("auto-join-cancel", false, cx)
                                    .child(self.i18n.text(Key::Cancel))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_auto_join(window, cx)
                                    })),
                            )
                            .child(
                                settings_theme::button("auto-join-save", true, cx)
                                    .child(self.i18n.text(Key::Save))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_auto_join(window, cx)
                                    })),
                            ),
                    ),
            );
        Some(
            div()
                .id("auto-join-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::black().opacity(0.4))
                .child(panel)
                .into_any_element(),
        )
    }

    pub(crate) fn open_auto_join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = cayenchat_storage::parse_auto_join(self.settings.channels.read(cx).text());
        let rows = entries
            .iter()
            .map(|entry| self.auto_join_row(&entry.name, entry.enabled, cx))
            .collect();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.auto_join = Some(AutoJoinDialog {
            rows,
            error: None,
            focus,
            scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    /// Closes the dialog, dropping its draft (Cancel and Escape).
    pub(crate) fn close_auto_join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auto_join = None;
        window.focus(&self.nav_focus, cx);
        cx.notify();
    }

    /// Tab / Shift+Tab inside the dialog: moves between its fields and wraps
    /// back to the dialog instead of leaving it.
    fn auto_join_traverse(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &self.auto_join else {
            return;
        };
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        if !dialog.focus.contains_focused(window, cx) {
            window.focus(&dialog.focus, cx);
        }
        // Only the dialog's own list follows; the panes behind stay put.
        focus_reveal::clear(window, cx);
        self.reveal_focus = REVEAL_FRAMES;
        cx.notify();
    }

    /// Tab / Shift+Tab on the settings screen: moves the focus, then scrolls
    /// whichever pane holds the new target by the least amount that shows it.
    ///
    /// The Kit's page paints only the groups near its view, so the next field
    /// of a lower group is not in the tab order yet and Tab from the last
    /// painted field wraps to the sidebar. A Tab that starts in the page and
    /// ends in the sidebar is therefore undone, the page scrolled by part of
    /// a view and the Tab made again (see `TabWrap`).
    fn traverse(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        // The page's own handle (where the focus waits while no field has
        // it) covers the whole window and is no field of the page.
        self.tab_wrap = focus_reveal::focused_bounds(window, cx)
            .filter(|bounds| self.in_kit_page(*bounds) && !self.nav_focus.is_focused(window))
            .zip(window.focused(cx))
            .map(|(bounds, from)| TabWrap {
                from,
                from_top: bounds.top(),
                forward,
                left: TAB_WRAP_RETRIES,
                wait: 0,
            });
        self.traverse_step(forward, window, cx);
    }

    fn traverse_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        focus_reveal::clear(window, cx);
        self.reveal_focus = KIT_REVEAL_FRAMES;
        self.reveal_forward = forward;
        cx.notify();
    }

    /// Whether `bounds` lie in the Kit's page and not in its sidebar.
    fn in_kit_page(&self, bounds: Bounds<Pixels>) -> bool {
        self.kit_bounds
            .is_some_and(|view| bounds.right() > view.left() + KIT_SIDEBAR_MAX)
    }

    /// Asks for one more frame, which `reveal_focused` finds as it draws.
    fn another_frame(window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity();
        window.on_next_frame(move |_, cx| cx.notify(this.entity_id()));
    }

    /// One frame of a Tab that wrapped out of the page. While the page scrolls
    /// it waits; when it has, the Tab is made again from the field it started
    /// at, unless that field did not move (the page is at its end, and the
    /// wrap to the sidebar stands).
    fn follow_tab_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(wrap) = self.tab_wrap.as_mut().filter(|wrap| wrap.wait > 0) else {
            return false;
        };
        wrap.wait -= 1;
        if wrap.wait > 0 {
            Self::another_frame(window, cx);
            return true;
        }
        let forward = wrap.forward;
        let at = focus_reveal::focused_bounds(window, cx);
        let moved = at.is_none_or(|at| (at.top() - wrap.from_top).abs() > px(1.));
        if let Some(at) = at {
            wrap.from_top = at.top();
        }
        if !moved {
            self.tab_wrap = None;
        }
        let this = cx.entity();
        window.defer(cx, move |window, cx| {
            this.update(cx, |this, cx| this.traverse_step(forward, window, cx));
        });
        true
    }

    /// While a Tab is being followed, scrolls to the field that has the focus
    /// unless it is already in view. The bounds are those the field painted at
    /// its new place, so the frame right after the Tab finds none and asks for
    /// one more. The auto-join dialog's list is scrolled through its handle.
    /// The Kit's pages give no handle, so they are scrolled by the wheel
    /// events the page itself listens to; a field the list has not painted
    /// yet is approached a view at a time.
    fn reveal_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.follow_tab_wrap(window, cx) || self.reveal_focus == 0 {
            return;
        }
        self.reveal_focus -= 1;
        let target = focus_reveal::focused_bounds(window, cx);
        if target.is_none() && self.reveal_focus > 0 {
            // Notifying while drawing does not schedule another frame.
            let this = cx.entity();
            window.on_next_frame(move |_, cx| cx.notify(this.entity_id()));
        }
        if self.auto_join.is_none() {
            self.reveal_in_kit_page(target, window, cx);
            return;
        }
        let Some(target) = target else {
            return;
        };
        self.reveal_focus = 0;
        let Some(dialog) = &self.auto_join else {
            return;
        };
        let scroll = &dialog.scroll;
        let offset = scroll.offset();
        let y = focus_reveal::offset_to_reveal(
            scroll.bounds(),
            target,
            offset.y,
            scroll.max_offset().y,
        );
        if y != offset.y {
            scroll.set_offset(point(offset.x, y));
        }
    }

    /// One step of `reveal_focused` on a Kit page: scrolls by what shows
    /// `target`, or, while the field is not painted, by most of a view
    /// towards where Tab is going.
    fn reveal_in_kit_page(
        &mut self,
        target: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut view) = self.kit_bounds else {
            self.reveal_focus = 0;
            return;
        };
        view.origin.y += KIT_PAGE_HEADER;
        view.size.height = (view.size.height - KIT_PAGE_HEADER).max(px(0.));
        let delta = match target {
            Some(target) if self.tab_wrapped_to_sidebar(target) => {
                self.undo_tab_wrap(view, window, cx);
                return;
            }
            Some(target) => {
                self.reveal_focus = 0;
                self.tab_wrap = None;
                focus_reveal::delta_to_reveal(view, target)
            }
            // The frame right after the Tab has not painted the field yet.
            None if self.reveal_focus + 1 == KIT_REVEAL_FRAMES => return,
            None if self.reveal_forward => -view.size.height * 0.8,
            None => view.size.height * 0.8,
        };
        if delta == px(0.) {
            return;
        }
        Self::scroll_kit_page(view, delta, window, cx);
    }

    /// Scrolls the Kit's page (shown in `view`) by `delta` through the wheel
    /// event it listens to.
    fn scroll_kit_page(
        view: Bounds<Pixels>,
        delta: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let event = ScrollEvent {
            position: point(view.right() - px(24.), view.center().y),
            delta: ScrollDelta::Pixels(point(px(0.), delta)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        };
        window.defer(cx, move |window, cx| {
            window.dispatch_event(PlatformInput::Scroll(event), cx);
        });
    }

    /// Whether the Tab being followed started in the page and reached the
    /// sidebar, which is where the order wraps to when the next field of the
    /// page is not painted.
    fn tab_wrapped_to_sidebar(&self, target: Bounds<Pixels>) -> bool {
        self.tab_wrap.is_some() && !self.in_kit_page(target)
    }

    /// Puts the focus back where the Tab started and scrolls the page by part
    /// of a view in the Tab's direction; `follow_tab_wrap` makes the Tab again
    /// once that is painted. After `TAB_WRAP_RETRIES` tries the wrap stands.
    fn undo_tab_wrap(&mut self, view: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_focus = 0;
        let Some(wrap) = self.tab_wrap.as_mut() else {
            return;
        };
        if wrap.left == 0 {
            self.tab_wrap = None;
            return;
        }
        wrap.left -= 1;
        wrap.wait = TAB_WRAP_FRAMES;
        let from = wrap.from.clone();
        let delta = if wrap.forward {
            -view.size.height * 0.6
        } else {
            view.size.height * 0.6
        };
        window.focus(&from, cx);
        focus_reveal::clear(window, cx);
        Self::scroll_kit_page(view, delta, window, cx);
        Self::another_frame(window, cx);
    }

    /// Puts `channels` in the `channels` field and in the shown server.
    fn set_shown_channels(&mut self, channels: &str, cx: &mut Context<Self>) {
        if let Some(profile) = self.settings.values.selected_profile_mut() {
            profile.channels = channels.trim().to_owned();
        }
        self.settings
            .channels
            .update(cx, |field, cx| field.set_text(channels, cx));
    }

    /// Save: the draft replaces the shown server's whole list and is written
    /// at once (a new server keeps it until its own Save). A failed write
    /// keeps the dialog and puts the saved list back, so no later autosave
    /// writes the draft.
    pub(crate) fn save_auto_join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The write would be put off (`autosave_committed`); press again.
        if self.store_busy() {
            return;
        }
        let Some(channels) = self.auto_join.as_ref().map(|dialog| dialog.channels(cx)) else {
            return;
        };
        let id = self.settings.values.selected_server.clone();
        self.set_shown_channels(&channels, cx);
        if self.shown_server_registered() && !self.autosave_committed(cx) {
            if let Some(saved) = self.saved.profile(&id).map(|p| p.channels.clone()) {
                self.set_shown_channels(&saved, cx);
            }
            if let Some(dialog) = &mut self.auto_join {
                dialog.error = self.autosave_error.clone();
            }
            cx.notify();
            return;
        }
        self.close_auto_join(window, cx);
    }

    pub(crate) fn edit_auto_join(
        &mut self,
        change: impl FnOnce(&mut Vec<AutoJoinRow>),
        cx: &mut Context<Self>,
    ) {
        if let Some(dialog) = &mut self.auto_join {
            change(&mut dialog.rows);
        }
        cx.notify();
    }

    fn open_auto_join_channel_settings(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(name) = self
            .auto_join
            .as_ref()
            .and_then(|dialog| dialog.rows.get(index))
            .map(|row| row.name.read(cx).text().to_owned())
            .filter(|name| cayenchat_storage::valid_charset_channel(name))
        else {
            return;
        };
        let Some(profile) = self.settings.values.selected_profile() else {
            return;
        };
        let profile_id = profile.id.clone();
        // A server still being added is not known to the chat window.
        if self.saved.profile(&profile_id).is_none() {
            self.feedback = Some(self.i18n.text(Key::ChannelSettingsServerUnsaved));
            cx.notify();
            return;
        }
        // The channel gets a window of its own, opened by the chat window
        // (which also shows its changes). It saves by itself.
        let _ = self.owner.update(cx, |owner, window, cx| {
            let (mapping, _) = owner.channel_settings_context(&profile_id, cx);
            owner.open_channel_settings_window(&profile_id, &name, mapping, None, window, cx);
        });
    }

    fn add_auto_join_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.auto_join_row("", true, cx);
        let input = row.name.clone();
        self.edit_auto_join(|rows| rows.push(row), cx);
        window.focus(&input.read(cx).focus_handle(cx), cx);
    }

    /// Adds a server, blank or filled in from a preset's `host`.
    pub(crate) fn choose_preset(&mut self, host: &str, cx: &mut Context<Self>) {
        self.settings
            .custom_host
            .update(cx, |field, cx| field.set_text(host, cx));
        self.settings
            .port
            .update(cx, |field, cx| field.set_text("6667", cx));
        self.settings.server_list_open = false;
        cx.notify();
    }

    pub(crate) fn add_server(&mut self, host: &str, cx: &mut Context<Self>) {
        // One draft at a time: Save or Cancel ends it first (D097).
        if self.new_server().is_some() {
            return;
        }
        let host = host.to_owned();
        self.switch_server(
            move |settings| {
                settings.add_server(&host);
            },
            cx,
        );
    }

    fn switch_server(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        // What the store thread still owes belongs to the server shown.
        if self.store_busy() {
            return;
        }
        // Leaving a registered server takes its typed text over first; text
        // that is not valid keeps the form where it is.
        if let Err(error) = self.commit_shown_server(cx) {
            self.feedback = Some(error);
            cx.notify();
            return;
        }
        self.avatar_feedback = None;
        self.avatar_setup_link = false;
        self.avatar_editor = None;
        self.auto_join = None;
        match self.settings.switch_server(change, &self.i18n, cx) {
            Ok(()) => self.feedback = None,
            Err(error) => self.feedback = Some(error),
        }
        cx.notify();
    }

    /// Removes the selected server. Saving the removal disconnects it and
    /// forgets its passwords, so a saved server asks first.
    fn remove_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store_busy() {
            return;
        }
        let id = self.settings.values.selected_server.clone();
        let Some(profile) = self.saved.profile(&id).filter(|p| !p.host.is_empty()) else {
            self.settings.values.remove_selected_server();
            self.show_selected_server(cx);
            return;
        };
        let answer = window.os_prompt(
            PromptLevel::Warning,
            &self.i18n.remove_server_title(&profile.host),
            Some(&self.i18n.text(Key::RemoveServerDetail)),
            &[
                PromptButton::ok(self.i18n.text(Key::RemoveServerConfirm)),
                PromptButton::cancel(self.i18n.text(Key::Cancel)),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    if !this.store_busy() && this.settings.values.selected_server == id {
                        this.settings.values.remove_selected_server();
                        this.show_selected_server(cx);
                        // Confirmed, so it is saved at once like any
                        // other change to a registered server.
                        this.autosave_now(None, cx);
                    }
                });
            }
        })
        .detach();
    }

    /// Whether the server being edited is connected, being connected or
    /// waiting to retry.
    fn selected_connected(&self, cx: &App) -> bool {
        let profile = &self.settings.values.selected_server;
        self.owner.read(cx).is_ok_and(|chat| {
            chat.network_of_profile(profile)
                .is_some_and(|network| chat.can_disconnect(network))
        })
    }

    pub(crate) fn font_input(&self, target: FontTarget) -> Entity<TextInput> {
        match target {
            FontTarget::ChannelLog => self.settings.channel_log_font.clone(),
            FontTarget::CombinedLog => self.settings.combined_log_font.clone(),
            FontTarget::MemberList => self.settings.member_list_font.clone(),
            FontTarget::ChannelTree => self.settings.channel_tree_font.clone(),
            FontTarget::Input => self.settings.input_font.clone(),
            FontTarget::Time => self.settings.time_font.clone(),
        }
    }

    /// One swatch that opens the color picker, and a `#RRGGBB` field.
    pub(crate) fn color_input(&self, input: &Entity<TextInput>, cx: &mut Context<Self>) -> Div {
        let theme = theme::current(cx);
        let swatch = color_value(input.read(cx).text()).unwrap_or(0xffffff);
        let open = self
            .color_picker
            .as_ref()
            .is_some_and(|open| open.field == *input);
        let target = input.clone();
        div()
            .flex()
            .w(px(COLOR_CELL_WIDTH))
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id(("color-swatch", input.entity_id().as_u64() as usize))
                    .w(px(24.))
                    .h(px(24.))
                    .flex_shrink_0()
                    .border_1()
                    .border_color(if open { theme.text } else { theme.border })
                    .bg(rgb(swatch))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_color_picker(&target, cx);
                    })),
            )
            .child(div().w(px(COLOR_FIELD_WIDTH)).child(input.clone()))
    }

    /// Opens the color picker for `field`, or closes it when it is open for
    /// that field already.
    pub(crate) fn toggle_color_picker(
        &mut self,
        field: &Entity<TextInput>,
        cx: &mut Context<Self>,
    ) {
        if self
            .color_picker
            .as_ref()
            .is_some_and(|open| open.field == *field)
        {
            self.color_picker = None;
            cx.notify();
            return;
        }
        let initial = color_value(field.read(cx).text()).unwrap_or(0xFFFFFF);
        // The row's own field shows the color as text, so the picker's is
        // not drawn a second time.
        let picker = cx.new(|cx| color_picker::ColorPicker::new(initial, cx).without_hex_field());
        // What is picked goes into the field; what is typed in the field
        // moves the picker.
        let into_field = cx.subscribe(
            &picker,
            |this, _, event: &color_picker::ColorChanged, cx| {
                if let Some(open) = &this.color_picker {
                    let text = color_picker::format_hex(event.0);
                    open.field.update(cx, |field, cx| field.set_text(&text, cx));
                }
            },
        );
        let into_picker = cx.observe(field, |this, field, cx| {
            if let Some(open) = &this.color_picker
                && let Some(color) = color_picker::parse_hex(field.read(cx).text())
                && open.field == field
                && open.picker.read(cx).color() != color
            {
                open.picker
                    .update(cx, |picker, cx| picker.set_color(color, cx));
            }
        });
        self.color_picker = Some(OpenColorPicker {
            field: field.clone(),
            picker,
            _subscriptions: vec![into_field, into_picker],
        });
        cx.notify();
    }

    /// Puts a palette color into the open field and picker.
    pub(crate) fn apply_palette_color(&mut self, color: &str, cx: &mut Context<Self>) {
        let (Some(open), Some(rgb)) = (&self.color_picker, color_value(color)) else {
            return;
        };
        open.picker
            .update(cx, |picker, cx| picker.set_color(rgb, cx));
        open.field.update(cx, |field, cx| field.set_text(color, cx));
    }

    /// The picker and the saved palette, under the row being edited.
    pub(crate) fn render_color_panel(&self, cx: &mut Context<Self>) -> Div {
        let theme = settings_theme::palette(cx);
        let Some(open) = &self.color_picker else {
            return div();
        };
        let current = color_picker::format_hex(open.picker.read(cx).color());
        let saved = &self.settings.values.appearance.saved_colors;
        let can_save =
            saved.len() < cayenchat_storage::MAX_SAVED_COLORS && !saved.contains(&current);
        let mut palette = div().flex().flex_wrap().gap_1().w(px(220.));
        for (index, color) in saved.iter().enumerate() {
            let Some(rgb) = color_value(color) else {
                continue;
            };
            let (apply, remove) = (color.clone(), color.clone());
            let hint: SharedString = self.i18n.text(Key::PaletteRemoveHint).into();
            palette = palette.child(
                div()
                    .id(("palette-color", index))
                    .size(px(22.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(gpui::rgb(rgb))
                    .cursor_pointer()
                    .tooltip(move |_, cx| {
                        let text = hint.clone();
                        cx.new(|_| crate::tooltip::TextTooltip(text)).into()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_palette_color(&apply, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            this.settings.values.appearance.remove_saved_color(&remove);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            );
        }
        div().flex().gap_4().child(open.picker.clone()).child(
            div().flex().flex_col().gap_2().child(palette).child(
                settings_theme::button("palette-save", false, cx)
                    .when(!can_save, |button| button.opacity(0.5).cursor_default())
                    .child(self.i18n.text(Key::PaletteSave))
                    .when(can_save, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            let color = this
                                .color_picker
                                .as_ref()
                                .map(|open| color_picker::format_hex(open.picker.read(cx).color()));
                            if let Some(color) = color {
                                let _ = this.settings.values.appearance.save_color(&color);
                            }
                            cx.notify();
                        }))
                    }),
            ),
        )
    }

    /// The categories in list order; the last, Experimental, stands apart.
    pub(crate) fn settings_tabs() -> Vec<(SettingsTab, &'static str, Key)> {
        let mut tabs = vec![
            (SettingsTab::Connection, "connection-tab", Key::Connection),
            (
                SettingsTab::Application,
                "application-tab",
                Key::ApplicationTab,
            ),
            (SettingsTab::Appearance, "appearance-tab", Key::Appearance),
            (SettingsTab::Keyboard, "keyboard-tab", Key::Keyboard),
        ];
        tabs.extend([
            (
                SettingsTab::Notifications,
                "notifications-tab",
                Key::NotificationsTab,
            ),
            (SettingsTab::Ircv3, "ircv3-tab", Key::Ircv3Tab),
            (
                SettingsTab::ImageUpload,
                "image-upload-tab",
                Key::ImageUploadTab,
            ),
            (
                SettingsTab::Credentials,
                "credentials-tab",
                Key::CredentialsTab,
            ),
            (
                SettingsTab::Experimental,
                "experimental-tab",
                Key::ExperimentalTab,
            ),
        ]);
        tabs
    }

    /// Switches tabs. A message about something done on one tab (such as
    /// connecting an image upload account) is not shown on the others;
    /// an autosave failure still is.
    pub(crate) fn show_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if self.tab != tab {
            // The Kit's page follows: its `Settings` opens on the new tab.
            self.kit_generation += 1;
        }
        self.enter_tab(tab, cx);
    }

    /// The Kit's sidebar chose the page of `tab`; found out when the page is
    /// drawn.
    pub(crate) fn follow_kit_page(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.enter_tab(tab, cx);
        }
    }

    fn enter_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.feedback = None;
            self.avatar_feedback = None;
            self.avatar_setup_link = false;
            // A key being recorded does not wait on another tab.
            self.shortcut_recording = None;
            // A picker open under a color row does not wait for a return.
            self.color_picker = None;
        }
        // Server names on other tabs follow the connection tab's fields: a
        // registered server's text is committed (valid values only), a
        // draft's is only shown.
        if self.shown_server_registered() {
            self.autosave_now(None, cx);
        } else {
            self.settings.sync_shown_server(cx);
        }
        // The system may have changed the registration since it was read.
        self.refresh_autostart(cx);
        if tab == SettingsTab::Connection {
            self.avatar_return = None;
        }
        self.tab = tab;
        // A model file may have gone or come since the window read them.
        if tab == SettingsTab::Experimental {
            self.sync_translation_models(cx);
        }
    }

    /// Reads the system's registration without blocking the window. Skipped
    /// while a change is under way: its own answer follows.
    pub(crate) fn refresh_autostart(&mut self, cx: &mut Context<Self>) {
        if self.autostart_busy {
            return;
        }
        self.autostart_generation += 1;
        let generation = self.autostart_generation;
        let read = cx
            .background_executor()
            .spawn(async { autostart::status() });
        cx.spawn(async move |this, cx| {
            let status = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.autostart_generation == generation {
                    this.autostart = Some(status);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Registers or removes the login startup entry. The checkbox only
    /// follows what the system reports afterwards, so a failure leaves it
    /// matching the real state.
    pub(crate) fn toggle_autostart(&mut self, cx: &mut Context<Self>) {
        if self.autostart_busy {
            return;
        }
        let turn_on = !self
            .autostart
            .as_ref()
            .is_some_and(|status| status.as_ref().is_ok_and(|status| status.is_on()));
        self.autostart_busy = true;
        self.autostart_generation += 1;
        let generation = self.autostart_generation;
        let change = cx.background_executor().spawn(async move {
            let result = if turn_on {
                autostart::enable()
            } else {
                autostart::disable()
            };
            (result, autostart::status())
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (result, status) = change.await;
            let _ = this.update(cx, |this, cx| {
                this.autostart_busy = false;
                if this.autostart_generation == generation {
                    this.autostart = Some(status);
                }
                this.feedback = result.err().map(|error| this.i18n.autostart_error(&error));
                cx.notify();
            });
        })
        .detach();
    }

    fn render_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = settings_theme::palette(cx);
        settings_theme::sync_kit(cx);
        self.blur_supported = window.supports_background_blur();
        self.blur_radius_supported = window.supports_background_blur_radius();
        let settings = self.kit_settings(cx);
        let auto_join = self.render_auto_join_dialog(cx);
        self.reveal_focused(window, cx);
        div()
            .id("settings-screen")
            .track_focus(&self.nav_focus)
            .on_action(
                cx.listener(|this, _: &FocusNextField, window, cx| this.traverse(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &FocusPreviousField, window, cx| {
                this.traverse(false, window, cx)
            }))
            .key_context("SettingsWindow")
            .capture_action(
                cx.listener(|this, _: &gpui_component::input::Escape, window, cx| {
                    this.kit_escape_composing = window.focused_input_is_composing(cx);
                }),
            )
            .on_key_down(
                cx.listener(|this, event, window, cx| this.escape_key_down(event, window, cx)),
            )
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.window)
            .text_size(px(13.))
            .when_some(settings_theme::current(cx), |d, native| {
                d.font_family(native.defaults.font.family.clone())
                    .text_size(px(native.defaults.font.size))
            })
            .text_color(theme.text)
            // Outside the scrolling page, so the reason a refused leave gives
            // is readable wherever the page is scrolled.
            .when(self.store_busy(), |d| {
                d.child(
                    div()
                        .id("credential-store-waiting")
                        .flex_shrink_0()
                        .w_full()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .text_color(theme.warning)
                        .child(self.i18n.text(Key::CredentialStoreWaiting)),
                )
            })
            .when(self.chooser_failed, |d| {
                d.child(
                    div()
                        .debug_selector(|| "file-chooser-failed".into())
                        .flex_shrink_0()
                        .w_full()
                        .px_4()
                        .py_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(theme.warning)
                                .child(self.i18n.text(Key::FileChooserFailed)),
                        )
                        .child(
                            settings_theme::button("file-chooser-failed-close", false, cx)
                                .child(self.i18n.text(Key::UploadFailedClose))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.chooser_failed = false;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_children_prepainted({
                        let this = cx.entity().downgrade();
                        move |bounds, _, cx| {
                            let _ = this
                                .update(cx, |this, _| this.kit_bounds = bounds.first().copied());
                        }
                    })
                    .child(settings),
            )
            // Outside the scrolling page too, so why a change was refused is
            // seen wherever it was made (#1904). Below the page: a line that
            // appears does not move the rows under the pointer.
            .when_some(self.status_message(), |d, message| {
                // A failure of the translation key can be copied to report.
                let message = if self.translation.key_error.as_ref() == Some(&message) {
                    let copy = self.i18n.text(Key::CopyError).into();
                    let ui_theme = theme::current(cx);
                    cayenchat_translate_ui::kit::copyable_error(message, copy, &ui_theme, cx)
                } else {
                    message.into_any_element()
                };
                d.child(
                    div()
                        .id("settings-status")
                        .debug_selector(|| "settings-status".into())
                        .flex_shrink_0()
                        .w_full()
                        // Room for a failure with its cause and details.
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .px_4()
                        .py_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_color(theme.warning)
                        .child(message),
                )
            })
            .children(auto_join)
            .on_action(cx.listener(Self::open_settings_action))
            .when(
                self.owner
                    .read(cx)
                    .is_ok_and(|chat| chat.can_disconnect_selected(cx)),
                |d| d.on_action(cx.listener(Self::disconnect_action)),
            )
            .when(
                self.owner
                    .read(cx)
                    .is_ok_and(|chat| chat.can_connect_selected(cx)),
                |d| d.on_action(cx.listener(Self::connect_action)),
            )
            .when(
                self.owner
                    .read(cx)
                    .is_ok_and(|chat| chat.can_reconnect_selected(cx)),
                |d| d.on_action(cx.listener(Self::reconnect_action)),
            )
            .on_action(cx.listener(Self::toggle_debug_action))
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for image in self.icon_retired.drain(..) {
            let _ = window.drop_image(image);
        }
        let title = self.i18n.text(Key::SettingsTitle);
        let content = self.render_settings(window, cx).into_any_element();
        decorations::window_frame(window, cx, title, content)
    }
}

/// The accessible name of an auto-join row's box. The channel name comes from
/// the field or a settings file, so it goes through the one-line gate.
fn auto_join_box_label(i18n: &Localizer, channel: &str) -> String {
    const NAME_LIMIT: usize = 100;
    i18n.auto_join_enabled_label(&display::shown_line(channel, Some(NAME_LIMIT)))
}

/// The most auto-join names the Connection tab lists.
const SUMMARY_SHOWN: usize = 5;
/// The longest a listed name is, in characters; more is cut with `…`.
const SUMMARY_NAME_LIMIT: usize = 100;
/// The longest a settings file error is quoted in the status line.
const NOTE_ERROR_LIMIT: usize = 200;
/// The widest the auto-join list is drawn, in pixels; a longer line is cut
/// with `…` so the Edit button stays in view.
const SUMMARY_MAX_WIDTH: f32 = 180.0;

/// The auto-join lines, one per channel: up to five names, then a line with
/// the number left out. Names can come from an imported settings file, so
/// each goes through the one-line gate on its own.
fn join_summary(names: &[String], none: String, more: impl Fn(usize) -> String) -> Vec<String> {
    if names.is_empty() {
        return vec![none];
    }
    let mut lines: Vec<String> = names
        .iter()
        .take(SUMMARY_SHOWN)
        .map(|name| display::shown_line(name, Some(SUMMARY_NAME_LIMIT)))
        .collect();
    if names.len() > SUMMARY_SHOWN {
        lines.push(more(names.len() - SUMMARY_SHOWN));
    }
    lines
}

#[cfg(test)]
mod join_summary_tests {
    use super::join_summary;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    fn summary(list: &[String]) -> Vec<String> {
        join_summary(list, "(none)".into(), |n| format!("{n} more"))
    }

    #[test]
    fn bidi_controls_in_names_are_neutralized() {
        assert_eq!(
            summary(&names(&["#a\u{202E}b", "#日本語"])),
            ["#a\u{200B}b", "#日本語"]
        );
    }

    #[test]
    fn one_line_per_channel_with_the_rest_counted() {
        assert_eq!(summary(&[]), ["(none)"]);
        assert_eq!(summary(&names(&["#a", "#b"])), ["#a", "#b"]);
        let many = names(&["#1", "#2", "#3", "#4", "#5", "#6", "#7", "#8"]);
        assert_eq!(summary(&many), ["#1", "#2", "#3", "#4", "#5", "3 more"]);
        assert_eq!(summary(&many[..5]).len(), 5);
    }

    #[test]
    fn long_names_are_cut_to_one_bounded_line() {
        let long = vec![format!("#{}", "x".repeat(5_000)); 6];
        let lines = summary(&long);
        assert_eq!(lines.len(), 6);
        for line in &lines[..5] {
            assert!(line.chars().count() <= super::SUMMARY_NAME_LIMIT, "{line}");
            assert!(line.ends_with('…'));
        }
    }

    #[test]
    fn a_boxs_accessible_name_is_neutralized_and_bounded() {
        let i18n = crate::localization::Localizer::new(cayenchat_storage::Language::English);
        assert_eq!(
            super::auto_join_box_label(&i18n, "#a\u{202E}b"),
            "Join #a\u{200B}b automatically"
        );
        let long = super::auto_join_box_label(&i18n, &"x".repeat(10_000));
        assert!(long.chars().count() < 130, "{long}");
    }
}

#[cfg(test)]
mod server_settings_tests {
    use super::{Localizer, SettingsForm};
    use crate::saved_connection_config;
    use cayenchat_irc_core::Connection;
    use cayenchat_storage::{
        CredentialBackendKind, CredentialStore, Ircv3Preferences, Language, Secret, Settings,
        credentials::MemoryBackend,
    };
    use gpui::{Entity, TestAppContext};
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::Arc,
        thread,
        time::Duration,
    };

    use crate::input::TextInput;

    fn memory_store() -> CredentialStore {
        CredentialStore::with_backend(Arc::new(MemoryBackend::new(CredentialBackendKind::System)))
    }

    /// Server A, fully configured, the only server so far.
    fn configured_a() -> Settings {
        let mut settings = Settings::default();
        settings.language = Language::English;
        let a = settings.add_server("a.example");
        a.port = 6697;
        a.use_tls = true;
        a.nickname = "alice".into();
        a.username = "ident-a".into();
        a.channels = "#a1,#a2".into();
        a.sasl_enabled = true;
        a.sasl_username = "account-a".into();
        a.connect_on_startup = true;
        a.ircv3 = Ircv3Preferences {
            message_tags: true,
            server_time: true,
            batch: true,
            peer_avatars: true,
            chathistory: true,
            confirmed_sending: false,
            accounts: false,
        };
        settings
    }

    fn text(field: &Entity<TextInput>, cx: &TestAppContext) -> String {
        cx.read(|cx| field.read(cx).text().to_owned())
    }

    fn type_into(field: &Entity<TextInput>, value: &str, cx: &mut TestAppContext) {
        cx.update(|cx| field.update(cx, |field, cx| field.set_text(value, cx)));
    }

    fn form(settings: Settings, cx: &mut TestAppContext) -> SettingsForm {
        let i18n = Localizer::new(Language::English);
        cx.update(|cx| SettingsForm::new(settings, &i18n, cx))
    }

    fn click(field: &Entity<TextInput>, click_count: usize, cx: &mut gpui::VisualTestContext) {
        let event = gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: gpui::point(gpui::px(0.), gpui::px(0.)),
            modifiers: gpui::Modifiers::default(),
            click_count,
            first_mouse: false,
        };
        // The field is no view of the window; `update_in` needs one.
        cx.update(|window, cx| {
            field.update(cx, |field, cx| field.on_mouse_down(&event, window, cx))
        });
    }

    #[gpui::test]
    fn double_click_selects_a_whole_color_code_only(cx: &mut TestAppContext) {
        let form = form(configured_a(), cx);
        let (color, other) = (form.dark_link_color.clone(), form.nickname.clone());
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        for field in [&color, &other] {
            field.update(cx, |field, cx| field.set_text("#AABBCC", cx));
        }
        click(&color, 1, cx);
        assert!(color.read_with(cx, |f, _| f.selection().is_empty()));
        click(&color, 2, cx);
        assert_eq!(color.read_with(cx, |f, _| f.selection()), 0..7);
        // Other fields select the unit under the pointer, not everything.
        click(&other, 2, cx);
        let selected = other.read_with(cx, |f, _| f.selection());
        assert!(!selected.is_empty() && selected != (0..7), "{selected:?}");
    }

    #[gpui::test]
    fn every_color_field_selects_on_double_click(cx: &mut TestAppContext) {
        let form = form(configured_a(), cx);
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        for field in form.color_inputs() {
            field.update(cx, |field, cx| field.set_text("#12", cx));
            click(field, 2, cx);
            assert_eq!(field.read_with(cx, |f, _| f.selection()), 0..3);
        }
    }

    #[gpui::test]
    fn only_ascii_oriented_fields_prefer_direct_input(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler;
        let form = form(configured_a(), cx);
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        let direct = |field: &Entity<TextInput>, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                field.update(cx, |field, cx| field.prefers_direct_input(window, cx))
            })
        };
        let wanted = [
            &form.nickname,
            &form.username,
            &form.custom_host,
            &form.port,
            &form.channels,
            &form.sasl_username,
            &form.filehost_url,
            &form.filehost_username,
        ];
        for field in wanted.into_iter().chain(form.color_inputs()) {
            assert!(direct(field, cx));
        }
        let others = [
            &form.realname,
            &form.display_name,
            &form.quit_message,
            &form.sleep_quit_message,
            &form.part_message,
            &form.server_password,
            &form.sasl_password,
            &form.filehost_basic,
            &form.filehost_bearer,
        ];
        for field in others {
            assert!(!direct(field, cx));
        }
    }

    fn switch(
        form: &mut SettingsForm,
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut Settings),
    ) {
        let i18n = Localizer::new(Language::English);
        cx.update(|cx| form.switch_server(change, &i18n, cx))
            .unwrap();
    }

    fn server_fields(form: &SettingsForm, cx: &TestAppContext) -> [String; 7] {
        [
            text(&form.custom_host, cx),
            text(&form.port, cx),
            text(&form.nickname, cx),
            text(&form.username, cx),
            text(&form.channels, cx),
            text(&form.sasl_username, cx),
            text(&form.server_password, cx) + &text(&form.sasl_password, cx),
        ]
    }

    /// A manual FILEHOST URL with a credential is not taken over, and the
    /// reason does not repeat it (#2019). A valid one then is, and what
    /// loading left of an old one does not block saving.
    #[gpui::test]
    fn a_filehost_url_with_credentials_is_not_taken_over(cx: &mut TestAppContext) {
        let mut form = form(configured_a(), cx);
        type_into(
            &form.filehost_url,
            "https://alice:s3cret@files.example/up",
            cx,
        );
        let error = cx.read(|cx| form.commit_server_text(true, cx)).unwrap_err();
        assert!(!error.contains("s3cret") && !error.contains("alice"));
        assert!(
            form.values
                .selected_profile()
                .unwrap()
                .filehost
                .url
                .is_empty()
        );
        assert!(!cayenchat_upload::is_filehost_endpoint(
            cayenchat_model::uri::UNKNOWN_REMOVED_URL
        ));
        for url in [
            "https://files.example/up",
            "https://removed@files.example/up",
        ] {
            type_into(&form.filehost_url, url, cx);
            cx.read(|cx| form.commit_server_text(true, cx)).unwrap();
            assert_eq!(form.values.selected_profile().unwrap().filehost.url, url);
        }
    }

    /// The FILEHOST endpoint, user name and credential notes belong to the
    /// shown server: switching shows the other server's, nothing typed for a
    /// credential follows, and what was set comes back on returning (#1395).
    #[gpui::test]
    fn filehost_settings_stay_with_their_server(cx: &mut TestAppContext) {
        use cayenchat_storage::{FileHostAuth, FileHostMode};
        let mut settings = configured_a();
        let a_id = settings.selected_server.clone();
        let b = settings.add_server("b.example");
        b.filehost.mode = FileHostMode::Disabled;
        b.filehost.bearer_saved = true;
        let b_id = b.id.clone();
        settings.selected_server = a_id.clone();
        let mut form = form(settings, cx);
        assert!(!form.saved_filehost_basic && !form.saved_filehost_bearer);

        if let Some(a) = form.values.selected_profile_mut() {
            a.filehost.mode = FileHostMode::Manual;
            a.filehost.auth = FileHostAuth::Basic;
        }
        type_into(&form.filehost_url, "https://files.a.example/up", cx);
        type_into(&form.filehost_username, "alice", cx);
        type_into(&form.filehost_basic, "typed-secret", cx);

        let b_selected = b_id.clone();
        switch(&mut form, cx, move |settings| {
            settings.selected_server = b_selected
        });
        assert_eq!(text(&form.filehost_url, cx), "");
        assert_eq!(text(&form.filehost_username, cx), "");
        assert_eq!(text(&form.filehost_basic, cx), "");
        assert!(!form.saved_filehost_basic && form.saved_filehost_bearer);
        let b = form.values.profile(&b_id).unwrap();
        assert_eq!(b.filehost.mode, FileHostMode::Disabled);

        switch(&mut form, cx, move |settings| {
            settings.selected_server = a_id
        });
        assert_eq!(text(&form.filehost_url, cx), "https://files.a.example/up");
        assert_eq!(text(&form.filehost_username, cx), "alice");
        assert_eq!(text(&form.filehost_basic, cx), "");
        assert!(!form.saved_filehost_bearer);
        let a = form.values.selected_profile().unwrap();
        assert_eq!(
            (a.filehost.mode, a.filehost.auth, a.filehost.url.as_str()),
            (
                FileHostMode::Manual,
                FileHostAuth::Basic,
                "https://files.a.example/up"
            )
        );
        assert!(
            !serde_json::to_string(&form.values)
                .unwrap()
                .contains("typed-secret")
        );
    }

    #[gpui::test]
    fn a_server_added_after_configuring_another_starts_blank(cx: &mut TestAppContext) {
        let store = memory_store();
        let settings = configured_a();
        let a_id = settings.selected_server.clone();
        store
            .set(
                &settings.selected_profile().unwrap().sasl_password_key(),
                &Secret::new("a-secret"),
            )
            .unwrap();
        let mut form = form(settings, cx);
        // An edit to A that autosave has not written yet.
        type_into(&form.channels, "#a1,#a2,#a3", cx);

        switch(&mut form, cx, |settings| {
            settings.add_server("");
        });
        assert_eq!(
            server_fields(&form, cx),
            ["", "6667", "", "", "", "", ""].map(str::to_owned)
        );
        assert!(!form.saved_server_password && !form.saved_sasl_password);
        let settings = cx.read(|cx| form.snapshot(cx)).unwrap();
        let b = settings.selected_profile().unwrap();
        assert_ne!(b.id, a_id);
        assert!(b.nickname.is_empty() && b.username.is_empty() && b.channels.is_empty());
        assert!(b.sasl_username.is_empty() && !b.sasl_enabled);
        assert!(!b.remember_passwords && !b.connect_on_startup && !b.use_tls);
        assert!(b.verify_tls_certificates, "transport defaults are kept");
        assert_eq!(b.ircv3, Ircv3Preferences::default());
        assert!(store.get(&b.sasl_password_key()).unwrap().is_none());
        assert_eq!(settings.profile(&a_id).unwrap().channels, "#a1,#a2,#a3");

        // A preset fills only its documented host.
        let mut form = self::form(configured_a(), cx);
        switch(&mut form, cx, |settings| {
            settings.add_server(cayenchat_storage::PRESETS[0].host);
        });
        assert_eq!(
            server_fields(&form, cx),
            ["irc.ircnet.com", "6667", "", "", "", "", ""].map(str::to_owned)
        );
        let settings = cx.read(|cx| form.snapshot(cx)).unwrap();
        let preset = settings.selected_profile().unwrap();
        assert!(preset.nickname.is_empty() && preset.channels.is_empty());
        assert_eq!(preset.ircv3, Ircv3Preferences::default());
    }

    #[gpui::test]
    fn typed_host_and_display_name_reach_the_values_before_saving(cx: &mut TestAppContext) {
        let mut form = form(Settings::default(), cx);
        switch(&mut form, cx, |settings| {
            settings.add_server(cayenchat_storage::PRESETS[0].host);
        });
        type_into(&form.custom_host, "tiarra.example", cx);
        type_into(&form.display_name, "Tiarra", cx);
        type_into(&form.port, "bad", cx);
        cx.read(|cx| form.sync_shown_server(cx));
        let profile = form.values.selected_profile().unwrap();
        assert_eq!(profile.host, "tiarra.example");
        assert_eq!(profile.display_name, "Tiarra");
        // An unfinished port keeps the earlier one.
        assert_eq!(profile.port, 6667);
    }

    #[gpui::test]
    fn an_unfinished_connection_entry_does_not_block_other_settings(cx: &mut TestAppContext) {
        let form = form(configured_a(), cx);
        type_into(&form.port, "bad", cx);
        assert!(cx.read(|cx| form.snapshot(cx)).is_err());
        let settings = cx.read(|cx| form.snapshot_with(cx, false)).unwrap();
        assert_eq!(settings.servers, form.values.servers);
    }

    #[gpui::test]
    fn typed_passwords_are_not_stored_and_are_kept_per_server(cx: &mut TestAppContext) {
        let store = memory_store();
        let mut settings = configured_a();
        let a_id = settings.selected_server.clone();
        let b_id = settings.add_server("b.example").id.clone();
        settings.selected_server = a_id.clone();
        let mut form = form(settings, cx);
        type_into(&form.server_password, "a-typed", cx);
        switch(&mut form, cx, |settings| {
            settings.selected_server = b_id.clone()
        });
        // Not shown for the other server, and nothing was written.
        assert_eq!(text(&form.server_password, cx), "");
        let key = form.values.profile(&a_id).unwrap().server_password_key();
        assert!(store.get(&key).unwrap().is_none());
        switch(&mut form, cx, |settings| {
            settings.selected_server = a_id.clone()
        });
        assert_eq!(text(&form.server_password, cx), "a-typed");
    }

    #[gpui::test]
    fn switching_with_autosave_pending_keeps_each_servers_values(cx: &mut TestAppContext) {
        let store = memory_store();
        let mut settings = configured_a();
        let a_id = settings.selected_server.clone();
        let b = settings.add_server("b.example");
        b.use_tls = true;
        b.nickname = "bob".into();
        b.username = "ident-b".into();
        b.channels = "#b1".into();
        let b_id = b.id.clone();
        settings.selected_server = a_id.clone();
        let (a_key, b_key) = (
            settings.profile(&a_id).unwrap().server_password_key(),
            settings.profile(&b_id).unwrap().server_password_key(),
        );
        let mut form = form(settings, cx);

        // Edits and a typed password for A, then B is picked before the
        // delayed autosave runs.
        type_into(&form.channels, "#a-edited", cx);
        type_into(&form.server_password, "a-typed", cx);
        switch(&mut form, cx, |settings| {
            settings.selected_server = b_id.clone()
        });
        assert_eq!(
            server_fields(&form, cx),
            ["b.example", "6667", "bob", "ident-b", "#b1", "", ""].map(str::to_owned)
        );
        assert!(
            store.get(&a_key).unwrap().is_none(),
            "switching does not store anything"
        );
        assert!(store.get(&b_key).unwrap().is_none());
        assert!(!form.saved_server_password, "B has no saved password");

        // The pending autosave now snapshots the form showing B.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let pending = cx.read(|cx| form.snapshot(cx)).unwrap();
        cayenchat_storage::save_to(&path, &pending).unwrap();
        let reloaded = cayenchat_storage::load_from(&path).unwrap().unwrap();
        let (a, b) = (
            reloaded.profile(&a_id).unwrap(),
            reloaded.profile(&b_id).unwrap(),
        );
        assert_eq!(
            (a.nickname.as_str(), a.channels.as_str()),
            ("alice", "#a-edited")
        );
        assert_eq!((b.nickname.as_str(), b.channels.as_str()), ("bob", "#b1"));
        assert_eq!(
            (a.username.as_str(), b.username.as_str()),
            ("ident-a", "ident-b")
        );
        assert_eq!(
            (a.sasl_username.as_str(), b.sasl_username.as_str()),
            ("account-a", "")
        );
        assert!(a.connect_on_startup && !b.connect_on_startup);
        assert!(a.ircv3.batch && !b.ircv3.batch);

        // Edit B, switch back: A shows its own values and the password
        // typed for it, which was never stored.
        type_into(&form.channels, "#b-edited", cx);
        switch(&mut form, cx, |settings| {
            settings.selected_server = a_id.clone()
        });
        assert_eq!(
            server_fields(&form, cx),
            [
                "a.example",
                "6697",
                "alice",
                "ident-a",
                "#a-edited",
                "account-a",
                "a-typed"
            ]
            .map(str::to_owned)
        );
        assert!(!form.saved_server_password);
        assert!(store.get(&a_key).unwrap().is_none());
        let settings = cx.read(|cx| form.snapshot(cx)).unwrap();
        assert_eq!(settings.profile(&b_id).unwrap().channels, "#b-edited");
        assert_eq!(settings.profile(&a_id).unwrap().channels, "#a-edited");
    }

    /// Accepts one client, registers it and returns every line it sent up
    /// to and including its JOIN lines.
    fn fixture(listener: TcpListener, joins: usize) -> thread::JoinHandle<Vec<String>> {
        thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut lines = Vec::new();
            let mut read = |lines: &mut Vec<String>| {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                lines.push(line.trim_end().to_owned());
                lines.last().unwrap().clone()
            };
            while !read(&mut lines).starts_with("USER ") {}
            let nick = lines
                .iter()
                .find_map(|line| line.strip_prefix("NICK "))
                .unwrap()
                .to_owned();
            socket
                .write_all(
                    format!(":srv 001 {nick} :Welcome\r\n:srv 376 {nick} :End\r\n").as_bytes(),
                )
                .unwrap();
            let mut seen = 0;
            while seen < joins {
                if read(&mut lines).starts_with("JOIN ") {
                    seen += 1;
                }
            }
            lines
        })
    }

    #[gpui::test]
    fn two_servers_connect_with_their_own_identity_and_joins(cx: &mut TestAppContext) {
        let store = memory_store();
        let (listener_a, listener_b) = (
            TcpListener::bind("127.0.0.1:0").unwrap(),
            TcpListener::bind("127.0.0.1:0").unwrap(),
        );
        let (port_a, port_b) = (
            listener_a.local_addr().unwrap().port(),
            listener_b.local_addr().unwrap().port(),
        );
        // Configure A, add B through the form, fill B, and save.
        let mut settings = Settings::default();
        settings.language = Language::English;
        let a = settings.add_server("127.0.0.1");
        a.port = port_a;
        a.nickname = "alice".into();
        a.username = "ident-a".into();
        a.channels = "#a1,#a2".into();
        let a_id = a.id.clone();
        let mut form = form(settings, cx);
        switch(&mut form, cx, |settings| {
            settings.add_server("");
        });
        assert_eq!(text(&form.channels, cx), "");
        type_into(&form.custom_host, "127.0.0.1", cx);
        type_into(&form.port, &port_b.to_string(), cx);
        type_into(&form.nickname, "bob", cx);
        type_into(&form.username, "ident-b", cx);
        type_into(&form.channels, "#b1", cx);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let saved = cx.read(|cx| form.snapshot(cx)).unwrap();
        cayenchat_storage::save_to(&path, &saved).unwrap();
        let reloaded = cayenchat_storage::load_from(&path).unwrap().unwrap();
        let b_id = saved.selected_server.clone();

        let config = |id: &str| {
            saved_connection_config(reloaded.profile(id).unwrap(), Language::English, &store)
                .unwrap()
                .0
        };
        let (config_a, config_b) = (config(&a_id), config(&b_id));
        assert_eq!(config_a.channels, ["#a1", "#a2"]);
        assert_eq!(config_b.channels, ["#b1"]);

        let (server_a, server_b) = (fixture(listener_a, 2), fixture(listener_b, 1));
        let (connection_a, connection_b) = (
            Connection::connect(config_a).unwrap(),
            Connection::connect(config_b).unwrap(),
        );
        let (lines_a, lines_b) = (server_a.join().unwrap(), server_b.join().unwrap());
        let _ = connection_a.disconnect();
        connection_a.wait_closed(std::time::Duration::from_secs(5));
        let _ = connection_b.disconnect();
        connection_b.wait_closed(std::time::Duration::from_secs(5));
        let pick = |lines: &[String], prefix: &str| -> Vec<String> {
            lines
                .iter()
                .filter(|line| line.starts_with(prefix))
                .cloned()
                .collect()
        };
        assert_eq!(pick(&lines_a, "NICK "), ["NICK alice"]);
        assert_eq!(pick(&lines_b, "NICK "), ["NICK bob"]);
        assert!(pick(&lines_a, "USER ")[0].starts_with("USER ident-a "));
        assert!(pick(&lines_b, "USER ")[0].starts_with("USER ident-b "));
        assert_eq!(pick(&lines_a, "JOIN "), ["JOIN #a1", "JOIN #a2"]);
        assert_eq!(pick(&lines_b, "JOIN "), ["JOIN #b1"]);
        for lines in [&lines_a, &lines_b] {
            assert!(pick(lines, "PASS").is_empty() && pick(lines, "AUTHENTICATE").is_empty());
        }
    }
}

#[cfg(test)]
mod escape_tests {
    use super::{KeyError, KeyFileError, SecretKey, SettingsWindow, read_key_file};
    use crate::channel_settings_dialog::channel_encodings_allowed;
    use crate::localization::Key;
    use cayenchat_irc_core::CaseMapping;
    use cayenchat_storage::TextEncoding;
    use gpui::TestAppContext;

    #[gpui::test]
    fn escape_closes_layers_first_then_the_window(cx: &mut TestAppContext) {
        crate::support::install_test_globals(cx);
        let settings = crate::settings_with_channels("#a");
        let owner = cx.add_window(|window, cx| {
            crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
        });
        let mut app = cx.clone();
        let (form, cx) = cx
            .add_window_view(|window, cx| SettingsWindow::new(owner, settings.clone(), window, cx));
        cx.run_until_parked();

        // An open server list takes the first Escape; the window stays.
        form.update(cx, |form, cx| {
            form.settings.server_list_open = true;
            cx.notify();
        });
        cx.simulate_keystrokes("escape");
        assert!(form.read_with(cx, |form, _| !form.settings.server_list_open));
        let windows = |app: &mut TestAppContext| app.update(|app| app.windows().len());
        assert_eq!(windows(&mut app), 2);

        // A shortcut being recorded keeps Escape for itself.
        form.update(cx, |form, cx| {
            form.toggle_shortcut_recording("next_channel", cx)
        });
        cx.simulate_keystrokes("escape");
        assert!(form.read_with(cx, |form, _| form.shortcut_recording.is_none()));
        assert_eq!(windows(&mut app), 2);

        // Nothing open: Escape closes the settings window only.
        cx.simulate_keystrokes("escape");
        assert_eq!(windows(&mut app), 1);
        assert!(
            owner.read_with(&app, |_, _| true).is_ok(),
            "the chat remains"
        );
    }

    pub(super) fn open(
        cx: &mut TestAppContext,
        settings: cayenchat_storage::Settings,
    ) -> (
        gpui::Entity<SettingsWindow>,
        &mut gpui::VisualTestContext,
        TestAppContext,
    ) {
        crate::support::install_test_globals(cx);
        let owner = cx.add_window({
            let settings = settings.clone();
            move |window, cx| crate::ChatWindow::with_settings(settings, None, window, cx)
        });
        let app = cx.clone();
        let (form, vcx) = cx
            .add_window_view(|window, cx| SettingsWindow::new(owner, settings.clone(), window, cx));
        vcx.run_until_parked();
        (form, vcx, app)
    }

    /// The Kit's number input registers one focus handle on its frame and on
    /// its editor; Shift+Tab must still walk back through every field of the
    /// Appearance page, the font size fields included.
    #[gpui::test]
    fn shift_tab_walks_back_through_the_kit_number_inputs(cx: &mut TestAppContext) {
        let (form, cx, _app) = open(cx, crate::settings_with_channels("#a"));
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(5000.)));
        form.update(cx, |form, cx| {
            form.show_tab(super::SettingsTab::Appearance, cx)
        });
        cx.run_until_parked();
        let focused = |cx: &mut gpui::VisualTestContext| cx.update(|w, cx| w.focused(cx));
        let mut forward = Vec::new();
        for _ in 0..200 {
            cx.update(|w, cx| w.focus_next(cx));
            cx.run_until_parked();
            let id = focused(cx);
            if forward.contains(&id) {
                break;
            }
            forward.push(id);
        }
        assert!(forward.len() > 10, "tab reached {forward:?}");
        for (i, expected) in forward.iter().enumerate().rev() {
            cx.update(|w, cx| w.focus_prev(cx));
            cx.run_until_parked();
            assert_eq!(
                &focused(cx),
                expected,
                "shift-tab to stop {i} of {forward:?}"
            );
        }
    }

    /// A long path wraps within the window instead of running off it (#1767).
    #[gpui::test]
    fn a_long_debug_log_path_wraps_within_the_window(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        settings.experimental.stderr_file =
            Some(format!("/home/user/{}debug.log", "very-long-directory/".repeat(20)).into());
        let (form, cx, _app) = open(cx, settings);
        cx.simulate_resize(gpui::size(gpui::px(760.), gpui::px(3000.)));
        form.update(cx, |form, cx| {
            form.show_tab(super::SettingsTab::Experimental, cx)
        });
        cx.run_until_parked();
        let path = cx.debug_bounds("debug-log-path").expect("drawn");
        let button = cx.debug_bounds("choose-stderr-file").expect("drawn");
        assert!(path.right() <= gpui::px(760.), "{path:?}");
        assert!(button.top() >= path.bottom(), "{path:?} {button:?}");
        assert!(button.right() <= gpui::px(760.), "{button:?}");
    }

    /// A font dropdown already drawn follows a change of language: its
    /// default entry is relabelled while the held font name stays.
    #[gpui::test]
    fn font_dropdown_follows_the_language(cx: &mut TestAppContext) {
        let (form, cx, _app) = open(cx, crate::settings_with_channels("#a"));
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(5000.)));
        form.update(cx, |form, cx| {
            form.show_tab(super::SettingsTab::Appearance, cx)
        });
        // The default language follows the environment, so pin one first.
        form.update(cx, |form, cx| {
            form.select_language(cayenchat_storage::Language::Japanese, cx)
        });
        cx.run_until_parked();
        let label = |cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, _| {
                form.font_selects[0]
                    .as_ref()
                    .map(|(_, label)| label.clone())
            })
        };
        let before = form.read_with(cx, |form, _| form.i18n.text(Key::SystemDefault));
        assert_eq!(label(cx), Some(before.clone()));
        let after = form.update(cx, |form, cx| {
            form.select_language(cayenchat_storage::Language::English, cx);
            form.i18n.text(Key::SystemDefault)
        });
        assert_ne!(before, after);
        cx.run_until_parked();
        assert_eq!(label(cx), Some(after));
        let held = form.read_with(cx, |form, cx| {
            form.font_selects[0]
                .as_ref()
                .and_then(|(select, _)| select.read(cx).selected_value().cloned())
        });
        assert_eq!(held, Some(gpui::SharedString::default()));
    }

    #[gpui::test]
    fn escape_closes_the_encoding_list_first(cx: &mut TestAppContext) {
        let (form, cx, mut app) = open(cx, crate::settings_with_channels("#a"));
        let windows = |app: &mut TestAppContext| app.update(|app| app.windows().len());
        form.update(cx, |form, cx| {
            form.settings.encoding_list_open = true;
            cx.notify();
        });
        cx.simulate_keystrokes("escape");
        assert!(form.read_with(cx, |form, _| !form.settings.encoding_list_open));
        assert_eq!(windows(&mut app), 2);
    }

    #[gpui::test]
    fn sasl_checkbox_is_independent_of_the_mechanism_and_keeps_tls_on(cx: &mut TestAppContext) {
        let (form, cx, _app) = open(cx, crate::settings_with_channels("#a"));
        let state = |cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, _| {
                let profile = form.settings.values.selected_profile().unwrap();
                (
                    profile.sasl_enabled,
                    profile.sasl_mechanism,
                    profile.use_tls,
                )
            })
        };
        form.update(cx, |form, cx| {
            form.settings.values.selected_profile_mut().unwrap().use_tls = false;
            form.settings.sasl_list_open = true;
            form.choose_sasl_mechanism(cayenchat_storage::SaslMechanism::ScramSha512, cx);
        });
        // Choosing a mechanism neither turns SASL on nor touches TLS.
        assert_eq!(
            state(cx),
            (false, cayenchat_storage::SaslMechanism::ScramSha512, false)
        );
        assert!(form.read_with(cx, |form, _| !form.settings.sasl_list_open));
        form.update(cx, |form, cx| form.toggle_sasl(cx));
        assert_eq!(
            state(cx),
            (true, cayenchat_storage::SaslMechanism::ScramSha512, true)
        );
        form.update(cx, |form, cx| form.toggle_sasl(cx));
        // The mechanism is remembered for the next time SASL is turned on.
        assert_eq!(
            state(cx),
            (false, cayenchat_storage::SaslMechanism::ScramSha512, true)
        );
    }

    #[gpui::test]
    fn the_sasl_key_is_made_shown_copied_and_deleted(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings);
        let id = form.read_with(cx, |form, _| form.settings.values.selected_server.clone());
        let store = cx.update(|_, cx| crate::secrets::store(cx));
        let note = |cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, _| {
                let in_form = form
                    .settings
                    .values
                    .selected_profile()
                    .unwrap()
                    .sasl_key_saved;
                let in_saved = form.saved.profile(&form.settings.values.selected_server);
                (in_form, in_saved.unwrap().sasl_key_saved)
            })
        };
        assert_eq!(note(cx), (false, false));

        cx.update(|window, cx| form.update(cx, |form, cx| form.generate_key(window, cx)));
        cx.run_until_parked();
        let stored = store.get(&SecretKey::sasl_key(&id)).unwrap().unwrap();
        assert!(cayenchat_irc_core::sasl_key_is_valid(stored.expose()));
        assert_eq!(note(cx), (true, true));
        let public = form
            .read_with(cx, |form, _| form.settings.sasl_public_key.clone())
            .expect("the public key is shown");
        // 33 bytes (compressed) in base64 are 44 characters.
        assert_eq!(public.len(), 44);

        // Copy puts the public key on the clipboard, never the private one.
        form.update(cx, |form, cx| form.copy_public_key(cx));
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(public.as_str()));
        assert_ne!(copied.as_deref(), Some(stored.expose()));

        // Showing again reads the store, as the user asked.
        form.update(cx, |form, _| form.settings.sasl_public_key = None);
        form.update(cx, |form, cx| form.show_public_key(cx));
        cx.run_until_parked();
        assert_eq!(
            form.read_with(cx, |form, _| form.settings.sasl_public_key.clone()),
            Some(public)
        );

        // Delete clears the store, the notes and the shown key.
        form.update(cx, |form, cx| {
            let result = crate::secrets::store(cx).delete(&SecretKey::sasl_key(&id));
            let shown = form.saved.profile(&id).unwrap().clone();
            form.key_done(&id, result, Some(&shown), cx);
            form.settings.sasl_public_key = None;
        });
        assert!(store.get(&SecretKey::sasl_key(&id)).unwrap().is_none());
        assert_eq!(note(cx), (false, false));
        form.update(cx, |form, cx| form.show_public_key(cx));
        cx.run_until_parked();
        assert!(form.read_with(cx, |form, _| form.settings.sasl_public_key.is_none()));
    }

    #[gpui::test]
    fn the_public_key_follows_the_store_when_the_note_cannot_be_written(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings);
        let store = cx.update(|_, cx| crate::secrets::store(cx));
        let key = SecretKey::sasl_key(&id);
        cx.update(|window, cx| form.update(cx, |form, cx| form.generate_key(window, cx)));
        cx.run_until_parked();
        let old = form.read_with(cx, |form, _| form.settings.sasl_public_key.clone());

        // Replaced while another program holds the file's lock.
        crate::settings_file::lock_elsewhere(true);
        cx.update(|window, cx| form.update(cx, |form, cx| form.generate_key(window, cx)));
        cx.run_until_parked();
        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::SaslKeyReplaceConfirm));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        let stored = store.get(&key).unwrap().unwrap();
        let new = cayenchat_irc_core::sasl_public_key(stored.expose()).ok();
        assert_ne!(new, old);
        form.read_with(cx, |form, _| {
            assert_eq!(form.settings.sasl_public_key, new);
            let failed = form.i18n.text(Key::SaslKeyNoteFailed);
            let shown = form.feedback.as_deref().unwrap();
            assert!(shown.starts_with(failed.split('{').next().unwrap()));
        });

        cx.update(|window, cx| form.update(cx, |form, cx| form.delete_key(window, cx)));
        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::SaslKeyDeleteConfirm));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        assert!(store.get(&key).unwrap().is_none());
        form.read_with(cx, |form, _| {
            assert_eq!(form.settings.sasl_public_key, None);
        });
        crate::settings_file::lock_elsewhere(false);
    }

    #[gpui::test]
    fn a_key_whose_note_could_not_be_written_is_not_replaced_unasked(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings);
        let store = cx.update(|_, cx| crate::secrets::store(cx));
        let key = SecretKey::sasl_key(&id);
        crate::settings_file::lock_elsewhere(true);
        cx.update(|window, cx| form.update(cx, |form, cx| form.generate_key(window, cx)));
        cx.run_until_parked();
        crate::settings_file::lock_elsewhere(false);
        let first = store.get(&key).unwrap().unwrap();
        let public = form.read_with(cx, |form, _| form.settings.sasl_public_key.clone());

        cx.update(|window, cx| form.update(cx, |form, cx| form.generate_key(window, cx)));
        cx.run_until_parked();
        let title = form.read_with(cx, |form, _| form.i18n.text(Key::SaslKeyReplaceTitle));
        assert_eq!(cx.pending_prompt().unwrap().0, title);
        let cancel = form.read_with(cx, |form, _| form.i18n.text(Key::Cancel));
        cx.simulate_prompt_answer(&cancel);
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), first.expose());
        form.read_with(cx, |form, _| {
            assert_eq!(form.settings.sasl_public_key, public);
        });
    }

    /// The store says there is no key, as an out of date copy of it may
    /// (#2017), or cannot say: neither is replaced without asking. A new key
    /// for a server with none is stored without a question.
    #[gpui::test]
    fn a_noted_or_unreadable_key_is_asked_about_before_replacing(cx: &mut TestAppContext) {
        use cayenchat_storage::{CredentialStore, credentials::MemoryBackend};

        let mut settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        settings.profile_mut(&id).unwrap().sasl_key_saved = true;
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings);
        let store = cx.update(|_, cx| crate::secrets::store(cx));
        let key = SecretKey::sasl_key(&id);
        let title = form.read_with(cx, |form, _| form.i18n.text(Key::SaslKeyReplaceTitle));
        let cancel = form.read_with(cx, |form, _| form.i18n.text(Key::Cancel));

        cx.update(|window, cx| form.update(cx, |form, cx| form.generate_key(window, cx)));
        cx.run_until_parked();
        assert_eq!(cx.pending_prompt().unwrap().0, title);
        cx.simulate_prompt_answer(&cancel);
        cx.run_until_parked();
        assert!(store.get(&key).unwrap().is_none());

        form.update(cx, |form, _| {
            form.saved.profile_mut(&id).unwrap().sasl_key_saved = false;
        });
        cx.update(|window, cx| form.update(cx, |form, cx| form.generate_key(window, cx)));
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert!(store.get(&key).unwrap().is_some());

        cx.update(|_, cx| {
            let backend = MemoryBackend::unavailable(store.kind());
            cx.set_global(crate::secrets::Credentials(CredentialStore::with_backend(
                std::sync::Arc::new(backend),
            )));
        });
        form.update(cx, |form, _| {
            form.saved.profile_mut(&id).unwrap().sasl_key_saved = false;
        });
        cx.update(|window, cx| form.update(cx, |form, cx| form.generate_key(window, cx)));
        cx.run_until_parked();
        assert_eq!(cx.pending_prompt().unwrap().0, title);
    }

    #[gpui::test]
    fn a_note_error_quoting_the_file_is_one_bounded_line(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings);
        let error = format!("abc\u{202e}HELLO\nINJECTED{}", "x".repeat(1000));
        let shown = form.read_with(cx, |form, _| {
            form.note_failed_text(Key::CredentialNoteFailed, &error)
        });
        assert!(!shown.contains(['\u{202e}', '\n']), "{shown}");
        assert!(shown.chars().count() < 400, "{shown}");
    }

    #[gpui::test]
    fn a_stale_window_does_not_delete_the_key_of_a_moved_server(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings);
        let store = cx.update(|_, cx| crate::secrets::store(cx));
        cx.update(|window, cx| form.update(cx, |form, cx| form.generate_key(window, cx)));
        cx.run_until_parked();
        let public = form.read_with(cx, |form, _| form.settings.sasl_public_key.clone());

        // Another client moves the server and saves the new one's key.
        let mut theirs = crate::settings_file::load().unwrap().unwrap();
        theirs.profile_mut(&id).unwrap().host = "b.example".into();
        crate::settings_file::save(&theirs).unwrap();
        let key = SecretKey::sasl_key(&id);
        store
            .set(&key, &cayenchat_storage::Secret::new("for-b"))
            .unwrap();

        cx.update(|window, cx| form.update(cx, |form, cx| form.delete_key(window, cx)));
        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::SaslKeyDeleteConfirm));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "for-b");
        form.read_with(cx, |form, _| {
            let refused = form.i18n.text(Key::CredentialDestinationChanged);
            assert!(form.feedback.as_ref().unwrap().contains(&refused));
            assert_eq!(form.settings.sasl_public_key, public);
        });
        assert_eq!(crate::settings_file::load().unwrap().unwrap(), theirs);
    }

    #[gpui::test]
    fn an_imported_key_goes_to_the_server_the_import_started_for(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        let a = settings.selected_server.clone();
        let b = settings.add_server("b.example").id.clone();
        settings.selected_server = a.clone();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings);
        let store = cx.update(|_, cx| crate::secrets::store(cx));
        let typed_for = form.read_with(cx, |form, _| form.saved.profile(&a).unwrap().clone());
        let existing = cayenchat_irc_core::generate_sasl_key().unwrap();
        store
            .set(
                &SecretKey::sasl_key(&b),
                &cayenchat_storage::Secret::new(existing.as_str()),
            )
            .unwrap();

        // The import is started for A; the selection moves to B before the
        // file has been read.
        form.update(cx, |form, cx| form.select_server(b.clone(), cx));
        cx.run_until_parked();
        let imported = cayenchat_irc_core::generate_sasl_key().unwrap();
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.imported_key(typed_for.clone(), Ok(imported.clone()), window, cx)
            })
        });
        cx.run_until_parked();

        let stored = |id: &str| store.get(&SecretKey::sasl_key(id)).unwrap();
        assert_eq!(stored(&a).unwrap().expose(), imported.as_str());
        assert_eq!(stored(&b).unwrap().expose(), existing.as_str());
        // A server that is gone stores nothing.
        let gone = cayenchat_irc_core::generate_sasl_key().unwrap();
        let removed = cayenchat_storage::ServerProfile {
            id: "removed".into(),
            ..typed_for
        };
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.imported_key(removed, Ok(gone.clone()), window, cx)
            })
        });
        assert!(stored("removed").is_none());
    }

    #[gpui::test]
    fn a_key_is_not_stored_for_a_server_moved_after_the_import_started(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings.clone());
        let store = cx.update(|_, cx| crate::secrets::store(cx));
        let typed_for = form.read_with(cx, |form, _| form.saved.profile(&id).unwrap().clone());

        // Another client moves the server and stores the new one's key, and
        // this window reads the settings again while the file is chosen.
        let mut theirs = settings;
        let moved = theirs.profile_mut(&id).unwrap();
        moved.host = "b.example".into();
        moved.sasl_key_saved = true;
        crate::settings_file::save(&theirs).unwrap();
        let existing = cayenchat_irc_core::generate_sasl_key().unwrap();
        store
            .set(
                &SecretKey::sasl_key(&id),
                &cayenchat_storage::Secret::new(existing.as_str()),
            )
            .unwrap();
        // The pause of a pending autosave is over, so that the reload runs.
        cx.executor().advance_clock(super::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        cx.update(|_, cx| form.update(cx, |form, cx| form.reload_changed_settings(cx)));
        form.read_with(cx, |form, _| {
            assert_eq!(form.saved.profile(&id).unwrap().host, "b.example");
        });

        let imported = cayenchat_irc_core::generate_sasl_key().unwrap();
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.imported_key(typed_for.clone(), Ok(imported.clone()), window, cx)
            })
        });
        cx.run_until_parked();
        // Nothing to confirm either: the refusal comes first.
        assert!(!cx.has_pending_prompt());
        // The same after a prompt that was open while the server moved.
        form.update(cx, |form, cx| {
            form.feedback = None;
            form.store_key(typed_for, &imported, cx);
        });
        cx.run_until_parked();

        let stored = store.get(&SecretKey::sasl_key(&id)).unwrap().unwrap();
        assert_eq!(stored.expose(), existing.as_str());
        form.read_with(cx, |form, _| {
            let refused = form.i18n.text(Key::CredentialDestinationChanged);
            assert_eq!(form.feedback.as_ref(), Some(&refused));
        });
    }

    #[test]
    fn key_files_are_read_with_the_reason_they_are_refused() {
        let directory = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| {
            let path = directory.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let ok = write(
            "ok.pem",
            "-----BEGIN PRIVATE KEY-----\n\
             MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg7bua35rLTqSZSqVG\n\
             eqVCn9nr9neWhNoQSdfIliAszo6hRANCAAQt7dJhtTnt+F+o8tGZEmiXpAv19D+/\n\
             wxsyotYgHOeMqHvQsPqboMB/wIAv6O15TDlnG6Cuyk9MQ/G3FRgwtTg8\n\
             -----END PRIVATE KEY-----\n",
        );
        assert!(read_key_file(&ok).is_ok());
        let encrypted = write(
            "enc.pem",
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n",
        );
        assert!(matches!(
            read_key_file(&encrypted),
            Err(KeyFileError::Key(KeyError::Encrypted))
        ));
        let huge = write("huge.pem", &"A".repeat(100_000));
        assert!(matches!(
            read_key_file(&huge),
            Err(KeyFileError::Key(KeyError::NotPem))
        ));
        assert!(matches!(
            read_key_file(&directory.path().join("missing.pem")),
            Err(KeyFileError::Io(_))
        ));
        let binary = directory.path().join("binary.pem");
        std::fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();
        assert!(matches!(
            read_key_file(&binary),
            Err(KeyFileError::Key(KeyError::NotPem))
        ));
    }

    #[gpui::test]
    fn escape_during_composition_keeps_the_window(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler;
        let (form, cx, mut app) = open(cx, crate::settings_with_channels("#a"));
        let nickname = form.read_with(cx, |form, _| form.settings.nickname.clone());
        cx.update(|window, cx| {
            nickname.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "あ", None, window, cx)
            })
        });
        cx.simulate_keystrokes("escape");
        let windows = |app: &mut TestAppContext| app.update(|app| app.windows().len());
        assert_eq!(windows(&mut app), 2);
        cx.update(|window, cx| nickname.update(cx, |input, cx| input.unmark_text(window, cx)));
        cx.simulate_keystrokes("escape");
        assert_eq!(windows(&mut app), 1);
    }

    /// Clicks into the Connection tab's display name input (the Kit's own
    /// state is out of reach, so it is found by typing: a letter typed
    /// elsewhere is taken back).
    fn focus_display_name(form: &gpui::Entity<SettingsWindow>, cx: &mut gpui::VisualTestContext) {
        let shown = |cx: &mut gpui::VisualTestContext| {
            form.read_with(cx, |form, cx| {
                form.settings.display_name.read(cx).text().to_owned()
            })
        };
        let before = shown(cx);
        for y in (60..600).step_by(10) {
            // The input sits at the right of its row (the Kit's layout).
            for x in (500..1900).step_by(60) {
                cx.simulate_click(
                    gpui::point(gpui::px(x as f32), gpui::px(y as f32)),
                    gpui::Modifiers::default(),
                );
                cx.run_until_parked();
                cx.simulate_input("Z");
                cx.run_until_parked();
                if shown(cx) != before {
                    return;
                }
                cx.simulate_keystrokes("backspace");
            }
        }
        panic!("the display name input is not reached by a click");
    }

    /// Keys are handled one after another, without the app's tasks running in
    /// between: the field typed in is the one watched, not the one Tab has
    /// moved to (#1942).
    #[gpui::test]
    fn tab_right_after_typing_saves_the_left_kit_input(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings.clone());
        cx.update(|window, cx| {
            cx.bind_keys([
                gpui::KeyBinding::new("tab", crate::FocusNextField, Some("SettingsWindow")),
                gpui::KeyBinding::new(
                    "shift-tab",
                    crate::FocusPreviousField,
                    Some("SettingsWindow"),
                ),
            ]);
            // Focus changes are reported to the active window only.
            window.activate_window();
        });
        form.update(cx, |form, cx| {
            form.show_tab(super::SettingsTab::Connection, cx)
        });
        cx.run_until_parked();
        focus_display_name(&form, cx);
        cx.simulate_keystrokes("tab");
        cx.simulate_keystrokes("shift-tab");
        for key in ["end", "q", "tab"] {
            cx.update(|window, cx| {
                let mut key = gpui::Keystroke::parse(key).unwrap();
                if key.key.len() == 1 {
                    key.key_char = Some(key.key.clone());
                }
                window.dispatch_keystroke(key, cx);
            });
        }
        cx.run_until_parked();
        let saved = crate::settings_file::load().unwrap().unwrap();
        let name = &saved.selected_profile().unwrap().display_name;
        assert!(name.ends_with('q'), "saved display name: {name:?}");
    }

    /// The Connection tab draws the Kit's inputs. Their getter and setter
    /// stay as the first draw made them, so an input that is still shown
    /// when the settings file is reloaded (which makes a new form) must keep
    /// taking edits.
    #[gpui::test]
    fn kit_input_takes_edits_after_the_settings_are_reloaded(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        settings.selected_profile_mut().unwrap().display_name = "Before".into();
        let file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings.clone());
        form.update(cx, |form, cx| {
            form.show_tab(super::SettingsTab::Connection, cx)
        });
        cx.run_until_parked();
        // The pause of a pending autosave is over, so that the reload runs.
        cx.executor().advance_clock(super::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        let mut changed = settings.clone();
        changed.selected_profile_mut().unwrap().realname = "External".into();
        crate::settings_file::save(&changed).unwrap();
        cx.update(|_, cx| form.update(cx, |form, cx| form.reload_changed_settings(cx)));
        cx.run_until_parked();
        assert_eq!(
            form.read_with(cx, |form, cx| form
                .settings
                .realname
                .read(cx)
                .text()
                .to_owned()),
            "External"
        );
        focus_display_name(&form, cx);
        let shown = form.read_with(cx, |form, cx| {
            form.settings.display_name.read(cx).text().to_owned()
        });
        assert!(shown.contains('Z'), "the edit reached the form: {shown}");
        drop(file);
    }

    /// Escape ends an IME composition in a Kit input and must not also close
    /// the window.
    #[gpui::test]
    fn escape_during_composition_in_a_kit_input_keeps_the_window(cx: &mut TestAppContext) {
        let (form, cx, mut app) = open(cx, crate::settings_with_channels("#a"));
        form.update(cx, |form, cx| {
            form.show_tab(super::SettingsTab::Connection, cx)
        });
        cx.run_until_parked();
        focus_display_name(&form, cx);
        cx.update(|window, cx| window.mark_focused_input_text("あ", cx));
        cx.run_until_parked();
        // A redraw while composing leaves the composition alone.
        assert!(cx.update(|window, cx| window.focused_input_is_composing(cx)));
        cx.simulate_keystrokes("escape");
        let windows = |app: &mut TestAppContext| app.update(|app| app.windows().len());
        assert_eq!(windows(&mut app), 2);
        assert!(!cx.update(|window, cx| window.focused_input_is_composing(cx)));
        cx.simulate_keystrokes("escape");
        assert_eq!(windows(&mut app), 1);
    }

    #[gpui::test]
    fn escape_closes_settings_without_servers(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        settings.servers.clear();
        let (_form, cx, app) = open(cx, settings);
        cx.simulate_keystrokes("escape");
        assert_eq!(app.clone().update(|app| app.windows().len()), 1);
    }

    /// Saves `channel` of the first server the way the channel settings
    /// window does, after `change` edited what the file holds for it.
    fn save_channel(
        owner: gpui::WindowHandle<crate::ChatWindow>,
        channel: &str,
        cx: &mut gpui::VisualTestContext,
        change: impl FnOnce(&mut crate::channel_settings_dialog::Choices),
    ) {
        let mapping = CaseMapping::default().rule();
        owner
            .update(cx, |chat, window, cx| {
                let profile = chat.saved.selected_profile().unwrap();
                let mut choices =
                    crate::channel_settings_dialog::Choices::of(profile, channel, mapping);
                let base = (choices, cayenchat_storage::ChannelLook::default());
                change(&mut choices);
                let id = profile.id.clone();
                let look = cayenchat_storage::ChannelLook::default();
                chat.apply_channel_settings(
                    &id, channel, mapping, None, &base, choices, look, window, cx,
                )
                .unwrap();
            })
            .unwrap();
    }

    /// Registers the chat window's connection to `NetworkId(1)` with
    /// `channels` joined and the first of them selected, so that `/charset`
    /// can run.
    fn register(
        owner: gpui::WindowHandle<crate::ChatWindow>,
        channels: &[&str],
        cx: &mut gpui::VisualTestContext,
    ) {
        owner
            .update(cx, |chat, _, cx| {
                let mut events = vec![cayenchat_irc_core::Event::Connection(
                    cayenchat_irc_core::ConnectionEvent::Registered {
                        nickname: "me".into(),
                    },
                )];
                events.extend(channels.iter().map(|channel| {
                    cayenchat_irc_core::Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                        channel: (*channel).to_owned(),
                    })
                }));
                chat.handle_events(
                    cayenchat_model::NetworkId(1),
                    events,
                    crate::Worker::Running,
                    cx,
                );
                let first = chat.state.read(cx).conversations()[0].id;
                chat.state
                    .as_mut(cx)
                    .dispatch(cayenchat_app::Command::SelectChannel(first));
            })
            .unwrap();
    }

    fn file_profile() -> cayenchat_storage::ServerProfile {
        crate::settings_file::load()
            .unwrap()
            .unwrap()
            .selected_profile()
            .unwrap()
            .clone()
    }

    #[gpui::test]
    fn saving_channel_settings_sends_no_join_or_part(cx: &mut TestAppContext) {
        use std::io::{BufRead, BufReader};
        use std::time::{Duration, Instant};

        let settings = crate::settings_with_channels("#a,-#b");
        let file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings);
        let owner = form.read_with(cx, |form, _| form.owner);
        register(owner, &["#a", "#b"], cx);

        // A server that records every line it receives until the end of the
        // connection.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (lines_tx, lines_rx) = std::sync::mpsc::channel();
        let (first_tx, first_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut reader = BufReader::new(stream);
            let mut lines = Vec::new();
            let mut line = String::new();
            while Instant::now() < deadline {
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        lines.push(std::mem::take(&mut line));
                        let _ = first_tx.send(());
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
            let _ = lines_tx.send(lines);
        });
        let mut config =
            cayenchat_irc_core::ConnectionConfig::tls("127.0.0.1".into(), "me".into(), Vec::new());
        config.port = port;
        config.use_tls = false;
        let connection = cayenchat_irc_core::Connection::connect(config.clone()).unwrap();
        owner
            .update(cx, |chat, _, _| {
                let session = chat
                    .sessions
                    .get_mut(&cayenchat_model::NetworkId(1))
                    .unwrap();
                session.active_config = Some(config);
                session.irc = Some(connection);
            })
            .unwrap();

        // Channel settings turn auto-join on for #b and off for #a.
        save_channel(owner, "#b", cx, |choices| {
            choices.enabled = true;
            choices.decode = Some(TextEncoding::Gbk);
        });
        save_channel(owner, "#a", cx, |choices| choices.enabled = false);
        assert_eq!(file_profile().channels, "-#a,#b");

        // Closing the connection ends the recording. Wait for the first line
        // so a slow connection thread is not closed before it wrote anything.
        first_rx
            .recv_timeout(Duration::from_secs(8))
            .expect("the connection sent its first line");
        owner
            .update(cx, |chat, _, _| {
                chat.sessions
                    .get_mut(&cayenchat_model::NetworkId(1))
                    .unwrap()
                    .irc = None;
            })
            .unwrap();
        let lines = lines_rx.recv_timeout(Duration::from_secs(15)).unwrap();
        assert!(!lines.is_empty(), "the connection was recorded");
        for line in &lines {
            let command = line.split_whitespace().next().unwrap_or("");
            assert!(
                !command.eq_ignore_ascii_case("JOIN") && !command.eq_ignore_ascii_case("PART"),
                "unexpected {line}"
            );
        }
        drop(file);
    }

    #[gpui::test]
    fn an_open_settings_window_does_not_write_back_the_channel_menus_save(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a,-#b");
        let file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings);
        let owner = form.read_with(cx, |form, _| form.owner);
        save_channel(owner, "#b", cx, |choices| {
            choices.enabled = true;
            choices.decode = Some(TextEncoding::Gbk);
        });
        // An unrelated edit of the window saves the form.
        let nickname = form.read_with(cx, |form, _| form.settings.nickname.clone());
        nickname.update(cx, |field, cx| field.set_text("someone-else", cx));
        form.update(cx, |form, cx| form.autosave_now(None, cx));
        let profile = file_profile();
        assert_eq!(profile.channels, "#a,#b");
        assert_eq!(profile.channel_charsets.len(), 1);
        assert_eq!(profile.nickname, "someone-else");
        form.read_with(cx, |form, cx| {
            assert_eq!(form.settings.channels.read(cx).text(), "#a,#b");
        });
        drop(file);
    }

    #[test]
    fn utf8only_channel_settings_allow_only_utf8_overrides() {
        assert!(channel_encodings_allowed(true, None, None));
        assert!(channel_encodings_allowed(
            true,
            Some(TextEncoding::Utf8),
            Some(TextEncoding::Utf8)
        ));
        assert!(!channel_encodings_allowed(
            true,
            Some(TextEncoding::ShiftJis),
            None
        ));
        assert!(channel_encodings_allowed(
            false,
            Some(TextEncoding::ShiftJis),
            None
        ));
    }

    #[gpui::test]
    fn a_settings_save_writes_the_notes_the_chat_window_corrected(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        settings.selected_profile_mut().unwrap().keyed_channels = Some(Vec::new());
        let id = settings.selected_profile().unwrap().id.clone();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings.clone());
        let owner = form.read_with(cx, |form, _| form.owner);
        let _ = owner.update(cx, |owner, _, _| {
            owner.update_profile_note(&id, |p| p.note_channel_key("#a", true));
        });
        let noted =
            |file: &cayenchat_storage::Settings| file.profile(&id).unwrap().keyed_channels.clone();
        assert_eq!(
            noted(&crate::settings_file::load().unwrap().unwrap()),
            Some(Vec::new())
        );
        let mut next = settings.clone();
        next.selected_profile_mut().unwrap().quit_message = "bye".into();
        let previous = settings.clone();
        let saved = form
            .update(cx, |form, cx| form.commit_settings(&previous, next, cx))
            .unwrap();
        assert_eq!(noted(&saved), Some(vec!["#a".to_owned()]));
        assert_eq!(
            noted(&crate::settings_file::load().unwrap().unwrap()),
            Some(vec!["#a".to_owned()])
        );
        let pending = owner
            .read_with(cx, |owner, _| owner.pending_notes.is_empty())
            .unwrap();
        assert!(pending, "nothing is left to write");
    }

    #[gpui::test]
    fn failed_save_keeps_the_secrets_of_removed_profiles(cx: &mut TestAppContext) {
        use cayenchat_storage::Secret;
        let (form, cx, _app) = open(cx, crate::settings_with_channels("#a"));
        let mut previous = cayenchat_storage::Settings::default();
        previous.add_server("");
        previous.selected_profile_mut().unwrap().host = "irc.example.org".into();
        previous
            .selected_profile_mut()
            .unwrap()
            .set_server_password_saved(true);
        let removed = previous.selected_profile().unwrap().clone();
        let mut next = previous.clone();
        next.remove_selected_server();
        let store = form.update(cx, |_, cx| crate::secrets::store(cx));
        store
            .set(&removed.server_password_key(), &Secret::new("x"))
            .unwrap();

        let _file = crate::settings_file::TestFile::with(&previous);
        crate::settings_file::fail_saves(true);
        let result = form.update(cx, |form, cx| {
            form.commit_settings(&previous, next.clone(), cx)
        });
        assert!(result.is_err());
        assert!(store.contains(&removed.server_password_key()).unwrap());

        // A later successful save forgets it.
        crate::settings_file::fail_saves(false);
        let result = form.update(cx, |form, cx| form.commit_settings(&previous, next, cx));
        assert!(result.is_ok());
        assert!(!store.contains(&removed.server_password_key()).unwrap());
    }

    /// #1001: a key noted in the file after this window took its snapshot
    /// is deleted with its server, though `previous` does not list it.
    #[gpui::test]
    fn removing_a_server_forgets_a_key_noted_after_the_snapshot(cx: &mut TestAppContext) {
        use cayenchat_storage::Secret;
        let mut previous = crate::settings_with_channels("#a");
        previous.selected_profile_mut().unwrap().keyed_channels = Some(Vec::new());
        let id = previous.selected_profile().unwrap().id.clone();
        let mut noted = previous.clone();
        noted
            .selected_profile_mut()
            .unwrap()
            .note_channel_key("#a", true);
        let keys = noted.profile(&id).unwrap().channel_key_secret_keys();
        assert_eq!(keys.len(), 1);
        let _file = crate::settings_file::TestFile::with(&previous);
        let (form, cx, _app) = open(cx, previous);
        crate::settings_file::save(&noted).unwrap();
        let store = form.update(cx, |_, cx| crate::secrets::store(cx));
        store.set(&keys[0], &Secret::new("k")).unwrap();

        form.update(cx, |form, cx| {
            form.settings.values.remove_selected_server();
            form.settings.show_selected(&form.i18n, cx);
            form.save_settings(super::SaveMode::Committed, cx).unwrap();
        });
        cx.run_until_parked();
        assert!(!store.contains(&keys[0]).unwrap());
    }

    /// #1951: a save from a form opened before another client's change keeps
    /// that change, at this save and at the ones after it.
    #[gpui::test]
    fn a_save_keeps_what_another_client_saved_since_the_window_opened(cx: &mut TestAppContext) {
        use cayenchat_storage::ThemeMode;

        let settings = crate::settings_with_channels("#a");
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings.clone());
        let mut theirs = settings.clone();
        theirs.theme = ThemeMode::Dark;
        theirs.add_server("irc.example.org");
        theirs.selected_server = settings.selected_server.clone();
        crate::settings_file::save(&theirs).unwrap();

        for name in ["first", "second"] {
            let nickname = form.read_with(cx, |form, _| form.settings.nickname.clone());
            nickname.update(cx, |field, cx| field.set_text(name, cx));
            form.update(cx, |form, cx| form.autosave_now(None, cx));
            cx.run_until_parked();

            let file = crate::settings_file::load().unwrap().unwrap();
            assert_eq!(file.theme, ThemeMode::Dark);
            assert_eq!(file.servers.len(), 2);
            assert_eq!(file.selected_profile().unwrap().nickname, name);
            let owner = form.read_with(cx, |form, _| form.owner);
            let chat = owner.update(cx, |owner, _, _| owner.saved.theme).unwrap();
            assert_eq!(chat, ThemeMode::Dark);
        }
    }

    /// #1951: a value another client saved and then put back reaches the chat
    /// window both times, at this window's saves and when it reads the file.
    #[gpui::test]
    fn the_chat_window_follows_a_value_another_client_put_back(cx: &mut TestAppContext) {
        use cayenchat_storage::ThemeMode;

        let settings = crate::settings_with_channels("#a");
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings.clone());
        let theirs = |theme: ThemeMode, webui: bool| {
            let mut file = crate::settings_file::load().unwrap().unwrap();
            file.theme = theme;
            file.experimental.webui_enabled = webui;
            // Refused by the service, so that the test starts no server.
            file.experimental.webui_port = 0;
            crate::settings_file::save(&file).unwrap();
        };
        let save = |name: &str, cx: &mut gpui::VisualTestContext| {
            let nickname = form.read_with(cx, |form, _| form.settings.nickname.clone());
            nickname.update(cx, |field, cx| field.set_text(name, cx));
            form.update(cx, |form, cx| form.autosave_now(None, cx));
            cx.run_until_parked();
        };
        let chat = |cx: &mut gpui::VisualTestContext| {
            let owner = form.read_with(cx, |form, _| form.owner);
            owner
                .update(cx, |owner, _, _| {
                    let webui = owner.webui.status != crate::webui::Status::Disabled;
                    (owner.saved.theme, webui)
                })
                .unwrap()
        };

        theirs(ThemeMode::Dark, true);
        save("first", cx);
        assert_eq!(chat(cx), (ThemeMode::Dark, true));
        theirs(settings.theme, false);
        save("second", cx);
        assert_eq!(chat(cx), (settings.theme, false));

        // Put back to what the form holds, so reading it finds no change there.
        theirs(ThemeMode::Dark, false);
        save("third", cx);
        theirs(settings.theme, false);
        form.update(cx, |form, cx| form.reload_changed_settings(cx));
        assert_eq!(chat(cx), (settings.theme, false));
    }

    /// #1915: a save from a form holding an older display name keeps the one
    /// another client saved, unless this form edited the name itself.
    #[gpui::test]
    fn a_save_keeps_the_display_name_another_client_saved(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings.clone());
        let save_name_elsewhere = |name: &str| {
            let mut theirs = crate::settings_file::load().unwrap().unwrap();
            theirs.profile_mut(&id).unwrap().display_name = name.into();
            crate::settings_file::save(&theirs).unwrap();
        };
        let commit = |cx: &mut gpui::VisualTestContext| {
            form.update(cx, |form, cx| {
                form.settings.commit_server_text(true, cx).unwrap();
                form.save_settings(super::SaveMode::Committed, cx).unwrap();
            });
            cx.run_until_parked();
        };
        let names = |cx: &mut gpui::VisualTestContext| {
            let file = crate::settings_file::load().unwrap().unwrap();
            let owner = form.read_with(cx, |form, _| form.owner);
            let chat = owner
                .update(cx, |owner, _, _| {
                    owner.saved.profile(&id).unwrap().display_name.clone()
                })
                .unwrap();
            let shown = form.read_with(cx, |form, cx| {
                form.settings.display_name.read(cx).text().to_owned()
            });
            [file.profile(&id).unwrap().display_name.clone(), chat, shown]
        };

        save_name_elsewhere("Rename");
        let realname = form.read_with(cx, |form, _| form.settings.realname.clone());
        cx.update(|_, cx| realname.update(cx, |field, cx| field.set_text("Mine", cx)));
        commit(cx);
        assert_eq!(names(cx), ["Rename", "Rename", "Rename"]);

        // A name typed here and not yet committed wins over a later one.
        let display_name = form.read_with(cx, |form, _| form.settings.display_name.clone());
        cx.update(|_, cx| display_name.update(cx, |field, cx| field.set_text("Typed", cx)));
        save_name_elsewhere("Theirs");
        commit(cx);
        assert_eq!(names(cx), ["Typed", "Typed", "Typed"]);
    }

    /// #1918: the nickname and real name another client saved stay through a
    /// save from this form and reach its chat window, unless this form edited
    /// them.
    #[gpui::test]
    fn a_save_keeps_the_nickname_and_real_name_another_client_saved(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings.clone());
        let save_names_elsewhere = |nickname: &str, realname: &str| {
            let mut theirs = crate::settings_file::load().unwrap().unwrap();
            let profile = theirs.profile_mut(&id).unwrap();
            profile.nickname = nickname.into();
            profile.realname = realname.into();
            crate::settings_file::save(&theirs).unwrap();
        };
        let commit = |cx: &mut gpui::VisualTestContext| {
            form.update(cx, |form, cx| {
                form.settings.commit_server_text(true, cx).unwrap();
                form.save_settings(super::SaveMode::Committed, cx).unwrap();
            });
            cx.run_until_parked();
        };
        // The file, the chat window and the fields.
        let names = |cx: &mut gpui::VisualTestContext| {
            let file = crate::settings_file::load().unwrap().unwrap();
            let owner = form.read_with(cx, |form, _| form.owner);
            let chat = owner
                .update(cx, |owner, _, _| owner.saved.profile(&id).unwrap().clone())
                .unwrap();
            let shown = form.read_with(cx, |form, cx| {
                [&form.settings.nickname, &form.settings.realname]
                    .map(|field| field.read(cx).text().to_owned())
            });
            let file = file.profile(&id).unwrap();
            [
                [file.nickname.clone(), file.realname.clone()],
                [chat.nickname, chat.realname],
                shown,
            ]
        };
        let expected = |nickname: &str, realname: &str| {
            std::array::from_fn(|_| [nickname.to_owned(), realname.to_owned()])
        };

        save_names_elsewhere("renamed", "Real");
        let username = form.read_with(cx, |form, _| form.settings.username.clone());
        cx.update(|_, cx| username.update(cx, |field, cx| field.set_text("mine", cx)));
        commit(cx);
        assert_eq!(names(cx), expected("renamed", "Real"));

        // Names typed here and not yet committed win over later ones.
        let (nickname, realname) = form.read_with(cx, |form, _| {
            (
                form.settings.nickname.clone(),
                form.settings.realname.clone(),
            )
        });
        cx.update(|_, cx| {
            nickname.update(cx, |field, cx| field.set_text("typed", cx));
            realname.update(cx, |field, cx| field.set_text("Typed", cx));
        });
        save_names_elsewhere("theirs", "Theirs");
        commit(cx);
        assert_eq!(names(cx), expected("typed", "Typed"));
    }

    /// A file reload during a save must not apply the competing real name
    /// before this form's pending edit. Only the value that wins the save is
    /// sent to the connected server.
    #[gpui::test]
    fn a_save_sends_only_the_real_name_that_wins_a_conflict(cx: &mut TestAppContext) {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let mut settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let profile = settings.profile_mut(&id).unwrap();
        profile.host = "127.0.0.1".into();
        profile.port = port;
        profile.use_tls = false;
        profile.nickname = "alice".into();
        profile.realname = "Original".into();
        profile.ircv3.server_time = true;
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings.clone());

        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut setnames = Vec::new();
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            assert_eq!(line.trim_end(), "CAP LS 302");
            socket
                .write_all(b":server CAP * LS :server-time setname\r\n")
                .unwrap();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let line = line.trim_end().to_owned();
                if let Some(requested) = line.strip_prefix("CAP REQ ") {
                    socket
                        .write_all(format!(":server CAP * ACK :{requested}\r\n").as_bytes())
                        .unwrap();
                } else if line == "CAP END" {
                    socket.write_all(b":server 001 alice :Welcome\r\n").unwrap();
                } else if line.starts_with("SETNAME ") {
                    setnames.push(line);
                }
            }
            setnames
        });
        let mut config = cayenchat_irc_core::ConnectionConfig::tls(
            "127.0.0.1".into(),
            settings.profile(&id).unwrap().nickname.clone(),
            Vec::new(),
        );
        config.port = port;
        config.use_tls = false;
        config.realname = "Original".into();
        config.ircv3.server_time = true;
        let connection = cayenchat_irc_core::Connection::connect(config.clone()).unwrap();
        let owner = form.read_with(cx, |form, _| form.owner);
        owner
            .update(cx, |owner, _, _| {
                let session = owner
                    .sessions
                    .get_mut(&cayenchat_model::NetworkId(1))
                    .unwrap();
                session.irc = Some(connection);
                session.active_config = Some(config);
            })
            .unwrap();

        let registered_by = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let registered = owner
                .update(cx, |owner, _, _| {
                    owner
                        .sessions
                        .get_mut(&cayenchat_model::NetworkId(1))
                        .unwrap()
                        .irc
                        .as_mut()
                        .unwrap()
                        .try_recv()
                        .is_some_and(|event| {
                            matches!(
                                event,
                                cayenchat_irc_core::Event::Connection(
                                    cayenchat_irc_core::ConnectionEvent::Registered { .. }
                                )
                            )
                        })
                })
                .unwrap();
            if registered {
                break;
            }
            assert!(std::time::Instant::now() < registered_by, "not registered");
            std::thread::sleep(Duration::from_millis(10));
        }

        let commit = |cx: &mut gpui::VisualTestContext| {
            form.update(cx, |form, cx| {
                form.settings.commit_server_text(true, cx).unwrap();
                form.save_settings(super::SaveMode::Committed, cx).unwrap();
            });
            cx.run_until_parked();
        };
        let mut theirs = crate::settings_file::load().unwrap().unwrap();
        theirs.profile_mut(&id).unwrap().realname = "Theirs".into();
        crate::settings_file::save(&theirs).unwrap();
        let username = form.read_with(cx, |form, _| form.settings.username.clone());
        cx.update(|_, cx| username.update(cx, |field, cx| field.set_text("changed", cx)));
        commit(cx);

        let save_elsewhere = |name: &str| {
            let mut theirs = crate::settings_file::load().unwrap().unwrap();
            theirs.profile_mut(&id).unwrap().realname = name.into();
            crate::settings_file::save(&theirs).unwrap();
        };
        let realname = form.read_with(cx, |form, _| form.settings.realname.clone());
        cx.update(|_, cx| realname.update(cx, |field, cx| field.set_text("Mine", cx)));
        save_elsewhere("Other");
        // The autosave runs while the name is still being typed.
        form.update(cx, |form, cx| form.autosave_pause_elapsed(cx));
        cx.run_until_parked();
        commit(cx);

        // A name taken over by a save that stopped on an invalid value is
        // sent once the value is corrected.
        let color = form.read_with(cx, |form, _| form.settings.notice_color.clone());
        let valid = color.read_with(cx, |field, _| field.text().to_owned());
        cx.update(|_, cx| color.update(cx, |field, cx| field.set_text("bad", cx)));
        save_elsewhere("External");
        form.update(cx, |form, cx| {
            assert!(!form.autosave_committed(cx));
        });
        cx.update(|_, cx| color.update(cx, |field, cx| field.set_text(&valid, cx)));
        commit(cx);

        // A name saved along with another host is not for this connection.
        let mut theirs = crate::settings_file::load().unwrap().unwrap();
        let profile = theirs.profile_mut(&id).unwrap();
        profile.host = "127.0.0.2".into();
        profile.realname = "New host only".into();
        crate::settings_file::save(&theirs).unwrap();
        cx.update(|_, cx| username.update(cx, |field, cx| field.set_text("again", cx)));
        commit(cx);
        owner
            .update(cx, |owner, _, _| {
                let saved = owner.saved.profile(&id).unwrap();
                assert_eq!(saved.host, "127.0.0.2");
                assert_eq!(saved.realname, "New host only");
                let session = &owner.sessions[&cayenchat_model::NetworkId(1)];
                assert_eq!(session.active_config.as_ref().unwrap().realname, "External");
            })
            .unwrap();

        // A → B → A while still connected to A. Neither B’s name nor
        // a competing name for A should leak through the pending edit.
        cx.update(|_, cx| realname.update(cx, |field, cx| field.set_text("LastEdit", cx)));
        let mut back = crate::settings_file::load().unwrap().unwrap();
        let back_profile = back.profile_mut(&id).unwrap();
        back_profile.host = "127.0.0.1".into();
        back_profile.realname = "BackAgain".into();
        crate::settings_file::save(&back).unwrap();
        form.update(cx, |form, cx| form.autosave_pause_elapsed(cx));
        cx.run_until_parked();
        realname.read_with(cx, |field, _| assert_eq!(field.text(), "LastEdit"));
        owner
            .update(cx, |owner, _, _| {
                assert_eq!(owner.saved.profile(&id).unwrap().realname, "BackAgain");
                let session = &owner.sessions[&cayenchat_model::NetworkId(1)];
                assert_eq!(session.active_config.as_ref().unwrap().realname, "External");
            })
            .unwrap();
        commit(cx);

        owner
            .update(cx, |owner, _, _| {
                owner.sessions[&cayenchat_model::NetworkId(1)]
                    .irc
                    .as_ref()
                    .unwrap()
                    .disconnect()
                    .unwrap();
            })
            .unwrap();
        assert_eq!(
            server.join().unwrap(),
            [
                "SETNAME Theirs",
                "SETNAME Mine",
                "SETNAME External",
                "SETNAME LastEdit"
            ]
        );
    }

    /// #1915: a display name and an auto-join list another client changed
    /// reach the chat window together, and a name being typed here stays.
    #[gpui::test]
    fn a_reload_hands_the_chat_window_a_name_and_the_channels_together(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = open(cx, settings.clone());
        let save_elsewhere = |name: &str, channels: &str| {
            let mut theirs = crate::settings_file::load().unwrap().unwrap();
            let profile = theirs.profile_mut(&id).unwrap();
            profile.display_name = name.into();
            profile.channels = channels.into();
            crate::settings_file::save(&theirs).unwrap();
        };
        let reload = |cx: &mut gpui::VisualTestContext| {
            form.update(cx, |form, cx| form.reload_changed_settings(cx));
            cx.run_until_parked();
        };

        save_elsewhere("Rename", "#a,#extra");
        reload(cx);
        let file = crate::settings_file::load().unwrap().unwrap();
        let owner = form.read_with(cx, |form, _| form.owner);
        let (chat, conversations) = owner
            .update(cx, |chat, _, cx| {
                let names: Vec<_> = chat
                    .state
                    .read(cx)
                    .conversations()
                    .iter()
                    .map(|conversation| conversation.name.clone())
                    .collect();
                (chat.saved.clone(), names)
            })
            .unwrap();
        form.read_with(cx, |form, cx| {
            assert_eq!(form.saved.servers, file.servers);
            assert_eq!(chat.servers, file.servers);
            assert_eq!(form.settings.display_name.read(cx).text(), "Rename");
            assert_eq!(form.settings.channels.read(cx).text(), "#a,#extra");
        });
        assert_eq!(conversations, ["#a", "#extra"]);

        let display_name = form.read_with(cx, |form, _| form.settings.display_name.clone());
        cx.update(|_, cx| display_name.update(cx, |field, cx| field.set_text("Typed", cx)));
        save_elsewhere("Theirs", "#a,#extra");
        reload(cx);
        assert_eq!(
            display_name.read_with(cx, |field, _| field.text().to_owned()),
            "Typed"
        );
    }
}

#[cfg(test)]
mod host_change_tests {
    use super::{Settings, SettingsWindow};
    use crate::localization::Key;
    use cayenchat_storage::{Secret, SecretKey};
    use gpui::TestAppContext;

    /// A saved server with every kind of secret stored, and its settings.
    fn saved_secrets(cx: &mut TestAppContext) -> (Settings, String) {
        let mut settings = crate::settings_with_channels("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.host = "irc.old.example".into();
        profile.set_server_password_saved(true);
        profile.set_sasl_password_saved(true);
        profile.sasl_key_saved = true;
        profile.note_channel_key("#a", true);
        let id = profile.id.clone();
        let _ = cx;
        (settings, id)
    }

    fn fill_store(
        cx: &mut gpui::VisualTestContext,
        id: &str,
    ) -> cayenchat_storage::CredentialStore {
        let store = cx.update(|_, cx| crate::secrets::store(cx));
        for key in [
            SecretKey::server_password(id),
            SecretKey::sasl_password(id),
            SecretKey::sasl_key(id),
            SecretKey::channel_key(id, "#a"),
        ] {
            store.set(&key, &Secret::new("secret")).unwrap();
        }
        store
    }

    fn edit_host(
        form: &gpui::Entity<SettingsWindow>,
        cx: &mut gpui::VisualTestContext,
        host: &str,
    ) {
        form.update(cx, |form, cx| {
            form.settings
                .custom_host
                .update(cx, |field, cx| field.set_text(host, cx));
            form.autosave_now(None, cx);
        });
        cx.run_until_parked();
    }

    fn saved_host(form: &gpui::Entity<SettingsWindow>, cx: &mut gpui::VisualTestContext) -> String {
        form.read_with(cx, |form, _| {
            form.saved.selected_profile().unwrap().host.clone()
        })
    }

    #[gpui::test]
    fn a_save_keeps_the_file_locked_from_its_read_to_its_write(cx: &mut TestAppContext) {
        let (settings, id) = saved_secrets(cx);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);
        let rename = |cx: &mut gpui::VisualTestContext, name: &str| {
            form.update(cx, |form, cx| {
                form.settings
                    .display_name
                    .update(cx, |field, cx| field.set_text(name, cx));
                form.autosave_now(None, cx);
            });
            cx.run_until_parked();
        };
        let saved_name = || {
            let file = crate::settings_file::load().unwrap().unwrap();
            file.profile(&id).unwrap().display_name.clone()
        };

        crate::settings_file::take_events();
        rename(cx, "Renamed");
        let events = crate::settings_file::take_events();
        let write = events.iter().position(|event| *event == "save").unwrap();
        let locked = &events[..write];
        // Nothing was read before the lock, and it was not given back between.
        assert_eq!(locked.first(), Some(&"lock"), "{events:?}");
        assert!(locked.contains(&"load"), "{events:?}");
        assert!(!locked.contains(&"unlock"), "{events:?}");
        assert!(events[write..].contains(&"unlock"), "{events:?}");

        // While another program writes, nothing is written over it.
        crate::settings_file::lock_elsewhere(true);
        rename(cx, "Again");
        assert_eq!(saved_name(), "Renamed");
        form.read_with(cx, |form, _| assert!(form.autosave_error.is_some()));
        crate::settings_file::lock_elsewhere(false);
        rename(cx, "Once more");
        assert_eq!(saved_name(), "Once more");
    }

    #[gpui::test]
    fn changing_the_host_asks_then_deletes_what_is_sent_as_is(cx: &mut TestAppContext) {
        let (settings, id) = saved_secrets(cx);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);
        let store = fill_store(cx, &id);

        // Cancelling changes neither the host nor the passwords.
        edit_host(&form, cx, "irc.new.example");
        assert!(cx.has_pending_prompt());
        let cancel = form.read_with(cx, |form, _| form.i18n.text(Key::Cancel));
        cx.simulate_prompt_answer(&cancel);
        cx.run_until_parked();
        assert_eq!(saved_host(&form, cx), "irc.old.example");
        assert_eq!(
            form.read_with(cx, |form, cx| form
                .settings
                .custom_host
                .read(cx)
                .text()
                .to_owned()),
            "irc.old.example"
        );
        assert!(store.contains(&SecretKey::server_password(&id)).unwrap());
        assert!(store.contains(&SecretKey::channel_key(&id, "#a")).unwrap());
        // The reason is in view without scrolling to the end of the page
        // (#1904).
        let bounds = cx.debug_bounds("settings-status").expect("status is drawn");
        let viewport = cx.update(|window, _| window.viewport_size());
        assert!(
            bounds.bottom() <= viewport.height,
            "{bounds:?} {viewport:?}"
        );

        // Confirming deletes them, keeps the SASL key and notes it all.
        edit_host(&form, cx, "irc.new.example");
        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::HostChangeConfirm));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        assert_eq!(saved_host(&form, cx), "irc.new.example");
        for key in [
            SecretKey::server_password(&id),
            SecretKey::sasl_password(&id),
            SecretKey::channel_key(&id, "#a"),
        ] {
            assert!(!store.contains(&key).unwrap());
        }
        assert!(store.contains(&SecretKey::sasl_key(&id)).unwrap());
        let file = crate::settings_file::load().unwrap().unwrap();
        let profile = file.profile(&id).unwrap();
        assert_eq!(profile.host, "irc.new.example");
        assert!(!profile.has_host_bound_secrets());
        assert!(profile.sasl_key_saved);
        form.read_with(cx, |form, _| {
            assert!(!form.saved.profile(&id).unwrap().has_host_bound_secrets());
            assert!(
                !form
                    .settings
                    .values
                    .profile(&id)
                    .unwrap()
                    .has_host_bound_secrets()
            );
        });
    }

    /// Another client saving the shared settings file.
    fn move_server_elsewhere(id: &str) {
        let mut file = crate::settings_file::load().unwrap().unwrap();
        let profile = file.profile_mut(id).unwrap();
        profile.host = "irc.other.example".into();
        profile.port = 7000;
        crate::settings_file::save(&file).unwrap();
    }

    fn rename_server(
        form: &gpui::Entity<SettingsWindow>,
        cx: &mut gpui::VisualTestContext,
        name: &str,
    ) {
        form.update(cx, |form, cx| {
            form.settings
                .display_name
                .update(cx, |field, cx| field.set_text(name, cx));
            form.autosave_now(None, cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_stale_window_keeps_the_host_another_client_saved(cx: &mut TestAppContext) {
        let (settings, id) = saved_secrets(cx);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);

        edit_host(&form, cx, "irc.new.example");
        move_server_elsewhere(&id);
        let cancel = form.read_with(cx, |form, _| form.i18n.text(Key::Cancel));
        cx.simulate_prompt_answer(&cancel);
        cx.run_until_parked();
        rename_server(&form, cx, "Renamed");

        assert!(!cx.has_pending_prompt());
        let file = crate::settings_file::load().unwrap().unwrap();
        let profile = file.profile(&id).unwrap();
        assert_eq!(profile.display_name, "Renamed");
        assert_eq!(
            (profile.host.as_str(), profile.port),
            ("irc.other.example", 7000)
        );
        form.read_with(cx, |form, cx| {
            assert_eq!(
                form.settings.custom_host.read(cx).text(),
                "irc.other.example"
            );
            assert_eq!(form.settings.port.read(cx).text(), "7000");
        });
    }

    #[gpui::test]
    fn a_password_typed_for_a_moved_server_is_not_stored_for_the_new_one(cx: &mut TestAppContext) {
        let (settings, id) = saved_secrets(cx);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);
        let store = cx.update(|_, cx| crate::secrets::store(cx));
        let key = SecretKey::server_password(&id);
        let change_and_type = |cx: &mut gpui::VisualTestContext, text: &str| {
            cx.update(|window, cx| {
                form.update(cx, |form, cx| {
                    form.change_credential(super::Credential::Server, window, cx);
                    form.settings
                        .server_password
                        .update(cx, |field, cx| field.set_text(text, cx));
                });
            });
        };
        // An autosave without another client keeps what is being typed.
        change_and_type(cx, "for-old");
        rename_server(&form, cx, "Renamed");
        form.read_with(cx, |form, cx| {
            assert_eq!(form.settings.server_password.read(cx).text(), "for-old");
        });

        move_server_elsewhere(&id);
        store.set(&key, &Secret::new("for-new")).unwrap();
        rename_server(&form, cx, "Renamed again");
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.save_credential(super::Credential::Server, window, cx)
            });
        });
        cx.run_until_parked();

        form.read_with(cx, |form, cx| {
            assert_eq!(form.settings.server_password.read(cx).text(), "");
        });
        assert!(!cx.has_pending_prompt());
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "for-new");
    }

    #[gpui::test]
    fn a_hidden_server_password_is_dropped_only_when_its_server_moves(cx: &mut TestAppContext) {
        let (mut settings, id) = saved_secrets(cx);
        let other = settings.add_server("irc.third.example").id.clone();
        settings.selected_server.clone_from(&other);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);
        form.update(cx, |form, _| {
            for server in [&id, &other] {
                let draft = super::Draft {
                    server: "typed".into(),
                    ..Default::default()
                };
                form.settings.drafts.insert(server.clone(), draft);
            }
        });

        move_server_elsewhere(&id);
        form.update(cx, |form, cx| form.autosave_now(None, cx));
        cx.run_until_parked();

        form.read_with(cx, |form, _| {
            assert!(!form.settings.drafts.contains_key(&id));
            assert!(form.settings.drafts.contains_key(&other));
            assert_eq!(
                form.feedback,
                Some(form.i18n.text(Key::CredentialInputDropped))
            );
        });
    }

    #[gpui::test]
    fn a_host_edited_over_a_moved_one_asks_about_the_saved_one(cx: &mut TestAppContext) {
        let (settings, id) = saved_secrets(cx);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);
        move_server_elsewhere(&id);

        edit_host(&form, cx, "irc.new.example");
        assert!(cx.has_pending_prompt());
        let cancel = form.read_with(cx, |form, _| form.i18n.text(Key::Cancel));
        cx.simulate_prompt_answer(&cancel);
        cx.run_until_parked();

        // Cancelling keeps the other client's host, not the one opened with.
        assert_eq!(saved_host(&form, cx), "irc.other.example");
        form.read_with(cx, |form, cx| {
            assert_eq!(
                form.settings.custom_host.read(cx).text(),
                "irc.other.example"
            );
        });
        let file = crate::settings_file::load().unwrap().unwrap();
        assert_eq!(file.profile(&id).unwrap().host, "irc.other.example");
    }

    /// A password deleted elsewhere while its new value is typed is not shown
    /// as saved once the change is cancelled (#1928).
    #[gpui::test]
    fn cancelling_a_change_shows_a_password_deleted_elsewhere_as_unsaved(cx: &mut TestAppContext) {
        let (mut settings, id) = saved_secrets(cx);
        let filehost = &mut settings.profile_mut(&id).unwrap().filehost;
        filehost.basic_saved = true;
        filehost.bearer_saved = true;
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings.clone());
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                for which in super::Credential::ALL {
                    form.change_credential(which, window, cx);
                    form.settings
                        .credential_field(which)
                        .update(cx, |field, cx| field.set_text("typed", cx));
                }
            });
        });
        let mut theirs = settings;
        for which in super::Credential::ALL {
            which.note(theirs.profile_mut(&id).unwrap(), false);
        }
        crate::settings_file::save(&theirs).unwrap();
        form.update(cx, |form, cx| form.reload_changed_settings(cx));
        form.update(cx, |form, cx| {
            for which in super::Credential::ALL {
                assert_eq!(
                    form.settings.credential_field(which).read(cx).text(),
                    "typed"
                );
                form.cancel_credential_change(which, cx);
            }
        });
        cx.executor().advance_clock(super::AUTOSAVE_DELAY);
        cx.run_until_parked();
        form.update(cx, |form, cx| form.reload_changed_settings(cx));
        form.read_with(cx, |form, cx| {
            for which in super::Credential::ALL {
                assert_eq!(form.settings.credential_state(which), (false, false));
                assert_eq!(form.settings.credential_field(which).read(cx).text(), "");
            }
        });
        let file = crate::settings_file::load().unwrap().unwrap();
        assert_eq!(file.profile(&id), theirs.profile(&id));
    }

    /// Only a move drops what is typed (#1910).
    #[gpui::test]
    fn typed_passwords_stay_when_another_client_changes_something_else(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings.clone());
        form.update(cx, |form, cx| {
            let typed = |field: &gpui::Entity<super::TextInput>, text: &str, cx: &mut gpui::App| {
                field.update(cx, |field, cx| field.set_text(text, cx))
            };
            typed(&form.settings.server_password, "typed", cx);
            typed(&form.settings.filehost_basic, "upload", cx);
            typed(&form.settings.nickname, "half-typ", cx);
        });
        let mut theirs = settings;
        theirs.profile_mut(&id).unwrap().display_name = "Theirs".into();
        theirs.appearance.link_color = "#123456".into();
        crate::settings_file::save(&theirs).unwrap();
        form.update(cx, |form, cx| form.reload_changed_settings(cx));
        form.read_with(cx, |form, cx| {
            let text = |field: &gpui::Entity<super::TextInput>| field.read(cx).text().to_owned();
            assert_eq!(text(&form.settings.server_password), "typed");
            assert_eq!(text(&form.settings.nickname), "half-typ");
            assert_eq!(text(&form.settings.display_name), "Theirs");
            assert_eq!(text(&form.settings.link_color), "#123456");
            assert_eq!(text(&form.settings.filehost_basic), "upload");
            assert_eq!(form.feedback, None);
        });

        // Changing only the upload endpoint leaves the IRC draft intact.
        theirs.profile_mut(&id).unwrap().filehost.url = "https://files.example/".into();
        crate::settings_file::save(&theirs).unwrap();
        form.update(cx, |form, cx| form.reload_changed_settings(cx));
        form.read_with(cx, |form, cx| {
            assert_eq!(form.settings.server_password.read(cx).text(), "typed");
            assert_eq!(form.settings.filehost_basic.read(cx).text(), "");
            assert_eq!(
                form.feedback,
                Some(form.i18n.text(Key::CredentialInputDropped))
            );
        });
    }

    /// A file that cannot be read is not replaced by what this window holds.
    #[gpui::test]
    fn a_save_does_not_replace_an_unreadable_file(cx: &mut TestAppContext) {
        let settings = crate::settings_with_channels("#a");
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings.clone());
        crate::settings_file::fail_loads(true);
        form.update(cx, |form, cx| {
            form.settings.values.confirm_quit = !settings.confirm_quit;
            assert!(form.save_settings(super::SaveMode::Committed, cx).is_err());
        });
        crate::settings_file::fail_loads(false);
        let file = crate::settings_file::load().unwrap().unwrap();
        assert_eq!(file, settings);
    }

    /// Showing a server is not selecting it: another client's selection is
    /// kept until the user picks a server here (#1928).
    #[gpui::test]
    fn a_selection_saved_elsewhere_is_kept_until_one_is_picked_here(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        let a = settings.selected_server.clone();
        let b = settings.add_server("irc.b.example").id.clone();
        settings.selected_server.clone_from(&a);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings.clone());
        let elsewhere = || {
            let mut file = crate::settings_file::load().unwrap().unwrap();
            file.selected_server.clone_from(&b);
            crate::settings_file::save(&file).unwrap();
        };
        let selected = || {
            let file = crate::settings_file::load().unwrap().unwrap();
            file.selected_server
        };
        let pause = |cx: &mut gpui::VisualTestContext| {
            cx.executor().advance_clock(super::AUTOSAVE_DELAY);
            cx.run_until_parked();
        };

        elsewhere();
        form.update(cx, |form, cx| form.reload_changed_settings(cx));
        pause(cx);
        assert_eq!(selected(), b);
        form.read_with(cx, |form, cx| {
            assert_eq!(form.settings.values.selected_server, a);
            assert!(!form.servers_unsaved(cx));
        });

        // Saving an edit of the shown server, and reloading again.
        rename_server(&form, cx, "Renamed");
        form.update(cx, |form, cx| form.reload_changed_settings(cx));
        pause(cx);
        assert_eq!(selected(), b);
        let file = crate::settings_file::load().unwrap().unwrap();
        assert_eq!(file.profile(&a).unwrap().display_name, "Renamed");

        // Picking the server already shown is a choice like any other.
        form.update(cx, |form, cx| form.select_server(a.clone(), cx));
        pause(cx);
        assert_eq!(selected(), a);

        // So is registering a new one.
        elsewhere();
        let added = form.update(cx, |form, cx| {
            form.add_server("irc.c.example", cx);
            form.save_servers(cx);
            form.settings.values.selected_server.clone()
        });
        cx.run_until_parked();
        assert_eq!(selected(), added);

        // Removing the shown server leaves the other client's selection.
        elsewhere();
        form.update(cx, |form, cx| {
            form.reload_changed_settings(cx);
            form.settings.values.remove_selected_server();
            form.show_selected_server(cx);
            form.autosave_now(None, cx);
        });
        pause(cx);
        assert_eq!(selected(), b);
        let file = crate::settings_file::load().unwrap().unwrap();
        assert!(file.profile(&added).is_none());
    }

    /// A server added or removed elsewhere stays so after a save here, and
    /// the secrets of the added one are not taken for a removed server's.
    #[gpui::test]
    fn a_save_keeps_the_servers_another_client_added_and_removed(cx: &mut TestAppContext) {
        let (mut settings, _) = saved_secrets(cx);
        let gone = settings.add_server("irc.gone.example").id.clone();
        settings.selected_server.clone_from(&gone);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings.clone());
        let store = cx.update(|_, cx| crate::secrets::store(cx));

        let mut theirs = settings;
        theirs.remove_selected_server();
        let added = theirs.add_server("irc.added.example").id.clone();
        let profile = theirs.profile_mut(&added).unwrap();
        profile.set_server_password_saved(true);
        let key = SecretKey::server_password(&added);
        store.set(&key, &Secret::new("for-added")).unwrap();
        crate::settings_file::save(&theirs).unwrap();

        form.update(cx, |form, cx| {
            form.settings.drafts.insert(
                gone.clone(),
                super::Draft {
                    server: "discard".into(),
                    ..Default::default()
                },
            );
            form.settings.values.confirm_quit = true;
            form.autosave_now(None, cx);
        });
        cx.run_until_parked();
        let file = crate::settings_file::load().unwrap().unwrap();
        assert!(file.confirm_quit);
        assert_eq!(file.servers, theirs.servers);
        assert!(store.contains(&key).unwrap());
        form.read_with(cx, |form, cx| {
            // The server on screen is gone, so another one is shown.
            assert!(!form.settings.drafts.contains_key(&gone));
            assert_eq!(form.settings.values.selected_server, added);
            let host = form.settings.custom_host.read(cx).text();
            assert_eq!(host, "irc.added.example");
        });
    }

    #[gpui::test]
    fn a_server_moved_while_the_host_change_asks_keeps_its_passwords(cx: &mut TestAppContext) {
        let (settings, id) = saved_secrets(cx);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings.clone());
        let store = fill_store(cx, &id);
        edit_host(&form, cx, "irc.new.example");
        assert!(cx.has_pending_prompt());

        // Another client moves the server and saves the new one's passwords.
        let mut theirs = settings;
        theirs.profile_mut(&id).unwrap().host = "irc.theirs.example".into();
        crate::settings_file::save(&theirs).unwrap();
        fill_store(cx, &id);

        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::HostChangeConfirm));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        for key in [
            SecretKey::server_password(&id),
            SecretKey::sasl_password(&id),
            SecretKey::channel_key(&id, "#a"),
        ] {
            assert!(store.contains(&key).unwrap());
        }
        form.read_with(cx, |form, _| {
            let refused = form.i18n.text(Key::CredentialDestinationChanged);
            assert!(form.feedback.as_ref().unwrap().contains(&refused));
        });
        assert_eq!(crate::settings_file::load().unwrap().unwrap(), theirs);
    }

    #[gpui::test]
    fn a_password_that_cannot_be_deleted_keeps_the_old_host(cx: &mut TestAppContext) {
        use cayenchat_storage::{
            CredentialBackendKind, CredentialStore, credentials::MemoryBackend,
        };
        let (settings, id) = saved_secrets(cx);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);
        cx.update(|_, cx| {
            cx.set_global(crate::secrets::Credentials(CredentialStore::with_backend(
                std::sync::Arc::new(MemoryBackend::unavailable(CredentialBackendKind::System)),
            )));
        });

        edit_host(&form, cx, "irc.new.example");
        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::HostChangeConfirm));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        assert_eq!(saved_host(&form, cx), "irc.old.example");
        form.read_with(cx, |form, cx| {
            assert_eq!(form.settings.custom_host.read(cx).text(), "irc.old.example");
            assert!(form.saved.profile(&id).unwrap().has_host_bound_secrets());
            assert!(form.feedback.is_some());
        });
    }

    #[gpui::test]
    fn spaces_case_and_a_port_change_keep_the_passwords(cx: &mut TestAppContext) {
        let (settings, id) = saved_secrets(cx);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);
        let store = fill_store(cx, &id);

        edit_host(&form, cx, "  IRC.Old.Example ");
        assert!(!cx.has_pending_prompt());
        form.update(cx, |form, cx| {
            form.settings
                .port
                .update(cx, |field, cx| field.set_text("6670", cx));
            form.autosave_now(None, cx);
        });
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert!(store.contains(&SecretKey::server_password(&id)).unwrap());
        assert!(store.contains(&SecretKey::sasl_password(&id)).unwrap());
        assert!(store.contains(&SecretKey::channel_key(&id, "#a")).unwrap());
        assert_eq!(
            form.read_with(cx, |form, _| form.saved.selected_profile().unwrap().port),
            6670
        );
    }

    fn type_host(
        form: &gpui::Entity<SettingsWindow>,
        cx: &mut gpui::VisualTestContext,
        host: &str,
    ) {
        form.update(cx, |form, cx| {
            form.settings
                .custom_host
                .update(cx, |field, cx| field.set_text(host, cx));
        });
    }

    #[gpui::test]
    fn saving_a_changed_host_asks_first_and_cancelling_does_not_save(cx: &mut TestAppContext) {
        let (mut settings, id) = saved_secrets(cx);
        let profile = settings.selected_profile_mut().unwrap();
        profile.nickname = "nick".into();
        profile.username = "user".into();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);
        let store = fill_store(cx, &id);

        // No autosave in between: Save itself must ask.
        type_host(&form, cx, "127.0.0.1");
        form.update(cx, |form, cx| form.save_servers(cx));
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        let cancel = form.read_with(cx, |form, _| form.i18n.text(Key::Cancel));
        cx.simulate_prompt_answer(&cancel);
        cx.run_until_parked();
        assert_eq!(saved_host(&form, cx), "irc.old.example");
        assert_eq!(
            crate::settings_file::load()
                .unwrap()
                .unwrap()
                .profile(&id)
                .unwrap()
                .host,
            "irc.old.example"
        );
        assert!(store.contains(&SecretKey::server_password(&id)).unwrap());
        assert!(store.contains(&SecretKey::channel_key(&id, "#a")).unwrap());

        // Confirming deletes them before the new host is saved.
        type_host(&form, cx, "127.0.0.1");
        form.update(cx, |form, cx| form.save_servers(cx));
        cx.run_until_parked();
        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::HostChangeConfirm));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        for key in [
            SecretKey::server_password(&id),
            SecretKey::sasl_password(&id),
            SecretKey::channel_key(&id, "#a"),
        ] {
            assert!(!store.contains(&key).unwrap());
        }
        assert!(store.contains(&SecretKey::sasl_key(&id)).unwrap());
    }

    #[gpui::test]
    fn an_unscanned_profile_asks_when_a_channel_key_is_stored(cx: &mut TestAppContext) {
        let (mut settings, id) = saved_secrets(cx);
        let profile = settings.selected_profile_mut().unwrap();
        profile.set_server_password_saved(false);
        profile.set_sasl_password_saved(false);
        profile.keyed_channels = None;
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);
        let store = fill_store(cx, &id);

        edit_host(&form, cx, "irc.new.example");
        assert!(cx.has_pending_prompt());
        let cancel = form.read_with(cx, |form, _| form.i18n.text(Key::Cancel));
        cx.simulate_prompt_answer(&cancel);
        cx.run_until_parked();
        assert_eq!(saved_host(&form, cx), "irc.old.example");
        assert!(store.contains(&SecretKey::channel_key(&id, "#a")).unwrap());

        edit_host(&form, cx, "irc.new.example");
        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::HostChangeConfirm));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        assert_eq!(saved_host(&form, cx), "irc.new.example");
        assert!(!store.contains(&SecretKey::channel_key(&id, "#a")).unwrap());
    }

    #[gpui::test]
    fn an_unscanned_profile_covers_a_disabled_auto_join_channel(cx: &mut TestAppContext) {
        let (mut settings, id) = saved_secrets(cx);
        let profile = settings.selected_profile_mut().unwrap();
        profile.set_server_password_saved(false);
        profile.set_sasl_password_saved(false);
        profile.channels = "-#b".into();
        profile.keyed_channels = None;
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);
        let store = cx.update(|_, cx| crate::secrets::store(cx));
        let key = SecretKey::channel_key(&id, "#b");
        store.set(&key, &Secret::new("secret")).unwrap();

        edit_host(&form, cx, "irc.new.example");
        assert!(cx.has_pending_prompt());
        let cancel = form.read_with(cx, |form, _| form.i18n.text(Key::Cancel));
        cx.simulate_prompt_answer(&cancel);
        cx.run_until_parked();
        assert_eq!(saved_host(&form, cx), "irc.old.example");
        assert!(store.contains(&key).unwrap());

        edit_host(&form, cx, "irc.new.example");
        let confirm = form.read_with(cx, |form, _| form.i18n.text(Key::HostChangeConfirm));
        cx.simulate_prompt_answer(&confirm);
        cx.run_until_parked();
        assert_eq!(saved_host(&form, cx), "irc.new.example");
        assert!(!store.contains(&key).unwrap());
    }

    #[gpui::test]
    fn an_unscanned_profile_with_nothing_stored_asks_nothing(cx: &mut TestAppContext) {
        let (mut settings, _id) = saved_secrets(cx);
        let profile = settings.selected_profile_mut().unwrap();
        profile.set_server_password_saved(false);
        profile.set_sasl_password_saved(false);
        profile.keyed_channels = None;
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);

        edit_host(&form, cx, "irc.new.example");
        assert!(!cx.has_pending_prompt());
        assert_eq!(saved_host(&form, cx), "irc.new.example");
    }

    #[gpui::test]
    fn a_host_change_without_saved_passwords_asks_nothing(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        settings.selected_profile_mut().unwrap().host = "irc.old.example".into();
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings);

        edit_host(&form, cx, "irc.new.example");
        assert!(!cx.has_pending_prompt());
        assert_eq!(saved_host(&form, cx), "irc.new.example");
    }
}

#[cfg(test)]
mod reload_secret_tests {
    use super::{Credential, Draft, Settings, SettingsWindow};
    use gpui::{Focusable as _, TestAppContext};

    const ALL: [Credential; 4] = [
        Credential::Server,
        Credential::Sasl,
        Credential::FileHostBasic,
        Credential::FileHostBearer,
    ];

    /// Types into every password field of the shown server, then has another
    /// client write `change` and reloads.
    fn typed_across_a_reload(
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut Settings, &str),
        check: impl FnOnce(&SettingsWindow, &str, &str, &gpui::App),
    ) {
        let mut settings = crate::settings_with_channels("#a");
        let other = settings.add_server("irc.third.example").id.clone();
        let id = settings.servers[0].id.clone();
        settings.selected_server.clone_from(&id);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings.clone());
        form.update(cx, |form, cx| {
            for which in ALL {
                form.settings
                    .credential_field(which)
                    .update(cx, |field, cx| field.set_text("typed", cx));
            }
            form.settings.set_remember(Credential::Server, true);
            let draft = Draft {
                server: "hidden".into(),
                ..Default::default()
            };
            form.settings.drafts.insert(other.clone(), draft);
        });
        // The pause of a pending autosave is over, so that the reload runs.
        cx.executor().advance_clock(super::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();

        change(&mut settings, &id);
        crate::settings_file::save(&settings).unwrap();
        form.update(cx, |form, cx| form.reload_changed_settings(cx));
        cx.run_until_parked();

        form.read_with(cx, |form, cx| check(form, &id, &other, cx));
    }

    fn typed(form: &SettingsWindow, which: Credential, cx: &gpui::App) -> String {
        form.settings
            .credential_field(which)
            .read(cx)
            .text()
            .to_owned()
    }

    #[gpui::test]
    fn typed_passwords_survive_a_reload_that_moves_nothing(cx: &mut TestAppContext) {
        typed_across_a_reload(
            cx,
            |settings, id| settings.profile_mut(id).unwrap().display_name = "Renamed".into(),
            |form, _, other, cx| {
                assert_eq!(form.settings.display_name.read(cx).text(), "Renamed");
                for which in ALL {
                    assert_eq!(typed(form, which, cx), "typed");
                }
                assert!(form.settings.remember(Credential::Server));
                assert!(!form.settings.remember(Credential::Sasl));
                assert_eq!(form.settings.drafts[other].server, "hidden");
            },
        );
    }

    #[gpui::test]
    fn a_password_being_changed_survives_a_reload(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        let profile = settings.selected_profile_mut().unwrap();
        profile.set_server_password_saved(true);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings.clone());
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.change_credential(Credential::Server, window, cx);
                form.settings
                    .credential_field(Credential::Server)
                    .update(cx, |field, cx| field.set_text("new", cx));
            });
        });
        cx.executor().advance_clock(super::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();

        settings.selected_profile_mut().unwrap().display_name = "Renamed".into();
        crate::settings_file::save(&settings).unwrap();
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.reload_changed_settings(cx);
                let field = form.settings.credential_field(Credential::Server);
                assert!(field.focus_handle(cx).is_focused(window));
                assert_eq!(field.read(cx).text(), "new");
                let state = form.settings.credential_state(Credential::Server);
                assert_eq!(state, (true, true));
            });
        });
    }

    #[gpui::test]
    fn typed_passwords_are_dropped_when_their_server_moves(cx: &mut TestAppContext) {
        typed_across_a_reload(
            cx,
            |settings, id| settings.profile_mut(id).unwrap().port = 7000,
            |form, _, other, cx| {
                for which in ALL {
                    assert_eq!(typed(form, which, cx), "");
                }
                assert!(!form.settings.remember(Credential::Server));
                // Another server's input does not go anywhere new.
                assert_eq!(form.settings.drafts[other].server, "hidden");
            },
        );
    }

    #[gpui::test]
    fn a_moved_filehost_drops_only_its_own_credentials(cx: &mut TestAppContext) {
        typed_across_a_reload(
            cx,
            |settings, id| {
                let profile = settings.profile_mut(id).unwrap();
                profile.filehost.url = "https://files.example/".into();
            },
            |form, _, _, cx| {
                assert_eq!(typed(form, Credential::Server, cx), "typed");
                assert_eq!(typed(form, Credential::Sasl, cx), "typed");
                assert_eq!(typed(form, Credential::FileHostBasic, cx), "");
                assert_eq!(typed(form, Credential::FileHostBearer, cx), "");
            },
        );
    }

    #[gpui::test]
    fn a_hidden_server_password_survives_a_moved_filehost(cx: &mut TestAppContext) {
        typed_across_a_reload(
            cx,
            |settings, _| {
                let other = settings.servers[1].id.clone();
                let profile = settings.profile_mut(&other).unwrap();
                profile.filehost.url = "https://files.example/".into();
            },
            |form, _, other, _| {
                assert_eq!(form.settings.drafts[other].server, "hidden");
                assert_eq!(form.feedback, None);
            },
        );
    }

    #[gpui::test]
    fn a_hidden_server_password_is_dropped_when_its_server_moves(cx: &mut TestAppContext) {
        typed_across_a_reload(
            cx,
            |settings, _| {
                let other = settings.servers[1].id.clone();
                settings.profile_mut(&other).unwrap().host = "irc.new.example".into();
            },
            |form, _, other, cx| {
                assert!(!form.settings.drafts.contains_key(other));
                assert_eq!(typed(form, Credential::Server, cx), "typed");
            },
        );
    }

    #[gpui::test]
    fn removing_the_shown_server_shows_what_was_typed_for_the_next(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        let id = settings.selected_server.clone();
        let other = settings.add_server("irc.third.example").id.clone();
        settings.selected_server.clone_from(&id);
        let _file = crate::settings_file::TestFile::with(&settings);
        let (form, cx, _app) = super::escape_tests::open(cx, settings.clone());
        cx.update(|_, cx| {
            form.update(cx, |form, cx| {
                for (which, text) in [(Credential::Server, "pass"), (Credential::Sasl, "sasl")] {
                    form.settings
                        .credential_field(which)
                        .update(cx, |field, cx| field.set_text(text, cx));
                }
                form.settings.set_remember(Credential::Server, true);
                let next = other.clone();
                form.settings
                    .switch_server(|values| values.selected_server = next, &form.i18n, cx)
                    .unwrap();
                // A leftover entry, so that the removal has one to drop.
                let draft = Draft {
                    server: "gone".into(),
                    ..Default::default()
                };
                form.settings.drafts.insert(other.clone(), draft);
            });
        });
        cx.executor().advance_clock(super::AUTOSAVE_DELAY * 2);
        cx.run_until_parked();

        settings.servers.retain(|server| server.id != other);
        crate::settings_file::save(&settings).unwrap();
        form.update(cx, |form, cx| form.reload_changed_settings(cx));
        cx.run_until_parked();

        form.read_with(cx, |form, cx| {
            assert_eq!(form.settings.values.selected_server, id);
            assert_eq!(typed(form, Credential::Server, cx), "pass");
            assert_eq!(typed(form, Credential::Sasl, cx), "sasl");
            assert!(form.settings.remember(Credential::Server));
            assert!(!form.settings.remember(Credential::Sasl));
            assert!(!form.settings.drafts.contains_key(&other));
        });
    }
}
