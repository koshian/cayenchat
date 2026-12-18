// SPDX-License-Identifier: GPL-3.0-only
//! Settings items declared as data (#262).
//!
//! A tab lists its items in a table: the control (a switch or a text field),
//! the label, the hint, and how the value is read from and written to
//! [`Settings`]. The shared code in this module and in `settings_window`
//! builds the text fields, reads and validates them for the autosave
//! snapshot, resets them and draws the rows, so a new item is one more entry
//! in a table. Screens with their own behaviour (auto-join list, avatar
//! editor, color picker, shortcut recorder, secrets) stay separate widgets.
//!
//! Validation lives in `store` and runs on the typed text each time a
//! snapshot is taken; the autosave, "Restore Defaults" and the localised
//! placeholders all go through the same table.

use crate::localization::Key;
use cayenchat_app::notifications;
use cayenchat_storage::{
    ChannelNumberModifier, DEFAULT_LINE_HEIGHT_PERCENT, LinuxDisplay, MAX_BACKGROUND_BLUR_RADIUS,
    MAX_LINE_HEIGHT_PERCENT, MIN_BACKGROUND_BLUR_RADIUS, MIN_LINE_HEIGHT_PERCENT, MIN_PANE_OPACITY,
    MIN_URL_TOOLTIP_OPACITY, NoticeKey, SendKey, Settings, TextKeyTheme, ThemeMode,
    TranslateSendKey, TranslationBackend, TranslationDevice, TranslationModel, TranslationTarget,
    UnreadLogPosition,
};
use gpui::{prelude::*, *};

use crate::{SettingsWindow, input::TextInput, settings_theme, settings_window::SettingsForm};

/// Width of a slider's track.
const SLIDER_WIDTH: f32 = 130.;

/// Width of a text field inside a Kit row.
pub(crate) const TEXT_FIELD_WIDTH: f32 = 200.;

