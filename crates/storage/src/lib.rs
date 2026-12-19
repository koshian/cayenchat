// SPDX-License-Identifier: MPL-2.0
//! Versioned preferences. Secrets are not part of the preferences file; they
//! live in the [`credentials`] store.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

pub mod chatlog;
pub mod credentials;
pub mod filehost;
pub mod layout;
pub mod order;
mod private_file;
pub mod theme_file;
pub mod transfer;

pub use theme_file::{
    RegionWallpaper, RegionWallpapers, ThemeFile, ThemeKind, ThemeOrigin, WallpaperRegion,
};

pub use credentials::{CredentialBackendKind, CredentialError, CredentialStore, Secret, SecretKey};
pub use filehost::{
    FileHostApproval, FileHostAuth, FileHostMode, FileHostPlan, FileHostSettings, sasl_http_auth,
};

const SETTINGS_VERSION: u32 = 15;
const MIN_SETTINGS_VERSION: u64 = 11;
/// Profile IDs of the IRCnet servers that versions 11–12 always listed. They
/// only matter for migration: profiles keep their IDs, so saved passwords stay
/// attached.
pub const IRCNET_ID: &str = "ircnet";
pub const IRCNET_IPV6_ID: &str = "ircnet-ipv6";

/// A well-known server offered when adding a server. Presets are never
/// stored by themselves; adding one creates an ordinary server profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerPreset {
    pub name: &'static str,
    pub host: &'static str,
}

/// Hosts of the two servers that `IRCNET_ID` and `IRCNET_IPV6_ID` meant.
const LEGACY_IRCNET_HOSTS: [&str; 2] = ["irc.ircnet.ne.jp", "irc6.ircnet.ne.jp"];

/// Suggested servers, `irc.ircnet.com` (the default for a new server) first,
/// then every server listed at <https://www.ircnet.info/servers> (some of
/// them only link to other servers and do not accept clients).
pub const PRESETS: [ServerPreset; 56] = [
    ServerPreset {
        name: "IRCnet",
        host: "irc.ircnet.com",
    },
    ServerPreset {
        name: "IRCnet (Japan)",
        host: "irc.ircnet.ne.jp",
    },
    ServerPreset {
        name: "IRCnet (IPv6)",
        host: "irc6.ircnet.ne.jp",
    },
    ServerPreset {
        name: "IRCnet (dev)",
        host: "dev.ircnet.ne.jp",
    },
    ServerPreset {
        name: "Austria",
        host: "hub.irc.at",
    },
    ServerPreset {
        name: "Austria",
        host: "vienna.irc.at",
    },
    ServerPreset {
        name: "Belgium",
        host: "ircnet.clue.be",
    },
    ServerPreset {
        name: "Canada",
        host: "irc.ircnet.ca",
    },
    ServerPreset {
        name: "Czech Republic",
        host: "irc.felk.cvut.cz",
    },
    ServerPreset {
        name: "Denmark",
        host: "irc.dotsrc.org",
    },
    ServerPreset {
        name: "Estonia",
        host: "irc.datanet.ee",
    },
    ServerPreset {
        name: "Estonia",
        host: "hub.ircnet.ee",
    },
    ServerPreset {
        name: "Finland",
        host: "irc.cs.hut.fi",
    },
    ServerPreset {
        name: "Finland",
        host: "irc.cc.tut.fi",
    },
    ServerPreset {
        name: "Finland",
        host: "hub.cc.tut.fi",
    },
    ServerPreset {
        name: "Finland",
        host: "irc.oulu.fi",
    },
    ServerPreset {
        name: "Finland",
        host: "irc.lut.fi",
    },
    ServerPreset {
        name: "Finland",
        host: "irc.nebula.fi",
    },
    ServerPreset {
        name: "Finland",
        host: "irc.elisa.fi",
    },
    ServerPreset {
        name: "Finland",
        host: "irc2.inet.fi",
    },
    ServerPreset {
        name: "Germany",
        host: "fu-berlin.de",
    },
    ServerPreset {
        name: "Germany",
        host: "man-da.de",
    },
    ServerPreset {
        name: "Germany",
        host: "uni-erlangen.de",
    },
    ServerPreset {
        name: "Germany",
        host: "belwue.de",
    },
    ServerPreset {
        name: "Hungary",
        host: "atw.irc.hu",
    },
    ServerPreset {
        name: "Hungary",
        host: "ssl.atw.irc.hu",
    },
    ServerPreset {
        name: "Hungary",
        host: "sasl.irc.atw.hu",
    },
    ServerPreset {
        name: "Hungary",
        host: "irc.atw-inter.net",
    },
    ServerPreset {
        name: "Hungary",
        host: "ssl.irc.atw-inter.net",
    },
    ServerPreset {
        name: "Italy",
        host: "hub.tophost.it",
    },
    ServerPreset {
        name: "Italy",
        host: "irc6.tophost.it",
    },
    ServerPreset {
        name: "Italy",
        host: "spadhausen.irc.it",
    },
    ServerPreset {
        name: "Italy",
        host: "irc.spadhausen.com",
    },
    ServerPreset {
        name: "Japan",
        host: "dh.ircnet.ne.jp",
    },
    ServerPreset {
        name: "Netherlands",
        host: "hostsailor.ircnet.nl",
    },
    ServerPreset {
        name: "Netherlands",
        host: "hub.snt.utwente.nl",
    },
    ServerPreset {
        name: "Netherlands",
        host: "irc3.snt.ipv6.utwente.nl",
    },
    ServerPreset {
        name: "Netherlands",
        host: "ircnet.tngnet.nl",
    },
    ServerPreset {
        name: "Netherlands",
        host: "ircng.snt.utwente.nl",
    },
    ServerPreset {
        name: "Netherlands",
        host: "tngnet.ircnet.io",
    },
    ServerPreset {
        name: "Netherlands",
        host: "irc.nlnog.net",
    },
    ServerPreset {
        name: "Netherlands",
        host: "openirc.snt.utwente.nl",
    },
    ServerPreset {
        name: "Norway",
        host: "irc.uio.no",
    },
    ServerPreset {
        name: "Poland",
        host: "hub.irc.pl",
    },
    ServerPreset {
        name: "Poland",
        host: "poznan.irc.pl",
    },
    ServerPreset {
        name: "Romania",
        host: "ircnet.hostsailor.com",
    },
    ServerPreset {
        name: "Slovenia",
        host: "irc.arnes.si",
    },
    ServerPreset {
        name: "Sweden",
        host: "hub.se",
    },
    ServerPreset {
        name: "Sweden",
        host: "irc.okit.se",
    },
    ServerPreset {
        name: "Sweden",
        host: "irc.swipnet.se",
    },
    ServerPreset {
        name: "Sweden",
        host: "irc.swepipe.net",
    },
    ServerPreset {
        name: "United Kingdom",
        host: "hub.uk",
    },
    ServerPreset {
        name: "United States",
        host: "hub.us.ircnet.com",
    },
    ServerPreset {
        name: "United States",
        host: "hub.us",
    },
    ServerPreset {
        name: "United States",
        host: "irc.psychz.net",
    },
    ServerPreset {
        name: "United States",
        host: "ircnet.tempest.net",
    },
];

fn default_verify_tls_certificates() -> bool {
    true
}

fn default_regain_ops() -> bool {
    true
}

/// When the characters ISO-2022-JP cannot hold in a message are sent as
/// decimal numeric character references (`&#128512;`) (#522, #680).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CharRefMode {
    /// Only while the text is sent in ISO-2022-JP.
    #[default]
    Auto,
    /// Whatever encoding the text is sent in, for a proxy that converts to
    /// ISO-2022-JP further on. The encoding on the wire does not change.
    Iso2022Jp,
    Off,
}

/// Reads `ServerProfile::char_refs`, which was a boolean
/// (`iso2022jp_char_refs`) before #680: on is `Auto`, off is `Off`.
fn char_refs_or_legacy<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<CharRefMode, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Legacy(bool),
        Mode(CharRefMode),
    }
    Ok(match Saved::deserialize(deserializer)? {
        Saved::Legacy(true) => CharRefMode::Auto,
        Saved::Legacy(false) => CharRefMode::Off,
        Saved::Mode(mode) => mode,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextEncoding {
    #[default]
    Utf8,
    /// ISO-2022-JP that keeps half-width katakana (`ESC ( I`) instead of
    /// turning them into full-width ones (unlike WHATWG). `seven_bit_jis` is
    /// the former `7bit-jis` (#913), read as this and saved as this.
    #[serde(alias = "seven_bit_jis")]
    Iso2022Jp,
    ShiftJis,
    EucJp,
    EucKr,
    Windows1251,
    Koi8R,
    Koi8U,
    Ibm866,
    Iso8859_5,
    XMacCyrillic,
    Windows1254,
    Windows1252,
    Gbk,
    Big5,
}

/// The SASL mechanism of a server (used while `sasl_enabled`). Files from
/// before the choice existed read as PLAIN, the only one then.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaslMechanism {
    #[default]
    Plain,
    ScramSha1,
    ScramSha256,
    ScramSha512,
    /// Signs a challenge with a P-256 key kept in the credential store
    /// instead of sending a password.
    EcdsaNist256pChallenge,
}

impl SaslMechanism {
    pub const ALL: [Self; 5] = [
        Self::Plain,
        Self::ScramSha1,
        Self::ScramSha256,
        Self::ScramSha512,
        Self::EcdsaNist256pChallenge,
    ];

    /// Whether the mechanism uses the key of the profile, not its password.
    pub fn uses_key(self) -> bool {
        self == Self::EcdsaNist256pChallenge
    }

    /// The name on the wire, shown in the settings.
    pub fn name(self) -> &'static str {
        match self {
            Self::Plain => "PLAIN",
            Self::ScramSha1 => "SCRAM-SHA-1",
            Self::ScramSha256 => "SCRAM-SHA-256",
            Self::ScramSha512 => "SCRAM-SHA-512",
            Self::EcdsaNist256pChallenge => "ECDSA-NIST256P-CHALLENGE",
        }
    }
}

/// What a server does when it rejects the nickname during registration
/// (432/433) and the connection already knows the server's `NICKLEN`
/// (#1072). A candidate that does not fit `NICKLEN` is never sent; the
/// nickname dialog opens instead, as it does after the automatic tries.
/// The tried nickname is for that connection only; it is never saved.
/// Added without a version change; files without it read as `Underscore`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NickCollision {
    /// Try the nickname plus one `_`, once.
    #[default]
    Underscore,
    /// Keep appending `_`, up to five tries.
    Underscores,
    /// Try the nickname plus 1, 2, 3 ..., up to five tries.
    Digits,
    /// Try the nicknames of `ServerProfile::alt_nicks`, in order.
    Alternates,
    /// Always open the nickname dialog.
    Dialog,
}

impl NickCollision {
    pub const ALL: [Self; 5] = [
        Self::Underscore,
        Self::Underscores,
        Self::Digits,
        Self::Alternates,
        Self::Dialog,
    ];
}

/// The most alternate nicknames a profile uses.
pub const MAX_ALT_NICKS: usize = 10;

/// Reads the space-separated list kept in `ServerProfile::alt_nicks`.
pub fn parse_alt_nicks(text: &str) -> Vec<String> {
    text.split_whitespace()
        .take(MAX_ALT_NICKS)
        .map(str::to_owned)
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

/// Display server for Linux builds, applied at startup. Wayland keeps native
/// input methods and fractional scaling; X11 (XWayland on Wayland desktops)
/// lets the window manager draw a themed title bar where the compositor does
/// not offer server-side decorations, such as GNOME.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinuxDisplay {
    #[default]
    Wayland,
    X11,
}

/// Where the channel log is scrolled when the user selects a channel or DM that
/// is unread at that moment (#545). Read conversations always keep their
/// position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnreadLogPosition {
    /// Keep the position the conversation was left at.
    #[default]
    Previous,
    /// Scroll to the newest line and follow the bottom again.
    Latest,
}

/// Modifier for the numbered channel shortcuts on Windows and Linux. Many
/// Linux desktops reserve Ctrl+digit for workspace switching.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelNumberModifier {
    #[default]
    Ctrl,
    Alt,
    Super,
}

/// The one key press that sends the chat draft as a normal message
/// (`PRIVMSG`). The others send nothing; `NOTICE` is only the `/notice`
/// command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendKey {
    #[default]
    Enter,
    /// Ctrl+Enter on every platform, also on macOS.
    CtrlEnter,
    /// Enter twice in quick succession.
    DoubleEnter,
}

/// An optional key press that sends the chat draft as a `NOTICE`. Off by
/// default, so no key sends one unless the user picks it. When it is the same
/// press as the send key, the send key wins and the NOTICE key does nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKey {
    #[default]
    Off,
    /// Ctrl+Enter on every platform, also on macOS.
    CtrlEnter,
    AltEnter,
}

impl NoticeKey {
    /// Whether this is the press that `send_key` already uses to send a
    /// normal message.
    pub fn clashes_with(self, send_key: SendKey) -> bool {
        self == Self::CtrlEnter && send_key == SendKey::CtrlEnter
    }
}

/// An optional key press that opens the "translate and send" dialog (#1167,
/// experimental). Off by default. The send key and the NOTICE key win when it
/// is the same press.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslateSendKey {
    #[default]
    Off,
    /// Ctrl+Enter on every platform, also on macOS.
    CtrlEnter,
    AltEnter,
    /// Cmd+Ctrl+Enter. Only offered on macOS; elsewhere it binds nothing.
    CmdCtrlEnter,
}

impl TranslateSendKey {
    /// Whether this is the press that `send_key` or `notice_key` already
    /// uses, so that one wins and this key does nothing.
    pub fn clashes_with(self, send_key: SendKey, notice_key: NoticeKey) -> bool {
        match self {
            Self::CtrlEnter => send_key == SendKey::CtrlEnter || notice_key == NoticeKey::CtrlEnter,
            Self::AltEnter => notice_key == NoticeKey::AltEnter,
            Self::Off | Self::CmdCtrlEnter => false,
        }
    }
}

/// Draft-editing key bindings on Linux. `Auto` follows the desktop's GTK
/// key theme (`gtk-key-theme`), so Emacs users get Ctrl+A/E/K and friends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextKeyTheme {
    #[default]
    Auto,
    Standard,
    Emacs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    Japanese,
    English,
}

impl TextEncoding {
    /// Every supported character encoding in the order the server settings
    /// list them. The server settings, `/charset` and its help all read this
    /// one list.
    pub const ALL: [Self; 15] = [
        Self::Utf8,
        Self::Iso2022Jp,
        Self::ShiftJis,
        Self::EucJp,
        Self::EucKr,
        Self::Windows1251,
        Self::Koi8R,
        Self::Koi8U,
        Self::Ibm866,
        Self::Iso8859_5,
        Self::XMacCyrillic,
        Self::Windows1254,
        Self::Windows1252,
        Self::Gbk,
        Self::Big5,
    ];

    /// The canonical name, which is also a WHATWG label `encoding_rs`
    /// understands.
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Iso2022Jp => "ISO-2022-JP",
            Self::ShiftJis => "Shift_JIS",
            Self::EucJp => "EUC-JP",
            Self::EucKr => "EUC-KR",
            Self::Windows1251 => "Windows-1251",
            Self::Koi8R => "KOI8-R",
            Self::Koi8U => "KOI8-U",
            Self::Ibm866 => "IBM866",
            Self::Iso8859_5 => "ISO-8859-5",
            Self::XMacCyrillic => "x-mac-cyrillic",
            Self::Windows1254 => "Windows-1254",
            Self::Windows1252 => "Windows-1252",
            Self::Gbk => "GBK",
            Self::Big5 => "Big5",
        }
    }

    /// Other names accepted when typing an encoding, besides the label.
    /// Matching ignores case, `-`, `_` and spaces.
    fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::Utf8 => &[],
            Self::Iso2022Jp => &["7bit-jis"],
            Self::ShiftJis => &["sjis", "windows-31j", "cp932"],
            Self::EucJp => &[],
            Self::EucKr => &["cp949", "windows-949", "uhc"],
            Self::Windows1251 => &["cp1251"],
            Self::Koi8R => &[],
            Self::Koi8U => &[],
            Self::Ibm866 => &["cp866", "866"],
            Self::Iso8859_5 => &[],
            Self::XMacCyrillic => &["maccyrillic", "mac-cyrillic"],
            Self::Windows1254 => &["cp1254"],
            Self::Windows1252 => &["cp1252"],
            Self::Gbk => &[],
            Self::Big5 => &[],
        }
    }

    /// The encoding a typed name stands for: a canonical label or one of its
    /// aliases. `None` for anything else; an unknown name is never taken for
    /// UTF-8. `ISO-8859-1` is not an alias: `encoding_rs` reads it as
    /// Windows-1252, which is not the same table.
    pub fn parse(name: &str) -> Option<Self> {
        fn key(name: &str) -> String {
            name.chars()
                .filter(|ch| !matches!(ch, '-' | '_' | ' '))
                .flat_map(char::to_lowercase)
                .collect()
        }
        let wanted = key(name);
        Self::ALL.into_iter().find(|encoding| {
            key(encoding.label()) == wanted
                || encoding.aliases().iter().any(|alias| key(alias) == wanted)
        })
    }
}

/// The character settings of one channel of a server: a side that is set
/// differs from the server's, the others follow it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelCharset {
    pub channel: String,
    /// Used for the text of messages received in the channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode: Option<TextEncoding>,
    /// Used for the text of messages sent to the channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encode: Option<TextEncoding>,
    /// Numeric character references for the text sent to the channel
    /// (#680). Added without a version change; files without it follow the
    /// server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_refs: Option<CharRefMode>,
}

impl ChannelCharset {
    /// Whether any setting differs from the server's.
    pub fn is_set(&self) -> bool {
        self.decode.is_some() || self.encode.is_some() || self.char_refs.is_some()
    }
}

/// Overrides kept per server. A settings file can hold more, but the extra
/// entries are dropped when it is read.
pub const MAX_CHANNEL_CHARSETS: usize = 256;
/// Channels noted per server as having a saved key (#643). A settings file
/// can hold more, but the extra entries are dropped when it is read.
pub const MAX_KEYED_CHANNELS: usize = 256;
/// The longest channel name an override is kept for, in bytes.
const MAX_CHARSET_CHANNEL_BYTES: usize = 200;

/// Standard font sizes in px: the logs, the input and the time use the
/// first, the channel tree and member list (one step below, #927) the second.
pub const DEFAULT_LOG_FONT_SIZE: u16 = 13;
pub const DEFAULT_LIST_FONT_SIZE: u16 = 12;

/// The font name and size of each of the six areas. An empty name is the
/// default font. Sizes are real px values in
/// [`MIN_FONT_SIZE`]..=[`MAX_FONT_SIZE`]; an older file's 0 (standard) reads
/// as the area's standard size.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontSet {
    #[serde(alias = "main_log_font")]
    pub channel_log_font: String,
    #[serde(alias = "sub_log_font")]
    pub combined_log_font: String,
    #[serde(alias = "member_font")]
    pub member_list_font: String,
    #[serde(alias = "channel_font")]
    pub channel_tree_font: String,
    pub input_font: String,
    pub time_font: String,
    pub channel_log_font_size: u16,
    pub combined_log_font_size: u16,
    pub member_list_font_size: u16,
    pub channel_tree_font_size: u16,
    pub input_font_size: u16,
    pub time_font_size: u16,
}

impl Default for FontSet {
    fn default() -> Self {
        Self {
            channel_log_font: String::new(),
            combined_log_font: String::new(),
            member_list_font: String::new(),
            channel_tree_font: String::new(),
            input_font: String::new(),
            time_font: String::new(),
            channel_log_font_size: DEFAULT_LOG_FONT_SIZE,
            combined_log_font_size: DEFAULT_LOG_FONT_SIZE,
            member_list_font_size: DEFAULT_LIST_FONT_SIZE,
            channel_tree_font_size: DEFAULT_LIST_FONT_SIZE,
            input_font_size: DEFAULT_LOG_FONT_SIZE,
            time_font_size: DEFAULT_LOG_FONT_SIZE,
        }
    }
}

impl FontSet {
    /// Replaces an unset (0) size by the area's standard one and clamps the
    /// rest into the allowed range.
    fn clamp_sizes(&mut self) {
        let standard = Self::default();
        for (size, standard) in [
            (
                &mut self.channel_log_font_size,
                standard.channel_log_font_size,
            ),
            (
                &mut self.combined_log_font_size,
                standard.combined_log_font_size,
            ),
            (
                &mut self.member_list_font_size,
                standard.member_list_font_size,
            ),
            (
                &mut self.channel_tree_font_size,
                standard.channel_tree_font_size,
            ),
            (&mut self.input_font_size, standard.input_font_size),
            (&mut self.time_font_size, standard.time_font_size),
        ] {
            *size = if *size == 0 {
                standard
            } else {
                clamp_font_size(*size)
            };
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    #[serde(alias = "background")]
    pub member_list_background: String,
    /// Channel tree background. Added after version 15 without a version
    /// change; files without it read as the default.
    pub channel_tree_background: String,
    #[serde(alias = "main_log_background")]
    pub channel_log_background: String,
    #[serde(alias = "main_log_alternate")]
    pub channel_log_alternate: String,
    pub channel_event_color: String,
    /// Text of NOTICE messages in the logs. Added after version 15 without a
    /// version change; files without it read as the default.
    pub notice_color: String,
    /// Mentions and keywords in logs, and channels where they arrived.
    pub highlight_color: String,
    #[serde(alias = "sub_log_background")]
    pub combined_log_background: String,
    #[serde(alias = "sub_log_alternate")]
    pub combined_log_alternate: String,
    /// Background of the hover popups in the logs, shared by the full URL of
    /// a shortened one and the original of a decoded character reference
    /// (the `url_tooltip_` keys predate the second). Added after version 15
    /// without a version change; files without it read as the default.
    pub url_tooltip_color: String,
    /// Link text color in those popups. Added after version 15 without a
    /// version change; files without it read as the default.
    pub url_tooltip_link_color: String,
    /// Plain text color in those popups. Added after version 15 without a
    /// version change; its absence marks a file that still has the former
    /// light popup defaults (see `migrate_hover_popup_defaults`).
    pub url_tooltip_text_color: String,
    /// How opaque the popup background is, in percent
    /// (`MIN_URL_TOOLTIP_OPACITY` to 100); the text and buttons stay opaque.
    /// Added after version 15 without a version change.
    pub url_tooltip_opacity: u8,
    /// Text and underline of URLs in the channel logs. Added after version 15
    /// without a version change; files without it read as the default.
    pub link_color: String,
    /// Background behind URLs in the channel logs. Empty means automatic: none
    /// for plain URLs, a faint tint of the link color for shortened ones.
    /// Added after version 15 without a version change.
    pub link_background: String,
    /// How opaque each pane's background is, in percent
    /// (`MIN_PANE_OPACITY` to 100), applied to its background color and its
    /// alternate row color alike; below 100 the window is transparent and
    /// the desktop shows through. The text and buttons stay opaque. One
    /// value per pane for both themes. Added after version 15 without a
    /// version change; files without them read as 100.
    pub member_list_opacity: u8,
    pub channel_tree_opacity: u8,
    pub channel_log_opacity: u8,
    pub combined_log_opacity: u8,
    /// Blur what the desktop shows through the see-through panes (#1018).
    /// The platform blurs the whole window with a strength of its own, so
    /// this is one switch, not one per pane; it takes effect only while a
    /// pane is below 100 % and the platform can blur. Off by default and for
    /// files without it. Added after version 15 without a version change.
    pub background_blur: bool,
    /// Strength of that blur as a blur radius (`MIN_BACKGROUND_BLUR_RADIUS`
    /// to `MAX_BACKGROUND_BLUR_RADIUS`), used only where the platform lets
    /// the app choose it (macOS). Kept while the blur is off.
    pub background_blur_radius: u8,
    pub alternate_rows: bool,
    /// Inline thumbnails of direct image links in the channel log
    /// (version 14). Off by default, also for settings saved before it existed.
    pub image_previews: bool,
    /// Show long URLs in the channel log in a short form; the text, links
    /// and copies keep the full URL. Added after version 15 without a version
    /// change; files without it read as off.
    pub compact_urls: bool,
    /// Draw HTML numeric character references (`&#x1F352;`, `&#127826;`) in
    /// received text as the characters they name; the stored text is not
    /// changed. Added after version 15 without a version change; on by
    /// default (#523), so files without it read as on while an explicit
    /// `false` stays off.
    pub decode_char_refs: bool,
    /// Reiwa mode, a channel log layout: the avatar spans two lines, the
    /// first line holds the nickname and time and the second the message,
    /// instead of the default `time | avatar | nick: message` flow. Read
    /// from the former `header_line_messages` too; the older
    /// `wrap_long_nicknames` is ignored. Added after version 15 without a
    /// version change; files without it read as off.
    #[serde(alias = "header_line_messages")]
    pub reiwa_mode: bool,
    /// The fonts and their sizes of the six areas. They serve both themes
    /// unless `split_fonts` is on; the names are the same keys as before the
    /// fonts were split (flattened).
    #[serde(flatten)]
    pub fonts: FontSet,
    /// Use the fonts of `light_fonts` and `dark_fonts` for the light and dark
    /// theme instead of the shared `fonts`. Added after version 15 without a
    /// version change; files without it read as off.
    pub split_fonts: bool,
    /// The fonts of each theme while `split_fonts` is on. Kept when it is
    /// turned off, so turning it on again restores them; `None` until first
    /// switched on, when they start as a copy of the shared fonts.
    pub light_fonts: Option<FontSet>,
    pub dark_fonts: Option<FontSet>,
    /// Line heights of the channel log and the combined log as a percentage
    /// of the font size (#953). Added after version 15 without a version
    /// change; files without them read as [`DEFAULT_LINE_HEIGHT_PERCENT`].
    /// Clamped to [`MIN_LINE_HEIGHT_PERCENT`]..=[`MAX_LINE_HEIGHT_PERCENT`]
    /// on load.
    pub channel_log_line_height: u16,
    pub combined_log_line_height: u16,
    /// Pane colors used while the dark theme is active; the flat fields above
    /// are the light theme's.
    pub dark: DarkColors,
    /// Standard wallpapers of the four areas while the light theme is active
    /// (#962); the dark theme's are in `dark`. Added after version 15
    /// without a version change; files without it read as none.
    /// With `split_wallpapers` on these are the light theme's own; otherwise
    /// they are kept for the next time it is turned on (#990).
    pub wallpapers: RegionWallpapers,
    /// Whether the light and dark theme have wallpapers of their own
    /// (`wallpapers`, `dark.wallpapers`) instead of the `shared_wallpapers`
    /// (#990). Unset until chosen: read as shared, except that settings from
    /// before it whose two sides differ read as separate, and ones whose two
    /// sides are the same picture start the shared ones from it
    /// (`Appearance::clean_themes`). Added after version 15 without a
    /// version change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_wallpapers: Option<bool>,
    /// The standard wallpapers both themes use while `split_wallpapers` is
    /// off. Kept when it is turned on.
    pub shared_wallpapers: RegionWallpapers,
    /// Whether the light side's separate wallpapers were set while separate
    /// (or by settings that already had them). A side that was not follows
    /// the shared set whenever separate is turned on; one that was is kept
    /// as it is, empty included ("no wallpaper") (#990).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub light_wallpapers_own: bool,
    /// The same for the dark side.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dark_wallpapers_own: bool,
    /// Set for settings that moved to separate wallpapers before the shared
    /// set was ever used: the shared set has not been started yet, so
    /// switching to shared fills it once from the theme shown (#990).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shared_wallpapers_unset: bool,
    /// The theme the light values came from (#962); unset is the built-in
    /// default.
    pub origin: ThemeOrigin,
    /// Colors the user saved to pick again, as `#RRGGBB` in the order added.
    /// At most [`MAX_SAVED_COLORS`], without repeats. Added after version 15
    /// without a version change; files without it read as empty.
    pub saved_colors: Vec<String>,
    /// Per-channel looks of the channel log (#928), keyed by server profile
    /// and channel.
    pub channel_looks: Vec<ChannelLook>,
}

/// Colors the palette holds.
pub const MAX_SAVED_COLORS: usize = 24;

/// Defaults of the hover popups: a dark popup in both themes.
const HOVER_POPUP_COLOR: &str = "#1B1D20";
const HOVER_POPUP_LINK_COLOR: &str = "#78AAFF";
const HOVER_POPUP_TEXT_COLOR: &str = "#E3E6EA";

/// Opacity of the hover popup background, in percent (the transparency is
/// 100 minus it). The minimum allows 80% transparency; below it the text
/// would be hard to read.
pub const MIN_URL_TOOLTIP_OPACITY: u8 = 20;
pub const DEFAULT_URL_TOOLTIP_OPACITY: u8 = 80;
/// Least opacity of a pane background, in percent; below it the text would
/// be hard to read.
pub const MIN_PANE_OPACITY: u8 = 10;

/// Range and default of the background blur radius (#1018). A radius of 20
/// was still too strong on macOS 27.2, so the default is lower.
pub const MIN_BACKGROUND_BLUR_RADIUS: u8 = 1;
pub const MAX_BACKGROUND_BLUR_RADIUS: u8 = 80;
pub const DEFAULT_BACKGROUND_BLUR_RADIUS: u8 = 6;

/// Range of a pane font size in px. 0 means "standard size" and is kept as
/// is; any other value is clamped into the range on load and on use.
pub const MIN_FONT_SIZE: u16 = 8;
pub const MAX_FONT_SIZE: u16 = 40;

/// Clamps a saved pane font size; 0 (standard) stays 0.
pub fn clamp_font_size(size: u16) -> u16 {
    if size == 0 {
        0
    } else {
        size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
    }
}

/// Range of a log line height in percent of the font size. Below 100 % the
/// glyphs of a font could be clipped.
pub const MIN_LINE_HEIGHT_PERCENT: u16 = 100;
pub const MAX_LINE_HEIGHT_PERCENT: u16 = 200;
/// GPUI's default line height is the golden ratio (1.618) of the font size;
/// this is the default the settings start with and reset to.
pub const DEFAULT_LINE_HEIGHT_PERCENT: u16 = 162;

/// Clamps a saved line height percentage.
pub fn clamp_line_height_percent(percent: u16) -> u16 {
    percent.clamp(MIN_LINE_HEIGHT_PERCENT, MAX_LINE_HEIGHT_PERCENT)
}

/// Looks of one channel's log that differ from the global appearance (#928).
/// A field left unset follows the global settings. Added after version 15
/// without a version change; files without any read as no overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelLook {
    /// The server profile's id.
    pub server: String,
    pub channel: String,
    /// Font size in px; 0 follows the pane's size.
    #[serde(skip_serializing_if = "is_zero")]
    pub font_size: u16,
    /// `#RRGGBB` for both themes, like the next two.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Path of an image file drawn behind the log.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallpaper: Option<String>,
    /// Blur strength in tenths of a sigma in px (0 to
    /// [`MAX_WALLPAPER_BLUR`] = 3.0, 0 is none); unset is
    /// [`DEFAULT_WALLPAPER_BLUR`]. Stored as `wallpaper_blur_tenths`, so an
    /// earlier build's whole-pixel `wallpaper_blur` is not misread.
    #[serde(
        rename = "wallpaper_blur_tenths",
        skip_serializing_if = "Option::is_none"
    )]
    pub wallpaper_blur: Option<u8>,
    /// Brightness of the wallpaper (-100 to 100) in the light and in the dark
    /// theme; unset follows the standard wallpaper, or
    /// [`default_wallpaper_brightness`] without one. Each theme has its own,
    /// so one picture can be toned for both (#1047).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallpaper_brightness_light: Option<i8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallpaper_brightness_dark: Option<i8>,
    /// Saturation of the wallpaper in percent (0 to
    /// [`MAX_WALLPAPER_SATURATION`]) in the light and in the dark theme;
    /// unset follows the standard wallpaper, or
    /// [`default_wallpaper_saturation`] without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallpaper_saturation_light: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallpaper_saturation_dark: Option<u8>,
    /// Opacity of the background color laid over the wallpaper, in percent
    /// (0 to 100; 100 hides the picture); unset is
    /// [`default_background_opacity`]. Only a wallpaper makes it visible.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_opacity: Option<u8>,
    /// Show no wallpaper in this channel even where the standard has one
    /// (#962). With neither this nor a path, the channel inherits the
    /// standard wallpaper. Files without it read as inheriting.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_wallpaper: bool,
    /// How the wallpaper fits the log; unset is [`WallpaperFit::default`].
    /// A name this version does not know reads as unset.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_fit"
    )]
    pub wallpaper_fit: Option<WallpaperFit>,
}

/// How a channel's wallpaper is fitted to its log (#950).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperFit {
    /// Stretched to the log's shape, ignoring the picture's proportions.
    Stretch,
    /// Proportions kept, the log covered, the overflow cut off.
    #[default]
    Cover,
    /// Proportions kept, the whole picture shown, the rest background.
    Contain,
    /// Kept at its (filtered) size in the middle.
    Center,
}

pub(crate) fn lenient_fit<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<WallpaperFit>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

fn is_zero(value: &u16) -> bool {
    *value == 0
}

/// Overrides of the log looks kept in all. A settings file can hold more, but
/// the extra entries are dropped when it is read.
pub const MAX_CHANNEL_LOOKS: usize = 256;
/// The longest wallpaper path kept, in bytes.
pub const MAX_WALLPAPER_PATH_BYTES: usize = 1024;
/// The largest blur strength, in tenths of a px of sigma (3.0).
pub const MAX_WALLPAPER_BLUR: u8 = 30;
/// No blur unless set (the maintainer found even #950's first 3 too strong).
pub const DEFAULT_WALLPAPER_BLUR: u8 = 0;
/// The range of a wallpaper's brightness (#1047): -100 is black, 0 leaves the
/// picture and +100 is white.
pub const MAX_WALLPAPER_BRIGHTNESS: i8 = 100;
/// The range of a wallpaper's saturation in percent: 0 is gray, 100 leaves
/// the picture.
pub const MAX_WALLPAPER_SATURATION: u8 = 200;
/// Unset saturation: 80 in the dark theme and 110 in the light one (a feel,
/// not a computed value; D092).
pub fn default_wallpaper_saturation(dark: bool) -> u8 {
    if dark { 80 } else { 110 }
}

/// Unset brightness: toward black in the dark theme and toward white in the
/// light one, the side away from the text color, so the text stays readable
/// over the worst pixel at the default opacity.
pub fn default_wallpaper_brightness(dark: bool) -> i8 {
    if dark { -40 } else { 40 }
}

/// A brightness read from a file, capped to the range.
pub fn clamp_wallpaper_brightness(brightness: i8) -> i8 {
    brightness.clamp(-MAX_WALLPAPER_BRIGHTNESS, MAX_WALLPAPER_BRIGHTNESS)
}
/// The share of the background color over a wallpaper unless set: 50 % in the
/// dark theme and 70 in the light one. The UI
/// shows `100 - value` ("strength"), so 30 % in the light theme.
pub fn default_background_opacity(dark: bool) -> u8 {
    if dark { 50 } else { 70 }
}

impl ChannelLook {
    /// The brightness set for the theme `dark`, if any.
    pub fn wallpaper_brightness(&self, dark: bool) -> Option<i8> {
        if dark {
            self.wallpaper_brightness_dark
        } else {
            self.wallpaper_brightness_light
        }
    }

    /// The saturation set for the theme `dark`, if any.
    pub fn wallpaper_saturation(&self, dark: bool) -> Option<u8> {
        if dark {
            self.wallpaper_saturation_dark
        } else {
            self.wallpaper_saturation_light
        }
    }

    /// Whether any field differs from the global appearance.
    pub fn is_set(&self) -> bool {
        self.font_size != 0
            || self.background.is_some()
            || self.alternate.is_some()
            || self.text.is_some()
            || self.wallpaper.is_some()
            || self.wallpaper_blur.is_some()
            || self.wallpaper_brightness_light.is_some()
            || self.wallpaper_brightness_dark.is_some()
            || self.wallpaper_saturation_light.is_some()
            || self.wallpaper_saturation_dark.is_some()
            || self.background_opacity.is_some()
            || self.wallpaper_fit.is_some()
            || self.no_wallpaper
    }

    /// Makes every field usable: a size is clamped, a percentage capped, and
    /// a color that is not `#RRGGBB` or a path that is empty or too long is
    /// unset.
    fn clean(&mut self) {
        self.font_size = clamp_font_size(self.font_size);
        for color in [&mut self.background, &mut self.alternate, &mut self.text] {
            if color.as_deref().is_some_and(|c| color_value(c).is_none()) {
                *color = None;
            }
        }
        if self
            .wallpaper
            .as_deref()
            .is_some_and(|p| p.trim().is_empty() || p.len() > MAX_WALLPAPER_PATH_BYTES)
        {
            self.wallpaper = None;
        }
        self.wallpaper_blur = self.wallpaper_blur.map(|b| b.min(MAX_WALLPAPER_BLUR));
        for brightness in [
            &mut self.wallpaper_brightness_light,
            &mut self.wallpaper_brightness_dark,
        ] {
            *brightness = brightness.map(clamp_wallpaper_brightness);
        }
        for saturation in [
            &mut self.wallpaper_saturation_light,
            &mut self.wallpaper_saturation_dark,
        ] {
            *saturation = saturation.map(|s| s.min(MAX_WALLPAPER_SATURATION));
        }
        self.background_opacity = self.background_opacity.map(|p| p.min(100));
        // "No wallpaper" and a wallpaper path exclude each other.
        if self.no_wallpaper {
            self.wallpaper = None;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DarkColors {
    pub member_list_background: String,
    /// Added after version 15 without a version change; files without it
    /// read as the default.
    pub channel_tree_background: String,
    #[serde(alias = "main_log_background")]
    pub channel_log_background: String,
    #[serde(alias = "main_log_alternate")]
    pub channel_log_alternate: String,
    pub channel_event_color: String,
    pub notice_color: String,
    pub highlight_color: String,
    #[serde(alias = "sub_log_background")]
    pub combined_log_background: String,
    #[serde(alias = "sub_log_alternate")]
    pub combined_log_alternate: String,
    pub url_tooltip_color: String,
    pub link_color: String,
    pub link_background: String,
    pub url_tooltip_link_color: String,
    pub url_tooltip_text_color: String,
    /// Standard wallpapers of the four areas of the dark theme while
    /// `Appearance::split_wallpapers` is on (#962, #990). Added after
    /// version 15 without a version change.
    pub wallpapers: RegionWallpapers,
    /// The theme the dark values came from (#962).
    pub origin: ThemeOrigin,
}

impl Default for DarkColors {
    fn default() -> Self {
        Self {
            member_list_background: "#1F2124".into(),
            channel_tree_background: "#1D2630".into(),
            channel_log_background: "#1F2124".into(),
            channel_log_alternate: "#272B31".into(),
            channel_event_color: "#6CC46C".into(),
            notice_color: "#8C949C".into(),
            highlight_color: "#EFA0BE".into(),
            combined_log_background: "#24272B".into(),
            combined_log_alternate: "#2C3036".into(),
            url_tooltip_color: HOVER_POPUP_COLOR.into(),
            link_color: "#78AAFF".into(),
            link_background: String::new(),
            url_tooltip_link_color: HOVER_POPUP_LINK_COLOR.into(),
            url_tooltip_text_color: HOVER_POPUP_TEXT_COLOR.into(),
            wallpapers: RegionWallpapers::default(),
            origin: ThemeOrigin::default(),
        }
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            member_list_background: "#FFFFFF".into(),
            channel_tree_background: "#EAF3FF".into(),
            channel_log_background: "#FFFFFF".into(),
            channel_log_alternate: "#F2F5FF".into(),
            channel_event_color: "#007D00".into(),
            notice_color: "#7A838C".into(),
            highlight_color: "#D46A8E".into(),
            combined_log_background: "#F9FAFB".into(),
            combined_log_alternate: "#F2F5FF".into(),
            url_tooltip_color: HOVER_POPUP_COLOR.into(),
            url_tooltip_link_color: HOVER_POPUP_LINK_COLOR.into(),
            url_tooltip_text_color: HOVER_POPUP_TEXT_COLOR.into(),
            url_tooltip_opacity: DEFAULT_URL_TOOLTIP_OPACITY,
            link_color: "#0645AD".into(),
            link_background: String::new(),
            member_list_opacity: 100,
            channel_tree_opacity: 100,
            channel_log_opacity: 100,
            combined_log_opacity: 100,
            background_blur: false,
            background_blur_radius: DEFAULT_BACKGROUND_BLUR_RADIUS,
            alternate_rows: false,
            image_previews: false,
            compact_urls: false,
            decode_char_refs: true,
            reiwa_mode: false,
            fonts: FontSet::default(),
            split_fonts: false,
            light_fonts: None,
            dark_fonts: None,
            channel_log_line_height: DEFAULT_LINE_HEIGHT_PERCENT,
            combined_log_line_height: DEFAULT_LINE_HEIGHT_PERCENT,
            dark: DarkColors::default(),
            wallpapers: RegionWallpapers::default(),
            split_wallpapers: None,
            shared_wallpapers: RegionWallpapers::default(),
            light_wallpapers_own: false,
            dark_wallpapers_own: false,
            shared_wallpapers_unset: false,
            origin: ThemeOrigin::default(),
            saved_colors: Vec::new(),
            channel_looks: Vec::new(),
        }
    }
}

impl Appearance {
    /// The fonts in use for the light or dark theme.
    pub fn fonts(&self, dark: bool) -> &FontSet {
        let own = if !self.split_fonts {
            None
        } else if dark {
            self.dark_fonts.as_ref()
        } else {
            self.light_fonts.as_ref()
        };
        own.unwrap_or(&self.fonts)
    }

    /// The fonts to edit for the light or dark theme: the shared ones, or
    /// that theme's own while `split_fonts` is on.
    pub fn fonts_mut(&mut self, dark: bool) -> &mut FontSet {
        if !self.split_fonts {
            return &mut self.fonts;
        }
        let shared = &self.fonts;
        let own = if dark {
            &mut self.dark_fonts
        } else {
            &mut self.light_fonts
        };
        own.get_or_insert_with(|| shared.clone())
    }

    /// Turns the separate light and dark fonts on or off. The first time on,
    /// both start as the shared fonts; turning off keeps them for later.
    pub fn set_split_fonts(&mut self, on: bool) {
        if on {
            let shared = self.fonts.clone();
            self.light_fonts.get_or_insert_with(|| shared.clone());
            self.dark_fonts.get_or_insert(shared);
        }
        self.split_fonts = on;
    }

    /// The look kept for `channel` of server profile `server`; `same` tells
    /// whether two channel names are the same (the network's case mapping).
    pub fn channel_look(
        &self,
        server: &str,
        channel: &str,
        same: impl Fn(&str, &str) -> bool,
    ) -> Option<&ChannelLook> {
        self.channel_looks
            .iter()
            .find(|look| look.server == server && same(&look.channel, channel))
    }

    /// Replaces the look of `look.channel`; one with nothing set removes the
    /// entry. Fails when there is no room for one more.
    pub fn set_channel_look(
        &mut self,
        mut look: ChannelLook,
        same: impl Fn(&str, &str) -> bool,
    ) -> Result<(), String> {
        if !valid_charset_channel(&look.channel) {
            return Err("Invalid channel name.".to_owned());
        }
        look.clean();
        let at = self
            .channel_looks
            .iter()
            .position(|old| old.server == look.server && same(&old.channel, &look.channel));
        match (at, look.is_set()) {
            (Some(at), true) => self.channel_looks[at] = look,
            (Some(at), false) => {
                self.channel_looks.remove(at);
            }
            (None, true) if self.channel_looks.len() >= MAX_CHANNEL_LOOKS => {
                return Err(format!(
                    "At most {MAX_CHANNEL_LOOKS} channels can have their own look."
                ));
            }
            (None, true) => self.channel_looks.push(look),
            (None, false) => {}
        }
        Ok(())
    }

    /// Drops looks that cannot be used, and any beyond the limit, so a
    /// hand-edited file cannot keep the settings from loading.
    fn clean_channel_looks(&mut self) {
        self.channel_looks
            .retain(|look| !look.server.is_empty() && valid_charset_channel(&look.channel));
        for look in &mut self.channel_looks {
            look.clean();
        }
        self.channel_looks.retain(ChannelLook::is_set);
        self.channel_looks.truncate(MAX_CHANNEL_LOOKS);
    }

    /// Saves `color` (`#RRGGBB`, any case) to the palette. A color already
    /// saved is not added again.
    pub fn save_color(&mut self, color: &str) -> Result<(), String> {
        let color = color.trim().to_ascii_uppercase();
        if color_value(&color).is_none() {
            return Err("Palette color must be #RRGGBB.".into());
        }
        if self.saved_colors.contains(&color) {
            return Ok(());
        }
        if self.saved_colors.len() >= MAX_SAVED_COLORS {
            return Err(format!(
                "The palette holds at most {MAX_SAVED_COLORS} colors."
            ));
        }
        self.saved_colors.push(color);
        Ok(())
    }

    pub fn remove_saved_color(&mut self, color: &str) {
        self.saved_colors
            .retain(|saved| !saved.eq_ignore_ascii_case(color.trim()));
    }

    /// Drops palette entries that are not colors or repeat, and any beyond
    /// the limit, so a hand-edited file cannot keep the settings from loading.
    fn clean_palette(&mut self) {
        let mut kept: Vec<String> = Vec::new();
        for color in &self.saved_colors {
            let color = color.trim().to_ascii_uppercase();
            if color_value(&color).is_some() && !kept.contains(&color) {
                kept.push(color);
            }
        }
        kept.truncate(MAX_SAVED_COLORS);
        self.saved_colors = kept;
    }

    /// Makes every pane font size usable: an unset (0) one becomes the area's
    /// standard size and the rest is clamped, so a hand-edited file cannot ask
    /// for an unusable one.
    fn clamp_font_sizes(&mut self) {
        self.fonts.clamp_sizes();
        for set in [&mut self.light_fonts, &mut self.dark_fonts]
            .into_iter()
            .flatten()
        {
            set.clamp_sizes();
        }
        self.channel_log_line_height = clamp_line_height_percent(self.channel_log_line_height);
        self.combined_log_line_height = clamp_line_height_percent(self.combined_log_line_height);
    }

    pub fn validate(&self) -> Result<(), String> {
        for (label, value) in [
            ("Member list", &self.member_list_background),
            ("Channel tree", &self.channel_tree_background),
            ("Channel log", &self.channel_log_background),
            ("Channel log alternate", &self.channel_log_alternate),
            ("System message", &self.channel_event_color),
            ("Notice", &self.notice_color),
            ("Highlight", &self.highlight_color),
            ("Combined log", &self.combined_log_background),
            ("Combined log alternate", &self.combined_log_alternate),
            ("URL tooltip", &self.url_tooltip_color),
            ("Dark URL tooltip", &self.dark.url_tooltip_color),
            ("Link", &self.link_color),
            ("Dark link", &self.dark.link_color),
            ("URL tooltip link", &self.url_tooltip_link_color),
            ("Dark URL tooltip link", &self.dark.url_tooltip_link_color),
            ("URL tooltip text", &self.url_tooltip_text_color),
            ("Dark URL tooltip text", &self.dark.url_tooltip_text_color),
            ("Dark member list", &self.dark.member_list_background),
            ("Dark channel tree", &self.dark.channel_tree_background),
            ("Dark channel log", &self.dark.channel_log_background),
            (
                "Dark channel log alternate",
                &self.dark.channel_log_alternate,
            ),
            ("Dark system message", &self.dark.channel_event_color),
            ("Dark notice", &self.dark.notice_color),
            ("Dark highlight", &self.dark.highlight_color),
            ("Dark combined log", &self.dark.combined_log_background),
            (
                "Dark combined log alternate",
                &self.dark.combined_log_alternate,
            ),
        ] {
            if color_value(value).is_none() {
                return Err(format!("{label} color must be #RRGGBB."));
            }
        }
        for (label, value) in [
            ("Link background", &self.link_background),
            ("Dark link background", &self.dark.link_background),
        ] {
            if !value.is_empty() && color_value(value).is_none() {
                return Err(format!("{label} color must be #RRGGBB or empty."));
            }
        }
        if !(MIN_URL_TOOLTIP_OPACITY..=100).contains(&self.url_tooltip_opacity) {
            return Err(format!(
                "URL tooltip opacity must be {MIN_URL_TOOLTIP_OPACITY} to 100."
            ));
        }
        if !(MIN_BACKGROUND_BLUR_RADIUS..=MAX_BACKGROUND_BLUR_RADIUS)
            .contains(&self.background_blur_radius)
        {
            return Err(format!(
                "Background blur radius must be {MIN_BACKGROUND_BLUR_RADIUS} to {MAX_BACKGROUND_BLUR_RADIUS}."
            ));
        }
        for (label, percent) in [
            ("Channel log", self.channel_log_opacity),
            ("Combined log", self.combined_log_opacity),
            ("Member list", self.member_list_opacity),
            ("Channel tree", self.channel_tree_opacity),
        ] {
            if !(MIN_PANE_OPACITY..=100).contains(&percent) {
                return Err(format!(
                    "{label} opacity must be {MIN_PANE_OPACITY} to 100."
                ));
            }
        }
        Ok(())
    }

    /// Whether any pane background is see-through, so the window must be
    /// transparent for the desktop to show.
    pub fn has_translucent_pane(&self) -> bool {
        [
            self.member_list_opacity,
            self.channel_tree_opacity,
            self.channel_log_opacity,
            self.combined_log_opacity,
        ]
        .iter()
        .any(|&percent| percent < 100)
    }
}

pub fn color_value(value: &str) -> Option<u32> {
    let hex = value.strip_prefix('#')?;
    (hex.len() == 6)
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerProfile {
    pub id: String,
    pub host: String,
    pub port: u16,
    pub use_tls: bool,
    #[serde(default = "default_verify_tls_certificates")]
    pub verify_tls_certificates: bool,
    pub encoding: TextEncoding,
    /// Send the characters ISO-2022-JP cannot hold in a message as decimal
    /// numeric character references (`&#128512;`) instead of refusing the
    /// message (#522). `Auto` does so only while the text is sent in
    /// ISO-2022-JP. Added without a version change as the boolean
    /// `iso2022jp_char_refs`, which still reads (`true` as `Auto`, `false`
    /// as `Off`); files without either read as `Auto`.
    #[serde(
        default,
        alias = "iso2022jp_char_refs",
        deserialize_with = "char_refs_or_legacy"
    )]
    pub char_refs: CharRefMode,
    /// Keep this profile's server and SASL passwords in the credential store.
    #[serde(default)]
    pub remember_passwords: bool,
    /// The credential store holds this profile's server password. Only a
    /// note for the settings window, so it can show the state without
    /// reading the store (which can ask the user for permission); the store
    /// decides when connecting, and the note is corrected then.
    #[serde(default)]
    pub server_saved: bool,
    /// Same for the SASL password.
    #[serde(default)]
    pub sasl_saved: bool,
    /// Same for the SASL private key (ECDSA-NIST256P-CHALLENGE): the store
    /// holds one. Only a note; the key itself is never in the file.
    #[serde(default)]
    pub sasl_key_saved: bool,
    /// Send the server password even without TLS, after the user accepted a
    /// warning; for bouncers such as ZNC on a trusted network.
    #[serde(default)]
    pub allow_plaintext_pass: bool,
    /// Identity and channels belong to each server (version 13); versions
    /// 11–12 kept one application-wide set, which migration gives only to the
    /// server it was used with.
    #[serde(default)]
    pub nickname: String,
    /// IRC `USER` username (ident); independent of the nickname.
    #[serde(default)]
    pub username: String,
    /// IRC real name (GECOS) sent in `USER` and by IRCv3 `SETNAME`; empty
    /// means the built-in default. Added without a version change; files
    /// without it read as empty.
    #[serde(default)]
    pub realname: String,
    /// `QUIT` reason sent on a normal disconnect; empty means the built-in
    /// default. Added without a version change; files without it read as empty.
    #[serde(default)]
    pub quit_message: String,
    /// `QUIT` reason sent just before the machine sleeps; empty means
    /// `quit_message`. Added without a version change; files without it read
    /// as empty.
    #[serde(default)]
    pub sleep_quit_message: String,
    /// `PART` reason for a `PART` that names none; empty means no reason.
    /// Independent of `quit_message`. Added without a version change; files
    /// without it read as empty.
    #[serde(default)]
    pub part_message: String,
    /// Short name shown for this server in the combined log; empty means the
    /// first word of the host. Added without a version change; files without
    /// it read as empty.
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub channels: String,
    #[serde(default)]
    pub sasl_enabled: bool,
    /// Used while `sasl_enabled`; the SASL password and its saved note are
    /// shared by every mechanism. Added without a version change.
    #[serde(default)]
    pub sasl_mechanism: SaslMechanism,
    /// SASL account name; independent of both nickname and username.
    #[serde(default)]
    pub sasl_username: String,
    #[serde(default)]
    pub connect_on_startup: bool,
    /// Show small user avatars beside channel-log messages and in the member
    /// list of this server, with client-drawn defaults for users without
    /// one (D023). Independent per server and of `image_previews`; there is
    /// no application-wide switch. Added after version 15 without a version
    /// change; files without it read as off. A file that still has the old
    /// `appearance.user_avatars` gets its value copied here on load.
    #[serde(default)]
    pub user_avatars: bool,
    /// After an unexpected disconnect, rejoin a channel where we were an
    /// operator before, found us alone and without operator status, to get
    /// operator status back (#444). Parting an empty channel resets it; the
    /// topic and the common flags are restored. On by default; added
    /// without a version change, so files without it read as on.
    #[serde(default = "default_regain_ops")]
    pub regain_ops: bool,
    /// What to do when the nickname is in use at registration (#1072).
    #[serde(default)]
    pub nick_collision: NickCollision,
    /// Space-separated nicknames for `NickCollision::Alternates`. Added
    /// without a version change; files without it read as empty.
    #[serde(default)]
    pub alt_nicks: String,
    /// Opt-in IRCv3 features for this server (version 15), off by default.
    #[serde(default)]
    pub ircv3: Ircv3Preferences,
    /// Draft URL of our own avatar for this server's experimental metadata
    /// (D023). Saving it publishes nothing: only the IRCv3 tab's explicit
    /// Publish sends it, on a connected server. Added without a version
    /// change; files without it read as empty.
    #[serde(default)]
    pub avatar_url: String,
    /// The avatar URL we share with other clients through CTCP AVATAR
    /// (`ircv3.peer_avatars`), empty when nothing is shared. It is set only
    /// by an explicit "Share with Peers", never from the draft above, and
    /// cleared when peer avatars are turned off. Added without a version
    /// change; files without it read as empty.
    #[serde(default)]
    pub peer_avatar_url: String,
    /// The FILEHOST mode, manual endpoint and approval (#1395). The
    /// credentials are in the store, under `filehost_basic_key` and
    /// `filehost_bearer_key`.
    #[serde(default)]
    pub filehost: FileHostSettings,
    /// Channels whose text uses another encoding than `encoding` or its own
    /// numeric character reference mode, set with `/charset` or in the
    /// channel settings (#680). A setting that is not set follows the
    /// server's. Added without a version change; files without it read as
    /// empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channel_charsets: Vec<ChannelCharset>,
    /// Channels whose key is noted as saved in the credential store (#643).
    /// Only a note: the store is read for these channels alone, so a server
    /// without a saved key never touches it (which can ask the user for a
    /// permission). The store decides when connecting, and the note is
    /// corrected then. `None` is a file from before the note existed: the
    /// first connection reads every auto-join channel once and writes down
    /// what it finds. Added without a version change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyed_channels: Option<Vec<String>>,
    /// Keys saved while the first scan (`keyed_channels` `None`) was still
    /// pending, for channels the scan does not read (not an enabled
    /// auto-join channel). The scan reads them too and then folds them into
    /// `keyed_channels` (#997). Always empty once the scan is done. Added
    /// without a version change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub early_keyed_channels: Vec<String>,
}

/// An empty profile, for forms shown before any server exists.
impl Default for ServerProfile {
    fn default() -> Self {
        Self::new(String::new(), "")
    }
}

impl ServerProfile {
    fn new(id: String, host: &str) -> Self {
        Self {
            id,
            host: host.into(),
            port: 6667,
            use_tls: false,
            verify_tls_certificates: true,
            encoding: TextEncoding::Utf8,
            char_refs: CharRefMode::Auto,
            remember_passwords: false,
            server_saved: false,
            sasl_saved: false,
            sasl_key_saved: false,
            allow_plaintext_pass: false,
            nickname: String::new(),
            username: String::new(),
            realname: String::new(),
            quit_message: String::new(),
            sleep_quit_message: String::new(),
            part_message: String::new(),
            display_name: String::new(),
            channels: String::new(),
            sasl_enabled: false,
            sasl_mechanism: SaslMechanism::Plain,
            sasl_username: String::new(),
            connect_on_startup: false,
            user_avatars: false,
            regain_ops: true,
            nick_collision: NickCollision::default(),
            alt_nicks: String::new(),
            ircv3: Ircv3Preferences::default(),
            avatar_url: String::new(),
            peer_avatar_url: String::new(),
            filehost: FileHostSettings::default(),
            channel_charsets: Vec::new(),
            keyed_channels: Some(Vec::new()),
            early_keyed_channels: Vec::new(),
        }
    }