/// How an item reads and writes its value.
pub(crate) enum Control {
    /// A checkbox row.
    Toggle {
        get: fn(&Settings) -> bool,
        set: fn(&mut Settings, bool),
    },
    /// A text field. `show` is the text for a value, `store` parses typed
    /// text into the settings and says why it cannot (nothing is changed on
    /// an error).
    Text {
        placeholder_key: Key,
        show: fn(&Settings) -> String,
        store: fn(&mut Settings, &str) -> Result<(), String>,
    },
    /// A row of mutually exclusive choices (an enum setting).
    Choice(&'static [ChoiceOption]),
    /// The same choices as a select box: the current one on a button that
    /// opens the list (#622).
    Select(&'static [ChoiceOption]),
    /// A whole number from `min` to `max` set on a slider (the shared
    /// [`crate::slider`]); the value is shown with `suffix` after it.
    /// `get` is clamped to the range for display. `reset`, when set, adds a
    /// button (its label key) that writes the given value.
    Slider {
        min: u32,
        max: u32,
        suffix: &'static str,
        get: fn(&Settings) -> u32,
        set: fn(&mut Settings, u32),
        reset: Option<(Key, u32)>,
    },
    /// Explanatory text under the row above.
    Note,
}

/// One choice of a [`Control::Choice`]: its label and how it is read from
/// and written to [`Settings`].
pub(crate) struct ChoiceOption {
    pub label_key: Key,
    pub is_selected: fn(&Settings) -> bool,
    pub select: fn(&mut Settings),
}

/// `option!("label_key", field.path = Value)` declares a [`ChoiceOption`]
/// that is selected while the field equals the value.
macro_rules! option {
    ($key:expr, $($field:ident).+ = $value:expr) => {
        ChoiceOption {
            label_key: $key,
            is_selected: |s| s.$($field).+ == $value,
            select: |s| s.$($field).+ = $value,
        }
    };
}

/// One declared item.
pub(crate) struct Item {
    /// Stable id of the row; also keys the text field of a `Text` control.
    pub id: &'static str,
    /// Localization key of the label (the note's text for `Note`).
    pub label_key: Key,
    pub control: Control,
    /// Whether the platform shows it.
    pub visible: bool,
    /// When set, the row is usable only while this holds.
    pub enabled_when: Option<fn(&Settings) -> bool>,
    /// Localization key of the gray line under the label of a row (#622).
    pub hint_key: Option<Key>,
}

impl Item {
    const fn new(id: &'static str, label_key: Key, control: Control) -> Self {
        Self {
            id,
            label_key,
            control,
            visible: true,
            enabled_when: None,
            hint_key: None,
        }
    }

    /// Adds the gray description line under the row's label.
    const fn hint(mut self, key: Key) -> Self {
        self.hint_key = Some(key);
        self
    }

    const fn select(id: &'static str, label_key: Key, options: &'static [ChoiceOption]) -> Self {
        Self::new(id, label_key, Control::Select(options))
    }

    const fn toggle(
        id: &'static str,
        label_key: Key,
        get: fn(&Settings) -> bool,
        set: fn(&mut Settings, bool),
    ) -> Self {
        Self::new(id, label_key, Control::Toggle { get, set })
    }

    const fn text(
        id: &'static str,
        label_key: Key,
        placeholder_key: Key,
        show: fn(&Settings) -> String,
        store: fn(&mut Settings, &str) -> Result<(), String>,
    ) -> Self {
        Self::new(
            id,
            label_key,
            Control::Text {
                placeholder_key,
                show,
                store,
            },
        )
    }

    const fn choice(id: &'static str, label_key: Key, options: &'static [ChoiceOption]) -> Self {
        Self::new(id, label_key, Control::Choice(options))
    }

    const fn slider(
        id: &'static str,
        label_key: Key,
        range: (u32, u32),
        suffix: &'static str,
        get: fn(&Settings) -> u32,
        set: fn(&mut Settings, u32),
    ) -> Self {
        Self::new(
            id,
            label_key,
            Control::Slider {
                min: range.0,
                max: range.1,
                suffix,
                get,
                set,
                reset: None,
            },
        )
    }

    /// Adds a button to a slider that writes `value` (labelled `label_key`).
    const fn with_reset(mut self, label_key: Key, value: u32) -> Self {
        if let Control::Slider { reset, .. } = &mut self.control {
            *reset = Some((label_key, value));
        }
        self
    }

    const fn note(id: &'static str, text_key: Key) -> Self {
        Self::new(id, text_key, Control::Note)
    }

    const fn only_if(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    const fn enabled_when(mut self, condition: fn(&Settings) -> bool) -> Self {
        self.enabled_when = Some(condition);
        self
    }

    pub(crate) fn enabled(&self, settings: &Settings) -> bool {
        self.enabled_when
            .is_none_or(|condition| condition(settings))
    }
}

fn notifications_on(settings: &Settings) -> bool {
    settings.notifications.enabled
}

/// The desktop notifications of the Notifications tab: the master switch and
/// when a notification is shown.
pub(crate) const NOTIFICATIONS_DESKTOP: &[Item] = &[
    Item::toggle(
        "notifications-enabled",
        Key::NotificationsEnabled,
        |s| s.notifications.enabled,
        |s, on| s.notifications.enabled = on,
    )
    .hint(Key::NotificationsEnabledHint),
    Item::toggle(
        "notify-mentions",
        Key::NotifyMentions,
        |s| s.notifications.mentions,
        |s, on| s.notifications.mentions = on,
    )
    .hint(Key::NotifyMentionsHint)
    .enabled_when(notifications_on),
    Item::toggle(
        "notify-private-messages",
        Key::NotifyPrivateMessages,
        |s| s.notifications.private_messages,
        |s, on| s.notifications.private_messages = on,
    )
    .hint(Key::NotifyPrivateMessagesHint)
    .enabled_when(notifications_on),
    Item::toggle(
        "notify-keywords",
        Key::NotifyKeywords,
        |s| s.notifications.keyword_alerts,
        |s, on| s.notifications.keyword_alerts = on,
    )
    .hint(Key::NotifyKeywordsHint)
    .enabled_when(notifications_on),
    Item::toggle(
        "notify-sound",
        Key::NotifySound,
        |s| s.notifications.sound,
        |s, on| s.notifications.sound = on,
    )
    .hint(Key::NotifySoundHint)
    .enabled_when(notifications_on)
    .only_if(cfg!(target_os = "windows")),
];

/// The keyword lists of the Notifications tab.
pub(crate) const NOTIFICATIONS_KEYWORDS: &[Item] = &[
    Item::text(
        "keywords",
        Key::Keywords,
        Key::KeywordsPlaceholder,
        |s| s.notifications.keywords.join(", "),
        |s, text| {
            s.notifications.keywords = notifications::parse_keywords(text);
            Ok(())
        },
    )
    .hint(Key::KeywordsHint),
    Item::text(
        "exclude-keywords",
        Key::ExcludeKeywords,
        Key::ExcludeKeywordsPlaceholder,
        |s| s.notifications.exclude_keywords.join(", "),
        |s, text| {
            s.notifications.exclude_keywords = notifications::parse_keywords(text);
            Ok(())
        },
    )
    .hint(Key::ExcludeKeywordsHint),
];

/// The Window group of the Application tab: where and how the windows
/// appear. The language and the login startup, which need the window or the
/// system, are drawn beside it by `application_page`.
pub(crate) const APPLICATION_WINDOW: &[Item] = &[
    Item::toggle(
        "always-on-top",
        Key::AlwaysOnTop,
        |s| s.always_on_top,
        |s, on| s.always_on_top = on,
    )
    .hint(Key::AlwaysOnTopHint)
    .only_if(cfg!(target_os = "windows")),
    Item::toggle(
        "restore-window-layout",
        Key::RestoreWindowLayout,
        |s| s.restore_window_layout,
        |s, on| s.restore_window_layout = on,
    )
    .hint(Key::RestoreWindowLayoutHint),
    // macOS has its own menu bar that is always shown.
    Item::toggle(
        "menu-bar-auto-hide",
        Key::MenuBarAutoHide,
        |s| s.menu_bar_auto_hide,
        |s, on| s.menu_bar_auto_hide = on,
    )
    .hint(Key::MenuBarAutoHideHint)
    .only_if(!cfg!(target_os = "macos")),
    Item::choice(
        "linux_display",
        Key::LinuxDisplay,
        &[
            option!(
                Key::LinuxDisplayWayland,
                linux_display = LinuxDisplay::Wayland
            ),
            option!(Key::LinuxDisplayX11, linux_display = LinuxDisplay::X11),
        ],
    )
    .hint(Key::LinuxDisplayHint)
    .only_if(cfg!(unix_desktop)),
];

/// The Behavior group of the Application tab: confirmations and where the
/// log opens.
pub(crate) const APPLICATION_BEHAVIOR: &[Item] = &[
    Item::toggle(
        "confirm-quit",
        Key::ConfirmQuit,
        |s| s.confirm_quit,
        |s, on| s.confirm_quit = on,
    )
    .hint(Key::ConfirmQuitHint),
    Item::toggle(
        "confirm-multiline-paste",
        Key::ConfirmMultilinePaste,
        |s| s.confirm_multiline_paste,
        |s, on| s.confirm_multiline_paste = on,
    )
    .hint(Key::ConfirmMultilinePasteHint),
    Item::toggle(
        "confirm-server-dblclick-disconnect",
        Key::ConfirmServerDblclickDisconnect,
        |s| s.confirm_server_dblclick_disconnect,
        |s, on| s.confirm_server_dblclick_disconnect = on,
    )
    .hint(Key::ConfirmServerDblclickDisconnectHint),
    Item::toggle(
        "confirm-channel-dblclick-part",
        Key::ConfirmChannelDblclickPart,
        |s| s.confirm_channel_dblclick_part,
        |s, on| s.confirm_channel_dblclick_part = on,
    )
    .hint(Key::ConfirmChannelDblclickPartHint),
    Item::select(
        "unread_log_position",
        Key::UnreadLogPosition,
        &[
            option!(
                Key::UnreadLogPositionPrevious,
                unread_log_position = UnreadLogPosition::Previous
            ),
            option!(
                Key::UnreadLogPositionLatest,
                unread_log_position = UnreadLogPosition::Latest
            ),
        ],
    )
    .hint(Key::UnreadLogPositionHint),
];

/// The conversation log switches of the Application tab. The folder and its
/// buttons are drawn by `application_page`.
pub(crate) const APPLICATION_LOG: &[Item] = &[
    Item::toggle(
        "conversation-log-channels",
        Key::ConversationLogChannels,
        |s| s.conversation_log.channels,
        |s, on| s.conversation_log.channels = on,
    )
    .hint(Key::ConversationLogChannelsHint),
    Item::toggle(
        "conversation-log-private",
        Key::ConversationLogPrivate,
        |s| s.conversation_log.private,
        |s, on| s.conversation_log.private = on,
    )
    .hint(Key::ConversationLogPrivateHint),
];

/// The send and notice key rows of the Keyboard tab. The clash warning
/// depends on both and is drawn between this table and `KEYBOARD_MODIFIERS`.
pub(crate) const KEYBOARD_SEND: &[Item] = &[
    Item::choice(
        "send_key",
        Key::SendKey,
        &[
            option!(Key::SendKeyEnter, send_key = SendKey::Enter),
            option!(Key::SendKeyCtrlEnter, send_key = SendKey::CtrlEnter),
            option!(Key::SendKeyDoubleEnter, send_key = SendKey::DoubleEnter),
        ],
    ),
    Item::note("send-key-hint", Key::SendKeyHint),
    Item::choice(
        "notice_key",
        Key::NoticeKey,
        &[
            option!(Key::NoticeKeyOff, notice_key = NoticeKey::Off),
            option!(Key::NoticeKeyCtrlEnter, notice_key = NoticeKey::CtrlEnter),
            option!(Key::NoticeKeyAltEnter, notice_key = NoticeKey::AltEnter),
        ],
    ),
    Item::note("notice-key-hint", Key::NoticeKeyHint),
];

/// The "translate and send" key row (#1167), right under the NOTICE key. The
/// keyboard page adds it only while the experimental translation is on. Cmd+
/// Ctrl+Enter is offered on macOS only.
#[cfg(target_os = "macos")]
pub(crate) const KEYBOARD_TRANSLATE_SEND: &[Item] = &[
    Item::choice(
        "translate_send_key",
        Key::TranslateSendKey,
        &[
            option!(
                Key::NoticeKeyOff,
                translate_send_key = TranslateSendKey::Off
            ),
            option!(
                Key::NoticeKeyCtrlEnter,
                translate_send_key = TranslateSendKey::CtrlEnter
            ),
            option!(
                Key::NoticeKeyAltEnter,
                translate_send_key = TranslateSendKey::AltEnter
            ),
            option!(
                Key::TranslateSendKeyCmdCtrlEnter,
                translate_send_key = TranslateSendKey::CmdCtrlEnter
            ),
        ],
    ),
    Item::note("translate-send-key-hint", Key::TranslateSendKeyHint),
];

#[cfg(not(target_os = "macos"))]
pub(crate) const KEYBOARD_TRANSLATE_SEND: &[Item] = &[
    Item::choice(
        "translate_send_key",
        Key::TranslateSendKey,
        &[
            option!(
                Key::NoticeKeyOff,
                translate_send_key = TranslateSendKey::Off
            ),
            option!(
                Key::NoticeKeyCtrlEnter,
                translate_send_key = TranslateSendKey::CtrlEnter
            ),
            option!(
                Key::NoticeKeyAltEnter,
                translate_send_key = TranslateSendKey::AltEnter
            ),
        ],
    ),
    Item::note("translate-send-key-hint", Key::TranslateSendKeyHint),
];

/// The channel number modifier (not macOS) and text key theme (Linux and
/// other Unix desktops) rows of the Keyboard tab. The shortcut recorder
/// rows below are their own widgets.
pub(crate) const KEYBOARD_MODIFIERS: &[Item] = &[
    Item::choice(
        "channel_number_modifier",
        Key::ChannelNumberModifier,
        &[
            option!(
                Key::ChannelNumberModifierCtrl,
                channel_number_modifier = ChannelNumberModifier::Ctrl
            ),
            option!(
                Key::ChannelNumberModifierAlt,
                channel_number_modifier = ChannelNumberModifier::Alt
            ),
            option!(
                Key::ChannelNumberModifierSuper,
                channel_number_modifier = ChannelNumberModifier::Super
            ),
        ],
    )
    .only_if(!cfg!(target_os = "macos")),
    Item::note(
        "channel-number-modifier-hint",
        Key::ChannelNumberModifierHint,
    )
    .only_if(!cfg!(target_os = "macos")),
    Item::choice(
        "text_key_theme",
        Key::TextKeyTheme,
        &[
            option!(Key::TextKeyThemeAuto, text_key_theme = TextKeyTheme::Auto),
            option!(
                Key::TextKeyThemeStandard,
                text_key_theme = TextKeyTheme::Standard
            ),
            option!(Key::TextKeyThemeEmacs, text_key_theme = TextKeyTheme::Emacs),
        ],
    )
    .only_if(cfg!(unix_desktop)),
    Item::note("text-key-theme-hint", Key::TextKeyThemeHint).only_if(cfg!(unix_desktop)),
];

/// The Text and links group of the Application tab: how links and text in
/// the log are shown and pasted.
pub(crate) const APPLICATION_TEXT: &[Item] = &[
    Item::toggle(
        "image-previews",
        Key::ImagePreviews,
        |s| s.appearance.image_previews,
        |s, on| s.appearance.image_previews = on,
    )
    .hint(Key::ImagePreviewsHint),
    Item::toggle(
        "compact-urls",
        Key::CompactUrls,
        |s| s.appearance.compact_urls,
        |s, on| s.appearance.compact_urls = on,
    )
    .hint(Key::CompactUrlsHint),
    Item::toggle(
        "decode-char-refs",
        Key::DecodeCharRefs,
        |s| s.appearance.decode_char_refs,
        |s, on| s.appearance.decode_char_refs = on,
    )
    .hint(Key::DecodeCharRefsHint),
    // The Connection tab shows this switch too; both edit the same value.
    Item::toggle(
        "reiwa-mode",
        Key::ReiwaMode,
        |s| s.appearance.reiwa_mode,
        |s, on| s.appearance.reiwa_mode = on,
    )
    .hint(Key::ReiwaModeHint),
    Item::toggle(
        "shorten-amazon-urls",
        Key::ShortenAmazonUrls,
        |s| s.shorten_amazon_urls,
        |s, on| s.shorten_amazon_urls = on,
    )
    .hint(Key::ShortenAmazonUrlsHint),
];

/// The automatic phrase row of the Experimental tab. The debug log rows
/// below it choose a file and are their own widgets.
pub(crate) const EXPERIMENTAL: &[Item] = &[
    Item::toggle(
        "auto-phrase-toggle",
        Key::AutoPhrase,
        |s| s.experimental.auto_phrase,
        |s, on| s.experimental.auto_phrase = on,
    ),
    Item::note("auto-phrase-hint", Key::AutoPhraseHint),
];

/// The loopback-only, read-only HTTP boundary for the WebUI.
pub(crate) const EXPERIMENTAL_WEBUI: &[Item] = &[
    Item::toggle(
        "webui-enabled",
        Key::WebuiEnabled,
        |s| s.experimental.webui_enabled,
        |s, on| s.experimental.webui_enabled = on,
    ),
    Item::note("webui-local-warning", Key::WebuiLocalWarning),
    Item::text(
        "webui-port",
        Key::WebuiPort,
        Key::WebuiPortPlaceholder,
        |s| s.experimental.webui_port.to_string(),
        |s, text| {
            let port = text
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|port| *port != 0)
                .ok_or_else(|| "ポート番号は1〜65535で指定してください".to_owned())?;
            s.experimental.webui_port = port;
            Ok(())
        },
    )
    .hint(Key::WebuiPortHint),
    Item::text(
        "webui-proxy-origins",
        Key::WebuiProxyOrigins,
        Key::WebuiProxyOriginsPlaceholder,
        |s| s.experimental.webui_proxy_origins.clone(),
        |s, text| {
            let origins = text.trim();
            cayenchat_webui_server::parse_proxy_origins(origins).map_err(|_| {
                "http(s)://host[:port] 形式のOriginをカンマ区切りで指定してください".to_owned()
            })?;
            s.experimental.webui_proxy_origins = origins.to_owned();
            Ok(())
        },
    )
    .hint(Key::WebuiProxyOriginsHint),
];

/// What translates (#1390): the model on this computer or an external
/// server. Shown first, also before any model is there and in a build
/// without the engine.
pub(crate) const EXPERIMENTAL_TRANSLATION_BACKEND: &[Item] = &[Item::select(
    "translation-backend",
    Key::TranslationBackend,
    &[
        option!(
            Key::TranslationBackendLocal,
            experimental.translation_backend = TranslationBackend::Local
        ),
        option!(
            Key::TranslationBackendExternal,
            experimental.translation_backend = TranslationBackend::External
        ),
    ],
)
.hint(Key::TranslationBackendHint)];

/// Where the local model runs (#1468): shown only for the local model and in
/// a build with the engine. The device the model actually uses is its own row
/// (`translation_settings`).
pub(crate) const EXPERIMENTAL_TRANSLATION_DEVICE: &[Item] = &[Item::select(
    "translation-device",
    Key::TranslationDevice,
    &[
        option!(
            Key::TranslationDeviceCpu,
            experimental.translation_device = TranslationDevice::Cpu
        ),
        option!(
            Key::TranslationDeviceAuto,
            experimental.translation_device = TranslationDevice::Auto
        ),
        option!(
            Key::TranslationDeviceGpu,
            experimental.translation_device = TranslationDevice::Gpu
        ),
    ],
)
.hint(Key::TranslationDeviceHint)];

/// The external server's address and model ID (#1390). Kept as typed
/// (trimmed); whether the address can be used is said below them and
/// checked again where it is used. The API key is its own widget
/// (`translation_settings`): it goes to the credential store, never here.
pub(crate) const EXPERIMENTAL_TRANSLATION_SERVER: &[Item] = &[
    Item::text(
        "translation-server-url",
        Key::TranslationServerUrl,
        Key::TranslationServerUrlPlaceholder,
        |s| s.experimental.translation_server_url.clone(),
        |s, text| {
            let text = text.trim();
            if !text.is_empty()
                && cayenchat_translate::openai::check_server_url(text)
                    == Err(cayenchat_translate::openai::ServerUrlError::Invalid)
            {
                return Err("アドレスにユーザー情報、クエリ、フラグメントは指定できません".into());
            }
            s.experimental.translation_server_url = text.to_owned();
            Ok(())
        },
    )
    .hint(Key::TranslationServerUrlHint),
    Item::text(
        "translation-server-model",
        Key::TranslationServerModel,
        Key::TranslationServerModelPlaceholder,
        |s| s.experimental.translation_server_model.clone(),
        |s, text| {
            s.experimental.translation_server_model = text.trim().to_owned();
            Ok(())
        },
    )
    .hint(Key::TranslationServerModelHint),
];

/// The target language row of the translation group (#1162). The switch and
/// the model list around it are their own widgets (`translation_settings`).
pub(crate) const EXPERIMENTAL_TRANSLATION: &[Item] = &[Item::select(
    "translation-target",
    Key::TranslationTarget,
    &[
        option!(
            Key::TranslationLangJa,
            experimental.translation_target = TranslationTarget::Japanese
        ),
        option!(
            Key::TranslationLangEn,
            experimental.translation_target = TranslationTarget::English
        ),
    ],
)
.hint(Key::TranslationTargetHint)
.enabled_when(|s| s.experimental.translation)];

/// The model that translates received messages (#1189), which the other two
/// uses follow unless they name their own. Only for the local model.
pub(crate) const EXPERIMENTAL_TRANSLATION_MODEL: &[Item] = &[Item::select(
    "translation-default-model",
    Key::TranslationDefaultModel,
    &[
        option!(
            Key::TranslationModelName08b,
            experimental.translation_model = TranslationModel::Plamo0_8b
        ),
        option!(
            Key::TranslationModelName2b,
            experimental.translation_model = TranslationModel::Plamo2b
        ),
        option!(
            Key::TranslationModelName8b,
            experimental.translation_model = TranslationModel::Plamo8b
        ),
        option!(
            Key::TranslationModelName31b,
            experimental.translation_model = TranslationModel::Plamo31b
        ),
    ],
)
.hint(Key::TranslationDefaultModelHint)];

/// The default languages of "translate and send" (#1167), separate from the
/// target of received messages. The dialog opens with them and its own
/// changes never write them back.
pub(crate) const EXPERIMENTAL_TRANSLATE_SEND: &[Item] = &[
    Item::select(
        "translate-send-source",
        Key::TranslateSendSource,
        &[
            option!(
                Key::TranslationLangJa,
                experimental.translate_send_source = TranslationTarget::Japanese
            ),
            option!(
                Key::TranslationLangEn,
                experimental.translate_send_source = TranslationTarget::English
            ),
        ],
    )
    .hint(Key::TranslateSendSourceHint)
    .enabled_when(|s| s.experimental.translation),
    Item::select(
        "translate-send-target",
        Key::TranslateSendTarget,
        &[
            option!(
                Key::TranslationLangJa,
                experimental.translate_send_target = TranslationTarget::Japanese
            ),
            option!(
                Key::TranslationLangEn,
                experimental.translate_send_target = TranslationTarget::English
            ),
        ],
    )
    .hint(Key::TranslateSendTargetHint)
    .enabled_when(|s| s.experimental.translation),
];

/// The model of "translate and send" (#1189). Only for the local model.
pub(crate) const EXPERIMENTAL_TRANSLATE_SEND_MODEL: &[Item] = &[Item::select(
    "translate-send-model",
    Key::TranslateSendModel,
    &[
        option!(
            Key::TranslationModelFollowDefault,
            experimental.translate_send_model = None
        ),
        option!(
            Key::TranslationModelName08b,
            experimental.translate_send_model = Some(TranslationModel::Plamo0_8b)
        ),
        option!(
            Key::TranslationModelName2b,
            experimental.translate_send_model = Some(TranslationModel::Plamo2b)
        ),
        option!(
            Key::TranslationModelName8b,
            experimental.translate_send_model = Some(TranslationModel::Plamo8b)
        ),
        option!(
            Key::TranslationModelName31b,
            experimental.translate_send_model = Some(TranslationModel::Plamo31b)
        ),
    ],
)
.hint(Key::TranslateSendModelHint)
.enabled_when(|s| s.experimental.translation)];

/// The model the translation window starts with (#1189). Its own choice in
/// the window changes that window only.
pub(crate) const EXPERIMENTAL_TRANSLATE_PANEL: &[Item] = &[Item::select(
    "translate-panel-model",
    Key::TranslatePanelModelSetting,
    &[
        option!(
            Key::TranslationModelFollowDefault,
            experimental.translate_panel_model = None
        ),
        option!(
            Key::TranslationModelName08b,
            experimental.translate_panel_model = Some(TranslationModel::Plamo0_8b)
        ),
        option!(
            Key::TranslationModelName2b,
            experimental.translate_panel_model = Some(TranslationModel::Plamo2b)
        ),
        option!(
            Key::TranslationModelName8b,
            experimental.translate_panel_model = Some(TranslationModel::Plamo8b)
        ),
        option!(
            Key::TranslationModelName31b,
            experimental.translate_panel_model = Some(TranslationModel::Plamo31b)
        ),
    ],
)
.hint(Key::TranslatePanelModelSettingHint)
.enabled_when(|s| s.experimental.translation)];

/// The copy-twice helper's switch (#1179). Only where the helper exists.
pub(crate) const EXPERIMENTAL_COPY_HELPER: &[Item] = &[Item::toggle(
    "copy-helper",
    Key::CopyHelper,
    |s| s.experimental.copy_helper,
    |s, on| s.experimental.copy_helper = on,
)
.hint(if cfg!(target_os = "windows") {
    Key::CopyHelperHintWindows
} else {
    Key::CopyHelperHint
})
.only_if(cfg!(any(target_os = "macos", target_os = "windows")))
.enabled_when(|s| s.experimental.translation)];

/// The theme mode row at the top of the Appearance tab. The color, opacity,
/// font and wallpaper rows are their own widgets.
pub(crate) const APPEARANCE_THEME: &[Item] = &[Item::select(
    "theme",
    Key::Theme,
    &[
        option!(Key::ThemeSystem, theme = ThemeMode::System),
        option!(Key::ThemeLight, theme = ThemeMode::Light),
        option!(Key::ThemeDark, theme = ThemeMode::Dark),
    ],
)
.hint(Key::ThemeHintSelect)];

/// The alternate rows switch of the Appearance tab, drawn after the colors.
pub(crate) const APPEARANCE_ROWS: &[Item] = &[Item::toggle(
    "alternate-rows",
    Key::AlternateRows,
    |s| s.appearance.alternate_rows,
    |s, on| s.appearance.alternate_rows = on,
)
.hint(Key::AlternateRowsHint)];

/// A pane background opacity slider of the Appearance tab (a percentage from
/// the pane minimum to 100), drawn after the pane's colors.
macro_rules! opacity_table {
    ($name:ident, $id:literal, $key:expr, $hint:expr, $min:expr, $field:ident) => {
        pub(crate) const $name: &[Item] = &[Item::slider(
            $id,
            $key,
            ($min as u32, 100),
            "%",
            |s| u32::from(s.appearance.$field),
            |s, v| s.appearance.$field = v as u8,
        )
        .hint($hint)];
    };
}

opacity_table!(
    OPACITY_MEMBER_LIST,
    "member-list-opacity",
    Key::MemberListOpacity,
    Key::MemberListOpacityHint,
    MIN_PANE_OPACITY,
    member_list_opacity
);
opacity_table!(
    OPACITY_CHANNEL_TREE,
    "channel-tree-opacity",
    Key::ChannelTreeOpacity,
    Key::ChannelTreeOpacityHint,
    MIN_PANE_OPACITY,
    channel_tree_opacity
);
opacity_table!(
    OPACITY_CHANNEL_LOG,
    "channel-log-opacity",
    Key::ChannelLogOpacity,
    Key::ChannelLogOpacityHint,
    MIN_PANE_OPACITY,
    channel_log_opacity
);
opacity_table!(
    OPACITY_COMBINED_LOG,
    "combined-log-opacity",
    Key::CombinedLogOpacity,
    Key::CombinedLogOpacityHint,
    MIN_PANE_OPACITY,
    combined_log_opacity
);
// The hover popup has its own lower limit.
opacity_table!(
    OPACITY_URL_TOOLTIP,
    "url-tooltip-opacity",
    Key::UrlTooltipOpacity,
    Key::UrlTooltipOpacityHint,
    MIN_URL_TOOLTIP_OPACITY,
    url_tooltip_opacity
);

/// The strength of the background blur (the blur radius), shown only where
/// the platform lets the app choose it.
pub(crate) const BLUR_RADIUS: &[Item] = &[Item::slider(
    "background-blur-radius",
    Key::BackgroundBlurRadius,
    (
        MIN_BACKGROUND_BLUR_RADIUS as u32,
        MAX_BACKGROUND_BLUR_RADIUS as u32,
    ),
    "",
    |s| u32::from(s.appearance.background_blur_radius),
    |s, v| s.appearance.background_blur_radius = v as u8,
)
.hint(Key::BackgroundBlurRadiusHint)];

/// The line height of the channel log and of the combined log (#953), each
/// with a button back to the default.
pub(crate) const LINE_HEIGHT_CHANNEL_LOG: &[Item] = &[Item::slider(
    "channel-log-line-height",
    Key::ChannelLogLineHeight,
    (
        MIN_LINE_HEIGHT_PERCENT as u32,
        MAX_LINE_HEIGHT_PERCENT as u32,
    ),
    "%",
    |s| u32::from(s.appearance.channel_log_line_height),
    |s, v| s.appearance.channel_log_line_height = v as u16,
)
.with_reset(Key::LineHeightReset, DEFAULT_LINE_HEIGHT_PERCENT as u32)
.hint(Key::ChannelLogLineHeightHint)];

pub(crate) const LINE_HEIGHT_COMBINED_LOG: &[Item] = &[Item::slider(
    "combined-log-line-height",
    Key::CombinedLogLineHeight,
    (
        MIN_LINE_HEIGHT_PERCENT as u32,
        MAX_LINE_HEIGHT_PERCENT as u32,
    ),
    "%",
    |s| u32::from(s.appearance.combined_log_line_height),
    |s, v| s.appearance.combined_log_line_height = v as u16,
)
.with_reset(Key::LineHeightReset, DEFAULT_LINE_HEIGHT_PERCENT as u32)
.hint(Key::CombinedLogLineHeightHint)];

/// Every table; the shared code visits the text fields and sliders of all of
/// them.
const TABLES: &[&[Item]] = &[
    APPEARANCE_THEME,
    APPEARANCE_ROWS,
    OPACITY_MEMBER_LIST,
    OPACITY_CHANNEL_TREE,
    OPACITY_CHANNEL_LOG,
    OPACITY_COMBINED_LOG,
    OPACITY_URL_TOOLTIP,
    BLUR_RADIUS,
    LINE_HEIGHT_CHANNEL_LOG,
    LINE_HEIGHT_COMBINED_LOG,
    NOTIFICATIONS_DESKTOP,
    NOTIFICATIONS_KEYWORDS,
    EXPERIMENTAL,
    EXPERIMENTAL_WEBUI,
    EXPERIMENTAL_TRANSLATION_BACKEND,
    EXPERIMENTAL_TRANSLATION_SERVER,
    EXPERIMENTAL_TRANSLATION,
    EXPERIMENTAL_TRANSLATION_MODEL,
    EXPERIMENTAL_TRANSLATE_SEND,
    EXPERIMENTAL_TRANSLATE_SEND_MODEL,
    EXPERIMENTAL_TRANSLATE_PANEL,
    EXPERIMENTAL_COPY_HELPER,
    APPLICATION_WINDOW,
    APPLICATION_BEHAVIOR,
    APPLICATION_LOG,
    APPLICATION_TEXT,
    KEYBOARD_SEND,
    KEYBOARD_TRANSLATE_SEND,
    KEYBOARD_MODIFIERS,
];

/// The text items of every table, in declaration order.
fn text_items() -> impl Iterator<Item = &'static Item> {
    TABLES
        .iter()
        .flat_map(|table| table.iter())
        .filter(|item| matches!(item.control, Control::Text { .. }))
}

impl SettingsForm {
    /// Creates the text fields of every declared text item.
    pub(crate) fn item_fields(
        values: &Settings,
        i18n: &crate::localization::Localizer,
        cx: &mut App,
    ) -> Vec<(&'static str, Entity<TextInput>)> {
        text_items()
            .filter_map(|item| {
                let Control::Text {
                    placeholder_key,
                    show,
                    ..
                } = &item.control
                else {
                    return None;
                };
                let text = show(values);
                let placeholder = i18n.text(*placeholder_key);
                Some((
                    item.id,
                    cx.new(|cx| crate::input::settings_field(&placeholder, &text, false, cx)),
                ))
            })
            .collect()
    }