    /// The channels joined after registration, in order: the enabled
    /// auto-join entries.
    pub fn channels(&self) -> Vec<String> {
        self.auto_join_entries()
            .into_iter()
            .filter(|entry| entry.enabled)
            .map(|entry| entry.name)
            .collect()
    }

    /// Every auto-join entry in the configured order, disabled ones included.
    pub fn auto_join_entries(&self) -> Vec<AutoJoinEntry> {
        parse_auto_join(&self.channels)
    }

    pub fn set_auto_join_entries(&mut self, entries: &[AutoJoinEntry]) {
        self.channels = format_auto_join(entries);
    }

    /// The override kept for `channel`; `same` tells whether two names are
    /// the same channel (the network's case mapping).
    pub fn channel_charset(
        &self,
        channel: &str,
        same: impl Fn(&str, &str) -> bool,
    ) -> Option<&ChannelCharset> {
        self.channel_charsets
            .iter()
            .find(|entry| same(&entry.channel, channel))
    }

    /// Replaces the override of `channel`; a setting left `None` follows the
    /// server's, and none at all removes the entry. Fails when there is no
    /// room for one more.
    pub fn set_channel_charset(
        &mut self,
        channel: &str,
        decode: Option<TextEncoding>,
        encode: Option<TextEncoding>,
        char_refs: Option<CharRefMode>,
        same: impl Fn(&str, &str) -> bool,
    ) -> Result<(), String> {
        if !valid_charset_channel(channel) {
            return Err("Invalid channel name.".to_owned());
        }
        let at = self
            .channel_charsets
            .iter()
            .position(|entry| same(&entry.channel, channel));
        match (
            at,
            decode.is_none() && encode.is_none() && char_refs.is_none(),
        ) {
            (Some(at), true) => {
                self.channel_charsets.remove(at);
            }
            (None, true) => {}
            (Some(at), false) => {
                let entry = &mut self.channel_charsets[at];
                entry.decode = decode;
                entry.encode = encode;
                entry.char_refs = char_refs;
            }
            (None, false) => {
                if self.channel_charsets.len() >= MAX_CHANNEL_CHARSETS {
                    return Err(format!(
                        "At most {MAX_CHANNEL_CHARSETS} channels can have their own character encoding."
                    ));
                }
                self.channel_charsets.push(ChannelCharset {
                    channel: channel.to_owned(),
                    decode,
                    encode,
                    char_refs,
                });
            }
        }
        Ok(())
    }

    /// Drops entries a settings file should not hold: no override, an
    /// unusable name, a repeated name or more than the limit.
    fn clean_channel_charsets(&mut self) {
        let mut seen = HashSet::new();
        self.channel_charsets.retain(|entry| {
            entry.is_set()
                && valid_charset_channel(&entry.channel)
                && seen.insert(entry.channel.to_ascii_lowercase())
        });
        self.channel_charsets.truncate(MAX_CHANNEL_CHARSETS);
    }

    /// Whether the server password is noted as saved. A profile of the old
    /// "remember passwords" choice counts as holding both.
    pub fn server_password_saved(&self) -> bool {
        self.server_saved || self.remember_passwords
    }

    pub fn sasl_password_saved(&self) -> bool {
        self.sasl_saved || self.remember_passwords
    }

    /// Notes that the server password was saved or removed.
    pub fn set_server_password_saved(&mut self, saved: bool) {
        self.fold_remember_passwords();
        self.server_saved = saved;
    }

    pub fn set_sasl_password_saved(&mut self, saved: bool) {
        self.fold_remember_passwords();
        self.sasl_saved = saved;
    }

    /// Moves the old choice into the two notes, so one can change alone.
    fn fold_remember_passwords(&mut self) {
        if self.remember_passwords {
            self.server_saved = true;
            self.sasl_saved = true;
            self.remember_passwords = false;
        }
    }

    /// The channels whose key is read from the credential store when
    /// connecting: the enabled auto-join channels noted as keyed, or all of
    /// them once for a file from before the note existed.
    pub fn channels_to_read_keys_for(&self) -> Vec<String> {
        let mut read: Vec<String> = self
            .channels()
            .into_iter()
            .filter(|channel| self.channel_key_noted(channel))
            .collect();
        // Keys saved during the pending scan are read by the scan too (#997).
        for channel in &self.early_keyed_channels {
            if !read.iter().any(|name| name.eq_ignore_ascii_case(channel)) {
                read.push(channel.clone());
            }
        }
        read
    }

    /// The store entries that may hold this profile's channel keys: the noted
    /// channels, or the enabled auto-join channels while the first scan is
    /// still pending (the set that scan reads).
    pub fn channel_key_secret_keys(&self) -> Vec<SecretKey> {
        let channels = match &self.keyed_channels {
            Some(noted) => noted.clone(),
            None => self.channels_to_read_keys_for(),
        };
        channels
            .iter()
            .map(|channel| SecretKey::channel_key(&self.id, channel))
            .collect()
    }

    /// Whether the first connection must still look for saved keys.
    pub fn channel_key_scan_pending(&self) -> bool {
        self.keyed_channels.is_none()
    }

    /// Whether the store is read for `channel`'s key: it is noted as keyed,
    /// or the first scan is still to come.
    pub fn channel_key_noted(&self, channel: &str) -> bool {
        match &self.keyed_channels {
            None => true,
            Some(noted) => noted.iter().any(|name| name.eq_ignore_ascii_case(channel)),
        }
    }

    /// Notes `channel` as keyed or not. False when nothing changed, when
    /// there is no room for one more. While the first scan is pending a note
    /// would hide the other saved keys from it, so a channel the scan does
    /// not read is kept apart in `early_keyed_channels` for the scan to read
    /// (#997).
    pub fn note_channel_key(&mut self, channel: &str, saved: bool) -> bool {
        let Some(noted) = &mut self.keyed_channels else {
            if self
                .channels()
                .iter()
                .any(|name| name.eq_ignore_ascii_case(channel))
            {
                return false;
            }
            let early = &mut self.early_keyed_channels;
            let at = early
                .iter()
                .position(|name| name.eq_ignore_ascii_case(channel));
            return match (at, saved) {
                (Some(at), false) => {
                    early.remove(at);
                    true
                }
                (None, true) if early.len() < MAX_KEYED_CHANNELS => {
                    early.push(channel.to_owned());
                    true
                }
                _ => false,
            };
        };
        let at = noted
            .iter()
            .position(|name| name.eq_ignore_ascii_case(channel));
        match (at, saved) {
            (Some(at), false) => {
                noted.remove(at);
                true
            }
            (None, true) if noted.len() < MAX_KEYED_CHANNELS => {
                noted.push(channel.to_owned());
                true
            }
            _ => false,
        }
    }

    /// Whether `host` names another server than this profile does. Spaces
    /// around it and letter case do not make it another one.
    pub fn host_differs(&self, host: &str) -> bool {
        self.host.trim().to_lowercase() != host.trim().to_lowercase()
    }

    /// The store entries that are sent to the server as they are, and so
    /// belong to its host: the server and SASL passwords and the channel
    /// keys (the SASL signing key is not one: only signatures leave).
    /// Every entry that may exist, so a deletion also covers a note that
    /// is out of date.
    pub fn host_bound_secret_keys(&self) -> Vec<SecretKey> {
        let mut keys = vec![self.server_password_key(), self.sasl_password_key()];
        keys.extend(self.channel_key_secret_keys());
        if self.keyed_channels.is_none() {
            // The first scan skips disabled channels, but a key may still
            // be stored for one.
            keys.extend(
                self.auto_join_entries()
                    .into_iter()
                    .filter(|entry| !entry.enabled)
                    .map(|entry| SecretKey::channel_key(&self.id, &entry.name)),
            );
        }
        keys
    }

    /// Whether the notes say that such an entry is saved. Not true for a
    /// profile whose first channel key scan is still pending: the notes do
    /// not tell yet.
    pub fn has_host_bound_secrets(&self) -> bool {
        self.server_password_saved()
            || self.sasl_password_saved()
            || self.keyed_channels.as_ref().is_some_and(|k| !k.is_empty())
            || !self.early_keyed_channels.is_empty()
    }

    /// Notes that the entries of [`Self::host_bound_secret_keys`] are gone.
    pub fn forget_host_bound_secrets(&mut self) {
        self.set_server_password_saved(false);
        self.set_sasl_password_saved(false);
        self.keyed_channels = Some(Vec::new());
        self.early_keyed_channels.clear();
    }

    /// Drops notes a settings file should not hold: an unusable name, a
    /// repeated name or more than the limit.
    fn clean_keyed_channels(&mut self) {
        let mut seen = HashSet::new();
        self.early_keyed_channels
            .retain(|name| valid_note_name(name) && seen.insert(name.to_ascii_lowercase()));
        self.early_keyed_channels.truncate(MAX_KEYED_CHANNELS);
        let Some(noted) = &mut self.keyed_channels else {
            return;
        };
        // Once the scan is done there is nothing left to read early.
        self.early_keyed_channels.clear();
        let mut seen = HashSet::new();
        noted.retain(|name| valid_note_name(name) && seen.insert(name.to_ascii_lowercase()));
        noted.truncate(MAX_KEYED_CHANNELS);
    }

    pub fn server_password_key(&self) -> SecretKey {
        SecretKey::server_password(&self.id)
    }

    pub fn sasl_password_key(&self) -> SecretKey {
        SecretKey::sasl_password(&self.id)
    }

    pub fn sasl_key_key(&self) -> SecretKey {
        SecretKey::sasl_key(&self.id)
    }

    /// The store entry the SASL mechanism of the profile reads: the private
    /// key for ECDSA, otherwise the password.
    pub fn sasl_secret_key(&self) -> SecretKey {
        if self.sasl_mechanism.uses_key() {
            self.sasl_key_key()
        } else {
            self.sasl_password_key()
        }
    }

    /// Whether the entry of [`Self::sasl_secret_key`] is noted as saved.
    pub fn sasl_secret_saved(&self) -> bool {
        if self.sasl_mechanism.uses_key() {
            self.sasl_key_saved
        } else {
            self.sasl_password_saved()
        }
    }

    pub fn set_sasl_secret_saved(&mut self, saved: bool) {
        if self.sasl_mechanism.uses_key() {
            self.sasl_key_saved = saved;
        } else {
            self.set_sasl_password_saved(saved);
        }
    }
}

/// Whether a channel can have settings of its own kept
/// ([`ServerProfile::channel_charsets`]).
pub fn valid_charset_channel(name: &str) -> bool {
    name.len() <= MAX_CHARSET_CHANNEL_BYTES
        && name.starts_with(['#', '&', '!'])
        && !name.contains(|ch: char| ch.is_control() || ch.is_whitespace() || ch == ',')
}

fn valid_note_name(name: &str) -> bool {
    name.len() <= MAX_CHARSET_CHANNEL_BYTES
        && name.starts_with(['#', '&', '!', '+'])
        && !name.contains(|ch: char| ch.is_control() || ch.is_whitespace() || ch == ',')
}

/// One auto-join channel of a server. A disabled entry stays configured but
/// is skipped when connecting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoJoinEntry {
    pub name: String,
    pub enabled: bool,
}

/// Prefix marking a disabled entry in `ServerProfile::channels`, a
/// comma-separated list. No channel name starts with it.
const DISABLED_PREFIX: char = '-';

/// Reads the comma-separated list kept in `ServerProfile::channels`.
pub fn parse_auto_join(text: &str) -> Vec<AutoJoinEntry> {
    text.split(',')
        .map(str::trim)
        .filter_map(|item| {
            let (name, enabled) = match item.strip_prefix(DISABLED_PREFIX) {
                Some(name) => (name.trim(), false),
                None => (item, true),
            };
            (!name.is_empty()).then(|| AutoJoinEntry {
                name: name.to_owned(),
                enabled,
            })
        })
        .collect()
}

/// Writes entries as `parse_auto_join` reads them. Names are cleaned of
/// whitespace and commas; empty ones are dropped.
pub fn format_auto_join(entries: &[AutoJoinEntry]) -> String {
    entries
        .iter()
        .filter_map(|entry| {
            let name: String = entry
                .name
                .chars()
                .filter(|c| !c.is_whitespace() && *c != ',')
                .collect();
            let name = name.trim_start_matches(DISABLED_PREFIX);
            (!name.is_empty()).then(|| {
                if entry.enabled {
                    name.to_owned()
                } else {
                    format!("{DISABLED_PREFIX}{name}")
                }
            })
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Opt-in IRCv3 features of one server. Negotiation happens when the server
/// next connects. Every field is a separate preference with its own serde
/// default, so a feature can later become on by default (with a version
/// migration) or be shown on another settings tab without touching the
/// protocol code, which only receives the resulting booleans.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ircv3Preferences {
    /// Request `message-tags`.
    pub message_tags: bool,
    /// Request `server-time` and show server timestamps.
    pub server_time: bool,
    /// Request `batch`, so history batches are recognized. Added after
    /// version 15 without a version change: files without it read as off.
    pub batch: bool,
    /// Exchange avatars with other clients through KVIrc's CTCP AVATAR
    /// (experimental), for servers without avatar metadata. Added without a
    /// version change: files without it read as off.
    pub peer_avatars: bool,
    /// Request recent channel history with `draft/chathistory`
    /// (experimental). Added without a version change: files without it
    /// read as off.
    pub chathistory: bool,
    /// Server-confirmed sending: `echo-message` and `labeled-response`.
    /// Added without a version change: files without it read as off.
    pub confirmed_sending: bool,
    /// Follow the services accounts and real names of channel members
    /// (`account-notify`, `extended-join`, WHOX). Added without a version
    /// change: files without it read as off.
    pub accounts: bool,
}

/// External image hosting for IRC. Disabled until the user picks a provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageUpload {
    /// Provider ID from the uploader registry, or `None` when disabled.
    pub provider: Option<String>,
    /// Providers whose upload token is noted as saved in the credential
    /// store (#642). Only a note, so that showing the settings never reads
    /// the store (which can ask the user for a permission). Saving or
    /// deleting the token changes it, and an upload corrects it when the
    /// store disagrees. A file from before the note (`None`) is read as
    /// "saved" for the configured provider, without asking the store.
    /// Added without a version change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_saved: Option<Vec<String>>,
    /// Longest side in pixels of an uploaded image, one of
    /// [`UPLOAD_LONG_EDGES`], or `None` (`null`) to keep the original size.
    /// Added without a version change: files without it read as the default.
    pub max_long_edge: Option<u32>,
    /// Quality in percent for an upload that is encoded as JPEG,
    /// [`MIN_UPLOAD_JPEG_QUALITY`] to 100 in steps of
    /// [`UPLOAD_JPEG_QUALITY_STEP`]. Added without a version change.
    pub jpeg_quality: u8,
}

/// The sizes offered for [`ImageUpload::max_long_edge`], besides the original.
pub const UPLOAD_LONG_EDGES: [u32; 4] = [4096, 2048, 1280, 800];
pub const MIN_UPLOAD_JPEG_QUALITY: u8 = 50;
pub const UPLOAD_JPEG_QUALITY_STEP: u8 = 5;

impl Default for ImageUpload {
    fn default() -> Self {
        Self {
            provider: None,
            token_saved: Some(Vec::new()),
            max_long_edge: Some(2048),
            jpeg_quality: 90,
        }
    }
}

impl ImageUpload {
    /// Whether the token of `provider` is noted as saved.
    pub fn token_noted(&self, provider: &str) -> bool {
        match &self.token_saved {
            Some(noted) => noted.iter().any(|id| id == provider),
            None => self.provider.as_deref() == Some(provider),
        }
    }

    /// Notes the token of `provider` as saved or not. False when the note
    /// already said so.
    pub fn note_token(&mut self, provider: &str, saved: bool) -> bool {
        if self.token_noted(provider) == saved {
            return false;
        }
        let mut noted = self.token_saved.take().unwrap_or_else(|| {
            // A file from before the note: only the configured provider.
            self.provider.iter().cloned().collect()
        });
        noted.retain(|id| id != provider);
        if saved {
            noted.push(provider.to_owned());
        }
        self.token_saved = Some(noted);
        true
    }

    /// A size that is not offered reads as the default; a quality moves to
    /// the nearest offered step.
    fn clean_conversion(&mut self) {
        if self
            .max_long_edge
            .is_some_and(|edge| !UPLOAD_LONG_EDGES.contains(&edge))
        {
            self.max_long_edge = Self::default().max_long_edge;
        }
        let step = UPLOAD_JPEG_QUALITY_STEP;
        let quality = self.jpeg_quality.clamp(MIN_UPLOAD_JPEG_QUALITY, 100);
        self.jpeg_quality = (quality + step / 2) / step * step;
    }

    /// Settings files only ever hold provider IDs of the registry's size;
    /// drop anything else and repeats.
    fn clean_notes(&mut self) {
        let provider = self.provider.clone();
        let noted = self
            .token_saved
            .get_or_insert_with(|| provider.into_iter().collect());
        let mut seen = HashSet::new();
        noted.retain(|id| id.len() <= 64 && seen.insert(id.clone()));
        noted.truncate(64);
    }
}

/// Desktop notifications (version 12). Older settings get the defaults.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    pub enabled: bool,
    /// Channel messages that mention our nickname.
    pub mentions: bool,
    /// Channel messages containing one of `keywords`.
    pub keyword_alerts: bool,
    pub keywords: Vec<String>,
    /// Text whose occurrences cancel the mention and keyword matches that
    /// overlap them. Added without a version change; older files read as empty.
    pub exclude_keywords: Vec<String>,
    pub private_messages: bool,
    /// Beep and flash the taskbar button (Windows) when a notification
    /// fires. Off by default.
    pub sound: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            enabled: true,
            mentions: true,
            keyword_alerts: true,
            keywords: Vec::new(),
            exclude_keywords: Vec::new(),
            private_messages: true,
            sound: false,
        }
    }
}

/// Opt-in conversation logs written to files (see [`chatlog`]). Both are off
/// by default and independent of each other. Added after version 15 without
/// a version change; files without it read as the defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConversationLog {
    /// Channel conversations.
    pub channels: bool,
    /// Private conversations (direct messages).
    pub private: bool,
    /// Where logs go; `None` is [`chatlog::default_directory`].
    pub directory: Option<PathBuf>,
}

impl ConversationLog {
    pub fn enabled(&self) -> bool {
        self.channels || self.private
    }

    /// The directory in use: the chosen one, else the default.
    pub fn resolved_directory(&self) -> Option<PathBuf> {
        self.directory
            .clone()
            .filter(|directory| !directory.as_os_str().is_empty())
            .or_else(chatlog::default_directory)
    }
}

/// Opt-in diagnostics and experiments. Additive defaults keep older settings
/// compatible.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Experimental {
    /// Serve the local read-only WebUI API on IPv4 loopback. Off by default.
    pub webui_enabled: bool,
    /// Nonzero local HTTP port used by the WebUI API.
    pub webui_port: u16,
    /// Exact HTTP origins of explicitly configured reverse proxies, one per line.
    pub webui_proxy_origins: String,
    pub debug_logging: bool,
    pub stderr_file: Option<PathBuf>,
    /// Wrap Japanese chat text at BudouX phrase boundaries where it fits
    /// (display only; the text itself is never changed). Off by default.
    pub auto_phrase: bool,
    /// Translate a received message on request with a local model (#1162).
    /// Off by default; the first model obtained turns it on (see
    /// `translation_set_up`), and after that only the user changes it. It is
    /// kept while no model is there. Belongs to this machine (the model is
    /// here), so a settings import leaves it alone.
    pub translation: bool,
    /// The first setup of the translation is over: a model has been obtained,
    /// found at startup or lost, or the user has used the switch (#1232).
    /// Until then, the first model obtained turns `translation` on;
    /// afterwards an off stays off. Files without it read as `false`. Like
    /// `translation`, a settings import leaves it alone.
    pub translation_set_up: bool,
    /// The language a received message is translated into.
    pub translation_target: TranslationTarget,
    /// The language the "translate and send" dialog opens with as the
    /// language of the draft (#1167). Separate from `translation_target`.
    pub translate_send_source: TranslationTarget,
    /// The language the "translate and send" dialog translates into.
    pub translate_send_target: TranslationTarget,
    /// While the translation is on, keep a helper running that opens the
    /// translation window when the user copies twice in quick
    /// succession (#1179; macOS and Windows). Off by default, and part of
    /// this machine's choices like `translation`.
    pub copy_helper: bool,
    /// The key that opens the translation window with the text on the
    /// clipboard, pressed once, in the form GPUI reports a key (`ctrl-shift-t`;
    /// #1179). `None` is the default: copying twice in quick succession. A
    /// key that cannot be used reads as the default. Files without it read as
    /// `None`.
    pub copy_helper_key: Option<String>,
    /// The longest the translation window's update effects take, in
    /// milliseconds (#1188): the original's highlight and the translation's
    /// character-by-character replacement. 0 turns them off. Read as
    /// [`Experimental::animation_ms`], which keeps it in range.
    pub translate_animation_ms: u32,
    /// The model that translates received messages, and the one the two
    /// uses below follow when they have none of their own (#1189). Files
    /// without it read as the 0.8B, which is what they used before. Like
    /// `translation`, it is about the files on this machine, so a settings
    /// import leaves it alone.
    pub translation_model: TranslationModel,
    /// The model of "translate and send"; `None` follows `translation_model`.
    pub translate_send_model: Option<TranslationModel>,
    /// The model the translation window starts with; `None` follows
    /// `translation_model`.
    pub translate_panel_model: Option<TranslationModel>,
    /// What translates: the model on this computer (the default) or an
    /// external OpenAI-compatible server (#1390). Files without it read as
    /// the local model. Like `translation`, a settings import leaves it and
    /// the server below alone.
    pub translation_backend: TranslationBackend,
    /// Where the local model runs (#1468): this machine's choice, so a
    /// settings import leaves it at the default. Files without it read as
    /// the CPU.
    pub translation_device: TranslationDevice,
    /// The external server's root or `/v1` address, as typed. It is checked
    /// where it is used (`https`, or `http` to this computer only). Its API
    /// key is never here: it is in the credential store
    /// (`SecretKey::TranslationServerKey`).
    pub translation_server_url: String,
    /// The model ID the external server is asked for.
    pub translation_server_model: String,
    /// What an earlier version noted of its own API key (the translation
    /// service holds the key now, D131). Kept, not read.
    pub translation_server_key_saved: bool,
    pub translation_server_key_url: String,
    /// The address this app allows its text to be sent to (D131): what was in
    /// the field when the user last applied the server. The field above is a
    /// draft that is saved while it is typed and allows nothing.
    pub translation_server_allowed_url: String,
}

/// What translates (#1390).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslationBackend {
    /// PLaMo 3 Translate on this computer, the model files of the settings.
    #[default]
    Local,
    /// An external OpenAI-compatible server; the text to translate is sent
    /// to it.
    External,
}

/// Where the local model runs (#1468). Both GPU choices are preferences: a
/// GPU that cannot be used falls back to the CPU (D120).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslationDevice {
    /// The CPU, as before; never touches a GPU.
    #[default]
    Cpu,
    /// A GPU when this build and machine have a usable one, else the CPU,
    /// without saying so as a problem.
    Auto,
    /// A GPU; when none can be used the CPU runs and the settings say so.
    Gpu,
}

/// The default and the limits of [`Experimental::translate_animation_ms`].
pub const TRANSLATE_ANIMATION_DEFAULT_MS: u32 = 600;
pub const TRANSLATE_ANIMATION_MAX_MS: u32 = 2000;
pub const TRANSLATE_ANIMATION_STEP_MS: u32 = 100;

impl Experimental {
    /// The animation time in range; a file may hold anything. The step only
    /// belongs to the field's `+` and `-`: a value typed in is kept as it is,
    /// so what the field shows, what is saved and what is used are one.
    pub fn animation_ms(&self) -> u32 {
        self.translate_animation_ms.min(TRANSLATE_ANIMATION_MAX_MS)
    }
}

impl Default for Experimental {
    fn default() -> Self {
        Self {
            webui_enabled: false,
            webui_port: 8080,
            webui_proxy_origins: String::new(),
            debug_logging: false,
            stderr_file: None,
            auto_phrase: false,
            translation: false,
            translation_set_up: false,
            translation_target: TranslationTarget::default(),
            translate_send_source: TranslationTarget::Japanese,
            translate_send_target: TranslationTarget::English,
            copy_helper: false,
            copy_helper_key: None,
            translate_animation_ms: TRANSLATE_ANIMATION_DEFAULT_MS,
            translation_model: TranslationModel::default(),
            translate_send_model: None,
            translate_panel_model: None,
            translation_backend: TranslationBackend::Local,
            translation_device: TranslationDevice::Cpu,
            translation_server_url: String::new(),
            translation_server_model: String::new(),
            translation_server_key_saved: false,
            translation_server_key_url: String::new(),
            translation_server_allowed_url: String::new(),
        }
    }
}

/// One of the four sizes of PLaMo 3 Translate. The translation crate's own
/// `ModelId` has the same members; this one is what the settings file holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TranslationModel {
    #[default]
    #[serde(rename = "0.8b")]
    Plamo0_8b,
    #[serde(rename = "2b")]
    Plamo2b,
    #[serde(rename = "8b")]
    Plamo8b,
    #[serde(rename = "31b")]
    Plamo31b,
}

/// A language messages can be translated into. The translation crate's own
/// `Language` has the same members; this one is what the settings file holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslationTarget {
    #[default]
    Japanese,
    English,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub selected_server: String,
    pub servers: Vec<ServerProfile>,
    pub language: Language,
    pub theme: ThemeMode,
    pub linux_display: LinuxDisplay,
    pub channel_number_modifier: ChannelNumberModifier,
    pub text_key_theme: TextKeyTheme,
    /// How the chat draft is sent as a normal message. Added after version
    /// 15 without a version change; files without it read as Enter.
    pub send_key: SendKey,
    /// The optional key that sends the chat draft as a NOTICE. Added after
    /// version 15 without a version change; files without it read as off.
    pub notice_key: NoticeKey,
    /// The optional key that opens "translate and send" (#1167), used only
    /// while the experimental translation is on. Files without it read as off.
    pub translate_send_key: TranslateSendKey,
    /// Windows and Linux: hide the in-window menu bar until Alt, F10 or the
    /// top edge asks for it. Off shows it all the time. Added after version
    /// 15 without a version change; files without it read as off. macOS has
    /// native menus and ignores it.
    pub menu_bar_auto_hide: bool,
    /// Show the toolbar below the menu bar (View → Toolbar). On by default,
    /// also for files saved before it existed (added after version 15
    /// without a version change).
    pub show_toolbar: bool,
    /// Write the IRC lines of every connection, after registration too, and
    /// the connection stages to the server log (View → Connection
    /// diagnostics). Only the switch is saved, never the log. Off by default,
    /// also for files saved before it existed (added after version 15
    /// without a version change). Not [`Experimental::debug_logging`], which
    /// writes the toolkit's stderr to a file.
    pub connection_diagnostics: bool,
    pub appearance: Appearance,
    /// Reopen the main window where it was left, with its pane sizes (see
    /// [`layout`]). On by default, also for files saved before it existed.
    pub restore_window_layout: bool,
    /// Keep every CayenChat window (chat, settings, WHOIS) above ordinary
    /// windows on Windows.
    /// Off by default, including settings files written before this existed.
    /// Ignored on other platforms.
    pub always_on_top: bool,
    /// Ask before the user quits the application. Off by default, also for
    /// files saved before it existed. Quits by the system or by a signal
    /// never ask.
    pub confirm_quit: bool,
    /// Shorten long Amazon product links to `/dp/<ASIN>` in the text a send
    /// puts on the wire; the draft keeps what was typed. On by default, also
    /// for files saved before it existed.
    pub shorten_amazon_urls: bool,
    /// Ask before a multi-line text pasted into a message draft goes in
    /// (the paste dialog, #605). Off by default: lines are joined with
    /// spaces. Also off for files saved before it existed.
    pub confirm_multiline_paste: bool,
    /// Ask before a double click on a registered server row in the channel
    /// list disconnects it (#625). On by default, also for files saved before
    /// it existed. Menus, the toolbar and commands never ask.
    pub confirm_server_dblclick_disconnect: bool,
    /// Ask (with a part message field) before a double click on a joined
    /// channel row in the channel list leaves it (#625). On by default, also
    /// for files saved before it existed. Menus and `/part` never ask.
    pub confirm_channel_dblclick_part: bool,
    /// Log position when an unread conversation is selected. Files saved
    /// before it existed keep the previous position.
    pub unread_log_position: UnreadLogPosition,
    pub credential_backend: CredentialBackendKind,
    pub image_upload: ImageUpload,
    /// Navigation shortcuts the user changed: action id → the key as GPUI
    /// reports it when pressed (for example `cmd-}`). An action that is not
    /// listed has its platform defaults. Entries for unknown actions, or keys
    /// that cannot be used, are ignored when the shortcuts are built, so a
    /// damaged or hand-edited file never stops the application from starting.
    /// Added after version 15 without a version change; files without it read
    /// as empty.
    pub keybindings: BTreeMap<String, String>,
    pub notifications: Notifications,
    pub experimental: Experimental,
    pub conversation_log: ConversationLog,
    /// Application-wide identity of versions 11–12, read only to migrate it
    /// into the previously selected server profile; never written back.
    #[serde(flatten, skip_serializing)]
    legacy: LegacyIdentity,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct LegacyIdentity {
    nickname: String,
    username: String,
    channels: String,
    sasl_enabled: bool,
    sasl_username: String,
    connect_on_startup: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            // No servers until the user adds one; see `PRESETS`.
            selected_server: String::new(),
            servers: Vec::new(),
            language: Language::System,
            theme: ThemeMode::System,
            linux_display: LinuxDisplay::Wayland,
            channel_number_modifier: ChannelNumberModifier::Ctrl,
            menu_bar_auto_hide: false,
            show_toolbar: true,
            connection_diagnostics: false,
            text_key_theme: TextKeyTheme::Auto,
            send_key: SendKey::Enter,
            notice_key: NoticeKey::Off,
            translate_send_key: TranslateSendKey::Off,
            appearance: Appearance::default(),
            restore_window_layout: true,
            always_on_top: false,
            confirm_quit: false,
            shorten_amazon_urls: true,
            confirm_multiline_paste: false,
            confirm_server_dblclick_disconnect: true,
            confirm_channel_dblclick_part: true,
            unread_log_position: UnreadLogPosition::Previous,
            credential_backend: CredentialBackendKind::System,
            image_upload: ImageUpload::default(),
            keybindings: BTreeMap::new(),
            notifications: Notifications::default(),
            experimental: Experimental::default(),
            conversation_log: ConversationLog::default(),
            legacy: LegacyIdentity::default(),
        }
    }
}

impl Settings {
    /// Every connection secret key this configuration may have stored.
    pub fn connection_secret_keys(&self) -> Vec<SecretKey> {
        self.servers
            .iter()
            .flat_map(|server| {
                [
                    server.server_password_key(),
                    server.sasl_password_key(),
                    server.sasl_key_key(),
                    server.filehost_basic_key(),
                    server.filehost_bearer_key(),
                ]
                .into_iter()
                .chain(server.channel_key_secret_keys())
            })
            .collect()
    }

    /// The server shown in the settings form; `None` when there is none.
    pub fn selected_profile(&self) -> Option<&ServerProfile> {
        self.profile(&self.selected_server)
    }

    pub fn selected_profile_mut(&mut self) -> Option<&mut ServerProfile> {
        self.servers
            .iter_mut()
            .find(|s| s.id == self.selected_server)
    }

    /// Servers in display order (the order they were added).
    pub fn ordered_servers(&self) -> impl Iterator<Item = &ServerProfile> {
        self.servers.iter()
    }

    /// Adds a server with `host` (empty for a blank one, or a preset's host)
    /// and selects it.
    pub fn add_server(&mut self, host: &str) -> &mut ServerProfile {
        // Credentials outlive unsaved form edits and may survive failed deletes.
        // A new profile must never reuse a removed profile's credential keys.
        let id = format!("custom-{}", uuid::Uuid::new_v4());
        self.selected_server = id.clone();
        self.servers.push(ServerProfile::new(id, host));
        self.servers.last_mut().expect("just added")
    }

    pub fn profile(&self, id: &str) -> Option<&ServerProfile> {
        self.servers.iter().find(|server| server.id == id)
    }

    pub fn profile_mut(&mut self, id: &str) -> Option<&mut ServerProfile> {
        self.servers.iter_mut().find(|server| server.id == id)
    }

    pub fn remove_selected_server(&mut self) {
        self.servers.retain(|s| s.id != self.selected_server);
        self.selected_server = self
            .servers
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_default();
    }

    fn normalize(mut self) -> Self {
        self.appearance.clean_palette();
        self.appearance.clamp_font_sizes();
        self.appearance.clean_channel_looks();
        self.appearance.clean_themes();
        let migrate_identity = self.version <= 12;
        self.version = SETTINGS_VERSION;
        let mut seen = HashSet::new();
        self.servers
            .retain(|s| !s.id.is_empty() && seen.insert(s.id.clone()) && s.port != 0);
        if migrate_identity {
            // Versions 1–12 always listed both IRCnet servers after the
            // user-added ones. Keep a preset only if it was in use: selected
            // (created if the file omitted it) or holding saved passwords.
            for (index, id) in [IRCNET_ID, IRCNET_IPV6_ID].into_iter().enumerate() {
                let host = LEGACY_IRCNET_HOSTS[index];
                match self.servers.iter_mut().find(|s| s.id == id) {
                    Some(server) => server.host = host.into(),
                    None if self.selected_server == id => {
                        self.servers.push(ServerProfile::new(id.into(), host))
                    }
                    None => {}
                }
            }
            let selected = self.selected_server.clone();
            let is_preset = |s: &ServerProfile| s.id == IRCNET_ID || s.id == IRCNET_IPV6_ID;
            self.servers.retain(|s| {
                !is_preset(s)
                    || s.id == selected
                    || s.server_password_saved()
                    || s.sasl_password_saved()
                    || s.sasl_key_saved
                    || s.filehost.basic_saved
                    || s.filehost.bearer_saved
            });
            self.servers.sort_by_key(is_preset);
        }
        self.servers.retain(|s| !s.host.trim().is_empty());
        self.image_upload.clean_notes();
        self.image_upload.clean_conversion();
        for server in &mut self.servers {
            if !server.use_tls {
                server.verify_tls_certificates = true;
            }
            server.clean_channel_charsets();
            server.filehost.clean();
            server.clean_keyed_channels();
        }
        // The server that versions 11–12 connected with: the saved selection,
        // or the only server there is. Otherwise it is not guessed.
        let identity_owner = if self.servers.iter().any(|s| s.id == self.selected_server) {
            Some(self.selected_server.clone())
        } else if let [only] = self.servers.as_slice() {
            Some(only.id.clone())
        } else {
            None
        };
        if !self.servers.iter().any(|s| s.id == self.selected_server) {
            self.selected_server = self
                .servers
                .first()
                .map(|s| s.id.clone())
                .unwrap_or_default();
        }
        let legacy = std::mem::take(&mut self.legacy);
        if migrate_identity
            && let Some(server) = self
                .servers
                .iter_mut()
                .find(|s| Some(&s.id) == identity_owner.as_ref())
        {
            // The old shared identity belonged to the server it was used
            // with. Other servers keep their connection details and stored
            // credentials but start without a nickname, username, channels
            // or account: copying them made every server auto-join the same
            // channels. SASL stays on only with TLS, which credentials need.
            server.nickname = legacy.nickname;
            server.username = legacy.username;
            server.channels = legacy.channels;
            server.sasl_username = legacy.sasl_username;
            server.sasl_enabled = legacy.sasl_enabled && server.use_tls;
            server.connect_on_startup = legacy.connect_on_startup;
        }
        for server in &mut self.servers {
            if !server.use_tls {
                server.sasl_enabled = false;
            }
        }
        self
    }
}

pub fn settings_path() -> Result<PathBuf, String> {
    #[cfg(feature = "test-build")]
    {
        Ok(test_build_directory()?.join("settings.json"))
    }
    #[cfg(not(feature = "test-build"))]
    {
        let directory =
            dirs::config_dir().ok_or("Could not find the user configuration directory.")?;
        Ok(directory.join("CayenChat").join("settings.json"))
    }
}

/// Where the wallpaper images the app cut out itself are kept (#950):
/// `<data directory>/CayenChat/wallpapers`, or `wallpapers` in a test
/// build's directory. Not created here.
pub fn wallpaper_directory() -> Result<PathBuf, String> {
    #[cfg(feature = "test-build")]
    {
        Ok(test_build_directory()?.join("wallpapers"))
    }
    #[cfg(not(feature = "test-build"))]
    {
        let directory = dirs::data_dir().ok_or("Could not find the user data directory.")?;
        Ok(directory.join("CayenChat").join("wallpapers"))
    }
}

/// Where the translation model is kept (#1162): `<data directory>/CayenChat/models`,
/// or `models` in a test build's directory. Not created here.
pub fn translation_model_directory() -> Result<PathBuf, String> {
    #[cfg(feature = "test-build")]
    {
        Ok(test_build_directory()?.join("models"))
    }
    #[cfg(not(feature = "test-build"))]
    {
        let directory = dirs::data_dir().ok_or("Could not find the user data directory.")?;
        Ok(directory.join("CayenChat").join("models"))
    }
}

/// Where the user's translation daemon `cayenslated` listens (D125): a socket
/// (`<runtime directory>`, else `<data directory>`,
/// `/cayenslate/daemon-v2.sock`; a test build's directory instead) or, on
/// Windows, the named pipe prefix `\\.\pipe\cayenslated-v2`, to which the
/// pipe transport appends the user's SID. `v2` is the protocol version. A
/// test build never shares a destination with the app: on Windows its name
/// also tells its test directory. Nothing is created here.
pub fn translation_daemon_path() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        #[cfg(feature = "test-build")]
        let suffix = {
            let directory = test_build_directory()?;
            format!(
                "-test-{}",
                short_hash(directory.as_os_str().as_encoded_bytes())
            )
        };
        #[cfg(not(feature = "test-build"))]
        let suffix = "";
        Ok(PathBuf::from(format!(r"\\.\pipe\cayenslated-v2{suffix}")))
    }
    #[cfg(not(windows))]
    {
        #[cfg(feature = "test-build")]
        let base = test_build_directory()?;
        #[cfg(not(feature = "test-build"))]
        let base = dirs::runtime_dir()
            .or_else(dirs::data_dir)
            .ok_or("Could not find the user runtime or data directory.")?;
        Ok(short_daemon_path(
            base.join("cayenslate").join("daemon-v2.sock"),
        ))
    }
}

/// `path` when it fits a socket address, else a socket named after it in a
/// directory of the user's own under `/tmp`, so that different destinations
/// stay different.
#[cfg(not(windows))]
fn short_daemon_path(path: PathBuf) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    if path.as_os_str().as_bytes().len() <= MAX_SOCKET_PATH {
        return path;
    }
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/cayenslate-{uid}")).join(format!(
        "daemon-v2-{}.sock",
        short_hash(path.as_os_str().as_bytes())
    ))
}

#[cfg(any(not(windows), feature = "test-build"))]
fn short_hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Where the running app listens for translation requests from other
/// programs of the same user (#1179): a socket (`<runtime directory>`, else
/// `<data directory>`, `/CayenChat/ipc/translate.sock`; a test build's
/// directory instead) or, on Windows, the named pipe prefix
/// `\\.\pipe\CayenChat-translate` (`-test` in a test build), to which the
/// pipe transport appends the user's SID. Nothing is created here.
pub fn translation_ipc_path() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let suffix = if cfg!(feature = "test-build") {
            "-test"
        } else {
            ""
        };
        Ok(PathBuf::from(format!(
            r"\\.\pipe\CayenChat-translate{suffix}"
        )))
    }
    #[cfg(not(windows))]
    {
        #[cfg(feature = "test-build")]
        let base = test_build_directory()?;
        #[cfg(not(feature = "test-build"))]
        let base = {
            dirs::runtime_dir()
                .or_else(dirs::data_dir)
                .ok_or("Could not find the user runtime or data directory.")?
        };
        translation_socket_path(base)
    }
}

/// Where Cayenslate keeps its own settings (#1586): `<config
/// directory>/Cayenslate/settings.json`, or `cayenslate-settings.json` in a
/// test build's directory. A file of its own, so that CayenChat's settings
/// are neither read nor changed by it. Not created here.
pub fn cayenslate_settings_path() -> Result<PathBuf, String> {
    #[cfg(feature = "test-build")]
    {
        Ok(test_build_directory()?.join("cayenslate-settings.json"))
    }
    #[cfg(not(feature = "test-build"))]
    {
        let directory =
            dirs::config_dir().ok_or("Could not find the user configuration directory.")?;
        Ok(directory.join("Cayenslate").join("settings.json"))
    }
}

/// The lock file of the copy-twice helpers (#1587): shared by CayenChat and
/// Cayenslate, so that only one helper of the user watches the clipboard at a
/// time and one double copy opens one window. Nothing is created here.
pub fn copy_helper_lock_path() -> Result<PathBuf, String> {
    #[cfg(feature = "test-build")]
    {
        Ok(test_build_directory()?.join("copy-helper.lock"))
    }
    #[cfg(not(feature = "test-build"))]
    {
        let base = dirs::data_dir().ok_or("Could not find the user data directory.")?;
        Ok(base.join("cayenchat-shared").join("copy-helper.lock"))
    }
}

/// Where the running Cayenslate window listens for `cayenslate --panel`
/// (#1586): a socket (`<runtime directory>`, else `<data directory>`,
/// `/cayenslate/ipc/panel.sock`; a test build's directory instead) or, on
/// Windows, the named pipe prefix `\\.\pipe\Cayenslate-panel` (`-test` in a
/// test build). It is not CayenChat's door (`translation_ipc_path`): each
/// product has its own. Nothing is created here.
pub fn cayenslate_ipc_path() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let suffix = if cfg!(feature = "test-build") {
            "-test"
        } else {
            ""
        };
        Ok(PathBuf::from(format!(r"\\.\pipe\Cayenslate-panel{suffix}")))
    }
    #[cfg(not(windows))]
    {
        #[cfg(feature = "test-build")]
        let path = test_build_directory()?.join("ipc").join("panel.sock");
        #[cfg(not(feature = "test-build"))]
        let path = {
            let base = dirs::runtime_dir()
                .or_else(dirs::data_dir)
                .ok_or("Could not find the user runtime or data directory.")?;
            base.join("cayenslate").join("ipc").join("panel.sock")
        };
        Ok(short_panel_path(path))
    }
}

/// `path` when it fits a socket address, else a socket in a directory of the
/// user's own under `/tmp` (see `short_socket_path`), `panel-test.sock` in a
/// test build.
#[cfg(not(windows))]
fn short_panel_path(path: PathBuf) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    if path.as_os_str().as_bytes().len() <= MAX_SOCKET_PATH {
        return path;
    }
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let name = if cfg!(feature = "test-build") {
        "panel-test.sock"
    } else {
        "panel.sock"
    };
    PathBuf::from(format!("/tmp/cayenslate-{uid}")).join(name)
}

/// Writes `bytes` to `path`, readable only by the user, replacing the file
/// whole or not at all, for the settings of a product that has a file of
/// its own (#1586). Not flushed to the disk: the caller may be on the UI
/// thread.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    private_file::write(path, bytes, private_file::Flush::Skip)
        .map_err(|error| format!("Could not write {}: {error}", path.display()))
}

/// What the credential store holds for the API key saved for `url`: the
/// address and the key, so the key cannot be taken for another address,
/// whatever the settings file says.
pub fn bind_translation_key(url: &str, key: &str) -> Secret {
    Secret::new(format!("{url}\n{key}"))
}

/// The key in `secret` if it was saved for `url`.
pub fn translation_key_for<'a>(secret: &'a Secret, url: &str) -> Option<&'a str> {
    let (saved_for, key) = secret.expose().split_once('\n')?;
    (saved_for == url && !key.is_empty()).then_some(key)
}

/// The longest socket path `translation_ipc_path` hands out: below the
/// `sun_path` size of every Unix we run on (104 bytes on macOS and FreeBSD,
/// 108 on Linux, each with its terminating NUL).
#[cfg(not(windows))]
const MAX_SOCKET_PATH: usize = 100;

/// `path` when it fits a socket address, else a socket in a directory of the
/// user's own under `/tmp` (`/tmp/CayenChat-<uid>/translate-<hash>.sock`,
/// `translate-test.sock` in a test build, so that the two stay apart, #1533).
/// The hash keeps long paths for different runtime directories apart. The
/// transport makes that directory mode 0700 and refuses one that belongs to
/// another user, so a name taken by someone else is an error, not a door.
#[cfg(not(windows))]
fn short_socket_path(path: PathBuf) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    if path.as_os_str().as_bytes().len() <= MAX_SOCKET_PATH {
        return path;
    }
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let name = if cfg!(feature = "test-build") {
        "translate-test.sock".to_owned()
    } else {
        format!("translate-{}.sock", short_hash(path.as_os_str().as_bytes()))
    };
    PathBuf::from(format!("/tmp/CayenChat-{uid}")).join(name)
}

#[cfg(not(windows))]
fn translation_socket_path(base: PathBuf) -> Result<PathBuf, String> {
    #[cfg(feature = "test-build")]
    let path = base.join("ipc").join("translate.sock");
    #[cfg(not(feature = "test-build"))]
    let path = canonicalize_directory(base)?
        .join("CayenChat")
        .join("ipc")
        .join("translate.sock");
    Ok(short_socket_path(path))
}

/// Resolve symlinks in the existing part of `path` while keeping a stable
/// result when the final data directory (or a symlink's target) has not been
/// created yet. Trailing `/` and `/.` are dropped before a component is
/// tested as a link, so every spelling resolves the same way.
#[cfg(all(not(windows), not(feature = "test-build")))]
fn canonicalize_directory(mut path: PathBuf) -> Result<PathBuf, String> {
    let fail =
        |error: std::io::Error| format!("Could not resolve translation socket directory: {error}");
    let mut missing = Vec::new();
    let mut links_remaining = 40;
    loop {
        match std::fs::canonicalize(&path) {
            Ok(mut resolved) => {
                resolved.extend(missing.iter().rev());
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let plain = path.components().as_path().to_path_buf();
                match std::fs::read_link(&plain) {
                    Ok(target) => {
                        if links_remaining == 0 {
                            return Err("Could not resolve translation socket directory: \
                                        too many links."
                                .into());
                        }
                        links_remaining -= 1;
                        path = match plain.parent() {
                            Some(parent) if !target.is_absolute() => parent.join(target),
                            _ => target,
                        };
                    }
                    Err(link_error) if link_error.kind() == std::io::ErrorKind::NotFound => {
                        let Some(name) = plain.file_name() else {
                            return Err(fail(error));
                        };
                        missing.push(name.to_os_string());
                        path = plain.parent().map_or_else(PathBuf::new, Path::to_path_buf);
                        if path.as_os_str().is_empty() {
                            return Err(fail(error));
                        }
                    }
                    Err(link_error) => return Err(fail(link_error)),
                }
            }
            Err(error) => return Err(fail(error)),
        }
    }
}

#[cfg(all(test, not(windows)))]
mod short_socket_path_tests {
    use super::*;
    #[cfg(not(feature = "test-build"))]
    use std::os::unix::fs::symlink;