    /// The text field of the declared item `id`.
    pub(crate) fn item_field(&self, id: &str) -> Option<&Entity<TextInput>> {
        self.item_fields
            .iter()
            .find_map(|(field_id, field)| (*field_id == id).then_some(field))
    }

    /// Parses every declared text field into `settings`.
    pub(crate) fn read_item_fields(&self, settings: &mut Settings, cx: &App) -> Result<(), String> {
        for item in text_items() {
            if let (Control::Text { store, .. }, Some(field)) =
                (&item.control, self.item_field(item.id))
            {
                store(settings, field.read(cx).text())?;
            }
        }
        Ok(())
    }
}

impl SettingsWindow {
    /// Shows the values of `table`'s text fields again, from `values` (used
    /// by "Restore Defaults").
    pub(crate) fn show_item_fields(
        &mut self,
        table: &'static [Item],
        values: &Settings,
        cx: &mut Context<Self>,
    ) {
        for item in table {
            if let (Control::Text { show, .. }, Some(field)) =
                (&item.control, self.settings.item_field(item.id))
            {
                let text = show(values);
                field.update(cx, |field, cx| field.set_text(&text, cx));
            }
        }
    }

    /// Refreshes the placeholders of the declared text fields after the
    /// language changed.
    pub(crate) fn translate_item_fields(&mut self, cx: &mut Context<Self>) {
        for item in text_items() {
            if let (
                Control::Text {
                    placeholder_key, ..
                },
                Some(field),
            ) = (&item.control, self.settings.item_field(item.id))
            {
                let placeholder = self.i18n.text(*placeholder_key);
                field.update(cx, |field, cx| field.set_placeholder(&placeholder, cx));
            }
        }
    }