    #[test]
    fn a_path_that_fits_is_kept() {
        let path = PathBuf::from("/run/user/1000/CayenChat/ipc/translate.sock");
        assert_eq!(short_socket_path(path.clone()), path);
    }

    #[test]
    fn daemon_paths_that_do_not_fit_stay_apart() {
        let socket = |directory: &str| {
            let directory = directory.repeat(MAX_SOCKET_PATH);
            short_daemon_path(PathBuf::from(format!("/{directory}/daemon-v2.sock")))
        };
        assert_ne!(socket("a"), socket("t"));
        assert_eq!(socket("a"), socket("a"));
        assert!(socket("a").as_os_str().len() <= MAX_SOCKET_PATH);
        let fits = PathBuf::from("/run/user/1000/cayenslate/daemon-v2.sock");
        assert_eq!(short_daemon_path(fits.clone()), fits);
    }

    #[test]
    fn a_path_that_does_not_fit_moves_under_tmp() {
        let long = PathBuf::from(format!("/{}/translate.sock", "d".repeat(MAX_SOCKET_PATH)));
        let short = short_socket_path(long);
        assert!(short.to_str().unwrap().starts_with("/tmp/CayenChat-"));
        assert!(short.as_os_str().len() <= MAX_SOCKET_PATH);
    }

    #[cfg(not(feature = "test-build"))]
    #[test]
    fn long_paths_for_different_runtime_directories_stay_apart() {
        let socket = |directory: &str| {
            let long = PathBuf::from(format!(
                "/{}/CayenChat/ipc/translate.sock",
                directory.repeat(MAX_SOCKET_PATH)
            ));
            short_socket_path(long)
        };
        assert_ne!(socket("a"), socket("b"));
        assert_eq!(socket("a"), socket("a"));
    }

    #[cfg(not(feature = "test-build"))]
    #[test]
    fn long_paths_for_the_same_directory_spelling_resolve_to_one_socket() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("runtime").join("r".repeat(80));
        std::fs::create_dir_all(&directory).unwrap();
        let alias = root.path().join("runtime-link");
        symlink(root.path().join("runtime"), &alias).unwrap();

        let real = translation_socket_path(directory.clone()).unwrap();
        let symlinked = translation_socket_path(alias.join("./").join("r".repeat(80))).unwrap();
        let dotted =
            translation_socket_path(root.path().join("runtime").join(".").join("r".repeat(80)))
                .unwrap();

        assert_eq!(real, symlinked);
        assert_eq!(real, dotted);
    }

    #[cfg(not(feature = "test-build"))]
    #[test]
    fn an_uncreated_data_directory_keeps_its_socket_path_after_creation() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("d".repeat(80)).join("new").join("data");
        let before = translation_socket_path(directory.clone()).unwrap();

        std::fs::create_dir_all(&directory).unwrap();
        let after = translation_socket_path(directory).unwrap();

        assert_eq!(before, after);
    }

    #[cfg(not(feature = "test-build"))]
    #[test]
    fn an_uncreated_symlink_target_keeps_its_socket_path_after_creation() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("t".repeat(80)).join("new").join("data");
        let alias = root.path().join("alias");
        symlink(&target, &alias).unwrap();

        let before = translation_socket_path(alias.clone()).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        let after = translation_socket_path(alias).unwrap();

        assert_eq!(before, after);
    }

    #[cfg(not(feature = "test-build"))]
    #[test]
    fn an_uncreated_symlink_target_keeps_its_socket_path_for_every_trailing_spelling() {
        let root = tempfile::tempdir().unwrap();
        for tail in ["", "/", "/.", "//./", "/more/new"] {
            let name = format!("t{}", tail.len());
            let target = root.path().join("t".repeat(80)).join(&name);
            let alias = root.path().join(format!("alias{name}"));
            symlink(&target, &alias).unwrap();
            let spelled = PathBuf::from(format!("{}{tail}", alias.display()));

            let before = translation_socket_path(spelled.clone()).unwrap();
            std::fs::create_dir_all(&target).unwrap();
            std::fs::create_dir_all(target.join(tail.trim_start_matches('/'))).unwrap();
            let after = translation_socket_path(spelled).unwrap();

            assert_eq!(before, after, "tail {tail:?}");
        }
    }

    #[cfg(not(feature = "test-build"))]
    #[test]
    fn a_symlink_loop_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("a"), root.path().join("b"));
        symlink(&b, &a).unwrap();
        symlink(&a, &b).unwrap();
        assert!(translation_socket_path(a).is_err());
    }

    /// A test build uses the spelling it is given: the whole candidate
    /// decides, at exactly `MAX_SOCKET_PATH` bytes and one more.
    #[cfg(feature = "test-build")]
    #[test]
    fn a_test_build_uses_the_given_spelling_at_the_length_limit() {
        let suffix = "/ipc/translate.sock".len();
        let base = |len: usize| PathBuf::from(format!("/{}", "a".repeat(len - 1)));
        let fits = base(MAX_SOCKET_PATH - suffix);
        assert_eq!(
            translation_socket_path(fits.clone()).unwrap(),
            fits.join("ipc/translate.sock")
        );
        let long = base(MAX_SOCKET_PATH - suffix + 1);
        assert_eq!(
            translation_socket_path(long).unwrap().file_name().unwrap(),
            "translate-test.sock"
        );
    }

    /// Run with and without `test-build`, this keeps the two apart.
    #[test]
    fn a_test_build_has_its_own_short_name() {
        let long = PathBuf::from(format!("/{}/translate.sock", "d".repeat(MAX_SOCKET_PATH)));
        let short = short_socket_path(long);
        if cfg!(feature = "test-build") {
            assert_eq!(short.file_name().unwrap(), "translate-test.sock");
        } else {
            assert!(
                short
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("translate-")
            );
            assert!(
                short
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .ends_with(".sock")
            );
        }
    }
}

/// The directory `CAYENCHAT_TEST_DIR` names for a test build, created
/// readable only by the user when it is missing. `None` when it is unset or
/// empty. It is for trying what must survive a restart (the window layout,
/// the settings) in a build that otherwise starts empty every time; it also
/// holds that build's credentials file, so it should be a directory of its
/// own.
#[cfg(any(test, feature = "test-build"))]
fn fixed_test_directory(value: Option<std::ffi::OsString>) -> Result<Option<PathBuf>, String> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let directory = PathBuf::from(value);
    if !directory.is_absolute() {
        return Err("CAYENCHAT_TEST_DIR must be an absolute path.".into());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&directory)
        .map_err(|error| format!("Could not create CAYENCHAT_TEST_DIR: {error}"))?;
    // A directory that existed already keeps its permissions, and a test
    // build keeps its credentials file here: refuse one other users can read.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&directory)
            .map_err(|error| format!("Could not check CAYENCHAT_TEST_DIR: {error}"))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err(format!(
                "CAYENCHAT_TEST_DIR is accessible by other users (mode {:o}); run chmod 700 on it.",
                mode & 0o777
            ));
        }
    }
    Ok(Some(directory))
}

/// A test build's configuration directory: new and empty for every launch,
/// under the system temporary directory, readable only by the user. Unless
/// `CAYENCHAT_TEST_DIR` names a directory, which is then used and kept.
#[cfg(feature = "test-build")]
pub fn test_build_directory() -> Result<PathBuf, String> {
    static DIRECTORY: std::sync::OnceLock<Result<PathBuf, String>> = std::sync::OnceLock::new();
    DIRECTORY
        .get_or_init(|| {
            if let Some(fixed) = fixed_test_directory(std::env::var_os("CAYENCHAT_TEST_DIR"))? {
                return Ok(fixed);
            }
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_millis())
                .unwrap_or_default();
            let directory =
                std::env::temp_dir().join(format!("cayenchat-test-{}-{stamp}", std::process::id()));
            let mut builder = fs::DirBuilder::new();
            // A fresh directory: creating one that exists fails.
            builder.recursive(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(&directory)
                .map(|()| directory)
                .map_err(|error| format!("Could not create the test settings directory: {error}"))
        })
        .clone()
}

pub fn load() -> Result<Option<Settings>, String> {
    load_from(&settings_path()?)
}

pub fn save(settings: &Settings) -> Result<(), String> {
    save_to(&settings_path()?, settings)
}

/// Turns off password saving for a profile in the saved file. The caller
/// deletes the secrets from the credential store.
pub fn clear_saved_passwords(server_id: &str) -> Result<(), String> {
    let path = settings_path()?;
    clear_saved_passwords_from(&path, server_id)
}

fn clear_saved_passwords_from(path: &Path, server_id: &str) -> Result<(), String> {
    let Some(mut settings) = load_from(path)? else {
        return Ok(());
    };
    if let Some(server) = settings
        .servers
        .iter_mut()
        .find(|server| server.id == server_id)
    {
        server.remember_passwords = false;
        save_to(path, &settings)?;
    }
    Ok(())
}

/// The hover popups became dark by default and gained a text color. A file
/// without `url_tooltip_text_color` predates that, and the settings window
/// saved every color, so the former defaults (white popup with a blue link,
/// dark gray with a light blue link) are in it even where the user never
/// chose them. Those exact values move to the new defaults; any other color
/// the user picked is kept. Once the file is saved with the text color, later
/// choices of the old values stay. A user who had chosen exactly an old
/// default loses it once; that cannot be told apart.
fn migrate_hover_popup_defaults(value: &mut serde_json::Value) {
    let Some(appearance) = value
        .get_mut("appearance")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    if appearance.contains_key("url_tooltip_text_color") {
        return;
    }
    fn replace(
        colors: &mut serde_json::Map<String, serde_json::Value>,
        key: &str,
        old: &[&str],
        new: &str,
    ) {
        let is_old = colors
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| old.iter().any(|old| old.eq_ignore_ascii_case(value)));
        if is_old {
            colors.insert(key.into(), new.into());
        }
    }
    replace(
        appearance,
        "url_tooltip_color",
        &["#FFFFFF", "#2A2D32"],
        HOVER_POPUP_COLOR,
    );
    replace(
        appearance,
        "url_tooltip_link_color",
        &["#0645AD"],
        HOVER_POPUP_LINK_COLOR,
    );
    if let Some(dark) = appearance
        .get_mut("dark")
        .and_then(serde_json::Value::as_object_mut)
    {
        replace(dark, "url_tooltip_color", &["#2A2D32"], HOVER_POPUP_COLOR);
        replace(
            dark,
            "url_tooltip_link_color",
            &["#78AAFF"],
            HOVER_POPUP_LINK_COLOR,
        );
    }
}

/// Moves the old application-wide `appearance.user_avatars` into every server
/// that has no value of its own, then drops it, so a file is migrated once
/// and the old key is never written back (D023). A missing or non-boolean
/// old value reads as off.
fn move_legacy_user_avatars(value: &mut serde_json::Value) {
    let Some(appearance) = value
        .get_mut("appearance")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    let Some(old) = appearance.remove("user_avatars") else {
        return;
    };
    let old = old.as_bool().unwrap_or(false);
    let Some(servers) = value
        .get_mut("servers")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for server in servers.iter_mut().filter_map(|s| s.as_object_mut()) {
        server
            .entry("user_avatars")
            .or_insert(serde_json::Value::Bool(old));
    }
}

/// Reads and migrates settings from `path`; `None` when there is no file.
/// [`load`] uses the platform path; tests pass their own.
pub fn load_from(path: &Path) -> Result<Option<Settings>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Could not read settings: {error}")),
    };
    parse_settings(
        &bytes,
        &format!("Settings were left unchanged at {}.", path.display()),
    )
    .map(Some)
}

/// Parses and migrates the bytes of a settings file. `unchanged` is the
/// sentence the errors about an unsupported version end with.
fn parse_settings(bytes: &[u8], unchanged: &str) -> Result<Settings, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("Could not parse settings: {error}"))?;
    let mut value = value;
    move_legacy_user_avatars(&mut value);
    migrate_hover_popup_defaults(&mut value);
    let version = value.get("version").and_then(serde_json::Value::as_u64);
    if version.is_some_and(|version| version >= MIN_SETTINGS_VERSION)
        && value
            .get("servers")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|servers| {
                servers.iter().any(|server| {
                    server.as_object().is_some_and(|server| {
                        server.contains_key("server_password")
                            || server.contains_key("sasl_password")
                    })
                })
            })
    {
        return Err(format!(
            "Settings contain plaintext password fields from an unsupported format. \
             Restore a supported settings file or start with fresh settings. {unchanged}"
        ));
    }
    let settings = match version {
        Some(version)
            if (MIN_SETTINGS_VERSION..=u64::from(SETTINGS_VERSION)).contains(&version) =>
        {
            serde_json::from_value::<Settings>(value)
                .map(Settings::normalize)
                .map_err(|error| format!("Could not parse settings: {error}"))?
        }
        Some(version) if version < MIN_SETTINGS_VERSION => {
            return Err(format!(
                "Settings version {version} is older than this app supports ({}–{SETTINGS_VERSION}). \
                 Start with fresh settings or restore a backup from a supported version. \
                 {unchanged}",
                MIN_SETTINGS_VERSION
            ));
        }
        Some(version) if version > u64::from(SETTINGS_VERSION) => {
            return Err(format!(
                "Settings version {version} is newer than this app supports ({MIN_SETTINGS_VERSION}–{SETTINGS_VERSION}). \
                 Update CayenChat to a version that supports these settings. \
                 {unchanged}"
            ));
        }
        _ => {
            return Err(format!(
                "The settings version is missing or invalid; this app supports versions {MIN_SETTINGS_VERSION}–{SETTINGS_VERSION}. \
                 Restore a valid settings file from a backup. {unchanged}"
            ));
        }
    };
    Ok(settings)
}

/// [`save`], but returns only once the file is on disk. This waits for the
/// disk, so call it off the UI thread, and only where something irreversible
/// follows the save (such as deleting the secrets of the old credential store).
pub fn save_durable(settings: &Settings) -> Result<(), String> {
    write_settings(&settings_path()?, settings, private_file::Flush::Disk)
}

/// Writes settings to `path`, readable only by the user, replacing the file
/// whole or not at all.
pub fn save_to(path: &Path, settings: &Settings) -> Result<(), String> {
    // The settings window saves on the UI thread, so the file is not flushed.
    write_settings(path, settings, private_file::Flush::Skip)
}

fn write_settings(
    path: &Path,
    settings: &Settings,
    flush: private_file::Flush,
) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(&settings.clone().normalize())
        .map_err(|error| format!("Could not serialize settings: {error}"))?;
    private_file::write(path, &bytes, flush)
        .map_err(|error| format!("Could not write settings: {error}"))
}

/// Copies a settings file that could not be loaded next to it, so the next
/// save, which replaces it, does not lose it (for example settings from a
/// newer version, or a file edited by hand). Returns the copy's path.
pub fn keep_unreadable_copy() -> Result<PathBuf, String> {
    keep_unreadable_copy_of(&settings_path()?)
}

/// [`keep_unreadable_copy`] for the settings file at `path`.
pub fn keep_unreadable_copy_of(path: &Path) -> Result<PathBuf, String> {
    let bytes = fs::read(path).map_err(|error| format!("Could not read settings: {error}"))?;
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let copy = path.with_file_name(format!("settings-unreadable-{seconds}.json"));
    private_file::write(&copy, &bytes, private_file::Flush::Skip)
        .map_err(|error| format!("Could not copy the unreadable settings: {error}"))?;
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CayenChat and Cayenslate run side by side (#1587): what is each
    /// product's own must never be the other's, and what is shared (the
    /// daemon, the models) is one place by construction, not by two
    /// functions that happen to agree.
    #[test]
    fn the_two_products_have_their_own_settings_doors_and_keys() {
        let settings = settings_path().unwrap();
        let slate_settings = cayenslate_settings_path().unwrap();
        assert_ne!(settings, slate_settings);
        assert_ne!(
            translation_ipc_path().unwrap(),
            cayenslate_ipc_path().unwrap()
        );
        assert_ne!(
            SecretKey::TranslationServerKey.name(),
            SecretKey::CayenslateServerKey.name()
        );
        // Shared: one daemon destination and one model directory, neither
        // named after a product's own settings.
        let daemon = translation_daemon_path().unwrap();
        assert_ne!(daemon, translation_ipc_path().unwrap());
        assert_ne!(daemon, cayenslate_ipc_path().unwrap());
        assert!(translation_model_directory().unwrap().ends_with("models"));
    }

    #[test]
    fn disabled_auto_join_entries_stay_saved_but_are_not_joined() {
        let mut profile = ServerProfile {
            channels: "#a, -#b ,#c,,-".into(),
            ..Default::default()
        };
        let entries = profile.auto_join_entries();
        assert_eq!(
            entries.iter().map(|e| e.enabled).collect::<Vec<_>>(),
            [true, false, true]
        );
        assert_eq!(profile.channels(), ["#a", "#c"]);
        // Order is kept, and names cannot break the list format.
        let mut entries = entries;
        entries.swap(0, 2);
        entries[1].name = "#x y,z".into();
        profile.set_auto_join_entries(&entries);
        assert_eq!(profile.channels, "#c,-#xyz,#a");
        assert_eq!(profile.channels(), ["#c", "#a"]);
    }

    #[test]
    fn a_host_change_ignores_spaces_and_case_and_forgets_only_what_is_sent_as_is() {
        let mut profile = ServerProfile {
            host: "Irc.Example.org".into(),
            server_saved: true,
            sasl_saved: true,
            sasl_key_saved: true,
            ..Default::default()
        };
        profile.note_channel_key("#a", true);
        assert!(!profile.host_differs("  irc.example.ORG "));
        assert!(profile.host_differs("irc.other.org"));
        let keys = profile.host_bound_secret_keys();
        assert!(keys.contains(&profile.server_password_key()));
        assert!(keys.contains(&profile.sasl_password_key()));
        assert!(keys.contains(&SecretKey::channel_key(&profile.id, "#a")));
        assert!(!keys.contains(&profile.sasl_key_key()));
        assert!(profile.has_host_bound_secrets());
        profile.forget_host_bound_secrets();
        assert!(!profile.has_host_bound_secrets());
        assert!(profile.sasl_key_saved);
        assert!(!profile.channel_key_scan_pending());
        assert_eq!(profile.host_bound_secret_keys().len(), 2);
    }

    #[test]
    fn channel_key_notes_limit_the_channels_read_from_the_store() {
        let mut profile = ServerProfile {
            channels: "#a,#b,-#c".into(),
            ..Default::default()
        };
        assert!(!profile.channel_key_scan_pending());
        assert!(profile.channels_to_read_keys_for().is_empty());
        assert!(profile.note_channel_key("#B", true));
        assert!(!profile.note_channel_key("#b", true), "no change");
        assert!(profile.note_channel_key("#c", true));
        // A disabled entry is not joined, so not read.
        assert_eq!(profile.channels_to_read_keys_for(), ["#b"]);
        assert!(profile.note_channel_key("#b", false));
        assert!(!profile.note_channel_key("#b", false), "no change");
        assert!(profile.channels_to_read_keys_for().is_empty());
        // A file from before the note reads everything once.
        profile.keyed_channels = None;
        assert!(profile.channel_key_scan_pending());
        assert!(
            !profile.note_channel_key("#a", true),
            "ignored before the scan"
        );
        assert!(profile.channel_key_scan_pending());
        assert_eq!(profile.channels_to_read_keys_for(), ["#a", "#b"]);
    }

    #[test]
    fn key_saved_during_pending_scan_is_read_by_it() {
        let mut profile = ServerProfile {
            channels: "#a".into(),
            keyed_channels: None,
            ..Default::default()
        };
        // A channel the scan reads anyway needs no early note.
        assert!(!profile.note_channel_key("#A", true));
        // One outside the auto-join list is kept for the scan (#997).
        assert!(profile.note_channel_key("#Other", true));
        assert!(!profile.note_channel_key("#other", true), "no change");
        assert!(profile.channel_key_scan_pending());
        assert_eq!(profile.channels_to_read_keys_for(), ["#a", "#Other"]);
        assert!(
            profile
                .channel_key_secret_keys()
                .contains(&SecretKey::channel_key(&profile.id, "#Other"))
        );
        assert!(profile.has_host_bound_secrets());
        // A removal before the scan drops it again.
        assert!(profile.note_channel_key("#OTHER", false));
        assert_eq!(profile.channels_to_read_keys_for(), ["#a"]);
        // It survives a round trip and is dropped with the server's secrets.
        profile.note_channel_key("#Other", true);
        profile.forget_host_bound_secrets();
        assert!(profile.early_keyed_channels.is_empty());
    }

    #[test]
    fn connection_secret_keys_include_channel_keys() {
        let mut settings = Settings::default();
        let profile = settings.add_server("irc.example.net");
        profile.channels = "#a,-#b".into();
        profile.keyed_channels = Some(vec!["#Noted".into()]);
        let id = profile.id.clone();
        let keys = settings.connection_secret_keys();
        assert!(keys.contains(&SecretKey::channel_key(&id, "#noted")));
        assert!(!keys.contains(&SecretKey::channel_key(&id, "#a")));
        // A file from before the note: the channels the first scan reads.
        settings.selected_profile_mut().unwrap().keyed_channels = None;
        let keys = settings.connection_secret_keys();
        assert!(keys.contains(&SecretKey::channel_key(&id, "#a")));
        assert!(!keys.contains(&SecretKey::channel_key(&id, "#b")));
    }

    #[test]
    fn switching_backends_moves_channel_keys_and_leaves_none_behind() {
        use credentials::{CredentialStore, MemoryBackend, Secret};
        use std::sync::Arc;
        let mut settings = Settings::default();
        let profile = settings.add_server("irc.example.net");
        profile.channels = "#a".into();
        profile.keyed_channels = Some(vec!["#a".into()]);
        let key = SecretKey::channel_key(&profile.id, "#a");
        let from = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::LocalFile,
        )));
        let to = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        from.set(&key, &Secret::new("hunter2")).unwrap();
        let copied =
            credentials::copy_secrets(&from, &to, &settings.connection_secret_keys()).unwrap();
        assert!(copied.remove_originals(&from).is_empty());
        assert_eq!(copied.count(), 1);
        assert!(from.get(&key).unwrap().is_none());
        assert_eq!(to.get(&key).unwrap().unwrap().expose(), "hunter2");
    }

    #[test]
    fn channel_key_notes_round_trip_and_are_cleaned_on_load() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        let server = settings.add_server("irc.example.net");
        server.note_channel_key("#a", true);
        let id = server.id.clone();
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(
            loaded.profile(&id).unwrap().keyed_channels,
            Some(vec!["#a".into()])
        );

        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let server = value["servers"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|server| server["id"] == id.as_str())
            .unwrap();
        server["keyed_channels"] = serde_json::json!(["#a", "#A", "bad name", "#x y", "#ok"]);
        fs::write(&path, value.to_string()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(
            loaded.profile(&id).unwrap().keyed_channels,
            Some(vec!["#a".into(), "#ok".into()])
        );

        let server = value["servers"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|server| server["id"] == id.as_str())
            .unwrap();
        server.as_object_mut().unwrap().remove("keyed_channels");
        fs::write(&path, value.to_string()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(loaded.profile(&id).unwrap().channel_key_scan_pending());
    }

    #[test]
    fn encoding_names_parse_to_the_canonical_encoding() {
        for encoding in TextEncoding::ALL {
            assert_eq!(TextEncoding::parse(encoding.label()), Some(encoding));
            assert_eq!(
                TextEncoding::parse(&encoding.label().to_lowercase()),
                Some(encoding)
            );
        }
        let mut labels: Vec<_> = TextEncoding::ALL.map(TextEncoding::label).to_vec();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), 15);
        for (name, expected) in [
            // The former `7bit-jis` (#942).
            ("7BIT-JIS", TextEncoding::Iso2022Jp),
            ("7bit_jis", TextEncoding::Iso2022Jp),
            ("shift-jis", TextEncoding::ShiftJis),
            ("sjis", TextEncoding::ShiftJis),
            ("CP949", TextEncoding::EucKr),
            ("windows-949", TextEncoding::EucKr),
            ("CP866", TextEncoding::Ibm866),
            ("MacCyrillic", TextEncoding::XMacCyrillic),
            ("utf8", TextEncoding::Utf8),
            ("cp1251", TextEncoding::Windows1251),
        ] {
            assert_eq!(TextEncoding::parse(name), Some(expected), "{name}");
        }
        // Never taken for another encoding.
        for name in ["", "latin1", "ISO-8859-1", "klingon", "utf-16"] {
            assert_eq!(TextEncoding::parse(name), None, "{name}");
        }
    }

    #[test]
    fn the_former_7bit_jis_is_read_as_iso_2022_jp() {
        let saved: ChannelCharset = serde_json::from_str(
            r##"{"channel":"#a","decode":"seven_bit_jis","encode":"seven_bit_jis"}"##,
        )
        .unwrap();
        assert_eq!(saved.decode, Some(TextEncoding::Iso2022Jp));
        assert_eq!(saved.encode, Some(TextEncoding::Iso2022Jp));
        let json = serde_json::to_string(&saved).unwrap();
        assert!(json.contains(r#""encode":"iso2022_jp""#), "{json}");
        let server: TextEncoding = serde_json::from_str(r#""seven_bit_jis""#).unwrap();
        assert_eq!(server, TextEncoding::Iso2022Jp);
    }

    #[test]
    fn channel_charsets_are_set_replaced_removed_and_limited() {
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let mut profile = ServerProfile::new("a".into(), "irc.example.net");
        // The prefix alone is a channel name some servers allow.
        for name in ["#", "&", "!"] {
            assert!(valid_charset_channel(name));
        }
        let long = "#".repeat(MAX_CHARSET_CHANNEL_BYTES + 1);
        for invalid in ["", "a", "#a b", "#a,b", long.as_str()] {
            assert!(
                profile
                    .set_channel_charset(invalid, None, None, Some(CharRefMode::Off), same)
                    .is_err()
            );
        }
        assert!(profile.channel_charset("#a", same).is_none());
        profile
            .set_channel_charset("#A", Some(TextEncoding::Koi8R), None, None, same)
            .unwrap();
        profile
            .set_channel_charset("#a", None, Some(TextEncoding::Big5), None, same)
            .unwrap();
        assert_eq!(profile.channel_charsets.len(), 1);
        let entry = profile.channel_charset("#A", same).unwrap();
        assert_eq!(entry.decode, None);
        assert_eq!(entry.encode, Some(TextEncoding::Big5));
        profile
            .set_channel_charset("#a", None, None, None, same)
            .unwrap();
        assert!(profile.channel_charsets.is_empty());
        for index in 0..MAX_CHANNEL_CHARSETS {
            profile
                .set_channel_charset(
                    &format!("#c{index}"),
                    Some(TextEncoding::Gbk),
                    None,
                    None,
                    same,
                )
                .unwrap();
        }
        assert!(
            profile
                .set_channel_charset("#more", Some(TextEncoding::Gbk), None, None, same)
                .is_err()
        );
        // An existing one can still change.
        profile
            .set_channel_charset("#c0", Some(TextEncoding::Big5), None, None, same)
            .unwrap();
    }

    #[test]
    fn channel_charsets_persist_per_server_and_unusable_entries_are_dropped() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let same = |a: &str, b: &str| a == b;
        let mut settings = Settings::default();
        settings.add_server("");
        settings.selected_profile_mut().unwrap().host = "one.example.net".into();
        settings
            .selected_profile_mut()
            .unwrap()
            .set_channel_charset(
                "#がが",
                Some(TextEncoding::Iso2022Jp),
                Some(TextEncoding::EucJp),
                None,
                same,
            )
            .unwrap();
        settings.add_server("");
        settings.selected_profile_mut().unwrap().host = "two.example.net".into();
        let profile = settings.selected_profile_mut().unwrap();
        profile.channel_charsets = vec![
            ChannelCharset {
                channel: "#ok".into(),
                decode: Some(TextEncoding::Gbk),
                encode: None,
                char_refs: None,
            },
            ChannelCharset {
                channel: "#none".into(),
                decode: None,
                encode: None,
                char_refs: None,
            },
            ChannelCharset {
                channel: "nick".into(),
                decode: Some(TextEncoding::Gbk),
                encode: None,
                char_refs: None,
            },
            ChannelCharset {
                channel: "#a b".into(),
                decode: Some(TextEncoding::Gbk),
                encode: None,
                char_refs: None,
            },
        ];
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        let [one, two] = loaded.servers.as_slice() else {
            panic!("two servers");
        };
        assert_eq!(one.channel_charsets.len(), 1);
        assert_eq!(one.channel_charsets[0].channel, "#がが");
        assert_eq!(
            one.channel_charsets[0].decode,
            Some(TextEncoding::Iso2022Jp)
        );
        assert_eq!(one.channel_charsets[0].encode, Some(TextEncoding::EucJp));
        assert_eq!(two.channel_charsets.len(), 1);
        assert_eq!(two.channel_charsets[0].channel, "#ok");
        assert!(two.channel_charset("#がが", same).is_none());
    }

    #[test]
    fn settings_round_trip_without_secrets() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("");
        settings.selected_profile_mut().unwrap().host = "irc.example.net".into();
        settings.selected_profile_mut().unwrap().port = 6697;
        settings.selected_profile_mut().unwrap().use_tls = true;
        settings
            .selected_profile_mut()
            .unwrap()
            .verify_tls_certificates = false;
        settings.selected_profile_mut().unwrap().encoding = TextEncoding::Iso2022Jp;
        let profile = settings.selected_profile_mut().unwrap();
        profile.nickname = "alice".into();
        profile.channels = "#one, #two".into();
        profile.sasl_enabled = true;
        profile.sasl_username = "account".into();
        profile.connect_on_startup = true;
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(settings.clone()));
        assert_eq!(
            settings.selected_profile().unwrap().channels(),
            ["#one", "#two"]
        );
        assert_eq!(settings.selected_profile().unwrap().host, "irc.example.net");
        assert_eq!(
            settings.ordered_servers().next().unwrap().host,
            "irc.example.net"
        );
        let file_text = fs::read_to_string(path).unwrap();
        assert!(!file_text.contains("server_password"));
        assert!(!file_text.contains("sasl_password"));
    }

    #[test]
    fn realname_is_per_profile_and_absent_in_older_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        // A version 15 file from before the setting existed.
        let original = serde_json::json!({
            "version": 15,
            "selected_server": "custom-1",
            "servers": [{
                "id": "custom-1", "custom": true, "host": "irc.example.net",
                "port": 6697, "use_tls": true, "encoding": "utf8",
                "nickname": "alice", "username": "ident"
            }],
            "credential_backend": "system"
        });
        fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.selected_profile().unwrap().realname, "");
        assert_eq!(settings.selected_profile().unwrap().username, "ident");

        settings.selected_profile_mut().unwrap().realname = "Alice Liddell".into();
        settings.add_server("irc.example.org");
        save_to(&path, &settings).unwrap();
        let reloaded = load_from(&path).unwrap().unwrap();
        let realnames: Vec<_> = reloaded
            .servers
            .iter()
            .map(|server| server.realname.as_str())
            .collect();
        assert_eq!(realnames, ["Alice Liddell", ""]);
    }

    #[test]
    fn an_unreadable_file_is_copied_before_a_save_replaces_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let newer = br#"{"version": 9999, "servers": []}"#;
        fs::write(&path, newer).unwrap();
        assert!(load_from(&path).is_err());
        let copy = keep_unreadable_copy_of(&path).unwrap();
        save_to(&path, &Settings::default()).unwrap();
        assert_eq!(fs::read(copy).unwrap(), newer);
        assert_eq!(load_from(&path).unwrap(), Some(Settings::default()));
    }

    #[test]
    fn quit_message_is_per_profile_and_absent_in_older_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let original = serde_json::json!({
            "version": 15,
            "selected_server": "custom-1",
            "servers": [{
                "id": "custom-1", "custom": true, "host": "irc.example.net",
                "port": 6697, "use_tls": true, "encoding": "utf8",
                "nickname": "alice", "username": "ident"
            }],
            "credential_backend": "system"
        });
        fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.selected_profile().unwrap().quit_message, "");

        settings.selected_profile_mut().unwrap().quit_message = "Back soon".into();
        settings.add_server("irc.example.org");
        save_to(&path, &settings).unwrap();
        let reloaded = load_from(&path).unwrap().unwrap();
        let messages: Vec<_> = reloaded
            .servers
            .iter()
            .map(|server| server.quit_message.as_str())
            .collect();
        assert_eq!(messages, ["Back soon", ""]);
    }

    #[test]
    fn sleep_quit_message_is_per_profile_and_absent_in_older_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let original = serde_json::json!({
            "version": 15,
            "selected_server": "custom-1",
            "servers": [{
                "id": "custom-1", "custom": true, "host": "irc.example.net",
                "port": 6697, "use_tls": true, "encoding": "utf8",
                "nickname": "alice", "username": "ident", "quit_message": "Bye"
            }],
            "credential_backend": "system"
        });
        fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.selected_profile().unwrap().sleep_quit_message, "");

        settings.selected_profile_mut().unwrap().sleep_quit_message = "Zzz".into();
        settings.add_server("irc.example.org");
        save_to(&path, &settings).unwrap();
        let reloaded = load_from(&path).unwrap().unwrap();
        let messages: Vec<_> = reloaded
            .servers
            .iter()
            .map(|server| {
                (
                    server.quit_message.as_str(),
                    server.sleep_quit_message.as_str(),
                )
            })
            .collect();
        assert_eq!(messages, [("Bye", "Zzz"), ("", "")]);
    }

    #[test]
    fn part_message_is_per_profile_and_absent_in_older_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let original = serde_json::json!({
            "version": 15,
            "selected_server": "custom-1",
            "servers": [{
                "id": "custom-1", "custom": true, "host": "irc.example.net",
                "port": 6697, "use_tls": true, "encoding": "utf8",
                "nickname": "alice", "username": "ident"
            }],
            "credential_backend": "system"
        });
        fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.selected_profile().unwrap().part_message, "");

        let profile = settings.selected_profile_mut().unwrap();
        profile.part_message = "またね".into();
        profile.quit_message = "Bye".into();
        settings.add_server("irc.example.org");
        save_to(&path, &settings).unwrap();
        let reloaded = load_from(&path).unwrap().unwrap();
        let messages: Vec<_> = reloaded
            .servers
            .iter()
            .map(|server| (server.part_message.as_str(), server.quit_message.as_str()))
            .collect();
        assert_eq!(messages, [("またね", "Bye"), ("", "")]);
    }

    #[test]
    fn display_name_is_per_profile_and_absent_in_older_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let original = serde_json::json!({
            "version": 15,
            "selected_server": "custom-1",
            "servers": [{
                "id": "custom-1", "custom": true, "host": "irc.example.net",
                "port": 6697, "use_tls": true, "encoding": "utf8",
                "nickname": "alice", "username": "ident"
            }],
            "credential_backend": "system"
        });
        fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.selected_profile().unwrap().display_name, "");

        settings.selected_profile_mut().unwrap().display_name = "ex".into();
        settings.add_server("irc.example.org");
        save_to(&path, &settings).unwrap();
        let reloaded = load_from(&path).unwrap().unwrap();
        let names: Vec<_> = reloaded
            .servers
            .iter()
            .map(|server| server.display_name.as_str())
            .collect();
        assert_eq!(names, ["ex", ""]);
    }

    #[test]
    fn legacy_channel_notice_setting_is_ignored() {
        let old = serde_json::json!({
            "enabled": true,
            "mentions": true,
            "keyword_alerts": true,
            "private_messages": true,
            "channel_notices": true
        });
        let notifications: Notifications = serde_json::from_value(old).unwrap();
        assert_eq!(notifications, Notifications::default());
        let saved = serde_json::to_value(&notifications).unwrap();
        assert!(saved.get("channel_notices").is_none());
    }

    #[test]
    fn supported_profile_versions_preserve_connection_settings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        // Versions 11–12 kept one application-wide identity (see D017).
        for version in 11..=12 {
            let original = serde_json::json!({
                "version": version,
                "selected_server": "custom-1",
                "servers": [{
                    "id": "custom-1", "custom": true, "host": "irc.example.net",
                    "port": 6697, "use_tls": true, "encoding": "utf8",
                    "remember_passwords": true
                }],
                "nickname": "alice", "username": "ident",
                "channels": "#test", "sasl_enabled": true, "sasl_username": "account",
                "credential_backend": "system"
            });
            let bytes = serde_json::to_vec(&original).unwrap();
            fs::write(&path, &bytes).unwrap();
            let settings = load_from(&path).unwrap().unwrap();
            assert_eq!(settings.version, SETTINGS_VERSION);
            assert_eq!(settings.selected_profile().unwrap().id, "custom-1");
            assert_eq!(settings.selected_profile().unwrap().host, "irc.example.net");
            assert_eq!(settings.selected_profile().unwrap().port, 6697);
            assert!(settings.selected_profile().unwrap().use_tls);
            assert!(settings.selected_profile().unwrap().remember_passwords);
            let profile = settings.selected_profile().unwrap();
            assert_eq!(profile.nickname, "alice");
            assert_eq!(profile.username, "ident");
            assert_eq!(profile.channels, "#test");
            assert!(profile.sasl_enabled);
            assert_eq!(profile.sasl_mechanism, SaslMechanism::Plain);
            assert_eq!(profile.sasl_username, "account");
            assert_eq!(settings.notifications, Notifications::default());
            assert_eq!(fs::read(&path).unwrap(), bytes);
            save_to(&path, &settings).unwrap();
            assert_eq!(load_from(&path).unwrap(), Some(settings));
        }
    }

    #[test]
    fn shared_identity_moves_only_into_the_selected_server() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let old = serde_json::json!({
            "version": 12,
            "selected_server": "custom-1",
            "servers": [
                {"id": "custom-1", "custom": true, "host": "irc.example.net",
                 "port": 6697, "use_tls": true, "encoding": "utf8",
                 "remember_passwords": true},
                {"id": "custom-2", "custom": true, "host": "irc.example.org",
                 "port": 7000, "use_tls": true, "encoding": "iso2022_jp",
                 "verify_tls_certificates": false, "remember_passwords": true}
            ],
            "nickname": "alice", "username": "ident", "channels": "#a,#b",
            "sasl_enabled": true, "sasl_username": "account",
            "connect_on_startup": true
        });
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(
            settings.servers.len(),
            2,
            "the unused IRCnet presets are dropped"
        );
        let selected = settings.profile("custom-1").unwrap();
        assert_eq!(selected.nickname, "alice");
        assert_eq!(selected.username, "ident");
        assert_eq!(selected.channels(), ["#a", "#b"]);
        assert_eq!(selected.sasl_username, "account");
        assert!(selected.sasl_enabled && selected.connect_on_startup);
        assert!(
            !selected.allow_plaintext_pass,
            "absent means TLS is required for passwords"
        );

        // The other server keeps its connection details and saved-password
        // choice (its credentials stay under its ID) but gets no copy of the
        // shared identity, channels or account.
        let other = settings.profile("custom-2").unwrap();
        assert_eq!(
            (other.host.as_str(), other.port, other.use_tls),
            ("irc.example.org", 7000, true)
        );
        assert_eq!(other.encoding, TextEncoding::Iso2022Jp);
        assert!(!other.verify_tls_certificates && other.remember_passwords);
        assert!(other.nickname.is_empty() && other.username.is_empty());
        assert!(other.channels().is_empty() && other.sasl_username.is_empty());
        assert!(!other.sasl_enabled && !other.connect_on_startup);
        assert_eq!(other.ircv3, Ircv3Preferences::default());

        // Version 13 keeps each server's values and writes no shared identity.
        settings.servers[1].nickname = "bob".into();
        settings.servers[1].channels = "#c".into();
        save_to(&path, &settings).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["version"], SETTINGS_VERSION);
        for key in [
            "nickname",
            "username",
            "channels",
            "sasl_enabled",
            "connect_on_startup",
        ] {
            assert!(saved.get(key).is_none(), "{key} is per server now");
        }
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.profile("custom-1").unwrap().nickname, "alice");
        assert_eq!(loaded.profile("custom-2").unwrap().nickname, "bob");
        assert_eq!(loaded.profile("custom-2").unwrap().channels(), ["#c"]);
    }

    #[test]
    fn the_key_of_ecdsa_has_its_own_note_and_store_entry() {
        let mut settings = Settings::default();
        let profile = settings.add_server("irc.example.net");
        profile.sasl_enabled = true;
        profile.sasl_mechanism = SaslMechanism::EcdsaNist256pChallenge;
        assert!(!profile.sasl_secret_saved());
        assert_eq!(profile.sasl_secret_key(), profile.sasl_key_key());
        profile.set_sasl_secret_saved(true);
        assert!(profile.sasl_key_saved && !profile.sasl_password_saved());
        // Choosing another mechanism looks at the password's note again.
        profile.sasl_mechanism = SaslMechanism::Plain;
        assert!(!profile.sasl_secret_saved());
        assert_eq!(profile.sasl_secret_key(), profile.sasl_password_key());
        let id = profile.id.clone();
        assert!(
            settings
                .connection_secret_keys()
                .contains(&SecretKey::sasl_key(&id))
        );
        // The file holds the note, never a key.
        let text = serde_json::to_string(&settings).unwrap();
        assert!(text.contains("sasl_key_saved"));
    }

    #[test]
    fn sasl_mechanism_is_kept_per_server_and_defaults_to_plain() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("irc.example.net");
        let profile = settings.selected_profile_mut().unwrap();
        assert_eq!(profile.sasl_mechanism, SaslMechanism::Plain);
        profile.use_tls = true;
        profile.sasl_enabled = true;
        profile.sasl_mechanism = SaslMechanism::ScramSha256;
        save_to(&path, &settings).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(r#""sasl_mechanism": "scram_sha256""#),
            "{text}"
        );
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(
            loaded.selected_profile().unwrap().sasl_mechanism,
            SaslMechanism::ScramSha256
        );
        for mechanism in SaslMechanism::ALL {
            let json = serde_json::to_string(&mechanism).unwrap();
            assert_eq!(
                serde_json::from_str::<SaslMechanism>(&json).unwrap(),
                mechanism
            );
        }
    }

    #[test]
    fn shared_identity_is_not_guessed_when_the_selection_is_unknown() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let server = |id: &str, host: &str| {
            serde_json::json!({"id": id, "custom": true, "host": host, "port": 6697,
                "use_tls": true, "encoding": "utf8"})
        };
        for (selected, servers, owner) in [
            // The selection names a server that is gone: nobody is guessed.
            (
                "custom-9",
                vec![
                    server("custom-1", "a.example"),
                    server("custom-2", "b.example"),
                ],
                None,
            ),
            // No selection at all.
            (
                "",
                vec![
                    server("custom-1", "a.example"),
                    server("custom-2", "b.example"),
                ],
                None,
            ),
            // A single remaining server is unambiguous.
            (
                "custom-9",
                vec![server("custom-1", "a.example")],
                Some("custom-1"),
            ),
        ] {
            let old = serde_json::json!({
                "version": 12, "selected_server": selected, "servers": servers,
                "nickname": "alice", "username": "ident", "channels": "#a",
                "sasl_enabled": true, "sasl_username": "account",
                "connect_on_startup": true
            });
            fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
            let settings = load_from(&path).unwrap().unwrap();
            for profile in &settings.servers {
                let owns = Some(profile.id.as_str()) == owner;
                assert_eq!(
                    profile.nickname == "alice",
                    owns,
                    "{selected} {}",
                    profile.id
                );
                assert_eq!(profile.channels == "#a", owns);
                assert_eq!(profile.sasl_enabled, owns);
                assert_eq!(profile.connect_on_startup, owns);
            }
        }
    }

    #[test]
    fn per_server_settings_survive_loading_even_when_identical() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        for host in ["a.example", "b.example"] {
            let profile = settings.add_server(host);
            // The same values on purpose: they are not mistakes to undo.
            profile.nickname = "alice".into();
            profile.username = "ident".into();
            profile.channels = "#shared".into();
            profile.use_tls = true;
            profile.sasl_enabled = true;
            profile.sasl_username = "account".into();
            profile.remember_passwords = true;
            profile.connect_on_startup = true;
        }
        settings.servers[1].ircv3.batch = true;
        settings.servers[1].allow_plaintext_pass = true;
        for version in 13..=SETTINGS_VERSION {
            let mut file = serde_json::to_value(&settings).unwrap();
            file["version"] = version.into();
            fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
            let loaded = load_from(&path).unwrap().unwrap();
            assert_eq!(loaded.servers, settings.servers, "version {version}");
            save_to(&path, &loaded).unwrap();
            assert_eq!(load_from(&path).unwrap().unwrap().servers, settings.servers);
        }
    }

    #[test]
    fn new_settings_have_no_servers_and_presets_are_only_suggestions() {
        let mut settings = Settings::default();
        assert!(settings.servers.is_empty());
        assert!(settings.selected_profile().is_none());
        let added = settings.add_server(PRESETS[2].host);
        assert_eq!(added.host, "irc6.ircnet.ne.jp");
        assert!(PRESETS.iter().any(|p| p.host == "dev.ircnet.ne.jp"));
        assert_eq!(PRESETS[0].host, "irc.ircnet.com", "the default suggestion");
        let hosts: HashSet<_> = PRESETS.iter().map(|p| p.host).collect();
        assert_eq!(hosts.len(), PRESETS.len(), "no host is listed twice");
        assert!(
            added.id.starts_with("custom-"),
            "a fresh ID, not a preset's"
        );
        settings.remove_selected_server();
        assert!(settings.servers.is_empty());
        assert_eq!(settings.selected_server, "");
        // An empty list survives a round trip.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        save_to(&path, &settings).unwrap();
        assert!(load_from(&path).unwrap().unwrap().servers.is_empty());
    }

    #[test]
    fn migration_keeps_only_irc_net_presets_in_use() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let server = |id: &str, custom: bool, host: &str, remember: bool| {
            serde_json::json!({"id": id, "custom": custom, "host": host, "port": 6667,
                "use_tls": false, "encoding": "utf8", "remember_passwords": remember})
        };
        for (selected, remember_ipv6, expected) in [
            // Selected preset kept after the user's servers; the other dropped.
            (IRCNET_ID, false, vec!["custom-1", IRCNET_ID]),
            // A preset with saved passwords is kept even when not selected.
            ("custom-1", true, vec!["custom-1", IRCNET_IPV6_ID]),
            // Neither preset in use.
            ("custom-1", false, vec!["custom-1"]),
        ] {
            let old = serde_json::json!({
                "version": 11,
                "selected_server": selected,
                "servers": [
                    server(IRCNET_ID, false, "irc.ircnet.ne.jp", false),
                    server(IRCNET_IPV6_ID, false, "irc6.ircnet.ne.jp", remember_ipv6),
                    server("custom-1", true, "irc.example.org", false),
                ],
                "nickname": "alice"
            });
            fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
            let settings = load_from(&path).unwrap().unwrap();
            let ids: Vec<_> = settings.servers.iter().map(|s| s.id.as_str()).collect();
            assert_eq!(ids, expected, "selected {selected}");
            assert_eq!(settings.selected_server, selected);
        }
    }

    #[test]
    fn future_settings_explain_how_to_recover_without_changing_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let future = SETTINGS_VERSION + 1;
        let bytes = format!(r#"{{"version":{future},"future_field":"keep-me"}}"#);
        fs::write(&path, &bytes).unwrap();
        let error = load_from(&path).unwrap_err();
        assert!(error.contains(&format!("Settings version {future}")));
        assert!(error.contains(&format!("{MIN_SETTINGS_VERSION}–{SETTINGS_VERSION}")));
        assert!(error.contains("Update CayenChat"));
        assert!(error.contains(path.to_str().unwrap()));
        assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
        assert!(clear_saved_passwords_from(&path, IRCNET_ID).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
    }

    #[test]
    fn invalid_versions_do_not_suggest_an_app_update_or_change_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        for bytes in [
            r#"{}"#,
            r#"{"version":null}"#,
            r#"{"version":-1}"#,
            r#"{"version":1.5}"#,
            r#"{"version":"private-invalid-value"}"#,
        ] {
            fs::write(&path, bytes).unwrap();
            let error = load_from(&path).unwrap_err();
            assert!(error.contains("missing or invalid"));
            assert!(!error.contains("Update CayenChat"));
            assert!(!error.contains("private-invalid-value"));
            assert!(error.contains(path.to_str().unwrap()));
            assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
        }
        fs::write(&path, r#"{"version":0}"#).unwrap();
        let error = load_from(&path).unwrap_err();
        assert!(error.contains("older than this app supports"));
        assert!(!error.contains("Update CayenChat"));
    }

    #[test]
    fn translate_animation_time_defaults_and_stays_in_range() {
        assert_eq!(Experimental::default().animation_ms(), 600);
        let at = |ms| Experimental {
            translate_animation_ms: ms,
            ..Default::default()
        };
        assert_eq!(at(0).animation_ms(), 0);
        assert_eq!(at(150).animation_ms(), 150);
        assert_eq!(at(2000).animation_ms(), 2000);
        assert_eq!(at(u32::MAX).animation_ms(), 2000);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15}"#).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.experimental.animation_ms(), 600);
    }

    #[test]
    fn settings_from_before_the_external_server_translate_locally() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(
            &path,
            r#"{"version":15,"experimental":{"translation":true,"translation_model":"2b"}}"#,
        )
        .unwrap();
        let experimental = load_from(&path).unwrap().unwrap().experimental;
        assert!(experimental.translation);
        assert_eq!(experimental.translation_model, TranslationModel::Plamo2b);
        assert_eq!(experimental.translation_backend, TranslationBackend::Local);
        assert_eq!(experimental.translation_server_url, "");
        assert_eq!(experimental.translation_server_model, "");
        // Files from before the device choice run on the CPU, as they did.
        assert_eq!(experimental.translation_device, TranslationDevice::Cpu);

        fs::write(
            &path,
            r#"{"version":15,"experimental":{"translation_device":"auto"}}"#,
        )
        .unwrap();
        let experimental = load_from(&path).unwrap().unwrap().experimental;
        assert_eq!(experimental.translation_device, TranslationDevice::Auto);

        fs::write(
            &path,
            r#"{"version":15,"experimental":{"translation_backend":"external","translation_server_url":"http://127.0.0.1:8080","translation_server_model":"m"}}"#,
        )
        .unwrap();
        let experimental = load_from(&path).unwrap().unwrap().experimental;
        assert_eq!(
            experimental.translation_backend,
            TranslationBackend::External
        );
        assert_eq!(experimental.translation_server_url, "http://127.0.0.1:8080");
        assert_eq!(experimental.translation_server_model, "m");
    }

    #[test]
    fn experimental_logging_defaults_off_and_survives_reload() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.experimental, Experimental::default());
        settings.experimental = Experimental {
            webui_enabled: true,
            webui_port: 9001,
            webui_proxy_origins: "http://proxy.example:8080".into(),
            debug_logging: true,
            stderr_file: Some(directory.path().join("日本語 debug.log")),
            auto_phrase: true,
            translation: true,
            translation_set_up: true,
            translation_target: TranslationTarget::English,
            translate_send_source: TranslationTarget::English,
            translate_send_target: TranslationTarget::Japanese,
            copy_helper: true,
            copy_helper_key: Some("ctrl-shift-t".into()),
            translate_animation_ms: 1200,
            translation_model: TranslationModel::Plamo2b,
            translate_send_model: Some(TranslationModel::Plamo8b),
            translate_panel_model: None,
            translation_backend: TranslationBackend::External,
            translation_device: TranslationDevice::Gpu,
            translation_server_url: "https://translate.example/v1".into(),
            translation_server_model: "plamo-translate".into(),
            translation_server_key_saved: true,
            translation_server_key_url: "https://translate.example/v1".into(),
            translation_server_allowed_url: "https://translate.example/v1".into(),
        };
        save_to(&path, &settings).unwrap();
        assert_eq!(
            load_from(&path).unwrap().unwrap().experimental,
            settings.experimental
        );
        settings.experimental.debug_logging = false;
        save_to(&path, &settings).unwrap();
        assert_eq!(
            load_from(&path).unwrap().unwrap().experimental,
            settings.experimental
        );
    }

    #[test]
    fn custom_profile_ids_survive_reload_without_reusing_removed_ids() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("");
        settings.selected_profile_mut().unwrap().host = "legacy.example.org".into();
        settings.selected_profile_mut().unwrap().id = "custom-1".into();
        settings.selected_server = "custom-1".into();
        settings.add_server("");
        settings.selected_profile_mut().unwrap().host = "new.example.org".into();
        let removed = settings.selected_profile().unwrap().clone();
        save_to(&path, &settings).unwrap();

        let mut loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.selected_profile().unwrap().id, removed.id);
        assert!(loaded.servers.iter().any(|server| server.id == "custom-1"));
        loaded.remove_selected_server();
        save_to(&path, &loaded).unwrap();
        let mut reloaded = load_from(&path).unwrap().unwrap();
        reloaded.add_server("");
        assert_ne!(reloaded.selected_profile().unwrap().id, removed.id);
        assert_ne!(reloaded.selected_profile().unwrap().id, "custom-1");
    }

    #[test]
    fn rejects_initial_settings_versions_without_changing_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        for version in 1..MIN_SETTINGS_VERSION {
            let bytes = format!(r#"{{"version":{version},"server_password":"keep-me"}}"#);
            fs::write(&path, &bytes).unwrap();
            let error = load_from(&path).unwrap_err();
            assert!(error.contains("older than this app supports"), "{error}");
            assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn saved_palette_colors_round_trip_and_are_bounded() {
        let mut appearance = Appearance::default();
        assert!(appearance.saved_colors.is_empty());
        appearance.save_color(" #ff8800 ").unwrap();
        appearance.save_color("#FF8800").unwrap();
        appearance.save_color("#00aa00").unwrap();
        assert_eq!(
            appearance.saved_colors,
            ["#FF8800", "#00AA00"],
            "no repeats"
        );
        assert!(appearance.save_color("orange").is_err());
        assert!(appearance.save_color("#12345").is_err());
        appearance.remove_saved_color("#ff8800");
        assert_eq!(appearance.saved_colors, ["#00AA00"]);
        for n in 0..MAX_SAVED_COLORS {
            let _ = appearance.save_color(&format!("#{n:06X}"));
        }
        assert_eq!(appearance.saved_colors.len(), MAX_SAVED_COLORS);
        assert!(appearance.save_color("#ABCDEF").is_err(), "full");
        assert!(appearance.save_color("#00AA00").is_ok(), "already there");
        assert!(appearance.validate().is_ok());
    }

    #[test]
    fn palette_is_empty_when_absent_and_cleaned_when_edited_by_hand() {
        let dir = std::env::temp_dir().join(format!("cayenchat-palette-{}", uuid::Uuid::new_v4()));
        let path = dir.join("settings.json");
        let mut settings = Settings::default();
        let mut value = serde_json::to_value(&settings).unwrap();
        value["appearance"]
            .as_object_mut()
            .unwrap()
            .remove("saved_colors");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(loaded.appearance.saved_colors.is_empty());

        settings.appearance.saved_colors = vec![
            "#aabbcc".into(),
            "nonsense".into(),
            "#AABBCC".into(),
            "#112233".into(),
        ];
        fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.appearance.saved_colors, ["#AABBCC", "#112233"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn channel_looks_are_absent_in_old_files_and_survive_a_reload() {
        let dir = std::env::temp_dir().join(format!("cayenchat-looks-{}", uuid::Uuid::new_v4()));
        let path = dir.join("settings.json");
        let mut settings = Settings::default();
        let mut value = serde_json::to_value(&settings).unwrap();
        value["appearance"]
            .as_object_mut()
            .unwrap()
            .remove("channel_looks");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(loaded.appearance.channel_looks.is_empty());

        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let look = ChannelLook {
            server: "s".into(),
            channel: "#Rust".into(),
            font_size: 18,
            background: Some("#102030".into()),
            wallpaper: Some("/pics/a.png".into()),
            background_opacity: Some(55),
            ..ChannelLook::default()
        };
        settings
            .appearance
            .set_channel_look(look.clone(), same)
            .unwrap();
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.appearance.channel_looks, [look]);
        let found = loaded.appearance.channel_look("s", "#rust", same).unwrap();
        assert_eq!(found.alternate, None);
        assert!(loaded.appearance.channel_look("t", "#rust", same).is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_look_without_the_filter_fields_reads_as_unset_and_an_unknown_fit_too() {
        let old: ChannelLook =
            serde_json::from_str(r##"{"server":"s","channel":"#a","wallpaper":"/p.png"}"##)
                .unwrap();
        assert_eq!(
            (
                old.wallpaper_blur,
                old.background_opacity,
                old.wallpaper_fit
            ),
            (None, None, None)
        );
        let odd: ChannelLook = serde_json::from_str(
            r##"{"server":"s","channel":"#a","wallpaper_fit":"tile","wallpaper_blur_tenths":0}"##,
        )
        .unwrap();
        assert_eq!((odd.wallpaper_fit, odd.wallpaper_blur), (None, Some(0)));
        let set: ChannelLook = serde_json::from_str(r##"{"wallpaper_fit":"contain"}"##).unwrap();
        assert_eq!(set.wallpaper_fit, Some(WallpaperFit::Contain));
    }

    #[test]
    fn channel_looks_are_replaced_removed_cleaned_and_limited() {
        let same = |a: &str, b: &str| a == b;
        let mut appearance = Appearance::default();
        let look = |channel: &str| ChannelLook {
            server: "s".into(),
            channel: channel.into(),
            font_size: 3,
            background: Some("red".into()),
            text: Some("#abcdef".into()),
            wallpaper_blur: Some(250),
            background_opacity: Some(250),
            wallpaper_fit: Some(WallpaperFit::Cover),
            ..ChannelLook::default()
        };
        assert!(
            appearance
                .set_channel_look(look("nochannel"), same)
                .is_err()
        );
        appearance.set_channel_look(look("#a"), same).unwrap();
        let kept = appearance.channel_look("s", "#a", same).unwrap();
        assert_eq!(kept.font_size, MIN_FONT_SIZE);
        assert_eq!(kept.background, None);
        assert_eq!(kept.text.as_deref(), Some("#abcdef"));
        assert_eq!(kept.wallpaper_blur, Some(MAX_WALLPAPER_BLUR));
        assert_eq!(kept.background_opacity, Some(100));
        assert_eq!(kept.wallpaper_fit, Some(WallpaperFit::Cover));
        appearance.set_channel_look(look("#a"), same).unwrap();
        assert_eq!(appearance.channel_looks.len(), 1);
        let empty = ChannelLook {
            server: "s".into(),
            channel: "#a".into(),
            ..ChannelLook::default()
        };
        appearance.set_channel_look(empty, same).unwrap();
        assert!(appearance.channel_looks.is_empty());
        for index in 0..MAX_CHANNEL_LOOKS {
            appearance
                .set_channel_look(look(&format!("#c{index}")), same)
                .unwrap();
        }
        assert!(appearance.set_channel_look(look("#over"), same).is_err());
        appearance.channel_looks.push(look("#more"));
        appearance.channel_looks.push(ChannelLook {
            server: "s".into(),
            channel: "#none".into(),
            ..ChannelLook::default()
        });
        appearance.clean_channel_looks();
        assert_eq!(appearance.channel_looks.len(), MAX_CHANNEL_LOOKS);
    }

    #[test]
    fn reiwa_mode_is_off_when_absent_and_reads_the_former_name() {
        let mut appearance = Appearance::default();
        assert!(!appearance.reiwa_mode);
        appearance.reiwa_mode = true;
        let mut saved = serde_json::to_value(&appearance).unwrap();
        let loaded: Appearance = serde_json::from_value(saved.clone()).unwrap();
        assert!(loaded.reiwa_mode);
        let object = saved.as_object_mut().unwrap();
        object.remove("reiwa_mode");
        let loaded: Appearance = serde_json::from_value(saved.clone()).unwrap();
        assert!(!loaded.reiwa_mode);
        saved
            .as_object_mut()
            .unwrap()
            .insert("header_line_messages".into(), true.into());
        let loaded: Appearance = serde_json::from_value(saved).unwrap();
        assert!(loaded.reiwa_mode);
    }

    #[test]
    fn font_sizes_are_standard_when_absent_and_clamped_on_load() {
        let mut saved = serde_json::to_value(Settings::default()).unwrap();
        let appearance = saved["appearance"].as_object_mut().unwrap();
        for key in [
            "channel_log_font_size",
            "combined_log_font_size",
            "member_list_font_size",
            "channel_tree_font_size",
            "input_font_size",
            "time_font_size",
        ] {
            assert!(appearance.remove(key).is_some());
        }
        let settings: Settings = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(settings.normalize().appearance, Appearance::default());

        let appearance = saved["appearance"].as_object_mut().unwrap();
        appearance.insert("channel_log_font_size".into(), 3.into());
        appearance.insert("input_font_size".into(), 500.into());
        appearance.insert("time_font_size".into(), 15.into());
        let settings: Settings = serde_json::from_value(saved).unwrap();
        let appearance = settings.normalize().appearance;
        assert_eq!(appearance.fonts.channel_log_font_size, MIN_FONT_SIZE);
        assert_eq!(appearance.fonts.input_font_size, MAX_FONT_SIZE);
        assert_eq!(appearance.fonts.time_font_size, 15);
        assert_eq!(
            appearance.fonts.combined_log_font_size,
            DEFAULT_LOG_FONT_SIZE
        );
    }

    #[test]
    fn an_older_zero_font_size_reads_as_the_standard_size() {
        let mut saved = serde_json::to_value(Settings::default()).unwrap();
        let appearance = saved["appearance"].as_object_mut().unwrap();
        for key in ["channel_log_font_size", "member_list_font_size"] {
            appearance.insert(key.into(), 0.into());
        }
        appearance.insert("channel_tree_font_size".into(), 17.into());
        let settings: Settings = serde_json::from_value(saved).unwrap();
        let appearance = settings.normalize().appearance;
        assert!(!appearance.split_fonts);
        assert_eq!(appearance.fonts.channel_log_font_size, 13);
        assert_eq!(appearance.fonts.member_list_font_size, 12);
        assert_eq!(appearance.fonts.channel_tree_font_size, 17);
    }

    #[test]
    fn separate_fonts_start_from_the_shared_ones_and_survive_turning_off() {
        let mut appearance = Appearance::default();
        appearance.fonts.input_font_size = 20;
        appearance.set_split_fonts(true);
        assert_eq!(appearance.fonts(false).input_font_size, 20);
        assert_eq!(appearance.fonts(true).input_font_size, 20);
        appearance.fonts_mut(true).input_font_size = 30;
        assert_eq!(appearance.fonts(false).input_font_size, 20);
        // Back to shared: both themes use the shared fonts, the dark ones
        // are kept.
        appearance.set_split_fonts(false);
        assert_eq!(appearance.fonts(true).input_font_size, 20);
        appearance.fonts_mut(true).input_font_size = 21;
        assert_eq!(appearance.fonts(false).input_font_size, 21);
        appearance.set_split_fonts(true);
        assert_eq!(appearance.fonts(true).input_font_size, 30);
        // They survive a save and a load.
        let loaded: Appearance =
            serde_json::from_str(&serde_json::to_string(&appearance).unwrap()).unwrap();
        assert_eq!(loaded, appearance);
    }

    #[test]
    fn a_theme_changes_only_its_side_of_the_fonts() {
        // Applying a theme whose fonts equal the shared ones keeps them shared.
        let mut appearance = Appearance::default();
        let same = appearance.theme_fonts(true);
        appearance.set_theme_fonts(true, &same);
        assert!(!appearance.split_fonts);
        let mut bigger = same.clone();
        bigger.input.size = 24;
        appearance.set_theme_fonts(true, &bigger);
        assert!(appearance.split_fonts);
        assert_eq!(appearance.fonts(true).input_font_size, 24);
        assert_eq!(appearance.fonts(false).input_font_size, 13);
        // The light side did not become modified.
        assert_eq!(appearance.theme_fonts(false), same);
    }

    #[test]
    fn a_theme_applied_after_going_back_to_shared_keeps_the_other_side() {
        let mut appearance = Appearance::default();
        appearance.fonts.input_font_size = 15;
        appearance.set_split_fonts(true);
        appearance.fonts_mut(false).input_font_size = 22;
        appearance.fonts_mut(true).input_font_size = 26;
        appearance.set_split_fonts(false);
        assert_eq!(appearance.fonts(false).input_font_size, 15);
        let mut dark = appearance.theme_fonts(true);
        dark.input.size = 30;
        appearance.set_theme_fonts(true, &dark);
        assert!(appearance.split_fonts);
        assert_eq!(appearance.fonts(true).input_font_size, 30);
        assert_eq!(appearance.fonts(false).input_font_size, 15);
    }

    #[test]
    fn line_height_is_default_when_absent_and_clamped_on_load() {
        let mut saved = serde_json::to_value(Settings::default()).unwrap();
        let appearance = saved["appearance"].as_object_mut().unwrap();
        assert!(appearance.remove("channel_log_line_height").is_some());
        assert!(appearance.remove("combined_log_line_height").is_some());
        let settings: Settings = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(settings.normalize().appearance, Appearance::default());
        assert_eq!(
            Appearance::default().channel_log_line_height,
            DEFAULT_LINE_HEIGHT_PERCENT
        );

        for (written, read) in [
            (0, MIN_LINE_HEIGHT_PERCENT),
            (50, MIN_LINE_HEIGHT_PERCENT),
            (500, MAX_LINE_HEIGHT_PERCENT),
            (150, 150),
        ] {
            let appearance = saved["appearance"].as_object_mut().unwrap();
            appearance.insert("channel_log_line_height".into(), written.into());
            appearance.insert("combined_log_line_height".into(), (written + 1).into());
            let settings: Settings = serde_json::from_value(saved.clone()).unwrap();
            let appearance = settings.normalize().appearance;
            assert_eq!(appearance.channel_log_line_height, read);
            assert_eq!(
                appearance.combined_log_line_height,
                clamp_line_height_percent(written + 1)
            );
        }
    }

    #[test]
    fn reads_the_former_pane_names_and_saves_the_new_ones() {
        let mut saved = serde_json::to_value(Appearance::default()).unwrap();
        let object = saved.as_object_mut().unwrap();
        for (new, old, value) in [
            ("channel_log_font", "main_log_font", "A"),
            ("combined_log_font", "sub_log_font", "B"),
            ("member_list_font", "member_font", "C"),
            ("channel_tree_font", "channel_font", "D"),
            ("channel_log_background", "main_log_background", "#111111"),
            ("combined_log_alternate", "sub_log_alternate", "#222222"),
        ] {
            object.remove(new);
            object.insert(old.into(), value.into());
        }
        let dark = object.get_mut("dark").unwrap().as_object_mut().unwrap();
        dark.remove("channel_log_alternate");
        dark.insert("main_log_alternate".into(), "#333333".into());
        let loaded: Appearance = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded.fonts.channel_log_font, "A");
        assert_eq!(loaded.fonts.combined_log_font, "B");
        assert_eq!(loaded.fonts.member_list_font, "C");
        assert_eq!(loaded.fonts.channel_tree_font, "D");
        assert_eq!(loaded.channel_log_background, "#111111");
        assert_eq!(loaded.combined_log_alternate, "#222222");
        assert_eq!(loaded.dark.channel_log_alternate, "#333333");
        let written = serde_json::to_value(&loaded).unwrap();
        let written = written.as_object().unwrap();
        for old in [
            "main_log_font",
            "sub_log_font",
            "member_font",
            "channel_font",
            "main_log_background",
            "sub_log_alternate",
        ] {
            assert!(!written.contains_key(old), "{old} is written again");
        }
        assert_eq!(written["channel_tree_font"], "D");
        assert_eq!(written["channel_log_font"], "A");
    }

    #[test]
    fn ignores_the_removed_combined_log_name_width() {
        let mut saved = serde_json::to_value(Appearance::default()).unwrap();
        saved
            .as_object_mut()
            .unwrap()
            .insert("sub_log_name_width".into(), 0.into());
        let loaded: Appearance = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded, Appearance::default());
        assert!(loaded.validate().is_ok());
    }

    #[test]
    fn missing_appearance_defaults_and_persists() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old["version"] = 11.into();
        old.as_object_mut().unwrap().remove("appearance");
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert_eq!(settings.appearance, Appearance::default());
        settings.appearance.alternate_rows = true;
        settings.appearance.channel_log_background = "#123ABC".into();
        settings.appearance.fonts.channel_log_font = "Menlo".into();
        settings.appearance.validate().unwrap();
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(settings));
        assert_eq!(color_value("#123ABC"), Some(0x123abc));
        assert!(color_value("#123ABZ").is_none());
    }

    #[test]
    fn upload_token_notes_change_and_migrate_without_the_store() {
        let mut upload = ImageUpload::default();
        assert!(!upload.token_noted("imgbb"));
        assert!(upload.note_token("imgbb", true));
        assert!(!upload.note_token("imgbb", true), "no change");
        assert!(upload.token_noted("imgbb"));
        assert!(upload.note_token("imgbb", false));
        assert!(!upload.note_token("imgbb", false), "no change");

        // A file from before the note: the configured provider counts as
        // saved, and the note is written down on load.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value["image_upload"] = serde_json::json!({ "provider": "imgbb" });
        fs::write(&path, value.to_string()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.image_upload.token_saved, Some(vec!["imgbb".into()]));
        value["image_upload"] = serde_json::json!({});
        fs::write(&path, value.to_string()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.image_upload.token_saved, Some(Vec::new()));

        let mut settings = Settings::default();
        settings.image_upload.note_token("imgbb", true);
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(settings));
    }

    #[test]
    fn upload_size_and_quality_default_for_old_settings_and_round_trip() {
        let defaults = ImageUpload::default();
        assert_eq!(defaults.max_long_edge, Some(2048));
        assert_eq!(defaults.jpeg_quality, 90);

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        let mut load = |upload: serde_json::Value| {
            value["image_upload"] = upload;
            fs::write(&path, value.to_string()).unwrap();
            let loaded = load_from(&path).unwrap().unwrap().image_upload;
            (loaded.max_long_edge, loaded.jpeg_quality)
        };
        // A file from before the two settings.
        assert_eq!(
            load(serde_json::json!({ "provider": "imgbb" })),
            (Some(2048), 90)
        );
        // Values that are not offered.
        for (edge, quality, expected) in [
            (0, 0, 50),
            (1000, 52, 50),
            (u32::MAX, 53, 55),
            (4095, 255, 100),
        ] {
            assert_eq!(
                load(serde_json::json!({ "max_long_edge": edge, "jpeg_quality": quality })),
                (Some(2048), expected)
            );
        }

        for edge in UPLOAD_LONG_EDGES.map(Some).into_iter().chain([None]) {
            let mut settings = Settings::default();
            settings.image_upload.max_long_edge = edge;
            settings.image_upload.jpeg_quality = 75;
            save_to(&path, &settings).unwrap();
            assert_eq!(load_from(&path).unwrap(), Some(settings));
        }
    }

    #[test]
    fn image_previews_default_off_for_old_and_new_settings_and_round_trip() {
        assert!(!Settings::default().appearance.image_previews);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old["version"] = 13.into();
        old["appearance"]
            .as_object_mut()
            .unwrap()
            .remove("image_previews");
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();

        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert!(!settings.appearance.image_previews);
        settings.appearance.image_previews = true;
        save_to(&path, &settings).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["version"], SETTINGS_VERSION);
        assert_eq!(saved["appearance"]["image_previews"], true);
        assert_eq!(load_from(&path).unwrap(), Some(settings.clone()));

        settings.appearance.image_previews = false;
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(settings));
    }

    #[test]
    fn compact_urls_default_off_for_old_settings_and_round_trip() {
        assert!(!Settings::default().appearance.compact_urls);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old["appearance"]
            .as_object_mut()
            .unwrap()
            .remove("compact_urls");
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();

        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(!settings.appearance.compact_urls);
        settings.appearance.compact_urls = true;
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(settings));
    }

    #[test]
    fn background_blur_default_off_for_old_settings_and_round_trip() {
        assert!(!Settings::default().appearance.background_blur);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        assert!(
            old["appearance"]
                .as_object_mut()
                .unwrap()
                .remove("background_blur")
                .is_some()
        );
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();

        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(!settings.appearance.background_blur);
        assert_eq!(
            settings.appearance.background_blur_radius,
            DEFAULT_BACKGROUND_BLUR_RADIUS
        );
        settings.appearance.background_blur = true;
        settings.appearance.background_blur_radius = 33;
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(settings));
    }

    #[test]
    fn decode_char_refs_default_on_for_old_settings_and_explicit_off_is_kept() {
        assert!(Settings::default().appearance.decode_char_refs);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old["appearance"]
            .as_object_mut()
            .unwrap()
            .remove("decode_char_refs");
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();

        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(settings.appearance.decode_char_refs);
        settings.appearance.decode_char_refs = false;
        save_to(&path, &settings).unwrap();
        let reloaded = load_from(&path).unwrap().unwrap();
        assert!(!reloaded.appearance.decode_char_refs);
        assert_eq!(reloaded, settings);
    }

    #[test]
    fn channel_tree_background_defaults_for_old_settings_and_is_validated() {
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        let appearance = old["appearance"].as_object_mut().unwrap();
        appearance.remove("channel_tree_background");
        appearance["dark"]
            .as_object_mut()
            .unwrap()
            .remove("channel_tree_background");
        let settings: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(settings.appearance, Appearance::default());
        assert_eq!(settings.appearance.channel_tree_background, "#EAF3FF");
        assert_eq!(settings.appearance.dark.channel_tree_background, "#1D2630");

        let mut appearance = Appearance {
            channel_tree_background: "blue".into(),
            ..Appearance::default()
        };
        assert!(appearance.validate().is_err());
        appearance.channel_tree_background = "#EAF3FF".into();
        appearance.dark.channel_tree_background = "blue".into();
        assert!(appearance.validate().is_err());
    }

    #[test]
    fn url_tooltip_appearance_defaults_for_old_settings_and_is_validated() {
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        let appearance = old["appearance"].as_object_mut().unwrap();
        appearance.remove("url_tooltip_color");
        appearance.remove("url_tooltip_opacity");
        appearance.remove("url_tooltip_link_color");
        let dark = appearance["dark"].as_object_mut().unwrap();
        dark.remove("url_tooltip_color");
        dark.remove("url_tooltip_link_color");
        let settings: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(settings.appearance, Appearance::default());
        assert_eq!(settings.appearance.url_tooltip_link_color, "#78AAFF");
        assert_eq!(settings.appearance.url_tooltip_text_color, "#E3E6EA");
        assert_eq!(settings.appearance.dark.url_tooltip_link_color, "#78AAFF");
        assert_eq!(settings.appearance.url_tooltip_opacity, 80);

        let mut appearance = Appearance {
            url_tooltip_opacity: MIN_URL_TOOLTIP_OPACITY - 1,
            ..Appearance::default()
        };
        assert!(appearance.validate().is_err());
        appearance.url_tooltip_opacity = 101;
        assert!(appearance.validate().is_err());
        appearance.url_tooltip_opacity = 100;
        assert!(appearance.validate().is_ok());
        appearance.url_tooltip_color = "white".into();
        assert!(appearance.validate().is_err());
        appearance.url_tooltip_color = "#FFFFFF".into();
        appearance.url_tooltip_link_color = "blue".into();
        assert!(appearance.validate().is_err());
        appearance.url_tooltip_link_color = "#0645AD".into();
        appearance.dark.url_tooltip_link_color = "blue".into();
        assert!(appearance.validate().is_err());
        appearance.dark.url_tooltip_link_color = "#78AAFF".into();
        appearance.url_tooltip_text_color = "white".into();
        assert!(appearance.validate().is_err());
    }

    #[test]
    fn pane_opacity_reads_as_opaque_for_old_settings_and_is_validated() {
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        let appearance = old["appearance"].as_object_mut().unwrap();
        for key in [
            "member_list_opacity",
            "channel_tree_opacity",
            "channel_log_opacity",
            "combined_log_opacity",
        ] {
            assert!(appearance.remove(key).is_some());
        }
        let settings: Settings = serde_json::from_value(old).unwrap();
        let appearance = settings.appearance;
        assert_eq!(appearance, Appearance::default());
        assert_eq!(appearance.channel_log_opacity, 100);
        assert!(!appearance.has_translucent_pane());

        let mut appearance = appearance;
        appearance.combined_log_opacity = MIN_PANE_OPACITY;
        assert!(appearance.validate().is_ok());
        assert!(appearance.has_translucent_pane());
        appearance.combined_log_opacity = MIN_PANE_OPACITY - 1;
        assert!(appearance.validate().is_err());
        appearance.combined_log_opacity = 101;
        assert!(appearance.validate().is_err());
    }

    #[test]
    fn hover_popup_defaults_migrate_once_and_keep_chosen_colors() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        // A file saved before the text color existed: the former defaults in
        // the light colors, a custom link color in the dark ones.
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        let appearance = old["appearance"].as_object_mut().unwrap();
        appearance.remove("url_tooltip_text_color");
        appearance.insert("url_tooltip_color".into(), "#ffffff".into());
        appearance.insert("url_tooltip_link_color".into(), "#0645AD".into());
        appearance.insert("url_tooltip_opacity".into(), 55.into());
        let dark = appearance["dark"].as_object_mut().unwrap();
        dark.remove("url_tooltip_text_color");
        dark.insert("url_tooltip_color".into(), "#2A2D32".into());
        dark.insert("url_tooltip_link_color".into(), "#FFEE00".into());
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let settings = load_from(&path).unwrap().unwrap();
        let appearance = &settings.appearance;
        assert_eq!(appearance.url_tooltip_color, "#1B1D20");
        assert_eq!(appearance.url_tooltip_link_color, "#78AAFF");
        assert_eq!(appearance.url_tooltip_opacity, 55);
        assert_eq!(appearance.dark.url_tooltip_color, "#1B1D20");
        assert_eq!(appearance.dark.url_tooltip_link_color, "#FFEE00");

        // After a save the text color is there, so a later choice of an old
        // value is kept.
        let mut settings = settings;
        settings.appearance.url_tooltip_color = "#FFFFFF".into();
        save_to(&path, &settings).unwrap();
        let reloaded = load_from(&path).unwrap().unwrap();
        assert_eq!(reloaded.appearance.url_tooltip_color, "#FFFFFF");
    }

    #[test]
    fn link_colors_default_for_old_settings_round_trip_and_are_validated() {
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        let appearance = old["appearance"].as_object_mut().unwrap();
        appearance.remove("link_color");
        appearance.remove("link_background");
        let dark = appearance["dark"].as_object_mut().unwrap();
        dark.remove("link_color");
        dark.remove("link_background");
        let settings: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(settings.appearance, Appearance::default());
        assert_eq!(settings.appearance.link_color, "#0645AD");
        assert_eq!(settings.appearance.dark.link_color, "#78AAFF");
        assert!(settings.appearance.link_background.is_empty());
        assert!(settings.appearance.dark.link_background.is_empty());

        let mut appearance = Appearance {
            link_background: "#FFEEAA".into(),
            dark: DarkColors {
                link_background: "#112233".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let json = serde_json::to_string(&appearance).unwrap();
        assert_eq!(
            serde_json::from_str::<Appearance>(&json).unwrap(),
            appearance
        );
        assert!(appearance.validate().is_ok());
        appearance.link_background = "yellow".into();
        assert!(appearance.validate().is_err());
        appearance.link_background.clear();
        appearance.dark.link_background = "#12".into();
        assert!(appearance.validate().is_err());
        appearance.dark.link_background.clear();
        appearance.link_color = String::new();
        assert!(appearance.validate().is_err());
    }

    #[test]
    fn ircv3_preferences_default_off_per_server_and_round_trip() {
        let mut fresh = Settings::default();
        assert_eq!(
            fresh.add_server("irc.example.org").ircv3,
            Ircv3Preferences::default()
        );
        assert!(!fresh.servers[0].ircv3.message_tags && !fresh.servers[0].ircv3.server_time);

        // A version 14 file has no IRCv3 preferences: both stay off.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut old = serde_json::to_value(&fresh).unwrap();
        old["version"] = 14.into();
        old["servers"][0].as_object_mut().unwrap().remove("ircv3");
        old["servers"].as_array_mut().unwrap().push(
            serde_json::json!({"id": "custom-2", "host": "irc.other.example",
                "port": 6697, "use_tls": true, "encoding": "utf8"}),
        );
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert!(
            settings
                .servers
                .iter()
                .all(|server| server.ircv3 == Ircv3Preferences::default())
        );

        // Each server keeps its own choices, and one is independent of the other.
        settings.servers[0].ircv3.server_time = true;
        settings.servers[1].ircv3.message_tags = true;
        save_to(&path, &settings).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            saved["servers"][0]["ircv3"],
            serde_json::json!({"message_tags": false, "server_time": true, "batch": false, "peer_avatars": false, "chathistory": false, "confirmed_sending": false, "accounts": false})
        );
        assert_eq!(
            saved["servers"][1]["ircv3"],
            serde_json::json!({"message_tags": true, "server_time": false, "batch": false, "peer_avatars": false, "chathistory": false, "confirmed_sending": false, "accounts": false})
        );
        assert_eq!(load_from(&path).unwrap(), Some(settings.clone()));

        // A version 15 file written before batch existed keeps its choices,
        // and batch reads as off.
        let mut old = saved.clone();
        old["servers"][0]["ircv3"]
            .as_object_mut()
            .unwrap()
            .remove("batch");
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded, settings);
        assert!(!loaded.servers[0].ircv3.batch && loaded.servers[0].ircv3.server_time);

        // Batch is per server too.
        settings.servers[1].ircv3.batch = true;
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(!loaded.servers[0].ircv3.batch && loaded.servers[1].ircv3.batch);

        // So is channel history, off when a file predates it.
        settings.servers[0].ircv3.chathistory = true;
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(loaded.servers[0].ircv3.chathistory && !loaded.servers[1].ircv3.chathistory);
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        old["servers"][0]["ircv3"]
            .as_object_mut()
            .unwrap()
            .remove("chathistory");
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(
            !load_from(&path).unwrap().unwrap().servers[0]
                .ircv3
                .chathistory
        );
        settings.servers[0].ircv3.chathistory = false;
        save_to(&path, &settings).unwrap();

        // The per-server avatar option of earlier builds is gone; files that
        // still have it load and keep everything else.
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        old["servers"][0]["ircv3"]["metadata"] = true.into();
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(settings.clone()));
    }

    #[test]
    fn avatar_url_drafts_are_per_server_and_read_as_empty_when_absent() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("irc.one.example");
        settings.add_server("irc.two.example");
        assert!(
            settings
                .servers
                .iter()
                .all(|server| server.avatar_url.is_empty())
        );
        settings.servers[0].avatar_url = "https://example.com/me/{size}.png".into();
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(
            loaded.servers[0].avatar_url,
            "https://example.com/me/{size}.png"
        );
        assert_eq!(loaded.servers[1].avatar_url, "", "other server untouched");
        // A file written before the field existed loads with no draft and
        // keeps its other choices.
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        old["servers"][0]
            .as_object_mut()
            .unwrap()
            .remove("avatar_url");
        old["servers"][0]["ircv3"]["batch"] = true.into();
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.servers[0].avatar_url, "");
        assert!(loaded.servers[0].ircv3.batch);
    }

    #[test]
    fn peer_avatars_default_off_and_share_nothing_until_chosen() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("irc.one.example");
        settings.add_server("irc.two.example");
        assert!(
            settings
                .servers
                .iter()
                .all(|server| { !server.ircv3.peer_avatars && server.peer_avatar_url.is_empty() })
        );
        // Per server, and separate from the draft.
        settings.servers[0].ircv3.peer_avatars = true;
        settings.servers[0].peer_avatar_url = "https://example.com/me.png".into();
        settings.servers[0].avatar_url = "https://example.com/draft.png".into();
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded, settings);
        assert!(!loaded.servers[1].ircv3.peer_avatars);
        assert_eq!(loaded.servers[1].peer_avatar_url, "");
        // Files written before the fields existed read as off and empty.
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        old["servers"][0]
            .as_object_mut()
            .unwrap()
            .remove("peer_avatar_url");
        old["servers"][0]["ircv3"]
            .as_object_mut()
            .unwrap()
            .remove("peer_avatars");
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(!loaded.servers[0].ircv3.peer_avatars);
        assert_eq!(loaded.servers[0].peer_avatar_url, "");
        assert_eq!(
            loaded.servers[0].avatar_url,
            "https://example.com/draft.png"
        );
    }

    #[test]
    fn a_file_with_the_removed_invisible_mark_switch_still_loads() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("irc.one.example");
        save_to(&path, &settings).unwrap();
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        old["servers"][0]["peer_avatar_invisible_mark"] = serde_json::Value::Bool(false);
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded, settings);
    }

    #[test]
    fn user_avatars_are_per_server_default_off_and_round_trip() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("a.example");
        settings.add_server("b.example");
        assert!(settings.servers.iter().all(|s| !s.user_avatars));
        settings.servers[0].user_avatars = true;
        save_to(&path, &settings).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(saved["appearance"].get("user_avatars").is_none());
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(
            loaded
                .servers
                .iter()
                .map(|s| s.user_avatars)
                .collect::<Vec<_>>(),
            [true, false]
        );
    }

    #[test]
    fn nick_collision_defaults_to_underscore_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("a.example");
        settings.add_server("b.example");
        assert!(
            settings
                .servers
                .iter()
                .all(|s| s.nick_collision == NickCollision::Underscore)
        );
        settings.servers[0].nick_collision = NickCollision::Digits;
        save_to(&path, &settings).unwrap();
        let mut saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.servers[0].nick_collision, NickCollision::Digits);
        for server in saved["servers"].as_array_mut().unwrap() {
            server.as_object_mut().unwrap().remove("nick_collision");
        }
        fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(
            loaded
                .servers
                .iter()
                .all(|s| s.nick_collision == NickCollision::Underscore)
        );
    }

    #[test]
    fn alt_nicks_round_trip_and_split_on_spaces() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("a.example");
        assert!(settings.servers[0].alt_nicks.is_empty());
        settings.servers[0].nick_collision = NickCollision::Alternates;
        settings.servers[0].alt_nicks = "bob  carol\tdave".into();
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.servers[0].nick_collision, NickCollision::Alternates);
        assert_eq!(
            parse_alt_nicks(&loaded.servers[0].alt_nicks),
            ["bob", "carol", "dave"]
        );
        let many = vec!["n"; MAX_ALT_NICKS + 3].join(" ");
        assert_eq!(parse_alt_nicks(&many).len(), MAX_ALT_NICKS);
    }

    #[test]
    fn regain_ops_defaults_on_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("a.example");
        settings.add_server("b.example");
        assert!(settings.servers.iter().all(|s| s.regain_ops));
        settings.servers[0].regain_ops = false;
        save_to(&path, &settings).unwrap();
        let mut saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(
            loaded
                .servers
                .iter()
                .map(|s| s.regain_ops)
                .collect::<Vec<_>>(),
            [false, true]
        );
        // A file from before the setting reads as on.
        for server in saved["servers"].as_array_mut().unwrap() {
            server.as_object_mut().unwrap().remove("regain_ops");
        }
        fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(loaded.servers.iter().all(|s| s.regain_ops));
    }

    #[test]
    fn char_refs_defaults_to_auto_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("a.example");
        settings.add_server("b.example");
        settings.add_server("c.example");
        assert!(
            settings
                .servers
                .iter()
                .all(|s| s.char_refs == CharRefMode::Auto)
        );
        settings.servers[0].char_refs = CharRefMode::Off;
        settings.servers[2].char_refs = CharRefMode::Iso2022Jp;
        save_to(&path, &settings).unwrap();
        let mut saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(
            loaded
                .servers
                .iter()
                .map(|s| s.char_refs)
                .collect::<Vec<_>>(),
            [CharRefMode::Off, CharRefMode::Auto, CharRefMode::Iso2022Jp]
        );
        // A file from before the setting reads as Auto.
        for server in saved["servers"].as_array_mut().unwrap() {
            server.as_object_mut().unwrap().remove("char_refs");
        }
        fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(
            loaded
                .servers
                .iter()
                .all(|s| s.char_refs == CharRefMode::Auto)
        );
    }

    #[test]
    fn the_old_boolean_char_refs_setting_migrates() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("a.example");
        settings.add_server("b.example");
        settings.add_server("c.example");
        save_to(&path, &settings).unwrap();
        let mut saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for (server, old) in
            saved["servers"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .zip([Some(true), Some(false), None])
        {
            let server = server.as_object_mut().unwrap();
            server.remove("char_refs");
            if let Some(old) = old {
                server.insert("iso2022jp_char_refs".into(), old.into());
            }
        }
        fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(
            loaded
                .servers
                .iter()
                .map(|s| s.char_refs)
                .collect::<Vec<_>>(),
            [CharRefMode::Auto, CharRefMode::Off, CharRefMode::Auto]
        );
        // Saved again, the new form is written and reads back the same.
        save_to(&path, &loaded).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("iso2022jp_char_refs"));
        assert_eq!(load_from(&path).unwrap().unwrap().servers, loaded.servers);
    }

    #[test]
    fn a_channel_keeps_its_char_ref_mode_alone_and_per_server() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let mut settings = Settings::default();
        settings.add_server("a.example");
        let profile = settings.selected_profile_mut().unwrap();
        profile
            .set_channel_charset("#a", None, None, Some(CharRefMode::Iso2022Jp), same)
            .unwrap();
        profile
            .set_channel_charset("#b", Some(TextEncoding::Gbk), None, None, same)
            .unwrap();
        profile
            .set_channel_charset("#c", None, None, Some(CharRefMode::Off), same)
            .unwrap();
        // Clearing every setting removes the entry.
        profile
            .set_channel_charset("#c", None, None, None, same)
            .unwrap();
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        let profile = &loaded.servers[0];
        assert_eq!(profile.channel_charsets.len(), 2);
        assert_eq!(
            profile.channel_charset("#A", same).unwrap().char_refs,
            Some(CharRefMode::Iso2022Jp)
        );
        assert_eq!(profile.channel_charset("#b", same).unwrap().char_refs, None);
        assert!(profile.channel_charset("#c", same).is_none());
    }

    #[test]
    fn old_global_user_avatars_is_copied_to_servers_once() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("a.example");
        settings.add_server("b.example");
        for global in [true, false] {
            let mut old = serde_json::to_value(&settings).unwrap();
            old["appearance"]["user_avatars"] = global.into();
            for server in old["servers"].as_array_mut().unwrap() {
                server.as_object_mut().unwrap().remove("user_avatars");
            }
            fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
            let mut loaded = load_from(&path).unwrap().unwrap();
            assert!(loaded.servers.iter().all(|s| s.user_avatars == global));
            // Servers added afterwards start off.
            assert!(!loaded.add_server("c.example").user_avatars);
            loaded.servers[0].user_avatars = !global;
            save_to(&path, &loaded).unwrap();
            let saved: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert!(saved["appearance"].get("user_avatars").is_none());
            let again = load_from(&path).unwrap().unwrap();
            assert_eq!(
                again
                    .servers
                    .iter()
                    .map(|s| s.user_avatars)
                    .collect::<Vec<_>>(),
                [!global, global, false]
            );
        }
        // A file with an old value and no servers loads and saves.
        let mut empty = serde_json::to_value(Settings::default()).unwrap();
        empty["appearance"]["user_avatars"] = true.into();
        fs::write(&path, serde_json::to_vec(&empty).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(loaded.servers.is_empty());
        save_to(&path, &loaded).unwrap();
    }

    #[test]
    fn channel_event_color_defaults_for_existing_settings_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut existing = serde_json::to_value(Settings::default()).unwrap();
        existing["appearance"]
            .as_object_mut()
            .unwrap()
            .remove("channel_event_color");
        fs::write(&path, serde_json::to_vec(&existing).unwrap()).unwrap();

        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.appearance.channel_event_color, "#007D00");
        settings.appearance.channel_event_color = "#246843".into();
        settings.appearance.validate().unwrap();
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(settings.clone()));

        settings.appearance.channel_event_color = "green".into();
        assert!(settings.appearance.validate().is_err());
    }

    #[test]
    fn startup_connection_defaults_off_when_missing() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("irc.example.org");
        let mut old = serde_json::to_value(settings).unwrap();
        old["servers"][0]
            .as_object_mut()
            .unwrap()
            .remove("connect_on_startup");
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();

        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert!(!settings.selected_profile().unwrap().connect_on_startup);
        settings.selected_profile_mut().unwrap().connect_on_startup = true;
        save_to(&path, &settings).unwrap();
        assert!(
            load_from(&path)
                .unwrap()
                .unwrap()
                .selected_profile()
                .unwrap()
                .connect_on_startup
        );
    }

    #[test]
    fn migrates_version_six_to_system_language_and_persists_choice() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old["version"] = 11.into();
        old.as_object_mut().unwrap().remove("language");
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();

        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert_eq!(settings.language, Language::System);
        settings.language = Language::English;
        save_to(&path, &settings).unwrap();
        assert_eq!(
            load_from(&path).unwrap().unwrap().language,
            Language::English
        );
    }

    #[test]
    fn secrets_never_enter_the_settings_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server(PRESETS[0].host).remember_passwords = true;
        save_to(&path, &settings).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("server_password"));
        assert!(!text.contains("sasl_password"));

        let loaded = load_from(&path).unwrap().unwrap();
        let server_id = loaded.selected_profile().unwrap().id.clone();
        save_to(&path, &loaded).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("server_password"));
        assert!(!text.contains("sasl_password"));

        clear_saved_passwords_from(&path, &server_id).unwrap();
        assert!(
            !load_from(&path)
                .unwrap()
                .unwrap()
                .selected_profile()
                .unwrap()
                .remember_passwords
        );
    }

    #[test]
    fn current_settings_with_plaintext_password_fields_are_rejected_unchanged() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        settings.add_server("irc.example.org");
        let mut value = serde_json::to_value(settings).unwrap();
        value["servers"][0]["server_password"] = "private-value".into();
        let bytes = serde_json::to_vec(&value).unwrap();
        fs::write(&path, &bytes).unwrap();

        let error = load_from(&path).unwrap_err();
        assert!(error.contains("plaintext password fields"));
        assert!(!error.contains("private-value"));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn changed_shortcuts_are_saved_by_action_and_absent_means_the_defaults() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(
            settings.keybindings.is_empty(),
            "absent reads as no changes"
        );
        settings
            .keybindings
            .insert("next_channel".into(), "cmd-}".into());
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.keybindings["next_channel"], "cmd-}");
        // Unknown entries are kept as they are: they mean something to a
        // newer version, and the application ignores them when binding.
        fs::write(
            &path,
            r#"{"version":15,"selected_server":"","servers":[],"keybindings":{"later_action":"ctrl-x"}}"#,
        )
        .unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert_eq!(loaded.keybindings["later_action"], "ctrl-x");
    }

    #[test]
    fn a_test_build_can_keep_its_directory_between_launches() {
        use std::ffi::OsString;

        assert_eq!(fixed_test_directory(None), Ok(None));
        assert_eq!(fixed_test_directory(Some(OsString::new())), Ok(None));
        assert!(fixed_test_directory(Some("relative/dir".into())).is_err());
        let base = tempfile::tempdir().unwrap();
        let nested = base.path().join("a").join("b");
        let made = fixed_test_directory(Some(nested.clone().into_os_string())).unwrap();
        assert_eq!(made, Some(nested.clone()));
        assert!(nested.is_dir());
        // Using it again keeps what is in it.
        fs::write(nested.join("window.json"), "kept").unwrap();
        fixed_test_directory(Some(nested.clone().into_os_string())).unwrap();
        assert_eq!(
            fs::read_to_string(nested.join("window.json")).unwrap(),
            "kept"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&nested).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "readable only by the user");
            // A directory that existed already is refused when others can
            // read it (it would hold the credentials file), and accepted once
            // it is private.
            fs::set_permissions(&nested, fs::Permissions::from_mode(0o755)).unwrap();
            let refused = fixed_test_directory(Some(nested.clone().into_os_string()));
            assert!(
                refused
                    .as_ref()
                    .is_err_and(|error| error.contains("chmod 700")),
                "{refused:?}"
            );
            fs::set_permissions(&nested, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(
                fixed_test_directory(Some(nested.clone().into_os_string())),
                Ok(Some(nested.clone()))
            );
        }
    }

    #[test]
    fn the_window_layout_is_restored_unless_switched_off() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(settings.restore_window_layout, "absent reads as on");
        settings.restore_window_layout = false;
        save_to(&path, &settings).unwrap();
        assert!(!load_from(&path).unwrap().unwrap().restore_window_layout);
    }

    #[test]
    fn multiline_paste_is_confirmed_only_when_switched_on() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(!settings.confirm_multiline_paste, "absent reads as off");
        settings.confirm_multiline_paste = true;
        save_to(&path, &settings).unwrap();
        assert!(load_from(&path).unwrap().unwrap().confirm_multiline_paste);
    }

    #[test]
    fn double_click_confirmations_default_on_and_are_independent() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(
            settings.confirm_server_dblclick_disconnect,
            "absent reads as on"
        );
        assert!(settings.confirm_channel_dblclick_part, "absent reads as on");
        settings.confirm_server_dblclick_disconnect = false;
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path).unwrap().unwrap();
        assert!(!loaded.confirm_server_dblclick_disconnect);
        assert!(loaded.confirm_channel_dblclick_part);
    }

    #[test]
    fn quitting_is_confirmed_only_when_switched_on() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(!settings.confirm_quit, "absent reads as off");
        settings.confirm_quit = true;
        save_to(&path, &settings).unwrap();
        assert!(load_from(&path).unwrap().unwrap().confirm_quit);
    }

    #[test]
    fn unread_log_position_defaults_to_previous_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.unread_log_position, UnreadLogPosition::Previous);
        settings.unread_log_position = UnreadLogPosition::Latest;
        save_to(&path, &settings).unwrap();
        assert_eq!(
            load_from(&path).unwrap().unwrap().unread_log_position,
            UnreadLogPosition::Latest
        );
    }

    #[test]
    fn amazon_url_shortening_is_on_unless_switched_off() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(settings.shorten_amazon_urls, "absent reads as on");
        settings.shorten_amazon_urls = false;
        save_to(&path, &settings).unwrap();
        assert!(!load_from(&path).unwrap().unwrap().shorten_amazon_urls);
    }

    #[test]
    fn channel_number_modifier_defaults_to_ctrl_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(
            &path,
            r#"{"version":11,"selected_server":"ircnet","servers":[]}"#,
        )
        .unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(
            settings.channel_number_modifier,
            ChannelNumberModifier::Ctrl
        );

        assert_eq!(settings.text_key_theme, TextKeyTheme::Auto);

        settings.channel_number_modifier = ChannelNumberModifier::Super;
        settings.text_key_theme = TextKeyTheme::Emacs;
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(settings));
    }

    #[test]
    fn send_key_defaults_to_enter_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.send_key, SendKey::Enter);
        for key in [SendKey::CtrlEnter, SendKey::DoubleEnter, SendKey::Enter] {
            settings.send_key = key;
            save_to(&path, &settings).unwrap();
            assert_eq!(load_from(&path).unwrap(), Some(settings.clone()));
        }
        settings.send_key = SendKey::DoubleEnter;
        save_to(&path, &settings).unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("\"double_enter\"")
        );
    }

    #[test]
    fn notice_key_is_off_by_default_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.notice_key, NoticeKey::Off);
        for key in [NoticeKey::CtrlEnter, NoticeKey::AltEnter, NoticeKey::Off] {
            settings.notice_key = key;
            save_to(&path, &settings).unwrap();
            assert_eq!(load_from(&path).unwrap(), Some(settings.clone()));
        }
        settings.notice_key = NoticeKey::AltEnter;
        save_to(&path, &settings).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("\"alt_enter\""));
    }

    #[test]
    fn translation_models_default_to_the_08b_and_round_trip() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        // A file from before the choice: the 0.8B everywhere, as it ran then.
        fs::write(
            &path,
            r#"{"version":15,"selected_server":"","servers":[],"experimental":{"translation":true}}"#,
        )
        .unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        let experimental = &settings.experimental;
        assert_eq!(experimental.translation_model, TranslationModel::Plamo0_8b);
        assert_eq!(experimental.translate_send_model, None);
        assert_eq!(experimental.translate_panel_model, None);
        // Nor was the end of the first setup recorded (#1232).
        assert!(!experimental.translation_set_up);
        settings.experimental.translation_model = TranslationModel::Plamo8b;
        settings.experimental.translate_send_model = Some(TranslationModel::Plamo2b);
        settings.experimental.translate_panel_model = Some(TranslationModel::Plamo31b);
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(settings));
        let text = fs::read_to_string(&path).unwrap();
        for name in ["\"8b\"", "\"2b\"", "\"31b\""] {
            assert!(text.contains(name), "{name}");
        }
    }

    #[test]
    fn translate_send_key_defaults_off_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert_eq!(settings.translate_send_key, TranslateSendKey::Off);
        // Japanese into English until the user picks otherwise.
        assert_eq!(
            settings.experimental.translate_send_source,
            TranslationTarget::Japanese
        );
        assert_eq!(
            settings.experimental.translate_send_target,
            TranslationTarget::English
        );
        for key in [
            TranslateSendKey::CtrlEnter,
            TranslateSendKey::AltEnter,
            TranslateSendKey::CmdCtrlEnter,
            TranslateSendKey::Off,
        ] {
            settings.translate_send_key = key;
            save_to(&path, &settings).unwrap();
            assert_eq!(load_from(&path).unwrap(), Some(settings.clone()));
        }
    }

    #[test]
    fn translate_send_key_yields_to_the_send_and_notice_keys() {
        use TranslateSendKey as T;
        assert!(T::CtrlEnter.clashes_with(SendKey::CtrlEnter, NoticeKey::Off));
        assert!(T::CtrlEnter.clashes_with(SendKey::Enter, NoticeKey::CtrlEnter));
        assert!(!T::CtrlEnter.clashes_with(SendKey::Enter, NoticeKey::AltEnter));
        assert!(T::AltEnter.clashes_with(SendKey::Enter, NoticeKey::AltEnter));
        assert!(!T::AltEnter.clashes_with(SendKey::CtrlEnter, NoticeKey::CtrlEnter));
        assert!(!T::CmdCtrlEnter.clashes_with(SendKey::CtrlEnter, NoticeKey::CtrlEnter));
        assert!(!T::Off.clashes_with(SendKey::CtrlEnter, NoticeKey::CtrlEnter));
    }

    #[test]
    fn notice_key_clashes_only_with_the_same_press() {
        assert!(NoticeKey::CtrlEnter.clashes_with(SendKey::CtrlEnter));
        assert!(!NoticeKey::CtrlEnter.clashes_with(SendKey::Enter));
        assert!(!NoticeKey::AltEnter.clashes_with(SendKey::CtrlEnter));
        assert!(!NoticeKey::Off.clashes_with(SendKey::CtrlEnter));
    }

    #[test]
    fn always_on_top_is_opt_in_for_existing_settings_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(!settings.always_on_top, "absent reads as off");
        settings.always_on_top = true;
        save_to(&path, &settings).unwrap();
        assert!(load_from(&path).unwrap().unwrap().always_on_top);
        settings.always_on_top = false;
        save_to(&path, &settings).unwrap();
        assert!(!load_from(&path).unwrap().unwrap().always_on_top);
    }

    #[test]
    fn the_menu_bar_is_shown_unless_auto_hide_is_chosen() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(!settings.menu_bar_auto_hide, "absent reads as always shown");
        settings.menu_bar_auto_hide = true;
        save_to(&path, &settings).unwrap();
        assert!(load_from(&path).unwrap().unwrap().menu_bar_auto_hide);
    }

    #[test]
    fn the_toolbar_is_shown_unless_hidden() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(settings.show_toolbar, "absent reads as shown");
        settings.show_toolbar = false;
        save_to(&path, &settings).unwrap();
        assert!(!load_from(&path).unwrap().unwrap().show_toolbar);
    }

    #[test]
    fn connection_diagnostics_are_off_unless_saved_on() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"version":15,"selected_server":"","servers":[]}"#).unwrap();
        let mut settings = load_from(&path).unwrap().unwrap();
        assert!(!settings.connection_diagnostics, "absent reads as off");
        settings.connection_diagnostics = true;
        save_to(&path, &settings).unwrap();
        assert!(load_from(&path).unwrap().unwrap().connection_diagnostics);
    }
}