    /// The slider, its value and the optional reset button of a declared
    /// `Slider` item: the control that goes into the Kit's row.
    pub(crate) fn slider_control(&self, item: &'static Item, cx: &mut Context<Self>) -> AnyElement {
        let Control::Slider {
            min,
            max,
            suffix,
            get,
            set,
            reset,
        } = &item.control
        else {
            return div().into_any_element();
        };
        let theme = settings_theme::palette(cx);
        let (min, max, set) = (*min, *max, *set);
        let value = get(&self.settings.values).clamp(min, max);
        let slider = crate::slider::slider(
            item.id,
            self.i18n.text(item.label_key),
            value - min,
            max - min,
            cx,
            move |this: &mut Self, new, _| set(&mut this.settings.values, min + new),
        )
        .disabled(!item.enabled(&self.settings.values));
        let reset = reset.map(|(label_key, default)| {
            div()
                .id((ElementId::from(item.id), "reset"))
                .px_2()
                .py_1()
                .border_1()
                .border_color(theme.border)
                .cursor_pointer()
                .child(self.i18n.text(label_key))
                .on_click(cx.listener(move |this, _, _, cx| {
                    set(&mut this.settings.values, default);
                    cx.notify();
                }))
        });
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().w(px(SLIDER_WIDTH)).flex_shrink_0().child(slider))
            .child(
                div()
                    .w(px(48.))
                    .flex_shrink_0()
                    .child(format!("{value}{suffix}")),
            )
            .children(reset)
            .into_any_element()
    }
}

/// Called with the item and its new value when a Kit switch is flipped.
pub(crate) type ToggleHandler = std::rc::Rc<dyn Fn(&'static Item, bool, &mut App)>;

/// Called with the item and the index of the option when a Kit dropdown changes.
pub(crate) type ChoiceHandler = std::rc::Rc<dyn Fn(&'static Item, usize, &mut App)>;

/// Draws the control of a declared slider inside the Kit's row.
pub(crate) type SliderHandler = std::rc::Rc<dyn Fn(&'static Item, &mut App) -> AnyElement>;

/// Converts the visible items of `table` into Kit `setting` items (the
/// adapter to `gpui-component::setting`), each with the gray description
/// its `hint_key` names.
///
/// A switch becomes [`settings_theme::switch_field`], a text item wraps the
/// existing `TextInput` (found by `field`; an item without one is skipped) in
/// `SettingField::render`, and a note becomes the description of the item
/// above it. `on_toggle` receives the item and the new value when the switch
/// is flipped, `on_choose` the item and option index when a choice
/// (a dropdown) changes. The Kit has no row for a slider, so `slider` draws
/// the shared one ([`crate::slider`]) for a declared one.
pub(crate) fn kit_items(
    table: &'static [Item],
    values: &Settings,
    i18n: &crate::localization::Localizer,
    field: impl Fn(&str) -> Option<Entity<TextInput>>,
    on_toggle: ToggleHandler,
    on_choose: ChoiceHandler,
    slider: SliderHandler,
) -> Vec<gpui_component::setting::SettingItem> {
    use gpui_component::setting::{SettingField, SettingItem};

    let mut out: Vec<SettingItem> = Vec::new();
    for item in table.iter().filter(|item| item.visible) {
        let disabled = !item.enabled(values);
        let hint = |setting: SettingItem| {
            use crate::settings_kit::EnglishSearch as _;
            let name = i18n.text(item.label_key);
            match item.hint_key {
                Some(key) => {
                    let description = i18n.text(key);
                    setting
                        .english(&[&name, &description])
                        .description(description)
                }
                None => setting.english(&[&name]),
            }
        };
        match &item.control {
            Control::Toggle { get, .. } => {
                let checked = get(values);
                let on_toggle = on_toggle.clone();
                out.push(hint(
                    SettingItem::new(
                        i18n.text(item.label_key),
                        settings_theme::switch_field(
                            i18n.text(item.label_key),
                            checked,
                            move |on, cx| on_toggle(item, on, cx),
                        ),
                    )
                    .disabled(disabled),
                ));
            }
            Control::Text { .. } => {
                let Some(input) = field(item.id) else {
                    continue;
                };
                out.push(hint(
                    SettingItem::new(
                        i18n.text(item.label_key),
                        SettingField::render(move |_, _, _| {
                            div().w(px(TEXT_FIELD_WIDTH)).child(input.clone())
                        }),
                    )
                    .disabled(disabled),
                ));
            }
            Control::Choice(options) | Control::Select(options) => {
                // The dropdown's values are the option indexes.
                let labels = options
                    .iter()
                    .enumerate()
                    .map(|(index, option)| {
                        (index.to_string().into(), i18n.text(option.label_key).into())
                    })
                    .collect();
                let selected = options
                    .iter()
                    .position(|option| (option.is_selected)(values))
                    .unwrap_or(0)
                    .to_string();
                let on_choose = on_choose.clone();
                out.push(hint(
                    SettingItem::new(
                        i18n.text(item.label_key),
                        SettingField::dropdown(
                            labels,
                            move |_| selected.clone().into(),
                            move |value, cx| {
                                if let Ok(index) = value.parse() {
                                    on_choose(item, index, cx);
                                }
                            },
                        ),
                    )
                    .disabled(disabled),
                ));
            }
            Control::Slider { .. } => {
                let slider = slider.clone();
                out.push(hint(
                    SettingItem::new(
                        i18n.text(item.label_key),
                        // Keeps its width when the description is long.
                        SettingField::render(move |_, _, cx| {
                            div().flex_none().child(slider(item, cx)).into_any_element()
                        }),
                    )
                    .disabled(disabled),
                ));
            }
            Control::Note => {
                if let Some(SettingItem::Item { description, .. }) = out.last_mut() {
                    *description = Some(i18n.text(item.label_key).into());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        Control, EXPERIMENTAL_TRANSLATION_SERVER, KEYBOARD_SEND, NOTIFICATIONS_DESKTOP,
        NOTIFICATIONS_KEYWORDS, Settings, TABLES, kit_items,
    };
    use crate::localization::Key;
    use gpui_component::setting::SettingItem;
    use std::rc::Rc;

    #[test]
    fn the_server_address_field_does_not_save_embedded_credentials() {
        let Control::Text { store, .. } = &EXPERIMENTAL_TRANSLATION_SERVER[0].control else {
            panic!("the server address is a text field")
        };
        let mut settings = Settings::default();
        assert!(
            store(
                &mut settings,
                "https://user:secret@example.test/v1?key=secret"
            )
            .is_err()
        );
        assert!(settings.experimental.translation_server_url.is_empty());
        assert!(store(&mut settings, "https://example.test/v1").is_ok());
        assert_eq!(
            settings.experimental.translation_server_url,
            "https://example.test/v1"
        );
    }

    fn convert(settings: &Settings) -> Vec<SettingItem> {
        let i18n = crate::localization::Localizer::new(Default::default());
        kit_items(
            NOTIFICATIONS_DESKTOP,
            settings,
            &i18n,
            |_| None,
            Rc::new(|_, _, _| {}),
            Rc::new(|_, _, _| {}),
            Rc::new(|_, _| gpui::IntoElement::into_any_element(gpui::div())),
        )
    }

    #[test]
    fn kit_items_follow_the_declared_toggles() {
        // Text fields need an app context and are skipped here.
        let settings = Settings::default();
        let items = convert(&settings);
        let toggles = NOTIFICATIONS_DESKTOP
            .iter()
            .filter(|item| item.visible && matches!(item.control, Control::Toggle { .. }))
            .count();
        assert_eq!(items.len(), toggles);
    }

    #[test]
    fn kit_items_disable_dependent_toggles() {
        let mut settings = Settings::default();
        settings.notifications.enabled = false;
        let disabled: Vec<bool> = convert(&settings)
            .iter()
            .map(|item| matches!(item, SettingItem::Item { disabled: true, .. }))
            .collect();
        // The master switch stays usable; the dependent ones are disabled.
        assert_eq!(disabled.first(), Some(&false));
        assert!(disabled.iter().skip(1).all(|d| *d));
    }

    #[test]
    fn every_application_row_has_a_description_in_both_languages() {
        use crate::localization::Localizer;
        use cayenchat_storage::Language;
        for language in [Language::Japanese, Language::English] {
            let i18n = Localizer::new(language);
            for table in [
                super::APPLICATION_WINDOW,
                super::APPLICATION_BEHAVIOR,
                super::APPLICATION_LOG,
                super::APPLICATION_TEXT,
            ] {
                for item in table {
                    let key = item.hint_key.expect("a row without a description");
                    assert_ne!(i18n.text(key), key.as_str(), "{key} is not translated");
                }
            }
        }
    }

    #[test]
    fn experimental_page_texts_exist_in_both_languages() {
        use crate::localization::Localizer;
        use cayenchat_storage::Language;
        for language in [Language::Japanese, Language::English] {
            let i18n = Localizer::new(language);
            for key in [
                Key::GroupExpDisplay,
                Key::GroupExpDebugLog,
                Key::DebugLoggingHint,
                Key::DebugLogFileHint,
                Key::GroupExpTranslation,
                Key::TranslationGroupHint,
                Key::TranslationSwitch,
                Key::TranslationSwitchHint,
                Key::TranslationTargetHint,
                Key::TranslationModelHint,
                Key::TranslationNeedsModel,
                Key::TranslationDefaultModel,
                Key::TranslationDefaultModelHint,
                Key::TranslateSendModel,
                Key::TranslateSendModelHint,
                Key::TranslatePanelModelSetting,
                Key::TranslatePanelModelSettingHint,
                Key::TranslationModelFollowDefault,
                Key::TranslationModelName08b,
                Key::TranslationModelName31b,
                Key::TranslatePanelModel,
                Key::TranslatePanelModelMissing,
                Key::TranslationLicenseIntro,
                Key::TranslationLicenseAccept,
                Key::TranslateButton,
                Key::LogMenuTranslate,
                Key::TranslationPending,
                Key::TranslationErrorBusy,
                Key::TranslationErrorTooLong,
                Key::TranslationErrorNoModel,
                Key::TranslationErrorUnavailable,
                Key::TranslationErrorEngine,
                Key::TranslationErrorModelDamaged,
            ] {
                assert_ne!(i18n.text(key), key.as_str(), "{key} is not translated");
            }
        }
    }

    #[test]
    fn every_notification_row_has_a_description() {
        assert!(
            NOTIFICATIONS_DESKTOP
                .iter()
                .chain(NOTIFICATIONS_KEYWORDS)
                .all(|item| item.hint_key.is_some())
        );
        assert!(convert(&Settings::default()).iter().all(|item| matches!(
            item,
            SettingItem::Item {
                description: Some(_),
                ..
            }
        )));
    }

    #[test]
    fn ids_are_unique_across_tables() {
        let mut ids: Vec<&str> = TABLES
            .iter()
            .flat_map(|table| table.iter())
            .map(|item| item.id)
            .collect();
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count);
    }

    #[test]
    fn toggles_write_what_they_read() {
        for item in TABLES.iter().flat_map(|table| table.iter()) {
            if let Control::Toggle { get, set } = &item.control {
                let mut settings = Settings::default();
                let before = get(&settings);
                set(&mut settings, !before);
                assert_eq!(get(&settings), !before, "{}", item.id);
            }
        }
    }

    #[test]
    fn keywords_round_trip_through_their_text() {
        let mut settings = Settings::default();
        settings.notifications.keywords = vec!["cat".into(), "dog".into()];
        for item in NOTIFICATIONS_KEYWORDS {
            if let Control::Text { show, store, .. } = &item.control {
                let text = show(&settings);
                let mut other = Settings::default();
                assert!(store(&mut other, &text).is_ok());
                assert_eq!(show(&other), text, "{}", item.id);
            }
        }
    }

    #[test]
    fn dependent_toggles_follow_the_master_switch() {
        let mut settings = Settings::default();
        settings.notifications.enabled = false;
        let mentions = NOTIFICATIONS_DESKTOP
            .iter()
            .find(|item| item.id == "notify-mentions")
            .expect("declared");
        assert!(!mentions.enabled(&settings));
        settings.notifications.enabled = true;
        assert!(mentions.enabled(&settings));
    }

    #[test]
    fn choices_select_exactly_one_option_and_write_what_they_read() {
        for item in TABLES.iter().flat_map(|table| table.iter()) {
            let (Control::Choice(options) | Control::Select(options)) = &item.control else {
                continue;
            };
            for (index, option) in options.iter().enumerate() {
                let mut settings = Settings::default();
                (option.select)(&mut settings);
                let selected: Vec<usize> = options
                    .iter()
                    .enumerate()
                    .filter(|(_, other)| (other.is_selected)(&settings))
                    .map(|(i, _)| i)
                    .collect();
                assert_eq!(selected, [index], "{} option {index}", item.id);
            }
        }
    }

    #[test]
    fn sliders_stay_in_their_range_and_write_what_they_read() {
        let mut count = 0;
        for item in TABLES.iter().flat_map(|table| table.iter()) {
            let Control::Slider {
                min,
                max,
                get,
                set,
                reset,
                ..
            } = &item.control
            else {
                continue;
            };
            count += 1;
            assert!(min < max, "{}", item.id);
            let mut settings = Settings::default();
            // The saved default is inside the range the slider can show.
            assert!((*min..=*max).contains(&get(&settings)), "{}", item.id);
            for value in [*min, *max, (min + max) / 2] {
                set(&mut settings, value);
                assert_eq!(get(&settings), value, "{}", item.id);
            }
            if let Some((_, value)) = reset {
                assert!((*min..=*max).contains(value), "{}", item.id);
            }
        }
        // Five opacities, the blur strength and two line heights.
        assert_eq!(count, 8);
    }

    #[test]
    fn kit_items_turn_choices_into_dropdowns() {
        let items = kit_items(
            KEYBOARD_SEND,
            &Settings::default(),
            &crate::localization::Localizer::new(Default::default()),
            |_| None,
            Rc::new(|_, _, _| {}),
            Rc::new(|_, _, _| {}),
            Rc::new(|_, _| gpui::IntoElement::into_any_element(gpui::div())),
        );
        // Two choices; their hints become descriptions.
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| matches!(
            item,
            SettingItem::Item {
                description: Some(_),
                ..
            }
        )));
    }

    #[test]
    fn japanese_rows_are_also_found_by_their_english_names() {
        use crate::localization::Localizer;
        use cayenchat_storage::Language;
        let rows = |language| {
            kit_items(
                NOTIFICATIONS_DESKTOP,
                &Settings::default(),
                &Localizer::new(language),
                |_| None,
                Rc::new(|_, _, _| {}),
                Rc::new(|_, _, _| {}),
                Rc::new(|_, _| gpui::IntoElement::into_any_element(gpui::div())),
            )
        };
        let english = Localizer::new(Language::English);
        let declared: Vec<_> = NOTIFICATIONS_DESKTOP
            .iter()
            .filter(|item| item.visible && matches!(item.control, Control::Toggle { .. }))
            .collect();
        let japanese_rows = rows(Language::Japanese);
        assert_eq!(japanese_rows.len(), declared.len());
        for (row, item) in japanese_rows.iter().zip(&declared) {
            let SettingItem::Item { keywords, .. } = row else {
                panic!("a toggle is an Item");
            };
            assert!(
                keywords
                    .iter()
                    .any(|word| word.as_ref() == english.text(item.label_key)),
                "{} lacks its English name",
                item.id
            );
        }
        // English mode shows English and adds nothing.
        assert!(rows(Language::English).iter().all(|row| matches!(
            row,
            SettingItem::Item { keywords, .. } if keywords.is_empty()
        )));
    }
}
