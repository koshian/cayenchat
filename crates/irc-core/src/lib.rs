// SPDX-License-Identifier: MPL-2.0
//! IRC transport adapter. Third-party IRC types stay inside this crate.

mod accounts;
mod avatar_mask;
pub use cayenchat_build_info as build_info;
mod cap;
mod casemap;
mod chanmodes;
mod charsets;
mod ctcp;
mod ecdsa;
mod echo;
mod history;
mod isupport;
mod members;
mod metadata;
mod modes;
mod peer_avatar;
mod presence;
mod regain;
mod registration;
mod relay;
mod replay;
mod sasl;
mod scram;
mod tags;
pub mod text;
mod transport;

pub use avatar_mask::{MAX_REMEMBERED_MASKS, PeerAvatarCache};
pub use cap::Ircv3Options;
pub use casemap::CaseMapping;
pub use charsets::{ChannelEncoding, CharRefMode};
pub use ecdsa::{
    KeyError, SecretText, generate as generate_sasl_key, import_pem as import_sasl_key_pem,
    is_valid as sasl_key_is_valid, public_key_base64 as sasl_public_key,
};
pub use history::{
    HISTORY_LIMIT, HistoryMessage, HistoryResume, MAX_HISTORY_LINES, MessageReference,
    OlderHistoryStatus,
};
pub use metadata::{AvatarRequestFailure, MAX_PUBLISHED_AVATAR_BYTES, publishable_avatar};
pub use modes::MemberMode;
pub use peer_avatar::shareable as shareable_avatar;
pub use regain::OpRegainStatus;

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, VecDeque},
    fmt,
    hash::{BuildHasher as _, Hasher as _},
    ops::ControlFlow,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc as std_mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use cayenchat_model::{ConversationId, Member, MemberChange, names::NameRule};
use charsets::ChannelCharsets;
use futures_util::{FutureExt, StreamExt};
/// Anything sent to these is hidden and keeps its characters; the line codec
/// goes by the same list.
pub use irc_proto::charsets::{is_credential_service, is_credential_target};
use irc_proto::{
    Command as IrcCommand, Message as IrcMessage, Prefix, Response,
    charsets::{BodyCharsets, Charset, Fixed, as_received, encode_line},
    mode::{ChannelMode, Mode, ModeType},
};
use isupport::{ChanTypes, Isupport, ModeChange, SharedChanTypes};
use tokio::sync::{Notify, mpsc};
use transport::{Link, Sender};
use zeroize::Zeroize as _;

const COMMAND_CAPACITY: usize = 128;
const EVENT_CAPACITY: usize = 512;
/// How far back direct-message discovery looks without a known disconnect,
/// and at most.
const TARGETS_DEFAULT_WINDOW: Duration = Duration::from_secs(24 * 3600);
const TARGETS_MAX_WINDOW: Duration = Duration::from_secs(7 * 24 * 3600);
const USER_DISCONNECT: &str = "Disconnected by user.";
/// How long the application waits for workers to finish after
/// [`Connection::shutdown`], shared by all connections.
pub const QUIT_WAIT: Duration = Duration::from_secs(2);
/// The longest the worker writes QUIT, closes its side and waits for the
/// server to close after it. Kept below [`QUIT_WAIT`] so the worker ends on
/// its own before the wait does.
const QUIT_FLUSH_LIMIT: Duration = Duration::from_millis(1500);
/// The same for a QUIT before sleep, where the system allows little time.
pub const SLEEP_FLUSH_LIMIT: Duration = Duration::from_secs(1);
const SLEEP_DISCONNECT: &str = "Disconnected before sleep.";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Servers may hold registration until their ident (RFC 1413) and DNS lookups
/// finish. IRCnet waits about 30 seconds when the client's port 113 silently
/// drops packets, so the limit must comfortably exceed that.
const REGISTRATION_TIMEOUT: Duration = Duration::from_secs(90);
/// How long [`Connection::check_alive`] waits for the `PONG` to its `PING`.
/// Longer than a round trip over a network that has just come back, and
/// short enough that a lost connection is replaced soon after waking.
const ALIVE_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// Commands held back during an alive check; further ones are refused so a
/// check cannot grow the backlog.
const MAX_HELD_COMMANDS: usize = COMMAND_CAPACITY;
/// The most lines [`Connection::send_lines`] takes at once; the paste dialog
/// opens for at most this many.
pub const MAX_SEND_LINES: usize = 100;
/// Lines of a multi-line paste the worker sends at once, then one every
/// [`PACED_INTERVAL`], close to irssi's default (a few lines, then one per 2
/// seconds). Servers that count flood (IRCnet's ircd, ratbox, hybrid) cut the
/// link when many lines arrive together; fakelag servers delay everything.
const PACED_BURST: usize = 4;
#[cfg(not(test))]
const PACED_INTERVAL: Duration = Duration::from_secs(2);
/// Short in tests, which run against a real socket in real time.
#[cfg(test)]
const PACED_INTERVAL: Duration = Duration::from_millis(300);
/// Lines waiting to be sent paced; further ones are refused.
const MAX_PACED_LINES: usize = MAX_SEND_LINES + MAX_HELD_COMMANDS;
const ALIVE_CHECK_FAILED: &str = "No response from the server after waking from sleep.";
/// Limits on WHOIS replies that have not reached end-of-WHOIS (318), so a
/// hostile server cannot grow memory by never finishing them.
const MAX_PENDING_WHOIS: usize = 32;
const MAX_WHOIS_ITEMS: usize = 512;
/// Total WHOIS channel-entry bytes retained in unfinished replies per connection.
const MAX_WHOIS_CHANNEL_BYTES: usize = 256 * 1024;
/// Total bytes of `WhoisInfo::extra` kept in unfinished replies per connection.
const MAX_WHOIS_EXTRA_BYTES: usize = 256 * 1024;
/// The realname sent in `USER` when none is configured; with a shared peer
/// avatar it starts with KVIrc's avatar mark.
const REALNAME: &str = "CayenChat";
/// The `QUIT` reason sent when none is configured.
const QUIT_MESSAGE: &str = "Leaving CayenChat";
/// `SETNAME` requests waiting for an answer; a server answers each in order.
const MAX_PENDING_SETNAME: usize = 4;

fn ensure_tls_crypto_provider() -> Result<(), String> {
    use rustls::crypto::CryptoProvider;

    if CryptoProvider::get_default().is_none() {
        // rustls cannot choose a default itself if the dependency graph
        // enables a second provider.
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    if CryptoProvider::get_default().is_none() {
        return Err("Could not initialize the TLS cryptography provider.".into());
    }
    Ok(())
}

/// The SASL mechanisms offered. Channel binding (`-PLUS`) is not used, and
/// EXTERNAL is out of scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SaslMechanism {
    #[default]
    Plain,
    ScramSha1,
    ScramSha256,
    ScramSha512,
    /// Signs the server's challenge with a P-256 key; the "password" of the
    /// credentials is then the stored key ([`generate_sasl_key`]).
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

    /// The name on the wire (`AUTHENTICATE <name>`, `CAP LS` `sasl=` list).
    pub fn name(self) -> &'static str {
        match self {
            Self::Plain => "PLAIN",
            Self::ScramSha1 => "SCRAM-SHA-1",
            Self::ScramSha256 => "SCRAM-SHA-256",
            Self::ScramSha512 => "SCRAM-SHA-512",
            Self::EcdsaNist256pChallenge => "ECDSA-NIST256P-CHALLENGE",
        }
    }

    fn scram_hash(self) -> Option<scram::Hash> {
        match self {
            Self::Plain | Self::EcdsaNist256pChallenge => None,
            Self::ScramSha1 => Some(scram::Hash::Sha1),
            Self::ScramSha256 => Some(scram::Hash::Sha256),
            Self::ScramSha512 => Some(scram::Hash::Sha512),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SaslCredentials {
    pub mechanism: SaslMechanism,
    pub username: String,
    pub password: String,
}

// Credentials never appear in debug output.
impl fmt::Debug for SaslCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaslCredentials")
            .field("mechanism", &self.mechanism)
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ConnectionConfig {
    pub host: String,
    pub port: u16,
    pub nickname: String,
    /// The `USER` command's username (ident), independent of the nickname.
    pub username: String,
    /// The configured real name (GECOS); empty means the built-in default.
    /// The avatar mark is added on the wire only, never stored here.
    pub realname: String,
    /// The `QUIT` reason sent on a normal disconnect; empty means the
    /// built-in default.
    pub quit_message: String,
    /// The `QUIT` reason sent just before the machine sleeps; empty means
    /// `quit_message`.
    pub sleep_quit_message: String,
    /// The `PART` reason for a `PART` without an explicit one; empty means
    /// no reason. Independent of `quit_message`.
    pub part_message: String,
    pub channels: Vec<String>,
    /// Keys (`+k`) sent with the JOIN of the auto-join `channels` they are
    /// listed for. Secret: never shown in `Debug` output or the transcript.
    pub channel_keys: BTreeMap<String, String>,
    pub use_tls: bool,
    pub verify_tls_certificates: bool,
    pub encoding: String,
    pub server_password: Option<String>,
    /// Lets `PASS` go out over a plaintext connection; the user opted in.
    pub allow_plaintext_pass: bool,
    pub sasl: Option<SaslCredentials>,
    /// Opt-in IRCv3 extensions; all off unless the user enabled them.
    pub ircv3: Ircv3Options,
    /// The avatar URL shared with other clients through CTCP AVATAR, used
    /// only with [`Ircv3Options::peer_avatars`]. When set, the realname
    /// sent at registration carries KVIrc's avatar mark; the URL itself can
    /// change later with [`Connection::share_avatar`].
    pub shared_avatar: Option<String>,
    /// The CTCP AVATAR pictures remembered by user mask (D058). Keep the
    /// same cache for a network's later connections so a reconnect does not
    /// ask everybody again; it is memory only.
    pub peer_avatar_cache: PeerAvatarCache,
    /// Channels whose log was cut off when the previous connection ended,
    /// with the newest message received before it. With chathistory
    /// negotiated, the first JOIN of each asks only for what came after
    /// (reconnect gap recovery); otherwise they are unused.
    pub resume_history: Vec<HistoryResume>,
    /// With chathistory negotiated, direct-message conversations with
    /// messages since this time are asked for once after registration
    /// (`CHATHISTORY TARGETS`): normally when the previous connection ended.
    /// `None` looks a day back; nothing goes further back than a week.
    pub history_targets_since: Option<SystemTime>,
    /// Channels whose text uses another encoding than `encoding`; the
    /// channel name and everything else on a line keep `encoding`.
    pub channel_encodings: Vec<ChannelEncoding>,
    /// Rejoin a channel that leaves us alone without operator status, to
    /// become its operator (#444, #478). Off unless the caller enables it.
    pub regain_ops: bool,
    /// What to try when the registration nickname is rejected (#1072).
    pub nick_collision: NickCollision,
    /// The nicknames [`NickCollision::Alternates`] tries, in order.
    pub alternate_nicknames: Vec<String>,
    /// The server's `NICKLEN`, kept across a network's connections so the
    /// automatic nickname try also works on reconnects (005 arrives only
    /// after registration). Memory only.
    pub nicklen: NickLenCache,
    /// Write the characters ISO-2022-JP cannot hold in the text of a message
    /// as decimal HTML numeric character references (`&#128512;`) instead of
    /// refusing it (#522). `Auto` does so only when the text is sent in
    /// ISO-2022-JP (the server's encoding or the channel's override);
    /// `Iso2022Jp` also in any other encoding (#680); nothing else on the
    /// line is touched. A channel's own mode takes precedence.
    pub char_refs: CharRefMode,
}

impl fmt::Debug for ConnectionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("nickname", &self.nickname)
            .field("username", &self.username)
            .field("realname", &self.realname)
            .field("quit_message", &self.quit_message)
            .field("sleep_quit_message", &self.sleep_quit_message)
            .field("part_message", &self.part_message)
            .field("channels", &self.channels)
            .field("channel_keys", &self.channel_keys.len())
            .field("use_tls", &self.use_tls)
            .field("verify_tls_certificates", &self.verify_tls_certificates)
            .field("encoding", &self.encoding)
            .field(
                "server_password",
                &self.server_password.as_ref().map(|_| "[redacted]"),
            )
            .field("allow_plaintext_pass", &self.allow_plaintext_pass)
            .field("sasl", &self.sasl)
            .field("ircv3", &self.ircv3)
            .field("shared_avatar", &self.shared_avatar)
            .field("resume_history", &self.resume_history.len())
            .field("history_targets_since", &self.history_targets_since)
            .field("channel_encodings", &self.channel_encodings)
            .field("regain_ops", &self.regain_ops)
            .field("nick_collision", &self.nick_collision)
            .field("alternate_nicknames", &self.alternate_nicknames)
            .field("char_refs", &self.char_refs)
            .finish()
    }
}

impl ConnectionConfig {
    /// A TLS configuration whose `USER` username starts equal to `nickname`;
    /// callers set [`ConnectionConfig::username`] from their own settings.
    pub fn tls(host: String, nickname: String, channels: Vec<String>) -> Self {
        Self {
            host,
            port: 6697,
            username: nickname.clone(),
            realname: String::new(),
            quit_message: String::new(),
            sleep_quit_message: String::new(),
            part_message: String::new(),
            nickname,
            channels,
            channel_keys: BTreeMap::new(),
            use_tls: true,
            verify_tls_certificates: true,
            encoding: "UTF-8".into(),
            server_password: None,
            allow_plaintext_pass: false,
            sasl: None,
            ircv3: Ircv3Options::default(),
            shared_avatar: None,
            peer_avatar_cache: PeerAvatarCache::default(),
            resume_history: Vec::new(),
            history_targets_since: None,
            channel_encodings: Vec::new(),
            regain_ops: false,
            nick_collision: NickCollision::default(),
            alternate_nicknames: Vec::new(),
            nicklen: NickLenCache::default(),
            char_refs: CharRefMode::Auto,
        }
    }

    /// Overwrites and drops the server and SASL passwords, keeping the SASL
    /// account name. For a copy kept only to reconnect with: the passwords
    /// are asked for or read again from the credential store then.
    pub fn forget_secrets(&mut self) {
        if let Some(mut password) = self.server_password.take() {
            password.zeroize();
        }
        if let Some(sasl) = self.sasl.as_mut() {
            sasl.password.zeroize();
        }
    }

    /// Whether registration marks the realname as having an avatar: only
    /// with peer exchange on, a URL explicitly shared and an encoding that
    /// can carry KVIrc's mark (not ISO-2022-JP).
    pub fn advertises_avatar(&self) -> bool {
        self.ircv3.peer_avatars
            && self.shared_avatar.is_some()
            && peer_avatar::carries_mark(&self.encoding)
    }

    /// Whether registration marks the realname with CayenChat's invisible
    /// mark: ISO-2022-JP, which cannot carry KVIrc's, with peer exchange
    /// on and a URL shared.
    pub fn marks_avatar_invisibly(&self) -> bool {
        self.ircv3.peer_avatars
            && self.shared_avatar.is_some()
            && !peer_avatar::carries_mark(&self.encoding)
    }

    /// Whether the realname carries any mark for a shared avatar, so a
    /// change of what is shared needs a reconnect.
    pub fn marks_avatar(&self) -> bool {
        self.advertises_avatar() || self.marks_avatar_invisibly()
    }

    pub(crate) fn realname_mark(&self) -> peer_avatar::RealnameMark {
        if self.advertises_avatar() {
            peer_avatar::RealnameMark::Kvirc
        } else if self.marks_avatar_invisibly() {
            peer_avatar::RealnameMark::Invisible
        } else {
            peer_avatar::RealnameMark::None
        }
    }

    /// The realname as sent in `USER` and `SETNAME`: the configured value
    /// (or the default), with the avatar mark when an avatar is shared.
    pub(crate) fn wire_realname(&self) -> String {
        peer_avatar::marked_realname(base_realname(&self.realname), self.realname_mark())
    }

    /// The `QUIT` reason: the configured message, or the default when blank.
    pub fn wire_quit_message(&self) -> String {
        let configured = self.quit_message.trim();
        if configured.is_empty() {
            QUIT_MESSAGE.to_owned()
        } else {
            configured.to_owned()
        }
    }

    /// The `QUIT` reason before sleep: the configured sleep message, else
    /// the normal one ([`ConnectionConfig::wire_quit_message`]).
    pub fn wire_sleep_quit_message(&self) -> String {
        let configured = self.sleep_quit_message.trim();
        if configured.is_empty() {
            self.wire_quit_message()
        } else {
            configured.to_owned()
        }
    }

    /// The `QUIT` reason to send before sleep, checked against this
    /// connection's encoding and the wire limit like [`ConnectionConfig::validate`].
    /// Settings saved after connecting skip `validate`, so a value that fails
    /// falls back to the normal message, then to the default: the QUIT must
    /// still go out.
    pub fn checked_sleep_quit_message(&self) -> String {
        [self.wire_sleep_quit_message(), self.wire_quit_message()]
            .into_iter()
            .find(|reason| self.quit_reason_fits(reason))
            .unwrap_or_else(|| QUIT_MESSAGE.to_owned())
    }

    /// Whether `reason` (blank counts) is a valid `QUIT` reason for this
    /// connection: no line breaks or NUL, representable in its encoding and
    /// within the wire limit.
    pub fn quit_reason_fits(&self, reason: &str) -> bool {
        let reason = reason.trim();
        !has_line_break(reason)
            && validate_wire(&format!("QUIT :{reason}\r\n"), &self.encoding).is_ok()
    }

    /// The default `PART` reason: the trimmed configured message, if any.
    fn wire_part_message(&self) -> Option<String> {
        let configured = self.part_message.trim();
        (!configured.is_empty()).then(|| configured.to_owned())
    }

    /// Whether `host` can be connected to as written: not empty, with no
    /// whitespace or control characters. Settings use it to keep a bad
    /// hostname out of the saved file.
    pub fn host_is_valid(host: &str) -> bool {
        !host.is_empty() && !host.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    }

    pub fn validate(&self) -> Result<(), String> {
        if !Self::host_is_valid(&self.host) {
            return Err("Server hostname must not be empty or contain whitespace.".into());
        }
        if self.port == 0 {
            return Err("Server port must be nonzero.".into());
        }
        if self.nickname.is_empty()
            || self
                .nickname
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control() || ch == ',')
        {
            return Err("Nickname must not be empty or contain spaces or controls.".into());
        }
        if self.username.is_empty()
            || self
                .username
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '@')
        {
            return Err("Username must not be empty or contain spaces, controls or @.".into());
        }
        check_realname(&self.realname)?;
        if has_line_break(&self.quit_message) {
            return Err("Quit message must not contain line breaks.".into());
        }
        validate_wire(
            &format!("QUIT :{}\r\n", self.wire_quit_message()),
            &self.encoding,
        )?;
        if has_line_break(&self.sleep_quit_message) {
            return Err("Sleep quit message must not contain line breaks.".into());
        }
        validate_wire(
            &format!("QUIT :{}\r\n", self.wire_sleep_quit_message()),
            &self.encoding,
        )?;
        if has_line_break(&self.part_message) {
            return Err("Part message must not contain line breaks.".into());
        }
        if let Some(reason) = self.wire_part_message() {
            // The channel is not known yet; the final length is checked when a
            // PART is sent.
            validate_wire(&format!("PART #x :{reason}\r\n"), &self.encoding)?;
        }
        for channel in &self.channels {
            if !valid_channel(channel) {
                return Err(format!("Invalid channel name: {channel}"));
            }
            validate_wire(&format!("JOIN {channel}\r\n"), &self.encoding)?;
        }
        for (channel, key) in &self.channel_keys {
            if !ChanTypes::ALL.is_channel(channel) || !valid_channel_key(key) {
                return Err("Channel key must not be empty or contain spaces or controls.".into());
            }
            validate_wire(&format!("JOIN {channel} {key}\r\n"), &self.encoding)
                .map_err(|_| "Channel key is too long or cannot be encoded.".to_owned())?;
        }
        validate_wire(&format!("NICK {}\r\n", self.nickname), &self.encoding)?;
        validate_wire(
            &format!("USER {} 0 * :{}\r\n", self.username, self.wire_realname()),
            &self.encoding,
        )?;
        if let Some(url) = &self.shared_avatar {
            peer_avatar::shareable(url, self.encoding.eq_ignore_ascii_case("UTF-8"))?;
        }
        ChannelCharsets::new(&self.channel_encodings)?;
        if let Some(password) = &self.server_password {
            if has_line_break(password) {
                return Err("Server password contains a protocol control character.".into());
            }
            if !password.is_empty() && !self.use_tls && !self.allow_plaintext_pass {
                return Err("Enable TLS, or allow sending the server password without TLS.".into());
            }
        }
        if let Some(sasl) = &self.sasl {
            if !self.use_tls {
                return Err("SASL requires TLS.".into());
            }
            if sasl.username.is_empty()
                || sasl.password.is_empty()
                || has_line_break(&sasl.username)
                || has_line_break(&sasl.password)
            {
                return Err(
                    "SASL username and password must be nonempty and contain no protocol controls."
                        .into(),
                );
            }
        }
        Ok(())
    }
}

/// The configured realname, or the default when it is blank.
fn base_realname(configured: &str) -> &str {
    let configured = configured.trim();
    if configured.is_empty() {
        REALNAME
    } else {
        configured
    }
}

/// Whether `text` holds a character that ends or truncates a line: CR, LF or
/// NUL. The socket gate is `LineCodec::encode`; this is the early check that
/// gives a readable error. A test keeps the two character sets equal.
fn has_line_break(text: &str) -> bool {
    text.contains(['\r', '\n', '\0'])
}

/// A realname must fit one line; the encoding and length are checked with
/// the whole command.
fn check_realname(value: &str) -> Result<(), String> {
    if has_line_break(value) {
        return Err("Real name must not contain line breaks.".into());
    }
    Ok(())
}

/// How lines are written: the connection's encoding (a WHATWG label, as the
/// line codec takes it) and the encodings some channels use for their text.
/// A plain label stands for a connection without channel overrides.
#[derive(Clone, Copy)]
struct Wire<'a> {
    label: &'a str,
    charsets: Option<&'a dyn BodyCharsets>,
}

impl<'a> From<&'a str> for Wire<'a> {
    fn from(label: &'a str) -> Self {
        Self {
            label,
            charsets: None,
        }
    }
}

impl<'a> From<&'a String> for Wire<'a> {
    fn from(label: &'a String) -> Self {
        label.as_str().into()
    }
}

/// `text` as it goes on the wire, or why it cannot be sent: an unknown label,
/// or a character the encoding cannot hold.
fn encode_strict<'a, 'w>(
    text: &'a str,
    wire: impl Into<Wire<'w>>,
) -> Result<std::borrow::Cow<'a, [u8]>, String> {
    let wire = wire.into();
    let charset = charsets::resolve(wire.label)?;
    let (bytes, unmappable) = encode_line(text, charset, wire.charsets);
    if let Some(failed) = unmappable {
        let name = if failed == charset.encoding {
            wire.label
        } else {
            failed.name()
        };
        return Err(format!(
            "Text contains a character that cannot be encoded as {name}."
        ));
    }
    Ok(bytes)
}

fn validate_wire<'w>(wire: &str, encoding: impl Into<Wire<'w>>) -> Result<(), String> {
    let bytes = encode_strict(wire, encoding)?;
    if bytes.len() > 512 {
        return Err("IRC command exceeds the 512-byte wire limit.".into());
    }
    Ok(())
}

/// [`validate_wire`] for a `PRIVMSG` or `NOTICE`: the line must also fit in
/// 512 bytes once the server has put our `prefix_bytes` (`:nick!user@host `)
/// in front of it, or the recipients get the end of it cut off.
fn validate_relayed_wire<'w>(
    wire: &str,
    encoding: impl Into<Wire<'w>>,
    prefix_bytes: usize,
) -> Result<(), String> {
    let encoding = encoding.into();
    validate_wire(wire, encoding)?;
    let bytes = encode_strict(wire, encoding)?;
    // A text of one word goes out without the `:` that marks the last
    // parameter, but the server writes it when relaying.
    let relayed_colon = wire
        .trim_end_matches(['\r', '\n'])
        .splitn(3, ' ')
        .nth(2)
        .is_some_and(|text| !text.starts_with(':'));
    let needed = bytes.len() + usize::from(relayed_colon);
    if needed + prefix_bytes > 512 {
        return Err(format!(
            "Message is too long: {} bytes of the 512-byte line remain for the command and text once the server adds your nick!user@host, but it needs {needed}.",
            512usize.saturating_sub(prefix_bytes),
        ));
    }
    Ok(())
}

/// The tag section of a message a client sends may take 4094 bytes (IRCv3
/// message-tags) without the leading `@` and the space after it, so 4096 as
/// `tags::tag_bytes` counts them. It is separate from the 512 bytes of the
/// message itself.
const MAX_CLIENT_TAG_BYTES: usize = 4096;

/// Checks a message that carries tags: the message without them against the
/// usual 512-byte limit, its tags against their own limit, and the whole
/// line for characters the encoding cannot hold. Tag values are UTF-8 (the
/// worker requests tags only on UTF-8 connections).
fn validate_tagged_wire<'w>(
    message: &IrcMessage,
    encoding: impl Into<Wire<'w>>,
) -> Result<(), String> {
    let encoding = encoding.into();
    let mut untagged = message.clone();
    untagged.tags = None;
    validate_wire(&untagged.to_string(), encoding)?;
    if let Some(tags) = &message.tags {
        if tags::tag_bytes(tags) > MAX_CLIENT_TAG_BYTES {
            return Err("Message tags exceed the 4094-byte limit.".into());
        }
        // The line as a whole, for encodability only: tags are not part of
        // the 512 bytes.
        encode_strict(&message.to_string(), encoding)?;
    }
    Ok(())
}

/// What to try when the registration nickname is rejected (432/433) (#1072).
/// A candidate that does not fit the server's `NICKLEN` is never sent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NickCollision {
    /// The nickname plus one `_`, once.
    #[default]
    Underscore,
    /// Keep appending `_`, up to [`NickCollision::MAX_TRIES`] tries.
    Underscores,
    /// The nickname plus 1, 2, 3 ..., up to [`NickCollision::MAX_TRIES`].
    Digits,
    /// The listed alternate nicknames, in order, one per try.
    Alternates,
    /// No automatic try.
    Dialog,
}

impl NickCollision {
    /// The most automatic tries of the repeating choices.
    pub const MAX_TRIES: u32 = 5;

    /// The nickname for automatic try number `attempt` (0 for the first) after
    /// `base` was rejected, or `None` when the user must be asked: no more
    /// tries, or the candidate longer than a known `NICKLEN`
    /// (counted in bytes, the stricter reading). `alternates` is the list
    /// [`NickCollision::Alternates`] draws from.
    pub fn candidate(
        self,
        base: &str,
        attempt: u32,
        nicklen: Option<usize>,
        alternates: &[String],
    ) -> Option<String> {
        let tries = match self {
            Self::Underscore => 1,
            Self::Underscores | Self::Digits => Self::MAX_TRIES,
            Self::Alternates => u32::try_from(alternates.len()).unwrap_or(u32::MAX),
            Self::Dialog => 0,
        };
        if attempt >= tries {
            return None;
        }
        let mut candidate = base.to_owned();
        match self {
            Self::Alternates => candidate.clone_from(&alternates[attempt as usize]),
            Self::Digits => candidate.push_str(&(attempt + 1).to_string()),
            _ => candidate.extend(std::iter::repeat_n('_', attempt as usize + 1)),
        }
        // Unknown NICKLEN (005 comes after registration): try anyway. A server
        // that rejects it (432/433) uses up the try and the dialog opens.
        nicklen
            .is_none_or(|max| candidate.len() <= max)
            .then_some(candidate)
    }
}

/// The `NICKLEN` a network last announced (0 while unknown), shared between
/// the application (which keeps it across connections) and the worker. Like
/// the avatar cache it is state, not a setting: it never makes two
/// configurations differ.
#[derive(Clone, Debug, Default)]
pub struct NickLenCache(Arc<AtomicUsize>);

impl PartialEq for NickLenCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for NickLenCache {}

impl NickLenCache {
    pub fn get(&self) -> Option<usize> {
        Some(self.0.load(Ordering::Relaxed)).filter(|len| *len > 0)
    }

    pub fn set(&self, len: usize) {
        self.0.store(len, Ordering::Relaxed);
    }
}

/// The tokens of an `RPL_ISUPPORT` line: the parameters between our nickname
/// and the trailing description, which is free text even when it looks like
/// a token. `None` for other lines.
///
/// Only the description's parameter boundary is taken from the parser. With 13
/// tokens, or repeated spaces, it leaves spaces or several words, our
/// nickname among them, in one parameter, so the rest is split into words
/// again before the nickname is dropped.
fn isupport_tokens(message: &IrcMessage) -> Option<impl Iterator<Item = &str>> {
    let IrcCommand::Response(Response::RPL_ISUPPORT, args) = &message.command else {
        return None;
    };
    Some(
        args.split_last()
            .map_or(&[][..], |(_description, params)| params)
            .iter()
            .flat_map(|arg| arg.split(' '))
            .filter(|word| !word.is_empty())
            .skip(1),
    )
}

/// The `NICKLEN` a RPL_ISUPPORT line announces; `-NICKLEN` withdraws it
/// (`Some(0)`). An unparsable value is ignored.
fn advertised_nicklen(message: &IrcMessage) -> Option<usize> {
    isupport_tokens(message)?
        .filter_map(|token| {
            if token.eq_ignore_ascii_case("-NICKLEN") {
                Some(0)
            } else {
                let (name, value) = token.split_once('=')?;
                name.eq_ignore_ascii_case("NICKLEN")
                    .then(|| value.parse().ok())
                    .flatten()
            }
        })
        .last()
}

/// The FILEHOST URIs one RPL_ISUPPORT line sets for each supported spelling:
/// `Some(None)` when it withdraws the token or names an unsupported URI.
#[derive(Debug, PartialEq, Eq)]
struct FileHostUpdate {
    draft: Option<Option<String>>,
    soju: Option<Option<String>>,
}

fn advertised_filehost(message: &IrcMessage) -> Option<FileHostUpdate> {
    let tokens = isupport_tokens(message)?;
    let (mut draft, mut soju) = (None, None);
    for token in tokens {
        let (raw_name, value) = token.split_once('=').unwrap_or((token, ""));
        let (removed, name) = raw_name
            .strip_prefix('-')
            .map_or((false, raw_name), |n| (true, n));
        let target = if name.eq_ignore_ascii_case("draft/FILEHOST") {
            &mut draft
        } else if name.eq_ignore_ascii_case("soju.im/FILEHOST") {
            &mut soju
        } else {
            continue;
        };
        // A URI we cannot upload to (not an absolute HTTPS URI with a host)
        // is ignored, as both specifications say, so the other spelling can
        // take over. The upload code checks the endpoint policy again right
        // before it connects.
        *target =
            Some((!removed && cayenchat_model::uri::is_https_uri(value)).then(|| value.to_owned()));
    }
    (draft.is_some() || soju.is_some()).then_some(FileHostUpdate { draft, soju })
}

/// The FILEHOST URIs of one connection; the draft spelling wins when both
/// are set. Each worker starts with its own, so nothing survives a reconnect.
#[derive(Default)]
struct FileHostState {
    active: Option<String>,
    draft: Option<String>,
    soju: Option<String>,
}

impl FileHostState {
    fn update(&mut self, update: FileHostUpdate) -> Option<Option<String>> {
        if let Some(value) = update.draft {
            self.draft = value;
        }
        if let Some(value) = update.soju {
            self.soju = value;
        }
        let next = self.draft.clone().or_else(|| self.soju.clone());
        (next != self.active).then(|| {
            self.active = next.clone();
            next
        })
    }
}

fn requires_utf8(message: &IrcMessage) -> bool {
    isupport_tokens(message).is_some_and(|mut tokens| tokens.any(|token| token == "UTF8ONLY"))
}

/// Whether a name is a supported channel target, including IRCnet safe channels.
/// Keep the server-assigned identifier in `!` names intact.
/// The prefix alone (`#`) is a name too: some servers allow it, and whether a
/// name exists is the server's decision.
///
/// This is the rule for a channel name typed in a command or a setting. What
/// a connected server sends and the selected channel follow its `CHANTYPES`
/// ([`Connection::is_channel`]).
pub fn valid_channel(value: &str) -> bool {
    ChanTypes::default().is_channel(value)
}

/// Whether `value` can be sent as a channel key: one IRC parameter, so no
/// spaces, controls or commas (a comma separates the keys of several
/// channels), and not starting with `:`.
pub fn valid_channel_key(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with(':')
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == ',')
}

/// Whether a name can be a nickname target (no channel prefix, spaces or
/// separators).
pub fn valid_nickname(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with(['#', '&', '!', '~', '@', '%', '+'])
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, ',' | ':'))
}

fn validate_message_text(text: &str) -> Result<(), String> {
    if text.is_empty() || has_line_break(text) {
        Err("Message must not be empty or contain line breaks.".into())
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireDirection {
    Sent,
    Received,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionEvent {
    TransportConnected,
    Registered {
        nickname: String,
    },
    /// The server advertised how it compares channel names and nicknames.
    /// Until then (and on each new connection) [`CaseMapping::default`]'s
    /// rule applies.
    NameRule(NameRule),
    /// Current connection's advertised file upload endpoint, or `None` when withdrawn.
    FileHost(Option<String>),
    NickChanged {
        nickname: String,
    },
    /// The server rejected the registration nickname (432/433). The link
    /// stays open until the UI supplies another one with
    /// [`Connection::change_nickname`].
    NicknameRejected {
        nickname: String,
    },
    /// Our realname is now `realname` (without the avatar mark): the server
    /// confirmed our `SETNAME`, or another client of ours changed it.
    RealNameChanged {
        realname: String,
    },
    /// Our `SETNAME` did not succeed.
    RealNameFailed(RealNameFailure),
    Disconnected(String),
    /// The user ended the connection (Disconnect, `/quit`, quitting the
    /// app). Terminal like `Disconnected`; nothing should reconnect.
    Closed(String),
    /// The server rejected credentials or this configuration. Terminal like
    /// `Disconnected`, but reconnecting with the same settings would only be
    /// rejected again, so callers must not retry automatically.
    Refused(ConnectionRefusal),
}

/// Why the server refused the connection. Callers branch on the variant;
/// [`ConnectionRefusal::reason`] is only text to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionRefusal {
    /// The server answered registration with 464 (password missing or
    /// wrong).
    ServerPassword,
    /// SASL authentication failed (902, 904 and the like), so a caller can
    /// ask for the SASL password again.
    SaslFailed,
    /// The server refused the SASL key of `ECDSA-NIST256P-CHALLENGE`. There
    /// is no password to ask for again.
    SaslKey,
    /// Any other refusal, with its text to show.
    Other(String),
}

impl ConnectionRefusal {
    /// The English reason for diagnostics, not localized.
    pub fn reason(&self) -> &str {
        match self {
            Self::ServerPassword => "Server rejected the password (464).",
            Self::SaslFailed => "SASL authentication failed.",
            Self::SaslKey => {
                "SASL authentication failed: the server refused the key. Check that the key is registered for this account."
            }
            Self::Other(reason) => reason,
        }
    }
}

impl std::fmt::Display for ConnectionRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason())
    }
}

impl From<String> for ConnectionRefusal {
    fn from(reason: String) -> Self {
        Self::Other(reason)
    }
}

impl From<&str> for ConnectionRefusal {
    fn from(reason: &str) -> Self {
        Self::Other(reason.into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelEvent {
    Joined {
        channel: String,
    },
    /// The modes set on a joined channel: from `RPL_CHANNELMODEIS` after our
    /// join, then kept current by `MODE`. `label` is what to show (`+nt`,
    /// the letters in the order learned; empty when none is set). Arguments
    /// (key, limit) and member or list modes are not included.
    ChannelModes {
        channel: String,
        label: String,
    },
    Parted {
        channel: String,
    },
    /// Our own PART and its log activity as one event, so another connection
    /// cannot interleave between clearing the joined row and recording it.
    OwnParted {
        channel: String,
        actor: String,
        reason: Option<String>,
        server_time: Option<SystemTime>,
    },
    /// The topic of a channel: on joining (`RPL_TOPIC`, `RPL_NOTOPIC`) or
    /// when someone changes it. Empty when there is none. The line itself
    /// also stays a [`crate::DiagnosticEvent::ServerLine`].
    Topic {
        channel: String,
        topic: String,
        /// Who changed it, for a `TOPIC` command; `None` for the topic a
        /// server states on joining.
        changed_by: Option<String>,
        server_time: Option<SystemTime>,
    },
    /// Progress of getting operator status back in `channel` (#444).
    OpRegain {
        channel: String,
        status: OpRegainStatus,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RosterEvent {
    ChannelActivity {
        channel: String,
        actor: String,
        kind: ChannelActivityKind,
        server_time: Option<SystemTime>,
        /// Inside an IRCv3 history batch: a past event, not a change of the
        /// current members or their roles.
        replayed: bool,
        /// How the same activity changed `channel`'s member list; empty when
        /// it changed nothing (a join of one already listed, our own,
        /// anything replayed). The rules that decide it (names, ranks kept,
        /// size limits) stay here.
        members: Vec<MemberChange>,
    },
    /// Another user changed nickname (ours is [`crate::ConnectionEvent::NickChanged`]).
    UserNickChanged { from: String, to: String },
    /// Another user quit. Only users sharing a channel with us are seen.
    UserQuit {
        nickname: String,
        reason: Option<String>,
    },
    /// Every member of a channel we joined, with the highest role of each.
    /// Sent at the end of a NAMES reply, and again when the server changes
    /// `PREFIX`; the changes after it come with the activity that caused
    /// them ([`crate::RosterEvent::ChannelActivity`]).
    Names { channel: String, users: Vec<Member> },
    /// What is known about a user we share a channel with (opt-in "user
    /// accounts"): their services account (`None`: not logged in or not
    /// known) and real name, from `extended-join`, `account-notify` or a
    /// WHOX reply. Sent again when either changes, also under a new
    /// nickname; the old one is then [`crate::RosterEvent::UserAccountForgotten`].
    UserAccount {
        nickname: String,
        account: Option<String>,
        realname: Option<String>,
    },
    /// The user no longer shares a channel with us: forget what was known.
    UserAccountForgotten { nickname: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageEvent {
    ChannelMessage {
        channel: String,
        sender: String,
        text: String,
        notice: bool,
        /// The server's `time` tag when server-time is negotiated and the
        /// tag is valid; `None` means use the receipt time.
        server_time: Option<SystemTime>,
        /// The server's `msgid` tag, when present and non-empty.
        msgid: Option<String>,
        /// The sender's services account when the message was sent
        /// (`account-tag`), when the server reports one.
        account: Option<String>,
        /// History or a server/bouncer line rather than a live message from
        /// a user; it must not notify again.
        replayed: bool,
    },
    /// A PRIVMSG or NOTICE a user sent to our nickname. Server notices stay
    /// [`crate::DiagnosticEvent::ServerLine`]; CTCP other than ACTION is handled by `ctcp`.
    PrivateMessage {
        sender: String,
        text: String,
        notice: bool,
        server_time: Option<SystemTime>,
        /// The server's `msgid` tag, when present and non-empty.
        msgid: Option<String>,
        /// The sender's services account (`account-tag`), when reported.
        account: Option<String>,
        /// Replayed history (IRCv3 history batch).
        replayed: bool,
    },
    /// A PRIVMSG or NOTICE we sent to a user, seen on the wire: a bouncer
    /// relaying what another of our clients sent, or its playback. (Our own
    /// messages from this client arrive as [`crate::MessageEvent::OutgoingAccepted`].)
    OwnPrivateMessage {
        target: String,
        text: String,
        notice: bool,
        server_time: Option<SystemTime>,
        msgid: Option<String>,
        replayed: bool,
    },
    /// `local_id`: set when the connection tracks this message for its
    /// server echo (`echo-message`): [`crate::MessageEvent::OutgoingConfirmed`] or
    /// [`crate::MessageEvent::OutgoingFailed`] with the same id follows, or the connection
    /// ends first.
    OutgoingAccepted {
        local_id: Option<u64>,
        /// The conversation selected when the request was made. This survives
        /// queueing so the host never resolves a delayed acceptance by name.
        conversation: Option<ConversationId>,
        channel: String,
        /// What the conversation shows (`* waves` for an ACTION, a redaction
        /// for credentials sent to services).
        text: String,
        notice: bool,
        /// The action's own text when this is a CTCP ACTION (`/me`), for
        /// the conversation log; `text` is not to be parsed for it. `None`
        /// for a message and for credentials sent to services.
        action: Option<String>,
    },
    /// The server echoed our message `local_id` back. `text` is the final
    /// text when the server changed it (and the local line is the text
    /// itself); `msgid` and `server_time` are what the server recorded.
    OutgoingConfirmed {
        local_id: u64,
        text: Option<String>,
        /// The final text of a CTCP ACTION, which `text` never replaces.
        action: Option<String>,
        msgid: Option<String>,
        server_time: Option<SystemTime>,
    },
    /// Our message `local_id` was rejected, or not confirmed in time.
    OutgoingFailed { local_id: u64, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryEvent {
    /// We asked the server for `channel`'s latest history (opt-in
    /// `draft/chathistory`). Its reply is older than every line of the
    /// channel that arrives after this event. Exactly one
    /// [`crate::HistoryEvent::ChannelHistory`] follows on this connection. `resumed`: only
    /// the lines after the channel's [`HistoryResume`] reference were asked
    /// for (reconnect gap recovery).
    HistoryRequested { channel: String, resumed: bool },
    /// One line of the reply to our history request, as it arrives (the
    /// server's order, which need not be chronological). `request` is the
    /// older-page request it answers ([`Connection::request_older_history`]),
    /// `None` for the latest lines asked for on join. At most
    /// [`MAX_HISTORY_LINES`] follow one request, all before its end event.
    HistoryLine {
        channel: String,
        request: Option<u64>,
        message: HistoryMessage,
    },
    /// The end of the reply to our request for `channel`'s latest lines,
    /// reported once after any [`crate::HistoryEvent::HistoryLine`]s of it. No lines
    /// preceded it when the server had nothing, the request failed or timed
    /// out, or the capability went away; lines that did arrive before a
    /// failure stay valid.
    ///
    /// `incomplete`: a resumed request whose reply reached its limit, so
    /// lines between the reference and the oldest line returned may be
    /// missing.
    ChannelHistory { channel: String, incomplete: bool },
    /// Whether older channel history can be asked for on this connection
    /// ([`Connection::request_older_history`]): registered with
    /// `draft/chathistory` negotiated. Sent when that changes; a new
    /// connection starts without it.
    HistoryAvailable(bool),
    /// The end of older-history request `request` for `channel`, after any
    /// [`crate::HistoryEvent::HistoryLine`]s of it. Exactly one follows every accepted
    /// request on this connection.
    OlderChannelHistory {
        channel: String,
        request: u64,
        status: OlderHistoryStatus,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MetadataEvent {
    /// A user's avatar from IRCv3 metadata (`draft/metadata-2`, opt-in),
    /// or `None` when it was removed or is no longer known (the user quit
    /// or no longer shares a channel with us). The URL is untrusted text;
    /// it may contain the registry's `{size}` placeholder.
    UserAvatar {
        nickname: String,
        url: Option<String>,
    },
    /// A user's CTCP AVATAR picture (D058), or `None` when they answered
    /// that they have none. Unlike [`crate::MetadataEvent::UserAvatar`] it is not tied to
    /// the user's presence: the application keeps it for the name, and
    /// nothing is sent when the user leaves or the connection ends. A
    /// metadata avatar, when there is one, takes precedence. The URL is
    /// untrusted text.
    PeerAvatar {
        nickname: String,
        url: Option<String>,
    },
    /// A user whose avatar may be known changed nickname; the avatar moves
    /// with them. Sent only while metadata is enabled.
    AvatarMoved { from: String, to: String },
    /// Metadata stopped (the capability or `batch` was withdrawn): every
    /// avatar of this connection is unknown from now on, and our own avatar
    /// can no longer be published on it.
    AvatarsReset,
    /// Avatar metadata is usable on this connection: registered, with the
    /// capability negotiated and the subscription sent. Our own avatar can
    /// be published from now until `AvatarsReset` or the connection ends.
    MetadataReady,
    /// Our own avatar as the server reports it: the answer to our query
    /// after subscribing, the confirmation of our request `request`, or a
    /// change made elsewhere (another client of the same user, services).
    /// The value may differ from what we asked for.
    OwnAvatar {
        url: Option<String>,
        request: Option<u64>,
    },
    /// Our request `request` to publish or remove our avatar did not
    /// succeed.
    OwnAvatarFailed {
        request: u64,
        failure: AvatarRequestFailure,
    },
    /// How finding out a user's avatar is going, for diagnosis only. An
    /// answer with a URL arrives as `UserAvatar` or `PeerAvatar`.
    AvatarLookup {
        nickname: String,
        route: AvatarRoute,
        step: AvatarLookupStep,
    },
    /// A user we saw changed nickname: what is known about finding their
    /// avatar is now about `to`, and nothing is about `from`.
    AvatarLookupRenamed { from: String, to: String },
}

/// How a user's avatar is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarRoute {
    /// IRCv3 `draft/metadata-2`.
    Metadata,
    /// CTCP AVATAR, with the `WHO` that looks for its mark.
    Ctcp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarLookupStep {
    /// Waiting to be sent.
    Queued,
    /// Sent; no answer yet.
    Sent,
    /// No answer in time.
    TimedOut,
    /// Answered without a usable avatar URL.
    NoAvatar,
    /// Their real name has no CTCP AVATAR mark, so they were not asked.
    NoMark,
    /// The server refused, or said the user is not there.
    Refused,
    /// The server limited our rate; `retry_after` when we will ask again.
    RateLimited { retry_after: Option<Duration> },
    /// The user left: forget what was said about the name.
    Gone,
    /// They changed name while the `WHO` was out, whose reply describes
    /// the old name: we stopped looking.
    Dropped,
}

pub(crate) fn avatar_step(nickname: &str, route: AvatarRoute, step: AvatarLookupStep) -> Event {
    Event::Metadata(MetadataEvent::AvatarLookup {
        nickname: nickname.to_owned(),
        route,
        step,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WhoisEvent {
    /// A completed WHOIS reply, emitted at end-of-WHOIS (318).
    Whois(Box<WhoisInfo>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagnosticEvent {
    Diagnostic {
        /// When the event happened, for the copied log; `elapsed` is the time
        /// since the connection attempt began.
        at: SystemTime,
        elapsed: Duration,
        message: String,
    },
    Wire {
        at: SystemTime,
        elapsed: Duration,
        direction: WireDirection,
        line: String,
    },
    ServerLine(String),
    /// A line or command of ours was not sent. `reason` is a short text or
    /// one of the `REASON_*` constants, never a library error; the technical
    /// cause is in the diagnostics. `command` tells a command from a message.
    SendFailed {
        command: bool,
        reason: String,
    },
    /// The server refused a command with 417 `ERR_INPUTTOOLONG` or 400
    /// `ERR_UNKNOWNERROR`. The line also stays a [`crate::DiagnosticEvent::ServerLine`]. It is
    /// not tied to anything we sent: the UI decides whether a user action
    /// explains it.
    CommandRejected {
        code: u16,
        /// The command a 400 names; 417 names none.
        command: Option<String>,
        /// The server's own text.
        reason: String,
    },
    /// A line about CTCP (a request, a reply, a refusal): a server line that
    /// the combined log shows too.
    CtcpLine(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// An IRC event, grouped by the part of the protocol it describes.
pub enum Event {
    Connection(ConnectionEvent),
    Channel(ChannelEvent),
    Roster(RosterEvent),
    Message(MessageEvent),
    History(HistoryEvent),
    Metadata(MetadataEvent),
    Whois(WhoisEvent),
    Diagnostic(DiagnosticEvent),
}

/// One operator or voice grant (`+o nick`) or removal (`-v nick`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivilegeChange {
    pub granted: bool,
    /// `o` or `v`.
    pub mode: char,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelActivityKind {
    Joined {
        mask: Option<String>,
    },
    Left {
        reason: Option<String>,
    },
    Quit {
        reason: Option<String>,
    },
    /// The actor's old nickname; `to` is the new one.
    NickChanged {
        to: String,
    },
    ModeChanged {
        /// The display text in the received form (`+ooo a b c`); every
        /// argument is hidden when a channel key is set or cleared.
        modes: String,
        /// The `+o`/`-o`/`+v`/`-v` changes whose targets are certain; empty
        /// when the mode string cannot be paired with its arguments by the
        /// server's `CHANMODES` and `PREFIX`.
        privileges: Vec<PrivilegeChange>,
    },
    /// `target` was removed from the channel by the actor. `own` is set
    /// when that is us.
    Kicked {
        target: String,
        reason: Option<String>,
        own: bool,
    },
    /// The server refused our JOIN (the actor is `server`). `banned` is set
    /// for `ERR_BANNEDFROMCHAN`; `bad_key` for `ERR_BADCHANNELKEY` (475),
    /// the only refusal a channel key can cure; `reason` is the server's text.
    JoinFailed {
        banned: bool,
        bad_key: bool,
        reason: String,
    },
}

impl ChannelActivityKind {
    /// Whether the user should not miss this line.
    pub fn is_alert(&self) -> bool {
        matches!(self, Self::Kicked { .. } | Self::JoinFailed { .. })
    }
}

/// Why a `SETNAME` did not change the realname.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RealNameFailure {
    /// `setname` is not enabled on this connection, or it is not registered.
    Unsupported,
    /// Too many requests are still waiting for the server.
    Busy,
    /// `FAIL SETNAME`; carries the server's description.
    Rejected(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WhoisInfo {
    pub nickname: String,
    pub username: Option<String>,
    pub host: Option<String>,
    pub realname: Option<String>,
    /// The real name carried a mark for a CTCP AVATAR avatar (removed from
    /// `realname`).
    pub avatar_mark: bool,
    pub channels: Vec<WhoisChannel>,
    pub server: Option<String>,
    pub server_info: Option<String>,
    pub away: Option<String>,
    pub idle_seconds: Option<u64>,
    /// Sign-on time as Unix seconds.
    pub signon: Option<i64>,
    pub account: Option<String>,
    pub operator: Option<String>,
    /// Other WHOIS numerics (certificate, secure connection, real host...).
    pub extra: Vec<String>,
}

/// One channel of a WHOIS reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhoisChannel {
    entry: String,
    /// Where the channel name starts in `entry`; it runs to the end.
    name_start: usize,
}

impl WhoisChannel {
    fn read(entry: &str, isupport: &Isupport) -> Self {
        Self {
            name_start: entry.len() - isupport.whois_channel(entry).len(),
            entry: entry.to_owned(),
        }
    }

    /// As the server listed it, rank symbols included.
    pub fn entry(&self) -> &str {
        &self.entry
    }

    /// The channel, read by the connection's `PREFIX` and `CHANTYPES`.
    pub fn name(&self) -> &str {
        &self.entry[self.name_start..]
    }
}

impl WhoisInfo {
    /// False when the server ended WHOIS without a 311 user reply.
    pub fn found(&self) -> bool {
        self.username.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberCommand {
    Whois,
    Invite {
        channel: String,
    },
    GiveOp {
        channel: String,
    },
    Deop {
        channel: String,
    },
    /// A CTCP request with no arguments, as `/ctcp <nick> <tag>` would send;
    /// `PING` is the timed one of `/ping <nick>`.
    Ctcp {
        tag: String,
    },
}

/// Set by [`Connection::shutdown`] and [`Connection::sleep`]. It reaches the
/// worker without going through the command or event queues, which a flooded
/// or undrained connection can leave full.
#[derive(Default)]
struct QuitSignal {
    requested: AtomicBool,
    /// The QUIT message of a request made for sleep; none for a plain quit.
    sleep_reason: Mutex<Option<String>>,
    wake: Notify,
}

impl QuitSignal {
    fn request(&self) {
        if let Ok(mut reason) = self.sleep_reason.lock() {
            *reason = None;
        }
        self.requested.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn request_sleep(&self, reason: String) {
        if let Ok(mut slot) = self.sleep_reason.lock()
            && !self.is_requested()
        {
            *slot = Some(reason);
        }
        self.requested.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn take_sleep_reason(&self) -> Option<String> {
        self.sleep_reason.lock().ok()?.take()
    }

    fn is_requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }

    async fn requested(&self) {
        if !self.is_requested() {
            self.wake.notified().await;
        }
    }
}

/// The worker's event queue. Once a shutdown was requested nobody needs the
/// events, so sending no longer waits for the UI to drain them; otherwise a
/// full queue would keep the worker from writing QUIT.
#[derive(Clone)]
struct EventSender {
    events: mpsc::Sender<Event>,
    quit: Arc<QuitSignal>,
}

impl EventSender {
    #[cfg(test)]
    fn new(events: mpsc::Sender<Event>) -> Self {
        Self {
            events,
            quit: Arc::default(),
        }
    }

    async fn send(&self, event: Event) -> Result<(), ()> {
        if self.quit.is_requested() {
            // Dropping the event is fine; a closed receiver is not an error here.
            let _ = self.events.try_send(event);
            return Ok(());
        }
        tokio::select! {
            sent = self.events.send(event) => sent.map_err(|_| ()),
            _ = self.quit.requested() => Ok(()),
        }
    }
}

/// The next command, with a shutdown request counting as a plain quit and a
/// sleep request as a sleep quit.
async fn next_command(
    commands: &mut mpsc::Receiver<Outgoing>,
    quit: &QuitSignal,
) -> Option<Outgoing> {
    tokio::select! {
        biased;
        _ = quit.requested() => Some(match quit.take_sleep_reason() {
            Some(reason) => Outgoing::SleepQuit(reason),
            None => Outgoing::Quit,
        }),
        command = commands.recv() => command,
    }
}

async fn diagnostic(events: &EventSender, started: Instant, message: impl Into<String>) {
    let _ = events
        .send(Event::Diagnostic(crate::DiagnosticEvent::Diagnostic {
            at: SystemTime::now(),
            elapsed: started.elapsed(),
            message: message.into(),
        }))
        .await;
}

const REDACTED_KEY: &str = "[redacted]";

/// A signed mode string naming a key, such as `+k` or `t+k`. The parser only
/// reads the first mode string of a `MODE`, so a later one is an argument.
/// The input history asks the same of what the user typed.
pub fn names_key(word: &str) -> bool {
    word.contains(['+', '-']) && word.contains('k')
}

/// The words of the parameters of a `MODE` or `324`, and whether the key was
/// hidden in them. The first `targets` words name what the line is about and
/// the next is the mode string. When that sets or clears a channel key
/// (`has_key`, or a word names one) every later word is hidden: which one is
/// the key depends on the server's `CHANMODES`, and the parser pairs by its
/// own table (in `-l+k key` the key lands on the limit), so hiding only the
/// key's own argument cannot be trusted.
///
/// Parameters are split at spaces first: the parser keeps the rest of a line
/// with many spaces together (of a `324`, not of a `MODE`), and a `:`
/// parameter may hold spaces; either could carry a key inside one parameter,
/// even inside the mode string.
fn hide_key_words<'a>(
    params: impl IntoIterator<Item = &'a String>,
    targets: usize,
    has_key: bool,
) -> (Vec<String>, bool) {
    let mut words: Vec<String> = params
        .into_iter()
        .flat_map(|param| param.split(' '))
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    let hide = has_key || words.iter().skip(targets).any(|word| names_key(word));
    if hide {
        for word in words.iter_mut().skip(targets + 1) {
            *word = REDACTED_KEY.to_owned();
        }
    }
    (words, hide)
}

/// The words of a `MODE` after the channel, as received: `+ooo a b c`, not
/// the parser's `+o+o+o a b c`, with a channel key hidden as
/// [`hide_key_words`] does. Transcript and display share this, so neither
/// shows a key.
fn mode_words(modes: &[Mode<ChannelMode>]) -> Vec<String> {
    let has_key = modes.iter().any(|mode| match mode {
        Mode::Plus(ChannelMode::Key, _) | Mode::Minus(ChannelMode::Key, _) => true,
        // Without a sign no argument is paired, so a key may be anywhere
        // after it (`k key`, `o k key`).
        Mode::NoPrefix(mode) => mode.takes_arg(),
        _ => false,
    });
    let mut letters = String::new();
    let mut sign = None;
    let mut arguments = Vec::new();
    for mode in modes {
        let (new_sign, mode, argument) = match mode {
            Mode::Plus(mode, argument) => (Some('+'), mode, argument),
            Mode::Minus(mode, argument) => (Some('-'), mode, argument),
            Mode::NoPrefix(mode) => (None, mode, &None),
            Mode::Extra(argument) => {
                arguments.push(argument.clone());
                continue;
            }
        };
        if new_sign != sign || new_sign.is_none() {
            letters.extend(new_sign);
            sign = new_sign;
        }
        letters.push_str(&mode.to_string());
        arguments.extend(argument.clone());
    }
    if letters.is_empty() {
        return Vec::new();
    }
    let mut words = vec![letters];
    words.extend(arguments);
    hide_key_words(&words, 0, has_key).0
}

/// The operator and voice changes of a `MODE`, for the conversation log.
///
/// `changes` comes from [`Isupport::mode_changes`], which pairs the
/// arguments by the server's `CHANMODES` and `PREFIX`; a line it could not
/// understand yields nothing. `h`, `a` and `q` mean different things per
/// server, so only `o` and `v` are privileges here.
fn privilege_changes(changes: Option<Vec<ModeChange>>) -> Vec<PrivilegeChange> {
    changes
        .into_iter()
        .flatten()
        .filter_map(|change| match (change.letter, change.argument) {
            // No nickname has a space; the words the parser kept together may
            // hold a key.
            (mode @ ('o' | 'v'), Some(target)) if !target.is_empty() && !target.contains(' ') => {
                Some(PrivilegeChange {
                    granted: change.granted,
                    mode,
                    target,
                })
            }
            _ => None,
        })
        .collect()
}

/// `message` with a channel key in a `MODE` or `324` hidden, if it has one.
fn without_channel_key(message: &IrcMessage) -> Option<IrcMessage> {
    let command = match &message.command {
        IrcCommand::ChannelMODE(channel, modes) => {
            // The channel too may hold the whole line, with no modes.
            let modes = mode_words(modes);
            let (words, _) = hide_key_words(std::iter::once(channel).chain(&modes), 1, false);
            IrcCommand::Raw("MODE".into(), words)
        }
        // A "nickname" may be a forgotten channel (`MODE alice k key`), or,
        // after spaces before the channel, hold the whole line.
        IrcCommand::UserMODE(..) => {
            let line = String::from(&message.command);
            let params: Vec<String> = line
                .split(' ')
                .filter(|word| !word.is_empty())
                .skip(1)
                .map(str::to_owned)
                .collect();
            // Any later word may be read as the mode string (`o k key`).
            let has_key = params
                .split_last()
                .is_some_and(|(_, followed)| followed.iter().skip(1).any(|w| w.contains('k')));
            let (words, hidden) = hide_key_words(&params, 1, has_key);
            if !hidden {
                return None;
            }
            IrcCommand::Raw("MODE".into(), words)
        }
        // Whatever the target, so a `CHANTYPES` the server announces cannot
        // narrow what is hidden.
        IrcCommand::Raw(verb, args) if verb.eq_ignore_ascii_case("MODE") => {
            let (words, hidden) = hide_key_words(args, 1, false);
            if !hidden {
                return None;
            }
            IrcCommand::Raw(verb.clone(), words)
        }
        IrcCommand::Response(Response::RPL_CHANNELMODEIS, args) => {
            let (words, hidden) = hide_key_words(args, 2, false);
            if !hidden {
                return None;
            }
            IrcCommand::Response(Response::RPL_CHANNELMODEIS, words)
        }
        _ => return None,
    };
    let mut redacted = message.clone();
    redacted.command = command;
    Some(redacted)
}

/// Whether `verb` is an IRCv3 `draft/account-registration` command:
/// `REGISTER` carries a password and `VERIFY` a verification code. The
/// transcript and the input history hide both.
pub fn is_account_registration_command(verb: &str) -> bool {
    verb.eq_ignore_ascii_case("REGISTER") || verb.eq_ignore_ascii_case("VERIFY")
}

/// An `AUTHENTICATE` argument that carries no payload: `+`, `*` or a
/// mechanism name. Anything else is base64 data and stays out of the log.
fn is_authenticate_marker(data: &str) -> bool {
    data == "+"
        || data == "*"
        || SaslMechanism::ALL
            .iter()
            .any(|mechanism| data.eq_ignore_ascii_case(mechanism.name()))
}

/// `message` with the data of an `AUTHENTICATE` hidden (a challenge, proof or
/// signature), if it carries any.
fn without_authenticate_data(message: &IrcMessage) -> Option<IrcMessage> {
    let command = match &message.command {
        IrcCommand::AUTHENTICATE(data) if !is_authenticate_marker(data) => {
            IrcCommand::AUTHENTICATE("[redacted]".into())
        }
        IrcCommand::Raw(verb, args)
            if verb.eq_ignore_ascii_case("AUTHENTICATE")
                && !args.first().is_some_and(|arg| is_authenticate_marker(arg)) =>
        {
            IrcCommand::AUTHENTICATE("[redacted]".into())
        }
        _ => return None,
    };
    let mut redacted = message.clone();
    redacted.command = command;
    Some(redacted)
}

/// The transcript form of `message` with secrets masked; `full_tags` as for
/// [`tags::transcript_line`]. The masking does not depend on it.
fn redacted_wire_line(message: &IrcMessage, full_tags: bool) -> String {
    if let Some(redacted) = without_channel_key(message) {
        return tags::transcript_line(&redacted, full_tags);
    }
    match &message.command {
        IrcCommand::PASS(_) => "PASS [redacted]".into(),
        IrcCommand::AUTHENTICATE(data) if !is_authenticate_marker(data) => {
            "AUTHENTICATE [redacted]".into()
        }
        // No argument is shown, the name included: after a full-width space, a
        // tab or a no-break space the "name" holds the password too.
        IrcCommand::OPER(..) => "OPER [redacted]".into(),
        // Only an ASCII space separates arguments, so a full-width space, a
        // tab or an NBSP typed before a key leaves it in the channel. Four or
        // more arguments stay unparsed, with the keys anywhere among them.
        IrcCommand::JOIN(channel, ..) if channel.contains(char::is_whitespace) => {
            "JOIN [redacted]".into()
        }
        IrcCommand::Raw(verb, _) if verb.eq_ignore_ascii_case("JOIN") => "JOIN [redacted]".into(),
        IrcCommand::JOIN(channel, Some(_), _) => format!("JOIN {channel} [redacted]"),
        IrcCommand::NICKSERV(_) => "NICKSERV [redacted]".into(),
        IrcCommand::CHANSERV(_) => "CHANSERV [redacted]".into(),
        IrcCommand::PRIVMSG(target, _)
        | IrcCommand::NOTICE(target, _)
        | IrcCommand::SQUERY(target, _)
            if is_credential_target(target) =>
        {
            let verb = match message.command {
                IrcCommand::PRIVMSG(..) => "PRIVMSG",
                IrcCommand::NOTICE(..) => "NOTICE",
                _ => "SQUERY",
            };
            // A service is also recognised in `nick@server` or a list, so
            // what a separator joined to it may hold the password.
            if target.contains(char::is_whitespace) {
                format!("{verb} [redacted]")
            } else {
                format!("{verb} {target} :[redacted]")
            }
        }
        IrcCommand::Raw(verb, _) if verb.eq_ignore_ascii_case("PASS") => "PASS [redacted]".into(),
        IrcCommand::Raw(verb, args) if verb.eq_ignore_ascii_case("AUTHENTICATE") => {
            if args.first().is_some_and(|arg| is_authenticate_marker(arg)) {
                message
                    .to_string()
                    .trim_end_matches(['\r', '\n'])
                    .to_owned()
            } else {
                "AUTHENTICATE [redacted]".into()
            }
        }
        IrcCommand::Raw(verb, _) if verb.eq_ignore_ascii_case("OPER") => "OPER [redacted]".into(),
        // `/quote AUTH user password` on networks with a server-side AUTH.
        IrcCommand::Raw(verb, _) if verb.eq_ignore_ascii_case("AUTH") => "AUTH [redacted]".into(),
        IrcCommand::Raw(verb, _) if is_account_registration_command(verb) => {
            format!("{} [redacted]", verb.to_ascii_uppercase())
        }
        // Service aliases and server-side aliases for service logins: every
        // argument is hidden, whatever the service command is.
        IrcCommand::Raw(verb, _) if is_login_alias(verb) => format!("{verb} [redacted]"),
        _ => misread_login(&message.command)
            .unwrap_or_else(|| tags::transcript_line(message, full_tags)),
    }
}

/// Server-side aliases for service logins, and the service commands.
fn is_login_alias(verb: &str) -> bool {
    matches!(
        verb.to_ascii_uppercase().as_str(),
        "NS" | "NICKSERV" | "CS" | "CHANSERV" | "AUTHSERV" | "IDENTIFY" | "ID" | "LOGIN" | "REGAIN"
    )
}

/// The masked form of a login that the parser did not recognise as one: a
/// separator other than a space (full-width, tab, NBSP) joined its words, or a
/// message to a service has too few or too many parameters. The words are read
/// as any whitespace splits them, and only the command is shown, since any
/// other word may hold the password.
fn misread_login(command: &IrcCommand) -> Option<String> {
    // A joined command name is unknown to the parser; only messages are also
    // recognised with words joined or missing.
    if !matches!(
        command,
        IrcCommand::Raw(..)
            | IrcCommand::PRIVMSG(..)
            | IrcCommand::NOTICE(..)
            | IrcCommand::SQUERY(..)
    ) {
        return None;
    }
    let line = String::from(command);
    let mut words = line.split_whitespace();
    let verb = words.next()?.to_ascii_uppercase();
    let login = match verb.as_str() {
        "PRIVMSG" | "NOTICE" | "SQUERY" => {
            // The recipients: the first word, and those a `,` continues to.
            // The `:` of a trailing parameter may stand apart from them.
            let mut listed = true;
            words
                .map(|word| word.trim_start_matches(':'))
                .filter(|word| !word.is_empty())
                .take_while(|word| std::mem::replace(&mut listed, word.ends_with(',')))
                .any(is_credential_target)
        }
        "PASS" | "AUTH" | "AUTHENTICATE" | "OPER" => true,
        other => is_login_alias(other),
    };
    login.then(|| format!("{verb} [redacted]"))
}

/// What our own message shows in its conversation: everything sent to
/// credential services is not shown, as in the transcript.
fn echo_text(target: &str, text: String) -> String {
    if is_credential_target(target) {
        "[redacted]".into()
    } else {
        text
    }
}

/// The worker's side of the diagnostic transcript. IRC lines are formatted
/// and sent to the UI only while someone may read them: until registration
/// completes (the transcript is shown while a connection does not come up)
/// and while the UI asks for them ([`Connection::set_transcript`]).
struct Transcript {
    events: EventSender,
    started: Instant,
    requested: Arc<AtomicBool>,
    registered: bool,
}

impl Transcript {
    /// Puts the technical cause of a failed link in the diagnostics and
    /// returns the short reason for the user-facing events.
    async fn failure(&self, context: &str, error: &(dyn std::error::Error + 'static)) -> String {
        diagnostic(
            &self.events,
            self.started,
            format!("{context}: {}", error_chain(error)),
        )
        .await;
        user_reason(error).into()
    }

    /// The line to record for `message`, if lines are recorded now.
    fn line(&self, message: &IrcMessage) -> Option<String> {
        let requested = self.requested.load(Ordering::Relaxed);
        (!self.registered || requested).then(|| {
            // Check the complete formatted line before transcript formatting
            // can trim its ending or shorten an oversized tag section.
            let raw_line = message.to_string();
            if irc_proto::line::is_single_line(&raw_line) {
                // Tags are kept whole only while the transcript is asked
                // for; the lines kept before registration stay short.
                redacted_wire_line(message, requested)
            } else {
                "[refused: line break or NUL]".into()
            }
        })
    }

    async fn record(&self, direction: WireDirection, line: Option<String>) {
        if let Some(line) = line {
            let _ = self
                .events
                .send(Event::Diagnostic(crate::DiagnosticEvent::Wire {
                    at: SystemTime::now(),
                    elapsed: self.started.elapsed(),
                    direction,
                    line,
                }))
                .await;
        }
    }
}

/// A short reason for a failed link that names no library, URL or error
/// chain. It looks at the error's types and kinds, never its text; what
/// cannot be told apart (a failed name lookup is a plain `io::Error`) gets
/// the generic reason rather than a guess.
///
/// The reasons are the `REASON_*` constants; the UI shows them in the user's
/// language by comparing with these.
fn user_reason(error: &(dyn std::error::Error + 'static)) -> &'static str {
    use std::io::ErrorKind;
    const LOST: &str = REASON_LOST;
    const CERTIFICATE: &str = REASON_CERTIFICATE;
    const TIMEOUT: &str = REASON_TIMEOUT;
    let mut found = REASON_GENERIC;
    let mut source = Some(error);
    for _ in 0..8 {
        let Some(current) = source else { break };
        let mut tls = current.downcast_ref::<rustls::Error>();
        let io = current.downcast_ref::<std::io::Error>();
        // `io::Error::source()` skips the error it wraps, so look inside.
        if let Some(inner) = io.and_then(std::io::Error::get_ref) {
            tls = tls.or(inner.downcast_ref::<rustls::Error>());
        }
        if matches!(
            tls,
            Some(
                rustls::Error::InvalidCertificate(_)
                    | rustls::Error::NoCertificatesPresented
                    | rustls::Error::UnsupportedNameType
            )
        ) {
            return CERTIFICATE;
        }
        if let Some(io) = io {
            match io.kind() {
                ErrorKind::UnexpectedEof
                | ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
                | ErrorKind::NotConnected => found = LOST,
                ErrorKind::TimedOut | ErrorKind::WouldBlock => found = TIMEOUT,
                _ => {}
            }
        }
        match current.downcast_ref::<transport::Error>() {
            Some(transport::Error::PingTimeout) => return TIMEOUT,
            Some(transport::Error::OutgoingQueueFull) => return REASON_QUEUE_FULL,
            _ => {}
        }
        source = current.source();
    }
    found
}

fn error_chain(error: &dyn std::error::Error) -> String {
    let mut result = error.to_string();
    let mut source = error.source();
    for _ in 0..4 {
        let Some(next) = source else { break };
        let detail = next.to_string();
        if !result.contains(&detail) {
            result.push_str(": ");
            result.push_str(&detail);
        }
        source = next.source();
    }
    result
}

fn stream_error_detail(error: &transport::Error) -> String {
    match error {
        transport::Error::InvalidMessage(_) => "Invalid IRC line; unparsed line omitted.".into(),
        _ => error_chain(error),
    }
}

/// The reason shown for a failed stream: an unparsable line keeps its own
/// short text; the rest is classified.
fn stream_error_reason(error: &transport::Error) -> String {
    match error {
        transport::Error::InvalidMessage(_) => stream_error_detail(error),
        _ => user_reason(error).into(),
    }
}

/// The reasons of a failed link or send that are not worded by the server
/// (see [`crate::ConnectionEvent::Disconnected`], [`crate::MessageEvent::OutgoingFailed`]). They are fixed
/// English texts; the UI replaces them with its own translations.
pub const REASON_LOST: &str = "The connection to the server was lost.";
pub const REASON_CERTIFICATE: &str = "The server's certificate could not be verified.";
pub const REASON_TIMEOUT: &str = "No response from the server.";
pub const REASON_GENERIC: &str = "A communication error occurred.";
pub const REASON_QUEUE_FULL: &str = "The outgoing queue is full.";

impl Transcript {
    /// Puts the technical cause of a refused send in the diagnostics; the
    /// user sees [`stream_error_reason`] of it.
    async fn send_refused(&self, context: &str, error: &transport::Error) {
        self.failure(context, error).await;
    }
}

#[derive(Debug)]
enum Outgoing {
    Message {
        target: String,
        conversation: Option<ConversationId>,
        text: String,
        display_text: String,
        notice: bool,
        /// The encoding of `text` fixed when the connection handle accepted
        /// the message (`None`: the server's), so the checks of the worker
        /// and the bytes the codec writes agree with the one that accepted
        /// it even if the channel's setting changes meanwhile.
        encoder: Option<Charset>,
    },
    Raw(IrcMessage),
    /// Messages (all `Outgoing::Message`) from a multi-line paste; the worker
    /// sends the first [`PACED_BURST`] at once and the rest spaced out.
    Lines(Vec<Outgoing>),
    /// Our own CTCP request to a user (`/ctcp`, `/ping`); the worker adds the
    /// token of a timed PING and paces the requests.
    Ctcp {
        nick: String,
        tag: String,
        args: String,
    },
    /// Publish (`Some`) or remove (`None`) our own avatar; `request`
    /// identifies the outcome events.
    OwnAvatar {
        request: u64,
        url: Option<String>,
    },
    /// The URL answered to CTCP AVATAR queries (`None`: stop answering).
    ShareAvatar(Option<String>),
    /// Ask this user for their avatar with CTCP AVATAR now.
    QueryAvatar(String),
    /// Change the realname with `SETNAME`; the text is the configured value
    /// without the avatar mark.
    SetName(String),
    /// One page of `channel`'s history before `reference`.
    OlderHistory {
        channel: String,
        request: u64,
        reference: MessageReference,
        limit: usize,
    },
    /// Verify the link now (see [`Connection::check_alive`]); the duration is
    /// how long the server may stay silent.
    CheckAlive(Duration),
    Quit,
    /// `Quit` with the reason the user typed instead of the configured one.
    QuitWith(String),
    /// `Quit` for a machine about to sleep: the given reason, and a shorter
    /// wait for the server to close ([`SLEEP_FLUSH_LIMIT`]).
    SleepQuit(String),
}

#[cfg(test)]
fn validate_outgoing(outgoing: &Outgoing, encoding: &str) -> Result<(), String> {
    validate_outgoing_relayed(outgoing, encoding, 0)
}

/// [`validate_outgoing`] where a message to others must also fit behind the
/// `prefix_bytes` the server adds (see [`validate_relayed_wire`]).
fn validate_outgoing_relayed<'w>(
    outgoing: &Outgoing,
    encoding: impl Into<Wire<'w>>,
    prefix_bytes: usize,
) -> Result<(), String> {
    let encoding = encoding.into();
    let message = match outgoing {
        Outgoing::Message {
            target,
            text,
            notice,
            ..
        } => {
            if *notice {
                IrcMessage::from(IrcCommand::NOTICE(target.clone(), text.clone()))
            } else {
                IrcMessage::from(IrcCommand::PRIVMSG(target.clone(), text.clone()))
            }
        }
        Outgoing::Raw(message) => message.clone(),
        // The longest form: PING carries a token.
        Outgoing::Ctcp { nick, tag, args } => IrcMessage::from(IrcCommand::PRIVMSG(
            nick.clone(),
            format!("\u{1}{tag} {args} 0123456789abcdef0123\u{1}"),
        )),
        Outgoing::OwnAvatar { url, .. } => {
            let mut args = vec!["*".to_owned(), "SET".into(), metadata::AVATAR_KEY.into()];
            args.extend(url.clone());
            IrcMessage::from(IrcCommand::Raw("METADATA".into(), args))
        }
        Outgoing::ShareAvatar(url) => IrcMessage::from(IrcCommand::NOTICE(
            "*".into(),
            format!("\u{1}AVATAR {}\u{1}", url.as_deref().unwrap_or_default()),
        )),
        Outgoing::QueryAvatar(nickname) => IrcMessage::from(IrcCommand::PRIVMSG(
            nickname.clone(),
            "\u{1}AVATAR\u{1}".into(),
        )),
        // Built and checked by the worker, whose reference types decide it.
        Outgoing::OlderHistory { channel, .. } => IrcMessage::from(IrcCommand::Raw(
            "CHATHISTORY".into(),
            vec!["BEFORE".into(), channel.clone(), "*".into(), "1".into()],
        )),
        Outgoing::SetName(realname) => IrcMessage::from(IrcCommand::Raw(
            "SETNAME".into(),
            // The mark depends on the connection and is checked with the
            // whole command by the worker; this is the lower bound.
            vec![base_realname(realname).to_owned()],
        )),
        // Each line was checked on its own by `send_lines`.
        Outgoing::Quit | Outgoing::CheckAlive(_) | Outgoing::Lines(_) => return Ok(()),
        Outgoing::QuitWith(reason) | Outgoing::SleepQuit(reason) => {
            IrcMessage::from(IrcCommand::QUIT(Some(reason.clone())))
        }
    };
    if let Outgoing::Message { encoder, .. } = outgoing {
        let fixed = Fixed(*encoder);
        let encoding = Wire {
            label: encoding.label,
            charsets: Some(&fixed),
        };
        validate_relayed_wire(&message.to_string(), encoding, prefix_bytes)
    } else {
        validate_wire(&message.to_string(), encoding)
    }
}

/// The selected conversation's target for /me and /msg without a target: a
/// channel or, in a private conversation, the peer's nickname.
fn selected_target(types: ChanTypes, target: Option<&str>) -> Result<&str, String> {
    target
        .filter(|value| types.is_channel(value) || valid_nickname(value))
        .ok_or_else(|| "Select a channel or provide an explicit target.".into())
}

fn selected_channel(types: ChanTypes, channel: Option<&str>) -> Result<&str, String> {
    channel
        .filter(|value| types.is_channel(value))
        .ok_or_else(|| "Select a channel or provide an explicit target.".into())
}

fn split_word(value: &str) -> (&str, &str) {
    match value.find(char::is_whitespace) {
        Some(index) => (&value[..index], value[index..].trim_start()),
        None => (value, ""),
    }
}

fn ctcp_request(nick: &str, tag: &str, args: &str) -> Result<Outgoing, String> {
    ctcp::check_request(nick, tag, args)?;
    Ok(Outgoing::Ctcp {
        nick: nick.into(),
        tag: tag.to_ascii_uppercase(),
        args: args.into(),
    })
}

fn checked_raw(wire: &str) -> Result<Outgoing, String> {
    if wire.is_empty() || wire.starts_with([':', '@']) || has_line_break(wire) {
        return Err("Invalid IRC command.".into());
    }
    // Only a space ends the name, as in the parser: a full-width one or a tab
    // would stay in it, and the transcript would not know a secret command.
    let command = wire.split_once(' ').map_or(wire, |(command, _)| command);
    if !command.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return Err("IRC command name must contain only letters.".into());
    }
    // A run of spaces separates words like one space, but the parser counts
    // each towards its parameter limit and keeps the rest of the line as one
    // parameter. A trailing `:` parameter stays as typed.
    let (words, trailing) = match wire.find(" :") {
        Some(index) => wire.split_at(index),
        None => (wire, ""),
    };
    let words: Vec<_> = words.split(' ').filter(|word| !word.is_empty()).collect();
    let message: IrcMessage = format!("{}{trailing}", words.join(" "))
        .parse()
        .map_err(|error| format!("Invalid IRC command: {error}"))?;
    // The command is written back letter by letter, each with its sign: a tab,
    // a full-width space or a space inside `:` would be sent as a mode.
    let printable = |flag: String| flag.bytes().all(|byte| byte.is_ascii_graphic());
    let intact = match &message.command {
        IrcCommand::ChannelMODE(_, modes) => modes.iter().all(|mode| printable(mode.flag())),
        IrcCommand::UserMODE(_, modes) => modes.iter().all(|mode| printable(mode.flag())),
        _ => true,
    };
    if !intact {
        return Err("Separate modes and their arguments with spaces.".into());
    }
    Ok(Outgoing::Raw(message))
}

/// Gives a `PART` without a reason the connection's default one; an
/// explicit reason is kept.
fn with_default_part_reason(mut outgoing: Outgoing, default: Option<&str>) -> Outgoing {
    if let (Outgoing::Raw(message), Some(default)) = (&mut outgoing, default)
        && let IrcCommand::PART(_, reason @ None) = &mut message.command
    {
        *reason = Some(default.to_owned());
    }
    outgoing
}

fn checked_command(command: IrcCommand) -> Result<Outgoing, String> {
    let message = IrcMessage::from(command);
    let wire = message.to_string();
    if has_line_break(wire.trim_end_matches(['\r', '\n'])) {
        return Err("IRC command contains a protocol control.".into());
    }
    Ok(Outgoing::Raw(message))
}

fn member_outgoing(
    types: ChanTypes,
    nickname: &str,
    action: MemberCommand,
) -> Result<Outgoing, String> {
    if !valid_nickname(nickname) {
        return Err("Invalid nickname.".into());
    }
    match action {
        MemberCommand::Whois => checked_command(IrcCommand::WHOIS(None, nickname.into())),
        MemberCommand::Invite { channel } => {
            if !types.is_channel(&channel) {
                return Err("Invalid invite channel.".into());
            }
            checked_command(IrcCommand::INVITE(nickname.into(), channel))
        }
        MemberCommand::GiveOp { channel } => {
            if !types.is_channel(&channel) {
                return Err("Invalid mode channel.".into());
            }
            checked_raw(&format!("MODE {channel} +o {nickname}"))
        }
        MemberCommand::Deop { channel } => {
            if !types.is_channel(&channel) {
                return Err("Invalid mode channel.".into());
            }
            checked_raw(&format!("MODE {channel} -o {nickname}"))
        }
        MemberCommand::Ctcp { tag } => ctcp_request(nickname, &tag, ""),
    }
}

fn parse_slash_command(
    types: ChanTypes,
    line: &str,
    selected: Option<&str>,
) -> Result<Outgoing, String> {
    let body = line
        .strip_prefix('/')
        .ok_or("IRC commands must start with /.")?
        .trim();
    let (verb, rest) = split_word(body);
    if verb.is_empty() {
        return Err("Enter an IRC command after /.".into());
    }
    let verb = verb.to_ascii_uppercase();
    match verb.as_str() {
        "ME" => {
            let target = selected_target(types, selected)?;
            let action = rest.trim_start_matches(':');
            if action.is_empty() {
                return Err("/me requires action text.".into());
            }
            let text = format!("\u{1}ACTION {action}\u{1}");
            validate_message_text(&text)?;
            Ok(Outgoing::Message {
                target: target.into(),
                conversation: None,
                text,
                display_text: format!("* {action}"),
                notice: false,
                encoder: None,
            })
        }
        "MSG" | "PRIVMSG" | "NOTICE" => {
            let (target, text) = if let Some(text) = rest.strip_prefix(':') {
                (selected_target(types, selected)?, text)
            } else {
                let (first, remainder) = split_word(rest);
                if remainder.is_empty() {
                    (selected_target(types, selected)?, first)
                } else {
                    (first, remainder.trim_start_matches(':'))
                }
            };
            if target.is_empty()
                || target
                    .chars()
                    .any(|ch| ch.is_whitespace() || ch.is_control() || ch == ':')
            {
                return Err("Invalid message target.".into());
            }
            validate_message_text(text)?;
            Ok(Outgoing::Message {
                target: target.into(),
                conversation: None,
                text: text.into(),
                display_text: text.into(),
                notice: verb == "NOTICE",
                encoder: None,
            })
        }
        "PART" | "TOPIC" => {
            let (first, remainder) = split_word(rest);
            let (channel, body) = if valid_channel(first) {
                (first, remainder)
            } else {
                (selected_channel(types, selected)?, rest)
            };
            let body = body.trim_start_matches(':');
            let command = if verb == "PART" {
                IrcCommand::PART(channel.into(), (!body.is_empty()).then(|| body.into()))
            } else {
                IrcCommand::TOPIC(channel.into(), (!body.is_empty()).then(|| body.into()))
            };
            checked_command(command)
        }
        "KICK" => {
            let (first, remainder) = split_word(rest);
            let (channel, nick_and_reason) = if valid_channel(first) {
                (first, remainder)
            } else {
                (selected_channel(types, selected)?, rest)
            };
            let (nick, reason) = split_word(nick_and_reason);
            if nick.is_empty() {
                return Err("/kick requires a nickname.".into());
            }
            checked_command(IrcCommand::KICK(
                channel.into(),
                nick.into(),
                (!reason.is_empty()).then(|| reason.trim_start_matches(':').into()),
            ))
        }
        "MODE" => {
            let (first, _) = split_word(rest);
            let wire = if valid_channel(first) {
                format!("MODE {rest}")
            } else {
                format!("MODE {} {rest}", selected_channel(types, selected)?)
            };
            checked_raw(wire.trim_end())
        }
        "NAMES" => {
            let wire = if rest.is_empty() {
                format!("NAMES {}", selected_channel(types, selected)?)
            } else {
                format!("NAMES {rest}")
            };
            checked_raw(&wire)
        }
        "INVITE" => {
            let (nickname, channel) = split_word(rest);
            if nickname.is_empty() {
                return Err("/invite requires a nickname.".into());
            }
            let channel = if channel.is_empty() {
                selected_channel(types, selected)?
            } else if valid_channel(channel) {
                channel
            } else {
                return Err("Invalid invite channel.".into());
            };
            checked_command(IrcCommand::INVITE(nickname.into(), channel.into()))
        }
        // Goes through the worker so the reason defaults to the configured
        // QUIT message and the connection ends as a user disconnect.
        "QUIT" => {
            let reason = rest.trim_start_matches(':').trim();
            if reason.is_empty() {
                return Ok(Outgoing::Quit);
            }
            checked_command(IrcCommand::QUIT(Some(reason.into())))?;
            Ok(Outgoing::QuitWith(reason.into()))
        }
        "CTCP" => {
            let (nick, rest) = split_word(rest);
            let (tag, args) = split_word(rest);
            if nick.is_empty() || tag.is_empty() {
                return Err("Usage: /ctcp <nick> <command> [arguments].".into());
            }
            ctcp_request(nick, tag, args)
        }
        // CTCP PING to a user (the round trip), not the server's PING.
        "PING" => {
            let (nick, extra) = split_word(rest);
            if nick.is_empty() || !extra.is_empty() {
                return Err("Usage: /ping <nick>.".into());
            }
            ctcp_request(nick, "PING", "")
        }
        "RAW" | "QUOTE" => checked_raw(rest),
        _ => checked_raw(body),
    }
}

/// Events from the IRC worker. A UI can move this out of its [`Connection`]
/// and await it, instead of polling the connection on a timer.
pub struct Events(mpsc::Receiver<Event>);

impl Events {
    /// Waits for the next event. `None` means the worker has ended and every
    /// event it sent has been received. Works on any async executor.
    pub async fn recv(&mut self) -> Option<Event> {
        self.0.recv().await
    }

    pub fn try_recv(&mut self) -> Option<Event> {
        self.0.try_recv().ok()
    }

    pub fn is_closed(&self) -> bool {
        self.0.is_closed() && self.0.is_empty()
    }
}

pub struct Connection {
    commands: mpsc::Sender<Outgoing>,
    /// Stops a worker that is still resolving or opening the transport,
    /// before it reads queued commands.
    cancel: Arc<Notify>,
    /// Asks the worker to quit even when both queues are full.
    quit: Arc<QuitSignal>,
    /// `None` after [`Connection::take_events`].
    events: Option<Events>,
    encoding: String,
    /// The mark the realname of this connection starts with.
    realname_mark: peer_avatar::RealnameMark,
    /// Channels with an encoding of their own for their text.
    charsets: Arc<ChannelCharsets>,
    /// See [`ConnectionConfig::char_refs`].
    char_refs: CharRefMode,
    /// Reason for a `PART` that names none.
    part_message: Option<String>,
    /// The server's announced `MODES` limit; 0 until one is seen.
    modes_per_line: Arc<AtomicUsize>,
    /// The server's announced `CHANTYPES`.
    chantypes: Arc<SharedChanTypes>,
    /// Bytes a server adds in front of our relayed lines (see [`relay`]).
    relay_prefix: Arc<AtomicUsize>,
    /// Disconnects once the worker thread has ended.
    closed: Option<Mutex<std_mpsc::Receiver<()>>>,
    /// Whether IRC lines are recorded after registration.
    transcript: Arc<AtomicBool>,
    /// Whether the CTCP VERSION reply names the build.
    detailed_version: Arc<AtomicBool>,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection").finish_non_exhaustive()
    }
}

impl Connection {
    pub fn connect(config: ConnectionConfig) -> Result<Self, String> {
        config.validate()?;
        if config.use_tls {
            ensure_tls_crypto_provider()?;
        }
        let encoding = config.encoding.clone();
        let realname_mark = config.realname_mark();
        let charsets = Arc::new(ChannelCharsets::new(&config.channel_encodings)?);
        let worker_charsets = charsets.clone();
        let part_message = config.wire_part_message();
        let char_refs = config.char_refs;
        let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
        let (event_tx, events) = mpsc::channel(EVENT_CAPACITY);
        let cancel = Arc::new(Notify::new());
        let worker_cancel = cancel.clone();
        let quit = Arc::new(QuitSignal::default());
        let worker_events = EventSender {
            events: event_tx.clone(),
            quit: quit.clone(),
        };
        let modes_per_line = Arc::new(AtomicUsize::new(0));
        let worker_modes = modes_per_line.clone();
        let chantypes = Arc::new(SharedChanTypes::default());
        let worker_chantypes = chantypes.clone();
        let relay_prefix = Arc::new(AtomicUsize::new(
            relay::OwnMask::default().prefix_bytes(&config.nickname, &encoding),
        ));
        let worker_relay_prefix = relay_prefix.clone();
        let (alive, closed) = std_mpsc::channel::<()>();
        let transcript = Arc::new(AtomicBool::new(false));
        let worker_transcript = transcript.clone();
        let detailed_version = Arc::new(AtomicBool::new(false));
        let worker_detailed_version = detailed_version.clone();
        thread::Builder::new()
            .name("cayenchat-irc".into())
            .spawn(move || {
                // Dropped when the worker ends, which `wait_closed` observes.
                let _alive = alive;
                let failure_events = event_tx.clone();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build();
                    match runtime {
                        Ok(runtime) => runtime.block_on(run_cancellable(
                            config,
                            command_rx,
                            worker_events,
                            worker_cancel,
                            worker_modes,
                            worker_chantypes,
                            worker_relay_prefix,
                            worker_transcript,
                            worker_charsets,
                            worker_detailed_version,
                        )),
                        Err(error) => {
                            let _ = event_tx.blocking_send(Event::Connection(
                                crate::ConnectionEvent::Disconnected(user_reason(&error).into()),
                            ));
                        }
                    }
                }));
                if result.is_err() {
                    let _ = failure_events.blocking_send(Event::Connection(
                        crate::ConnectionEvent::Disconnected(
                            "IRC worker stopped unexpectedly.".into(),
                        ),
                    ));
                }
            })
            .map_err(|error| format!("Could not start IRC worker: {error}"))?;
        Ok(Self {
            commands,
            cancel,
            quit,
            events: Some(Events(events)),
            encoding,
            realname_mark,
            charsets,
            char_refs,
            part_message,
            modes_per_line,
            chantypes,
            relay_prefix,
            closed: Some(Mutex::new(closed)),
            transcript,
            detailed_version,
        })
    }

    /// Blocks up to `timeout` until the worker has ended, which after
    /// [`Connection::disconnect`] means QUIT was flushed. For quitting the
    /// application, where the process would otherwise end before the worker
    /// writes it. Returns whether the worker ended in time.
    pub fn wait_closed(&self, timeout: Duration) -> bool {
        let Some(closed) = &self.closed else {
            return true;
        };
        let Ok(closed) = closed.lock() else {
            return true;
        };
        matches!(
            closed.recv_timeout(timeout),
            Err(std_mpsc::RecvTimeoutError::Disconnected)
        )
    }

    /// Whether `name` is a channel on this server, by the `CHANTYPES` it
    /// announced (see [`valid_channel`] until it has).
    pub fn is_channel(&self, name: &str) -> bool {
        self.chantypes.get().is_channel(name)
    }

    /// Whether `crate::DiagnosticEvent::Wire` lines are sent after registration; they always
    /// are before it. Off by default, since formatting and sending every line
    /// costs work on each message that only the debug transcript reads.
    pub fn set_transcript(&self, on: bool) {
        self.transcript.store(on, Ordering::Relaxed);
    }

    /// Whether CTCP VERSION answers name the OS, CPU type, build kind,
    /// commit and CI build number besides the client version. Off by default;
    /// hosts set it from the user's saved choice.
    pub fn set_detailed_version(&self, on: bool) {
        self.detailed_version.store(on, Ordering::Relaxed);
    }

    /// Moves the event stream out; afterwards `try_recv` returns `None` and
    /// `is_closed` reports `false` here.
    pub fn take_events(&mut self) -> Option<Events> {
        self.events.take()
    }

    pub fn try_recv(&mut self) -> Option<Event> {
        self.events.as_mut()?.try_recv()
    }

    pub fn is_closed(&self) -> bool {
        self.events.as_ref().is_some_and(Events::is_closed)
    }

    /// A message with the encoding its target uses now fixed in it; whatever
    /// the setting becomes while it waits, it is checked and written with
    /// this one.
    fn pinned(&self, mut outgoing: Outgoing) -> Outgoing {
        if let Outgoing::Message {
            target,
            text,
            display_text,
            encoder,
            ..
        } = &mut outgoing
        {
            *encoder = self.charsets.encoder(target);
            // Converted here, after the encoding is fixed, so what is
            // checked, shown and written is the same text in that encoding.
            // Half-width katakana can be written, so they are never
            // referred to.
            let sent_as_iso2022jp = encoder
                .or_else(|| charsets::resolve(&self.encoding).ok())
                .is_some_and(Charset::is_iso_2022_jp);
            let wanted = match self.charsets.char_refs(target).unwrap_or(self.char_refs) {
                CharRefMode::Auto => sent_as_iso2022jp,
                CharRefMode::Iso2022Jp => true,
                CharRefMode::Off => false,
            };
            // Credentials for services stay as typed and go through the
            // strict encoding check, so a password is never altered.
            // The target may list several recipients, one of them a service.
            if wanted && !is_credential_target(target) {
                charsets::apply_char_refs(text, display_text);
            }
        }
        outgoing
    }

    fn validate(&self, outgoing: &Outgoing) -> Result<(), String> {
        let prefix = relay::published(&self.relay_prefix);
        let wire = Wire {
            label: &self.encoding,
            charsets: Some(&*self.charsets),
        };
        validate_outgoing_relayed(outgoing, wire, prefix)
    }

    /// Pins, checks and queues `outgoing`; `what` names it in the error.
    fn submit(&self, outgoing: Outgoing, what: &str) -> Result<(), String> {
        let outgoing = self.pinned(outgoing);
        self.validate(&outgoing)?;
        self.commands
            .try_send(outgoing)
            .map_err(|error| format!("Could not queue {what}: {error}"))
    }

    /// Sets the encodings `channel` uses for the text of the messages it
    /// receives (`decode`) and sends (`encode`), as WHATWG labels; a side
    /// that is `None` follows the server's encoding, and both `None` removes
    /// the override. Applies to the next line in either direction. Only the
    /// text changes: the channel name keeps the server's encoding. Refused
    /// when the server requires UTF-8 (`UTF8ONLY`) and a label is not UTF-8.
    /// `char_refs` is the channel's own numeric character reference mode for
    /// what it sends (`None` follows the connection's); it needs no
    /// encoding, so `UTF8ONLY` does not refuse it.
    pub fn set_channel_encoding(
        &self,
        channel: &str,
        decode: Option<&str>,
        encode: Option<&str>,
        char_refs: Option<CharRefMode>,
    ) -> Result<(), String> {
        self.charsets.set(channel, decode, encode, char_refs)
    }

    /// Whether the server announced `UTF8ONLY`, so channels can only use
    /// UTF-8.
    pub fn utf8_only(&self) -> bool {
        self.charsets.utf8_only()
    }

    pub fn send_message(&self, channel: &str, text: &str, notice: bool) -> Result<(), String> {
        self.send_message_for(channel, text, notice, None)
    }

    pub fn send_message_for(
        &self,
        channel: &str,
        text: &str,
        notice: bool,
        conversation: Option<ConversationId>,
    ) -> Result<(), String> {
        if !self.is_channel(channel) {
            return Err("Select a channel before sending.".into());
        }
        validate_message_text(text)?;
        let outgoing = Outgoing::Message {
            target: channel.to_owned(),
            conversation,
            text: text.to_owned(),
            display_text: text.to_owned(),
            notice,
            encoder: None,
        };
        self.submit(outgoing, "IRC message")
    }

    pub fn send_private_message(
        &self,
        nickname: &str,
        text: &str,
        notice: bool,
    ) -> Result<(), String> {
        self.send_private_message_for(nickname, text, notice, None)
    }

    pub fn send_private_message_for(
        &self,
        nickname: &str,
        text: &str,
        notice: bool,
        conversation: Option<ConversationId>,
    ) -> Result<(), String> {
        if !valid_nickname(nickname) {
            return Err("Invalid message target.".into());
        }
        validate_message_text(text)?;
        let outgoing = Outgoing::Message {
            target: nickname.to_owned(),
            conversation,
            text: text.to_owned(),
            display_text: text.to_owned(),
            notice,
            encoder: None,
        };
        self.submit(outgoing, "private message")
    }

    /// Sends each of `lines` as its own message to `target` (a channel, or a
    /// nickname when `private`). Every line is checked before any is queued,
    /// so a line the server would not take stops the whole send. At most
    /// [`MAX_SEND_LINES`] lines; the worker sends the first few at once and
    /// the rest spaced out, and drops those still waiting if the link ends.
    pub fn send_lines(
        &self,
        target: &str,
        lines: &[String],
        notice: bool,
        private: bool,
    ) -> Result<(), String> {
        self.send_lines_for(target, lines, notice, private, None)
    }

    pub fn send_lines_for(
        &self,
        target: &str,
        lines: &[String],
        notice: bool,
        private: bool,
        conversation: Option<ConversationId>,
    ) -> Result<(), String> {
        if lines.len() > MAX_SEND_LINES {
            return Err(format!(
                "At most {MAX_SEND_LINES} lines can be sent at once."
            ));
        }
        if private && !valid_nickname(target) {
            return Err("Invalid message target.".into());
        }
        if !private && !self.is_channel(target) {
            return Err("Select a channel before sending.".into());
        }
        let mut outgoing = Vec::with_capacity(lines.len());
        for text in lines {
            validate_message_text(text)?;
            let line = self.pinned(Outgoing::Message {
                target: target.to_owned(),
                conversation,
                text: text.clone(),
                display_text: text.clone(),
                notice,
                encoder: None,
            });
            self.validate(&line)?;
            outgoing.push(line);
        }
        // One command, so everything or nothing: a partial send would be
        // sent again whole when the user retries.
        self.commands
            .try_send(Outgoing::Lines(outgoing))
            .map_err(|error| format!("Could not queue IRC messages: {error}"))
    }

    pub fn send_member_command(&self, nickname: &str, action: MemberCommand) -> Result<(), String> {
        let outgoing = member_outgoing(self.chantypes.get(), nickname, action)?;
        self.submit(outgoing, "member command")
    }

    /// Gives or takes op or voice for several members of `channel` at once.
    /// Lines are split to the server's announced `MODES` limit (3 when it
    /// announced none). Everything is validated before anything is queued.
    pub fn send_member_modes(
        &self,
        channel: &str,
        mode: MemberMode,
        nicknames: &[String],
    ) -> Result<(), String> {
        if !self.is_channel(channel) {
            return Err("Invalid mode channel.".into());
        }
        if nicknames.is_empty() {
            return Err("Select at least one member.".into());
        }
        if let Some(bad) = nicknames.iter().find(|nick| !valid_nickname(nick)) {
            return Err(format!("Invalid nickname: {bad}"));
        }
        let announced = self.modes_per_line.load(Ordering::Relaxed);
        let lines = modes::mode_lines(
            // The connection does not know the mapping: merging the fewest names
            // only means a duplicate is sent, never that someone else is skipped.
            CaseMapping::Ascii,
            channel,
            mode,
            nicknames,
            modes::effective_limit(announced),
        );
        let outgoing = lines
            .into_iter()
            .map(|args| {
                // Sent as given: parsing "+vv" into modes and back would
                // write it as "+v+v".
                let outgoing = checked_command(IrcCommand::Raw("MODE".into(), args))?;
                self.validate(&outgoing)?;
                Ok(outgoing)
            })
            .collect::<Result<Vec<_>, String>>()?;
        // Everything or nothing: this thread is the only sender, so room that
        // exists now stays until the lines are queued.
        if self.commands.capacity() < outgoing.len() {
            return Err("The connection is busy; try again in a moment.".into());
        }
        for outgoing in outgoing {
            self.commands
                .try_send(outgoing)
                .map_err(|error| format!("Could not queue member command: {error}"))?;
        }
        Ok(())
    }

    pub fn send_command(&self, line: &str, selected_channel: Option<&str>) -> Result<(), String> {
        self.send_command_for(line, selected_channel, None)
    }

    /// As [`Connection::send_command`], carrying the selected conversation
    /// through a delayed message acceptance when the command uses that target.
    pub fn send_command_for(
        &self,
        line: &str,
        selected_channel: Option<&str>,
        conversation: Option<ConversationId>,
    ) -> Result<(), String> {
        let mut outgoing = parse_slash_command(self.chantypes.get(), line, selected_channel)?;
        if let (
            Outgoing::Message {
                target,
                conversation: request_conversation,
                ..
            },
            Some(conversation),
        ) = (&mut outgoing, conversation)
            && selected_channel == Some(target.as_str())
        {
            *request_conversation = Some(conversation);
        }
        let outgoing = with_default_part_reason(outgoing, self.part_message.as_deref());
        self.submit(outgoing, "IRC command")
    }

    /// Sends `PART channel [reason]` with the reason taken literally (not as
    /// `/part` syntax, which would drop a leading `:`). A missing or empty
    /// reason uses the connection's default. Checked like `/part`.
    pub fn part_channel(&self, channel: &str, reason: Option<&str>) -> Result<(), String> {
        if !self.is_channel(channel) {
            return Err("Invalid channel name.".into());
        }
        let reason = reason.filter(|reason| !reason.is_empty());
        let outgoing = checked_command(IrcCommand::PART(
            channel.to_owned(),
            reason.map(str::to_owned),
        ))?;
        let outgoing = with_default_part_reason(outgoing, self.part_message.as_deref());
        self.submit(outgoing, "IRC command")
    }

    /// Sends `JOIN channel [key]`. The key is a secret: it is validated here,
    /// and the transcript shows `[redacted]` for it.
    pub fn join_channel(&self, channel: &str, key: Option<&str>) -> Result<(), String> {
        // A typed name, which the server decides on, or one it sent.
        if !valid_channel(channel) && !self.is_channel(channel) {
            return Err("Invalid channel name.".into());
        }
        if key.is_some_and(|key| !valid_channel_key(key)) {
            return Err("Channel key must not be empty or contain spaces or controls.".into());
        }
        let outgoing = checked_command(IrcCommand::JOIN(
            channel.to_owned(),
            key.map(str::to_owned),
            None,
        ))?;
        self.submit(outgoing, "IRC command")
    }

    pub fn change_nickname(&self, nickname: &str) -> Result<(), String> {
        if !valid_nickname(nickname) {
            return Err("Invalid nickname.".into());
        }
        let outgoing = checked_command(IrcCommand::NICK(nickname.to_owned()))?;
        self.submit(outgoing, "nickname change")
    }

    /// Publishes our avatar URL (`Some`) or removes our avatar (`None`) on
    /// this connection, through experimental IRCv3 metadata. Only the
    /// `avatar` key is touched. The outcome arrives as
    /// [`crate::MetadataEvent::OwnAvatar`] with this `request`, or
    /// [`crate::MetadataEvent::OwnAvatarFailed`]; queuing it says nothing about success.
    /// The URL must already satisfy the caller's URL policy.
    pub fn set_own_avatar(&self, request: u64, url: Option<&str>) -> Result<(), String> {
        if let Some(url) = url {
            publishable_avatar(url, self.encoding.eq_ignore_ascii_case("UTF-8"))?;
        }
        let outgoing = Outgoing::OwnAvatar {
            request,
            url: url.map(str::to_owned),
        };
        self.submit(outgoing, "avatar request")
    }

    /// Shares `url` with other clients through CTCP AVATAR from now on, or
    /// stops (`None`); it has an effect only when the connection was made
    /// with [`Ircv3Options::peer_avatars`]. The realname mark sent at
    /// registration stays until the next connection. The URL must already
    /// satisfy the caller's URL policy.
    pub fn share_avatar(&self, url: Option<&str>) -> Result<(), String> {
        if let Some(url) = url {
            peer_avatar::shareable(url, self.encoding.eq_ignore_ascii_case("UTF-8"))?;
        }
        let outgoing = Outgoing::ShareAvatar(url.map(str::to_owned));
        self.submit(outgoing, "avatar sharing")
    }

    /// Asks `nickname` for their avatar with CTCP AVATAR, even if they were
    /// asked before. It has an effect only when the connection was made with
    /// [`Ircv3Options::peer_avatars`] and we share a channel with the user;
    /// an answer arrives as [`crate::MetadataEvent::UserAvatar`].
    pub fn request_peer_avatar(&self, nickname: &str) -> Result<(), String> {
        if !valid_nickname(nickname) {
            return Err("Invalid nickname.".into());
        }
        let outgoing = Outgoing::QueryAvatar(nickname.to_owned());
        self.submit(outgoing, "avatar request")
    }

    /// Changes the realname on this connection with IRCv3 `SETNAME`. The
    /// outcome arrives as [`crate::ConnectionEvent::RealNameChanged`] or
    /// [`crate::ConnectionEvent::RealNameFailed`]; without `setname` the latter is immediate
    /// and the value applies at the next connection. `Err` means the value
    /// cannot be sent and nothing was queued.
    pub fn set_real_name(&self, realname: &str) -> Result<(), String> {
        check_realname(realname)?;
        let marked = peer_avatar::marked_realname(base_realname(realname), self.realname_mark);
        validate_wire(&format!("SETNAME :{marked}\r\n"), &self.encoding)?;
        let outgoing = Outgoing::SetName(realname.to_owned());
        self.submit(outgoing, "realname change")
    }

    /// Asks for up to `limit` lines of `channel`'s history before
    /// `reference` (the oldest message the caller holds), as request
    /// `request`. The lines, or the reason there are none, arrive as one
    /// [`crate::HistoryEvent::OlderChannelHistory`] with the same `request`; when history
    /// is not available ([`crate::HistoryEvent::HistoryAvailable`]) it arrives at once as
    /// a failure. `Err` means nothing was queued and no event follows.
    pub fn request_older_history(
        &self,
        channel: &str,
        request: u64,
        reference: MessageReference,
        limit: usize,
    ) -> Result<(), String> {
        if !self.is_channel(channel) {
            return Err("Invalid history target.".into());
        }
        let outgoing = Outgoing::OlderHistory {
            channel: channel.to_owned(),
            request,
            reference,
            limit,
        };
        self.submit(outgoing, "history request")
    }

    /// Verifies that the server still answers, for after the machine has
    /// slept: the worker sends a `PING` with a token of its own and, when no
    /// `PONG` carrying that token arrives within [`ALIVE_CHECK_TIMEOUT`],
    /// ends with `crate::ConnectionEvent::Disconnected`. Other lines, such as ones that were
    /// already buffered before the sleep, are handled as usual but do not
    /// end the check. A connection that answers is left alone. Only a
    /// registered connection is checked, and a check already running is not
    /// restarted or extended. Messages and commands sent meanwhile are held
    /// and written once the server has answered; if it has not, they are
    /// reported as not sent.
    pub fn check_alive(&self) -> Result<(), String> {
        self.queue_alive_check(ALIVE_CHECK_TIMEOUT)
    }

    fn queue_alive_check(&self, timeout: Duration) -> Result<(), String> {
        self.commands
            .try_send(Outgoing::CheckAlive(timeout))
            .map_err(|error| format!("Could not queue connection check: {error}"))
    }

    /// Like [`Connection::disconnect`] for an application that is exiting:
    /// QUIT goes out even when the command or event queue is full, and the
    /// remaining events are dropped. Follow with [`Connection::wait_closed`].
    pub fn shutdown(&self) {
        self.cancel.notify_one();
        self.quit.request();
    }

    /// Like [`Connection::disconnect`] for a machine about to sleep: QUIT
    /// carries `reason` and the worker waits at most [`SLEEP_FLUSH_LIMIT`]
    /// for the server to close. It ends with `crate::ConnectionEvent::Closed`, which the
    /// caller must tell apart from a disconnect by the user. Follow with
    /// [`Connection::wait_closed`]. A worker still connecting ends at once.
    /// Like [`Connection::shutdown`] it bypasses the command and event
    /// queues, so a full one cannot hold the QUIT or the time limit back.
    pub fn sleep(&self, reason: &str) {
        self.cancel.notify_one();
        self.quit.request_sleep(reason.to_owned());
    }

    pub fn disconnect(&self) -> Result<(), String> {
        // A worker still setting up the transport ends at once; a connected
        // one takes QUIT from the queue and flushes it first.
        self.cancel.notify_one();
        match self.commands.try_send(Outgoing::Quit) {
            // The worker has already ended, which is what was asked for; it
            // reports the end through its events.
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => Ok(()),
            Err(error) => Err(format!("Could not queue disconnect: {error}")),
        }
    }
}

#[cfg(test)]
async fn run(
    config: ConnectionConfig,
    commands: mpsc::Receiver<Outgoing>,
    events: mpsc::Sender<Event>,
) {
    let config_encodings = config.channel_encodings.clone();
    run_cancellable(
        config,
        commands,
        EventSender::new(events),
        Arc::new(Notify::new()),
        Arc::new(AtomicUsize::new(0)),
        Arc::default(),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicBool::new(true)),
        Arc::new(ChannelCharsets::new(&config_encodings).expect("valid channel encodings")),
        Arc::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_cancellable(
    mut config: ConnectionConfig,
    mut commands: mpsc::Receiver<Outgoing>,
    events: EventSender,
    cancel: Arc<Notify>,
    modes_per_line: Arc<AtomicUsize>,
    chantypes: Arc<SharedChanTypes>,
    relay_prefix: Arc<AtomicUsize>,
    transcript: Arc<AtomicBool>,
    charsets: Arc<ChannelCharsets>,
    detailed_version: Arc<AtomicBool>,
) {
    let started = Instant::now();
    let transcript = Transcript {
        events: events.clone(),
        started,
        requested: transcript,
        registered: false,
    };
    let host = config.host.clone();
    let port = config.port;
    let use_tls = config.use_tls;
    let verify_tls_certificates = config.verify_tls_certificates;
    diagnostic(
        &events,
        started,
        format!(
            "Resolving {host}:{port} (TLS: {}, encoding: {}).",
            if use_tls { "on" } else { "off" },
            config.encoding
        ),
    )
    .await;
    let lookup = tokio::select! {
        lookup = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::net::lookup_host((host.as_str(), port)),
        ) => lookup,
        _ = cancel.notified() => {
            let _ = events.send(Event::Connection(crate::ConnectionEvent::Closed(USER_DISCONNECT.into()))).await;
            return;
        }
    };
    match lookup {
        Ok(Ok(addresses)) => {
            diagnostic(
                &events,
                started,
                format!("DNS lookup returned {} address(es).", addresses.count()),
            )
            .await
        }
        Ok(Err(error)) => {
            diagnostic(
                &events,
                started,
                format!("DNS lookup failed: {error}. Transport will still be attempted."),
            )
            .await
        }
        Err(_) => {
            diagnostic(
                &events,
                started,
                "DNS lookup did not finish within 3 seconds. Transport will still be attempted.",
            )
            .await
        }
    }
    let wire_encoding = config.encoding.clone();
    let registration_nick = config.nickname.clone();
    let targets_since = config.history_targets_since;
    let registration_user = config.username.clone();
    // Moved into the opening lines, the only use.
    let server_password = config.server_password.take();
    let realname_mark = config.realname_mark();
    let registration_realname = config.wire_realname();
    let quit_message = config.wire_quit_message();
    let peers = config.ircv3.peer_avatars.then(|| {
        peer_avatar::PeerAvatars::with_cache(
            wire_encoding.eq_ignore_ascii_case("UTF-8"),
            config.shared_avatar.clone(),
            config.peer_avatar_cache.clone(),
        )
    });
    let mut ctcp = ctcp::CtcpReplies::new(config.ircv3.peer_avatars, &config.host);
    ctcp.detailed_version = detailed_version;
    let mut negotiation = cap::CapNegotiation::new(
        config.ircv3,
        config.sasl,
        wire_encoding.eq_ignore_ascii_case("UTF-8"),
    );
    if config.ircv3.message_tags && !wire_encoding.eq_ignore_ascii_case("UTF-8") {
        diagnostic(
            &events,
            started,
            format!(
                "Message tags are not requested with the {wire_encoding} encoding: \
                 tag values are UTF-8."
            ),
        )
        .await;
    }
    if config.ircv3.metadata && !wire_encoding.eq_ignore_ascii_case("UTF-8") {
        diagnostic(
            &events,
            started,
            format!(
                "Avatar metadata with the {wire_encoding} encoding: only ASCII avatar URLs \
                 are used, because metadata values are UTF-8."
            ),
        )
        .await;
    }
    if peers.is_some() {
        diagnostic(
            &events,
            started,
            if realname_mark != peer_avatar::RealnameMark::None {
                "Peer avatars (CTCP AVATAR) on; the realname marks a shared avatar."
            } else {
                "Peer avatars (CTCP AVATAR) on; nothing is shared."
            },
        )
        .await;
    }
    diagnostic(
        &events,
        started,
        if use_tls && verify_tls_certificates {
            "Opening TCP connection and performing TLS handshake with certificate verification."
        } else if use_tls {
            "Opening TCP connection and performing TLS handshake without certificate verification."
        } else {
            "Opening TCP connection."
        },
    )
    .await;
    let mut connecting = Box::pin(Link::connect(transport::Endpoint {
        host: &host,
        port,
        use_tls,
        verify_tls_certificates,
        encoding: &config.encoding,
        charsets: charsets.clone(),
    }));
    let mut connect_timeout = Box::pin(tokio::time::sleep(CONNECT_TIMEOUT));
    let mut progress = tokio::time::interval(Duration::from_secs(5));
    progress.tick().await;
    let result = loop {
        tokio::select! {
            result = &mut connecting => break Some(result),
            _ = &mut connect_timeout => break None,
            _ = cancel.notified() => {
                diagnostic(&events, started, "Transport setup cancelled by the user.").await;
                let _ = events.send(Event::Connection(crate::ConnectionEvent::Closed(USER_DISCONNECT.into()))).await;
                return;
            }
            _ = progress.tick() => diagnostic(&events, started,
                "Still waiting for TCP connection or TLS handshake.").await,
        }
    };
    let (sender, mut link) = match result {
        Some(Ok(connected)) => connected,
        Some(Err(error)) => {
            let reason = transcript.failure("Transport failed", &error).await;
            let _ = events
                .send(Event::Connection(crate::ConnectionEvent::Disconnected(
                    reason,
                )))
                .await;
            return;
        }
        None => {
            let detail = format!(
                "TCP/TLS setup timed out after {} seconds.",
                CONNECT_TIMEOUT.as_secs()
            );
            diagnostic(&events, started, &detail).await;
            let _ = events
                .send(Event::Connection(crate::ConnectionEvent::Disconnected(
                    detail,
                )))
                .await;
            return;
        }
    };
    diagnostic(
        &events,
        started,
        if use_tls {
            "TLS transport established."
        } else {
            "TCP transport established."
        },
    )
    .await;
    if events
        .send(Event::Connection(
            crate::ConnectionEvent::TransportConnected,
        ))
        .await
        .is_err()
    {
        return;
    }
    let opening = negotiation.start();
    diagnostic(
        &events,
        started,
        if negotiation.uses_sasl() {
            "Sending CAP LS, optional PASS, NICK, and USER; waiting for SASL and welcome."
        } else if negotiation.negotiating() {
            "Sending CAP LS, optional PASS, NICK, and USER; negotiating opt-in IRCv3 capabilities."
        } else {
            "Sending optional PASS, NICK, and USER; waiting for server welcome (001)."
        },
    )
    .await;
    for command in registration::opening(
        opening,
        server_password,
        registration_nick.clone(),
        registration_user,
        registration_realname,
    ) {
        let message = IrcMessage::from(command);
        let line = transcript.line(&message);
        if let Err(error) = sender.send(message) {
            let reason = transcript.failure("Registration send failed", &error).await;
            let _ = events
                .send(Event::Connection(crate::ConnectionEvent::Disconnected(
                    reason,
                )))
                .await;
            return;
        }
        transcript.record(WireDirection::Sent, line).await;
    }
    let mut registration_progress = tokio::time::interval(Duration::from_secs(10));
    registration_progress.tick().await;
    let wire_utf8 = wire_encoding.eq_ignore_ascii_case("UTF-8");
    let mut worker = Worker {
        sender,
        events,
        started,
        transcript,
        wire_encoding,
        charsets,
        quit_message,
        realname_mark,
        targets_since,
        track_accounts: config.ircv3.accounts,
        modes_per_line,
        chantypes,
        relay_prefix,
        own_mask: relay::OwnMask::default(),
        pending_setname: 0,
        peers,
        ctcp,
        negotiation,
        registration: registration::Registration::new(
            REGISTRATION_TIMEOUT,
            registration_nick.clone(),
            config.nick_collision,
            config.alternate_nicknames.clone(),
            config.nicklen.clone(),
            &config.channels,
            &config.channel_keys,
        ),
        current_nick: registration_nick,
        roster: RosterTracker::default(),
        whois: WhoisCollector::default(),
        replay: replay::ReplayTracker::default(),
        batch_negotiated: false,
        metadata: metadata::MetadataState::new(wire_utf8),
        metadata_enabled: false,
        isupport: Isupport::default(),
        filehost: FileHostState::default(),
        history: history::HistoryRequests::with_resume(config.resume_history)
            .with_wire_encoding(&config.encoding),
        history_enabled: false,
        echoes: echo::Echoes::default(),
        next_local_id: 0,
        reported_unsent: 0,
        accounts: accounts::Accounts::default(),
        channel_modes: chanmodes::ChannelModes::default(),
        regain: regain::OpRegain::new(config.regain_ops),
        targets_asked: false,
        // Last reported crate::HistoryEvent::HistoryAvailable.
        history_available: false,
        alive_check: None,
        alive_checks: 0,
        alive_nonce: std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish() as u32,
        alive_token: String::new(),
        held: VecDeque::new(),
        paced: VecDeque::new(),
        paced_burst: PACED_BURST,
        paced_ready: tokio::time::Instant::now(),
    };

    loop {
        tokio::select! {
            command = next_command(&mut commands, &worker.events.quit) => {
                if worker.on_command(command, &mut link).await.is_break() {
                    break;
                }
            }
            incoming = link.next() => {
                // During an alive check, sends the application already got
                // accepted are taken into `held` first: a NICK or QUIT in
                // `incoming` must find them there, or they would be written
                // to the name's next holder. Nothing is written meanwhile, so
                // this does not reorder sends. A pending quit request keeps
                // its priority (see `next_command`). Only what is queued now
                // is taken, so input is not starved.
                let mut stop = false;
                let take = if worker.alive_check.is_some() && !worker.events.quit.is_requested() { commands.len() } else { 0 };
                for _ in 0..take {
                    let Ok(command) = commands.try_recv() else { break };
                    if worker.on_command(Some(command), &mut link).await.is_break() {
                        stop = true;
                        break;
                    }
                }
                if stop || worker.on_incoming(incoming).await.is_break() {
                    break;
                }
            }
            // Deferred avatar synchronizations (774), request timeouts and
            // spaced-out lookups; no timer runs while none is pending.
            _ = tokio::time::sleep_until(until(worker.metadata_deadline())),
                if worker.metadata_deadline().is_some() =>
            {
                if worker.on_metadata_deadline().await.is_break() {
                    break;
                }
            }
            // Report an unconfirmed outgoing message even when the server
            // sends no further lines. No timer runs while none is pending.
            _ = tokio::time::sleep_until(until(worker.echo_deadline())),
                if worker.echo_deadline().is_some() =>
            {
                if worker.on_echo_deadline().await.is_break() {
                    break;
                }
            }
            // An unanswered history request; no timer runs otherwise.
            _ = tokio::time::sleep_until(until(worker.history_deadline())),
                if worker.history_deadline().is_some() =>
            {
                if worker.on_history_deadline().await.is_break() {
                    break;
                }
            }
            // A channel mode query that was never answered frees its place
            // for the next; no timer runs while none is waiting.
            _ = tokio::time::sleep_until(until(worker.mode_query_deadline())),
                if worker.mode_query_deadline().is_some() =>
            {
                if worker.on_mode_query_deadline().await.is_break() {
                    break;
                }
            }
            // A settled channel to rejoin or an attempt that timed out; no
            // timer runs while none is waiting.
            _ = tokio::time::sleep_until(until(worker.regain.next_deadline())),
                if worker.regain.next_deadline().is_some() =>
            {
                if worker.poll_regain().await.is_break() {
                    break;
                }
            }
            // Peer avatar lookups and queries, spaced out; no timer runs
            // while none is queued or outstanding.
            _ = tokio::time::sleep_until(until(worker.peer_deadline())),
                if worker.peer_deadline().is_some() =>
            {
                if worker.on_peer_deadline().await.is_break() {
                    break;
                }
            }
            // The next pasted line waiting its turn; no timer runs while
            // none waits.
            _ = tokio::time::sleep_until(until(worker.paced_deadline())),
                if worker.paced_deadline().is_some() =>
            {
                if worker.on_paced_deadline(&mut link).await.is_break() {
                    break;
                }
            }
            // A CTCP PING without a reply is reported once; no timer runs
            // while none is pending.
            _ = tokio::time::sleep_until(until(worker.ctcp.next_deadline())),
                if worker.ctcp.next_deadline().is_some() =>
            {
                if worker.on_ctcp_deadline().await.is_break() {
                    break;
                }
            }
            // The server did not answer an alive check; no timer runs
            // otherwise.
            _ = tokio::time::sleep_until(until(worker.alive_check)),
                if worker.alive_check.is_some() =>
            {
                worker.on_alive_deadline().await;
                break;
            }
            // The codec dropped a line holding CR, LF or NUL (#554).
            () = worker.charsets.refusal() => {
                let count = worker.charsets.take_refused();
                if count > 0 {
                    let notice = Event::Diagnostic(crate::DiagnosticEvent::ServerLine(format!(
                        "Send failed: {count} line(s) with a line break or NUL were refused"
                    )));
                    if worker.emit(notice).await.is_break() {
                        break;
                    }
                }
            }
            _ = registration_progress.tick(), if worker.waiting_for_registration() => {
                worker.note("Still waiting for IRC registration (001 welcome).").await;
            }
            _ = tokio::time::sleep_until(worker.registration.deadline),
                if worker.waiting_for_registration() =>
            {
                worker.on_registration_timeout().await;
                break;
            }
        }
        if worker.emit_avatar_steps().await.is_break() {
            break;
        }
        // The server answered: write what was held back meanwhile.
        if worker.alive_check.is_none()
            && !worker.held.is_empty()
            && worker.flush_held(&mut link).await.is_break()
        {
            break;
        }
    }
}

/// `Break` ends the connection loop.
type Flow = ControlFlow<()>;

/// The connection loop's state. `run_cancellable` keeps the command
/// receiver and the [`Link`], which the `select!` polls, and calls one
/// method here per branch.
struct Worker {
    channel_modes: chanmodes::ChannelModes,
    regain: regain::OpRegain,
    /// Queues lines for the link.
    sender: Sender,
    events: EventSender,
    started: Instant,
    transcript: Transcript,
    wire_encoding: String,
    /// The channels with an encoding of their own for their text.
    charsets: Arc<ChannelCharsets>,
    quit_message: String,
    // The realname mark is fixed for the connection, also for SETNAME.
    realname_mark: peer_avatar::RealnameMark,
    targets_since: Option<SystemTime>,
    track_accounts: bool,
    modes_per_line: Arc<AtomicUsize>,
    /// What [`Connection`] reads of `isupport.chantypes`.
    chantypes: Arc<SharedChanTypes>,
    relay_prefix: Arc<AtomicUsize>,
    own_mask: relay::OwnMask,
    pending_setname: usize,
    peers: Option<peer_avatar::PeerAvatars>,
    ctcp: ctcp::CtcpReplies,
    negotiation: cap::CapNegotiation,
    registration: registration::Registration,
    current_nick: String,
    roster: RosterTracker,
    whois: WhoisCollector,
    replay: replay::ReplayTracker,
    batch_negotiated: bool,
    metadata: metadata::MetadataState,
    metadata_enabled: bool,
    isupport: Isupport,
    filehost: FileHostState,
    history: history::HistoryRequests,
    history_enabled: bool,
    echoes: echo::Echoes,
    next_local_id: u64,
    /// Queued lines `UTF8ONLY` kept from being written that were already reported.
    reported_unsent: usize,
    accounts: accounts::Accounts,
    targets_asked: bool,
    history_available: bool,
    /// When the running alive check gives up; only a `PONG` carrying
    /// `alive_token` ends it.
    alive_check: Option<tokio::time::Instant>,
    /// Alive checks started, for their `PING` tokens.
    alive_checks: u64,
    /// Random per connection, so a token of an earlier connection or one
    /// typed by another user is not mistaken for ours.
    alive_nonce: u32,
    /// The `PING` token of the running alive check.
    alive_token: String,
    /// Commands received during the alive check, in order.
    held: VecDeque<Outgoing>,
    /// Pasted lines (and messages typed meanwhile, to keep the order)
    /// waiting to be sent; dropped with the worker.
    paced: VecDeque<Outgoing>,
    /// Lines that may still go at once.
    paced_burst: usize,
    /// When the next waiting line may go once the burst is used.
    paced_ready: tokio::time::Instant,
}

/// The instant a `sleep_until` waits for; it is unused while the branch
/// has no deadline and its precondition is false.
fn until(deadline: Option<tokio::time::Instant>) -> tokio::time::Instant {
    deadline.unwrap_or_else(tokio::time::Instant::now)
}

impl Worker {
    async fn note(&self, message: impl Into<String>) {
        diagnostic(&self.events, self.started, message).await;
    }

    /// Sends `event` to the application; `Break` if it is gone.
    async fn emit(&self, event: Event) -> Flow {
        match self.events.send(event).await {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => ControlFlow::Break(()),
        }
    }

    async fn emit_all(&self, events: impl IntoIterator<Item = Event>) -> Flow {
        for event in events {
            self.emit(event).await?;
        }
        ControlFlow::Continue(())
    }

    /// Reports how asking for avatars went since the last call.
    async fn emit_avatar_steps(&mut self) -> Flow {
        let mut steps = self.metadata.take_steps();
        if let Some(peers) = self.peers.as_mut() {
            steps.extend(peers.take_steps());
        }
        self.emit_all(steps).await
    }

    /// Users who left our channels or changed nickname, for the avatar
    /// diagnosis. Judged before the roster applies `message`.
    fn gone_users(&self, message: &IrcMessage, live: bool) -> Vec<Event> {
        if !live || (self.peers.is_none() && !self.metadata_enabled) {
            return Vec::new();
        }
        let Some(actor) = message.source_nickname() else {
            return Vec::new();
        };
        let same = |a: &str, b: &str| self.isupport.casemapping.same(a, b);
        if let IrcCommand::NICK(new) = &message.command {
            if same(actor, new) {
                return Vec::new();
            }
            return vec![Event::Metadata(MetadataEvent::AvatarLookupRenamed {
                from: actor.to_owned(),
                to: new.clone(),
            })];
        }
        let route = if self.peers.is_some() {
            AvatarRoute::Ctcp
        } else {
            AvatarRoute::Metadata
        };
        self.roster
            .presence
            .departed(message, actor, |nick| same(nick, &self.current_nick))
            .iter()
            .map(|nickname| avatar_step(nickname, route, AvatarLookupStep::Gone))
            .collect()
    }

    /// Sends `events` after merging them with the peer avatars.
    async fn emit_merged(&mut self, events: Vec<Event>) -> Flow {
        let events = merged(&mut self.peers, events);
        self.emit_all(events).await
    }

    /// Reports a failed link and ends the loop.
    async fn disconnect(&self, detail: String) -> Flow {
        let _ = self
            .events
            .send(Event::Connection(crate::ConnectionEvent::Disconnected(
                detail,
            )))
            .await;
        ControlFlow::Break(())
    }

    /// Sends commands the worker made itself; a failed link ends the loop.
    async fn send_commands(&self, commands: Vec<IrcCommand>) -> Flow {
        match send_all(&self.sender, &self.transcript, commands).await {
            Ok(()) => ControlFlow::Continue(()),
            Err(detail) => self.disconnect(detail).await,
        }
    }

    async fn finish_history(&self, finished: history::Finished) -> Flow {
        if history_finished(&self.events, self.started, finished).await {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    }

    async fn send_next_history(&mut self) -> Flow {
        let sent = request_history(
            &self.sender,
            &self.events,
            &self.transcript,
            &mut self.history,
            self.registration.registered,
        )
        .await;
        if sent {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    }

    fn waiting_for_registration(&self) -> bool {
        self.registration.waiting()
    }

    fn metadata_deadline(&self) -> Option<tokio::time::Instant> {
        self.metadata
            .next_deadline()
            .filter(|_| self.metadata_enabled)
    }

    fn echo_deadline(&self) -> Option<tokio::time::Instant> {
        self.echoes.next_deadline()
    }

    fn history_deadline(&self) -> Option<tokio::time::Instant> {
        self.history
            .next_deadline()
            .filter(|_| self.history_enabled)
    }

    fn mode_query_deadline(&self) -> Option<tokio::time::Instant> {
        self.channel_modes
            .next_deadline()
            .filter(|_| self.registration.registered)
    }

    fn peer_deadline(&self) -> Option<tokio::time::Instant> {
        self.peers
            .as_ref()
            .and_then(peer_avatar::PeerAvatars::next_deadline)
            .filter(|_| self.registration.registered)
    }

    /// When the next waiting paste line may go; `None` while none waits or
    /// the link is not known to be usable.
    fn paced_deadline(&self) -> Option<tokio::time::Instant> {
        (!self.paced.is_empty() && self.registration.registered && self.alive_check.is_none()).then(
            || {
                if self.paced_burst > 0 {
                    tokio::time::Instant::now()
                } else {
                    self.paced_ready
                }
            },
        )
    }

    /// A nickname change or QUIT ends the identity addressed by a waiting
    /// paste. Do not let those lines reach a later holder of the same name.
    /// This covers the commands held during an alive check as well.
    fn drop_paced_to(&mut self, nickname: &str) -> usize {
        let mapping = self.isupport.casemapping;
        let to_user = |line: &Outgoing| {
            matches!(line, Outgoing::Message { target, .. }
                if valid_nickname(target) && mapping.same(target, nickname))
        };
        let before = self.paced.len();
        self.paced.retain(|line| !to_user(line));
        let mut dropped = before - self.paced.len();
        let mut held = std::mem::take(&mut self.held);
        held.retain_mut(|command| match command {
            Outgoing::Lines(lines) => {
                let before = lines.len();
                lines.retain(|line| !to_user(line));
                dropped += before - lines.len();
                !lines.is_empty()
            }
            other if to_user(other) => {
                dropped += 1;
                false
            }
            _ => true,
        });
        self.held = held;
        dropped
    }

    /// Queues pasted lines behind any still waiting and sends those due.
    async fn queue_lines(&mut self, lines: Vec<Outgoing>) -> Flow {
        if self.paced.len() + lines.len() > MAX_PACED_LINES {
            return self
                .emit(Event::Diagnostic(crate::DiagnosticEvent::ServerLine(
                    "Lines not sent: too many are waiting to be sent.".into(),
                )))
                .await;
        }
        let now = tokio::time::Instant::now();
        if self.paced.is_empty() && now >= self.paced_ready {
            self.paced_burst = PACED_BURST;
        }
        let waiting = !self.paced.is_empty();
        self.paced.extend(lines);
        // Lines already waiting go out only from the timer, after the
        // server's pending lines were handled (see `on_paced_deadline`).
        if waiting {
            return ControlFlow::Continue(());
        }
        self.send_paced().await
    }

    /// The paste timer fired. A line the server already sent (a NICK or QUIT
    /// ending the identity a waiting paste addresses) is handled before the
    /// paste is written to the name's next holder. One line is taken per
    /// call and nothing is sent then; the timer, still due, fires again, so
    /// the other branches of the loop get their turn in between. The probe
    /// is exempt from Tokio's cooperative budget, which would otherwise
    /// report a readable socket as not ready.
    async fn on_paced_deadline(&mut self, link: &mut Link) -> Flow {
        match tokio::task::unconstrained(link.next()).now_or_never() {
            Some(incoming) => self.on_incoming(incoming).await,
            None => self.send_paced().await,
        }
    }

    /// Sends the waiting lines that are due: the burst at once, then one
    /// each [`PACED_INTERVAL`].
    async fn send_paced(&mut self) -> Flow {
        while self
            .paced_deadline()
            .is_some_and(|due| self.paced_burst > 0 || tokio::time::Instant::now() >= due)
        {
            let Some(Outgoing::Message {
                target,
                conversation,
                text,
                display_text,
                notice,
                encoder,
            }) = self.paced.pop_front()
            else {
                continue;
            };
            self.paced_burst = self.paced_burst.saturating_sub(1);
            self.paced_ready = tokio::time::Instant::now() + PACED_INTERVAL;
            self.send_message(target, conversation, text, display_text, notice, encoder)
                .await?;
        }
        ControlFlow::Continue(())
    }

    async fn on_command(&mut self, command: Option<Outgoing>, link: &mut Link) -> Flow {
        let Some(command) = command else {
            return ControlFlow::Break(());
        };
        if let Outgoing::CheckAlive(timeout) = command {
            return self.start_alive_check(timeout).await;
        }
        // Whether the link is alive is not known yet: a write could vanish
        // into a dead connection, so it waits for the answer. QUIT does not.
        if self.alive_check.is_some()
            && !matches!(
                command,
                Outgoing::Quit | Outgoing::QuitWith(_) | Outgoing::SleepQuit(_)
            )
        {
            if self.held.len() >= MAX_HELD_COMMANDS {
                return self.refuse_held(command).await;
            }
            self.held.push_back(command);
            return ControlFlow::Continue(());
        }
        match command {
            Outgoing::Lines(lines) => self.queue_lines(lines).await,
            // Behind the waiting pasted lines, so the order is kept.
            message @ Outgoing::Message { .. } if !self.paced.is_empty() => {
                self.queue_lines(vec![message]).await
            }
            Outgoing::Message {
                target,
                conversation,
                text,
                display_text,
                notice,
                encoder,
            } => {
                self.send_message(target, conversation, text, display_text, notice, encoder)
                    .await
            }
            Outgoing::Raw(message) => self.send_raw(message).await,
            Outgoing::Ctcp { nick, tag, args } => self.send_ctcp(&nick, &tag, &args).await,
            Outgoing::OwnAvatar { request, url } => self.set_own_avatar(request, url).await,
            Outgoing::ShareAvatar(url) => {
                if let Some(peers) = self.peers.as_mut() {
                    peers.set_share(url);
                }
                ControlFlow::Continue(())
            }
            Outgoing::QueryAvatar(nickname) => {
                let note = self.peers.as_mut().and_then(|peers| {
                    peers.request(&nickname, &self.current_nick, &self.roster.presence)
                });
                if let Some(note) = note {
                    self.note(note).await;
                }
                ControlFlow::Continue(())
            }
            Outgoing::SetName(realname) => self.set_name(realname).await,
            Outgoing::OlderHistory {
                channel,
                request,
                reference,
                limit,
            } => self.older_history(channel, request, reference, limit).await,
            Outgoing::CheckAlive(_) => ControlFlow::Continue(()),
            Outgoing::SleepQuit(_) if !self.registration.registered => {
                // Still registering: close as is, without QUIT or waiting.
                let _ = self
                    .events
                    .send(Event::Connection(crate::ConnectionEvent::Closed(
                        SLEEP_DISCONNECT.into(),
                    )))
                    .await;
                ControlFlow::Break(())
            }
            Outgoing::SleepQuit(reason) => {
                self.quit(reason, SLEEP_FLUSH_LIMIT, SLEEP_DISCONNECT, link)
                    .await
            }
            outgoing @ (Outgoing::Quit | Outgoing::QuitWith(_)) => {
                let reason = match outgoing {
                    Outgoing::QuitWith(reason) => reason,
                    _ => self.quit_message.clone(),
                };
                // The log shows the reason actually sent, so the user can
                // see that the setting took effect.
                let closed = if reason.trim().is_empty() {
                    USER_DISCONNECT.to_owned()
                } else {
                    reason.clone()
                };
                self.quit(reason, QUIT_FLUSH_LIMIT, &closed, link).await
            }
        }
    }

    /// Tells the connection handle how much the server adds in front of the
    /// lines we send, for its length check.
    fn observe_own_mask(&mut self, message: &IrcMessage) {
        if self.own_mask.observe(message, &self.current_nick) {
            self.publish_relay_prefix();
        }
    }

    /// How lines are written on this connection.
    fn wire(&self) -> Wire<'_> {
        Wire {
            label: &self.wire_encoding,
            charsets: Some(&*self.charsets),
        }
    }

    fn publish_relay_prefix(&self) {
        let bytes = self
            .own_mask
            .prefix_bytes(&self.current_nick, &self.wire_encoding);
        relay::publish(&self.relay_prefix, bytes);
    }

    async fn send_message(
        &mut self,
        target: String,
        conversation: Option<ConversationId>,
        text: String,
        display_text: String,
        notice: bool,
        encoder: Option<Charset>,
    ) -> Flow {
        // With echo-message the local line is confirmed by
        // the server's echo; a label (labeled-response)
        // names it exactly.
        let shown = echo_text(&target, display_text.clone());
        let action = (shown == display_text)
            .then(|| text::action_text(&text).map(str::to_owned))
            .flatten();
        self.next_local_id += 1;
        let local_id = self.next_local_id;
        let label = if self.registration.registered && self.negotiation.enabled(cap::ECHO_MESSAGE) {
            // The echo comes back as the wire encoding reads what was
            // written, which need not be what was typed (#1253).
            let echoed = encoder
                .or_else(|| charsets::resolve(&self.wire_encoding).ok())
                .map_or(Cow::Borrowed(text.as_str()), |charset| {
                    as_received(&target, &text, charset)
                });
            self.echoes.track(
                local_id,
                &target,
                notice,
                &echoed,
                shown != text,
                self.negotiation.enabled(cap::LABELED_RESPONSE),
            )
        } else {
            None
        };
        let tracked = label.is_some();
        let message = if notice {
            IrcMessage::from(IrcCommand::NOTICE(target.clone(), text))
        } else {
            IrcMessage::from(IrcCommand::PRIVMSG(target.clone(), text))
        };
        let message = echo::with_label(message, label.flatten());
        let line = self.transcript.line(&message);
        // Only the 512 bytes of our own line: the length once the server
        // relays it is checked by the connection handle before queuing.
        let fixed = Fixed(encoder);
        let wire = Wire {
            label: &self.wire_encoding,
            charsets: Some(&fixed),
        };
        // The codec writes this line later: it keeps the encoding that was
        // checked, whatever the channel's setting becomes by then.
        let written = irc_proto::IrcCodec::sanitize(message.to_string());
        // The handle accepted the message before `UTF8ONLY` was known.
        let refused = (self.charsets.utf8_only()
            && encoder.is_some_and(|charset| charset.encoding != encoding_rs::UTF_8))
        .then(|| {
            "the server requires UTF-8 (UTF8ONLY); the message was accepted in another character encoding"
                .to_owned()
        });
        let mut cause = None;
        let result = refused
            .map_or(Ok(()), Err)
            .and_then(|()| validate_tagged_wire(&message, wire))
            .and_then(|_| {
                self.charsets.pin(&written, encoder);
                self.sender.send(message).map_err(|error| {
                    self.charsets.unpin(&written);
                    let reason = stream_error_reason(&error);
                    cause = Some(error);
                    reason
                })
            });
        if let Some(error) = &cause {
            self.transcript.send_refused("Send failed", error).await;
        }
        let event = match result {
            Ok(()) => {
                self.transcript.record(WireDirection::Sent, line).await;
                Event::Message(crate::MessageEvent::OutgoingAccepted {
                    local_id: tracked.then_some(local_id),
                    conversation,
                    channel: target,
                    text: shown,
                    notice,
                    action,
                })
            }
            Err(error) => {
                self.echoes.untrack(local_id);
                Event::Diagnostic(crate::DiagnosticEvent::SendFailed {
                    command: false,
                    reason: error,
                })
            }
        };
        self.emit(event).await
    }

    async fn send_raw(&mut self, message: IrcMessage) -> Flow {
        let line = self.transcript.line(&message);
        let retry_nick = match &message.command {
            IrcCommand::NICK(nickname) if !self.registration.registered => Some(nickname.clone()),
            _ => None,
        };
        let leaving = match &message.command {
            IrcCommand::PART(channels, _) => channels.clone(),
            _ => String::new(),
        };
        let mut cause = None;
        let result = validate_wire(&message.to_string(), self.wire()).and_then(|_| {
            self.sender.send(message).map_err(|error| {
                let reason = stream_error_reason(&error);
                cause = Some(error);
                reason
            })
        });
        if let Some(error) = &cause {
            self.transcript.send_refused("Command failed", error).await;
        }
        match result {
            Ok(()) => {
                self.transcript.record(WireDirection::Sent, line).await;
                // A manual leave ends any pending operator regain now (#444).
                for channel in leaving.split(',').filter(|channel| !channel.is_empty()) {
                    self.regain.leaving(channel);
                }
                if let Some(nickname) = retry_nick {
                    // A typed nickname that is rejected goes back to the
                    // user, never to another automatic try.
                    self.current_nick = nickname;
                    self.publish_relay_prefix();
                    self.registration.nickname_sent();
                }
                ControlFlow::Continue(())
            }
            Err(error) => {
                self.emit(Event::Diagnostic(crate::DiagnosticEvent::SendFailed {
                    command: true,
                    reason: error,
                }))
                .await
            }
        }
    }

    async fn send_ctcp(&mut self, nick: &str, tag: &str, args: &str) -> Flow {
        if !self.registration.registered {
            return self
                .emit(Event::Diagnostic(crate::DiagnosticEvent::CtcpLine(
                    format!("CTCP {tag} request to {nick} not sent: not connected yet"),
                )))
                .await;
        }
        let handled = self.ctcp.request(
            self.isupport.casemapping,
            &self.current_nick,
            nick,
            tag,
            args,
            tokio::time::Instant::now(),
        );
        self.send_commands(handled.send).await?;
        self.emit_all(handled.events).await
    }

    async fn on_ctcp_deadline(&mut self) -> Flow {
        let handled = self.ctcp.tick(tokio::time::Instant::now());
        self.emit_all(handled.events).await
    }

    /// Asks the server for a `PONG` (only one carrying our token counts as
    /// the answer; lines read from the buffer of before the sleep do not).
    /// Ignored before registration and while a check is already running.
    async fn start_alive_check(&mut self, timeout: Duration) -> Flow {
        if !self.registration.registered || self.alive_check.is_some() {
            return ControlFlow::Continue(());
        }
        self.alive_checks += 1;
        self.alive_token = format!(
            "cayenchat-wake-{:08x}-{}",
            self.alive_nonce, self.alive_checks
        );
        self.send_commands(vec![IrcCommand::PING(self.alive_token.clone(), None)])
            .await?;
        self.alive_check = Some(tokio::time::Instant::now() + timeout);
        self.note("Checking that the server still answers.").await;
        ControlFlow::Continue(())
    }

    /// Ends a running alive check when `message` is the `PONG` to our `PING`.
    /// Servers send `PONG <server> :<token>` or `PONG <token>`, so either
    /// argument may hold the token. A bouncer answering for the server also
    /// counts: the link to it is alive.
    async fn alive_check_answered(&mut self, message: &IrcMessage) {
        let IrcCommand::PONG(first, second) = &message.command else {
            return;
        };
        if self.alive_check.is_some()
            && (*first == self.alive_token || second.as_deref() == Some(&self.alive_token))
            && self.alive_check.take().is_some()
        {
            self.note("The server answered the connection check.").await;
        }
    }

    async fn on_alive_deadline(&mut self) {
        self.alive_check = None;
        self.report_held().await;
        self.note("The server did not answer the connection check.")
            .await;
        let _ = self
            .events
            .send(Event::Connection(crate::ConnectionEvent::Disconnected(
                ALIVE_CHECK_FAILED.into(),
            )))
            .await;
    }

    /// Refuses a command that cannot be held. A request the application
    /// already accepted still gets the outcome event it waits for.
    async fn refuse_held(&mut self, command: Outgoing) -> Flow {
        match command {
            Outgoing::OwnAvatar { request, .. } => {
                self.emit(Event::Metadata(crate::MetadataEvent::OwnAvatarFailed {
                    request,
                    failure: AvatarRequestFailure::Busy,
                }))
                .await
            }
            Outgoing::OlderHistory {
                channel, request, ..
            } => {
                self.finish_history(history::Finished::failed_older(channel, request))
                    .await
            }
            _ => {
                self.emit(Event::Diagnostic(crate::DiagnosticEvent::ServerLine(
                    "Command not sent: the connection is being checked.".into(),
                )))
                .await
            }
        }
    }

    /// Tells the application that held commands were dropped with the link.
    async fn report_held(&mut self) {
        let count = std::mem::take(&mut self.held).len();
        if count > 0 {
            let _ = self
                .events
                .send(Event::Diagnostic(crate::DiagnosticEvent::ServerLine(
                    format!("{count} command(s) not sent: the connection was lost."),
                )))
                .await;
        }
    }

    /// Handles the commands held during a check that the server answered.
    async fn flush_held(&mut self, link: &mut Link) -> Flow {
        while let Some(command) = self.held.pop_front() {
            self.on_command(Some(command), link).await?;
        }
        ControlFlow::Continue(())
    }

    async fn set_own_avatar(&mut self, request: u64, url: Option<String>) -> Flow {
        let queued = self.metadata.request_own(
            request,
            url.as_deref(),
            self.registration.registered && self.metadata_enabled,
            tokio::time::Instant::now(),
        );
        match queued {
            Ok(command) => {
                let message = IrcMessage::from(command);
                let line = self.transcript.line(&message);
                if let Err(error) = self.sender.send(message) {
                    let reason = self.transcript.failure("Send failed", &error).await;
                    return self.disconnect(reason).await;
                }
                self.transcript.record(WireDirection::Sent, line).await;
                ControlFlow::Continue(())
            }
            Err(failure) => {
                self.emit(Event::Metadata(crate::MetadataEvent::OwnAvatarFailed {
                    request,
                    failure,
                }))
                .await
            }
        }
    }

    async fn set_name(&mut self, realname: String) -> Flow {
        let failure = if !self.registration.registered || !self.negotiation.enabled(cap::SETNAME) {
            Some(RealNameFailure::Unsupported)
        } else if self.pending_setname >= MAX_PENDING_SETNAME {
            Some(RealNameFailure::Busy)
        } else {
            let message = IrcMessage::from(IrcCommand::Raw(
                "SETNAME".into(),
                vec![peer_avatar::marked_realname(
                    base_realname(&realname),
                    self.realname_mark,
                )],
            ));
            let line = self.transcript.line(&message);
            let mut cause = None;
            let sent = validate_wire(&message.to_string(), &self.wire_encoding).and_then(|_| {
                self.sender.send(message).map_err(|error| {
                    let reason = stream_error_reason(&error);
                    cause = Some(error);
                    reason
                })
            });
            if let Some(error) = &cause {
                self.transcript.send_refused("Send failed", error).await;
            }
            match sent {
                Ok(()) => {
                    self.pending_setname += 1;
                    self.transcript.record(WireDirection::Sent, line).await;
                    None
                }
                Err(error) => Some(RealNameFailure::Rejected(error)),
            }
        };
        match failure {
            Some(failure) => {
                self.emit(Event::Connection(crate::ConnectionEvent::RealNameFailed(
                    failure,
                )))
                .await
            }
            None => ControlFlow::Continue(()),
        }
    }

    async fn older_history(
        &mut self,
        channel: String,
        request: u64,
        reference: MessageReference,
        limit: usize,
    ) -> Flow {
        let queued = if self.registration.registered && self.history_enabled {
            self.history.enqueue_older(
                self.isupport.casemapping,
                &channel,
                request,
                &reference,
                limit,
            )
        } else {
            Err(history::Finished::failed_older(channel, request))
        };
        match queued {
            Ok(()) => self.send_next_history().await,
            Err(finished) => self.finish_history(finished).await,
        }
    }

    async fn quit(
        &mut self,
        reason: String,
        flush_limit: Duration,
        closed: &str,
        link: &mut Link,
    ) -> Flow {
        let quit = IrcMessage::from(IrcCommand::QUIT(Some(reason)));
        let line = self.transcript.line(&quit);
        if self.sender.send(quit).is_ok() {
            self.transcript.record(WireDirection::Sent, line).await;
        }
        let _ = tokio::time::timeout(flush_limit, link.close()).await;
        let _ = self
            .events
            .send(Event::Connection(crate::ConnectionEvent::Closed(
                closed.into(),
            )))
            .await;
        ControlFlow::Break(())
    }

    /// The server refused a nickname (432/433); the link stays usable.
    async fn on_nickname_refused(&mut self) -> Flow {
        if self.registration.registered {
            return self
                .emit(Event::Diagnostic(crate::DiagnosticEvent::ServerLine(
                    "Nickname change rejected: the nickname is in use or invalid (432/433).".into(),
                )))
                .await;
        }
        // The configured policy tries another nickname on this connection
        // first, when NICKLEN says it fits (#1072).
        if let Some(candidate) = self.registration.next_nickname() {
            let tries = self.registration.tries() + 1;
            self.note(format!(
                "Server rejected nickname {}; trying {candidate}.",
                self.current_nick
            ))
            .await;
            let flow = self
                .send_raw(IrcMessage::from(IrcCommand::NICK(candidate.clone())))
                .await;
            // send_raw ends automatic tries as for a typed nickname.
            self.registration.set_tries(tries);
            if self.current_nick == candidate || flow.is_break() {
                return flow;
            }
            self.registration.set_tries(u32::MAX);
        }
        self.note(format!(
            "Server rejected nickname {} (432/433); waiting for another nickname.",
            self.current_nick
        ))
        .await;
        self.registration.reject_nickname(&self.current_nick);
        let nickname = self.current_nick.clone();
        self.emit(Event::Connection(
            crate::ConnectionEvent::NicknameRejected { nickname },
        ))
        .await
    }

    async fn on_incoming(
        &mut self,
        incoming: Option<Result<IrcMessage, transport::Error>>,
    ) -> Flow {
        match incoming {
            Some(Ok(message))
                if matches!(
                    message.command,
                    IrcCommand::Response(
                        Response::ERR_NICKNAMEINUSE | Response::ERR_ERRONEOUSNICKNAME,
                        _
                    )
                ) =>
            {
                self.record_received(&message).await;
                self.on_nickname_refused().await
            }
            Some(Ok(message)) => {
                self.alive_check_answered(&message).await;
                self.on_irc_message(message).await
            }
            Some(Err(error)) => {
                self.report_held().await;
                let detail = stream_error_detail(&error);
                self.note(format!("IRC stream failed: {detail}")).await;
                let detail = stream_error_reason(&error);
                let event = self.registration.refusal.take().map_or(
                    Event::Connection(crate::ConnectionEvent::Disconnected(detail)),
                    |reason| Event::Connection(crate::ConnectionEvent::Refused(reason)),
                );
                let _ = self.events.send(event).await;
                ControlFlow::Break(())
            }
            None => {
                self.report_held().await;
                self.note("Server closed the IRC stream.").await;
                let event = self.registration.refusal.take().map_or_else(
                    || {
                        Event::Connection(crate::ConnectionEvent::Disconnected(
                            "Server closed the connection.".into(),
                        ))
                    },
                    |reason| Event::Connection(crate::ConnectionEvent::Refused(reason)),
                );
                let _ = self.events.send(event).await;
                ControlFlow::Break(())
            }
        }
    }

    async fn on_irc_message(&mut self, message: IrcMessage) -> Flow {
        self.record_received(&message).await;
        if requires_utf8(&message) && self.charsets.set_utf8_only() {
            self.note(
                "Server requires UTF-8 (UTF8ONLY): the channels' other character encodings are not used.",
            )
            .await;
        }
        if requires_utf8(&message) {
            let unsent = self.charsets.unsent_for_utf8_only();
            if unsent > self.reported_unsent {
                self.reported_unsent = unsent;
                self.note(format!(
                    "Server requires UTF-8 (UTF8ONLY): {unsent} queued message(s) accepted in another character encoding were not sent."
                ))
                .await;
            }
        }
        if !self.wire_encoding.eq_ignore_ascii_case("UTF-8") && requires_utf8(&message) {
            let _ = self
                .events
                .send(Event::Connection(crate::ConnectionEvent::Refused(
                    ConnectionRefusal::Other(
                        "Server requires UTF-8 (UTF8ONLY); change this server's character \
                         encoding to UTF-8."
                            .into(),
                    ),
                )))
                .await;
            return ControlFlow::Break(());
        }
        let history_started = self.negotiate(&message).await?;
        self.track_registration(&message, history_started).await?;
        let in_history_batch = self.replay.in_history_batch(&message);
        let replayed = self
            .replay
            .replayed_with_history(&message, in_history_batch);
        let history = self.consume_own_replies(&message).await?;
        // A line replayed from history shows our mask of the past.
        if !history && !in_history_batch {
            self.observe_own_mask(&message);
        }
        if history || self.consume_avatar_and_ctcp(&message, replayed).await? {
            return ControlFlow::Continue(());
        }
        self.deliver(message, replayed, in_history_batch).await
    }

    /// Records the line in the transcript, with the reply the link queued for
    /// it, and explains registration progress.
    async fn record_received(&self, message: &IrcMessage) {
        self.transcript
            .record(WireDirection::Received, self.transcript.line(message))
            .await;
        // The link queued the PONG before handing over the PING.
        if let IrcCommand::PING(data, _) = &message.command {
            let pong = IrcMessage::from(IrcCommand::PONG(data.clone(), None));
            self.transcript
                .record(WireDirection::Sent, self.transcript.line(&pong))
                .await;
        }
        if !self.registration.registered {
            match &message.command {
                IrcCommand::Response(response, _) => {
                    self.note(format!("Server replied {response:?}.")).await
                }
                IrcCommand::CAP(_, subcommand, _, _) => {
                    self.note(format!("Server CAP response: {subcommand:?}."))
                        .await
                }
                _ => {}
            }
        }
    }

    /// Feeds the capability negotiation and what depends on the enabled
    /// capabilities. `Continue` says whether chathistory was just enabled.
    async fn negotiate(&mut self, message: &IrcMessage) -> ControlFlow<(), bool> {
        let mut step = self.negotiation.observe(message);
        loop {
            match step {
                Ok(mut current) => {
                    for note in std::mem::take(&mut current.notes) {
                        self.note(note).await;
                    }
                    self.send_commands(std::mem::take(&mut current.send))
                        .await?;
                    let Some(job) = current.derive.take() else {
                        break;
                    };
                    // PBKDF2 can take a second; keep it off the runtime.
                    step = match tokio::task::spawn_blocking(move || job.run()).await {
                        Ok(derived) => self.negotiation.derived(derived),
                        Err(_) => Err("The SCRAM key derivation failed.".into()),
                    };
                }
                Err(error) => {
                    for note in self.negotiation.take_sasl_failure_notes() {
                        self.note(note).await;
                    }
                    self.note(format!("Negotiation refused: {error}")).await;
                    let _ = self
                        .events
                        .send(Event::Connection(crate::ConnectionEvent::Refused(error)))
                        .await;
                    return ControlFlow::Break(());
                }
            }
        }
        // CAP DEL (or ACK -batch) withdrew batch: forget open batches.
        if self.batch_negotiated && !self.negotiation.enabled(cap::BATCH) {
            self.replay.reset();
        }
        self.batch_negotiated = self.negotiation.enabled(cap::BATCH);
        // Metadata stopped (its own DEL, or batch went away):
        // every avatar of this connection becomes unknown.
        if self.metadata_enabled && !self.negotiation.enabled(cap::METADATA) {
            let reset = self
                .metadata
                .reset()
                .into_iter()
                .chain([Event::Metadata(crate::MetadataEvent::AvatarsReset)])
                .collect();
            self.emit_merged(reset).await?;
        }
        self.metadata_enabled = self.negotiation.enabled(cap::METADATA);
        // chathistory went away (its own DEL, or batch): the
        // request being answered ends without lines.
        if self.history_enabled && !self.negotiation.enabled(cap::CHATHISTORY) {
            for finished in self.history.reset() {
                self.finish_history(finished).await?;
            }
        }
        let history_started = !self.history_enabled && self.negotiation.enabled(cap::CHATHISTORY);
        self.history_enabled = self.negotiation.enabled(cap::CHATHISTORY);
        self.history.isupport(message);
        if let Some(len) = advertised_nicklen(message) {
            self.registration.set_nicklen(len);
        }
        modes::observe(message, &self.modes_per_line);
        self.accounts.isupport(message);
        let mapping_before = self.isupport.casemapping;
        let prefix_changed = self.isupport.apply(message);
        self.chantypes.set(self.isupport.chantypes);
        let announced = self.isupport.casemapping;
        if announced != mapping_before {
            self.charsets.rekey(announced);
            self.roster.rekey(announced);
            self.accounts.rekey(announced);
            self.channel_modes.rekey(announced);
            self.regain.rekey(announced);
            self.metadata.rekey(announced);
            if let Some(peers) = self.peers.as_mut() {
                peers.rekey(announced);
            }
            self.emit(Event::Connection(crate::ConnectionEvent::NameRule(
                announced.rule(),
            )))
            .await?;
        }
        if prefix_changed {
            // One channel at a time: its list, then what the regain logic
            // makes of our role in it now.
            for channel in self.roster.members.listed_channels() {
                let prefixes = &self.isupport.prefixes;
                let Some(users) = self.roster.members.names_end(&channel, prefixes) else {
                    continue;
                };
                let steps = self.regain_summary(&channel, false);
                self.emit(Event::Roster(crate::RosterEvent::Names { channel, users }))
                    .await?;
                self.apply_regain(steps).await?;
            }
        }
        if let Some(update) = advertised_filehost(message)
            && let Some(announced) = self.filehost.update(update)
        {
            self.emit(Event::Connection(crate::ConnectionEvent::FileHost(
                announced,
            )))
            .await?;
        }
        ControlFlow::Continue(history_started)
    }

    /// Registration, and the work that follows from it: history, metadata
    /// subscription.
    async fn track_registration(&mut self, message: &IrcMessage, history_started: bool) -> Flow {
        self.registration.observe(message);
        let joins = self.registration.auto_join(message);
        if !joins.is_empty() {
            self.send_commands(joins).await?;
        }
        if matches!(
            message.command,
            IrcCommand::Response(Response::RPL_WELCOME, _)
        ) {
            if let Err(error) = self.negotiation.registered() {
                self.note(format!("Negotiation refused: {error}")).await;
                let _ = self
                    .events
                    .send(Event::Connection(crate::ConnectionEvent::Refused(
                        error.into(),
                    )))
                    .await;
                return ControlFlow::Break(());
            }
            self.registration.registered = true;
            self.transcript.registered = true;
            self.note("Registration completed (001 received).").await;
        }
        // Reported ahead of the 001's own Registered event;
        // the application forgets it only on disconnect.
        if self.history_available != (self.registration.registered && self.history_enabled) {
            self.history_available = self.registration.registered && self.history_enabled;
            self.emit(Event::History(crate::HistoryEvent::HistoryAvailable(
                self.history_available,
            )))
            .await?;
            // Once per connection: which conversations had
            // messages while we were away. Their history
            // follows through the same queue.
            if self.history_available && !self.targets_asked {
                self.targets_asked = true;
                let now = SystemTime::now();
                let since = self.targets_since.unwrap_or(now - TARGETS_DEFAULT_WINDOW);
                self.history
                    .enqueue_targets(since.max(now - TARGETS_MAX_WINDOW), now);
                self.send_next_history().await?;
            }
        }
        // Subscribe once registered (the draft allows it earlier
        // only with `before-connect`), also after a later NEW.
        let start = if self.registration.registered && self.metadata_enabled {
            self.metadata.start(tokio::time::Instant::now())
        } else {
            Vec::new()
        };
        if !start.is_empty() {
            self.send_commands(start).await?;
            self.emit(Event::Metadata(crate::MetadataEvent::MetadataReady))
                .await?;
        }
        // Enabled after registration (CAP NEW): the channels
        // already joined get their history too.
        if history_started && self.registration.registered {
            for channel in self.roster.members.channel_names() {
                if let Some(note) = self.history.enqueue(self.isupport.casemapping, &channel) {
                    self.note(note).await;
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// Replies to our own requests (history, SETNAME). `Continue(true)`
    /// means the message is not live traffic and goes no further.
    async fn consume_own_replies(&mut self, message: &IrcMessage) -> ControlFlow<(), bool> {
        // Our history replies are consumed whole; nothing in
        // them is live traffic.
        if self.history_enabled {
            let server_time = self.negotiation.enabled(cap::SERVER_TIME);
            match self
                .history
                .observe_with(message, self.isupport.casemapping, server_time)
            {
                history::Observed::Unrelated => {}
                history::Observed::Consumed => return ControlFlow::Continue(true),
                history::Observed::Message(streamed) => {
                    let request = match streamed.page {
                        history::Page::Before { request } => Some(request),
                        _ => None,
                    };
                    self.emit(Event::History(crate::HistoryEvent::HistoryLine {
                        channel: streamed.channel,
                        request,
                        message: streamed.message,
                    }))
                    .await?;
                    return ControlFlow::Continue(true);
                }
                history::Observed::Finished(finished) => {
                    self.finish_history(finished).await?;
                    self.send_next_history().await?;
                    return ControlFlow::Continue(true);
                }
            }
        }
        // The server withdrew setname: waiting requests end.
        if self.pending_setname > 0 && !self.negotiation.enabled(cap::SETNAME) {
            self.pending_setname = 0;
            self.emit(Event::Connection(crate::ConnectionEvent::RealNameFailed(
                RealNameFailure::Unsupported,
            )))
            .await?;
        }
        // SETNAME is never chat: ours is reported, others' are
        // not tracked.
        match &message.command {
            IrcCommand::Raw(verb, args) if verb == "SETNAME" => {
                if self.is_own_source(message) {
                    self.pending_setname = self.pending_setname.saturating_sub(1);
                    let realname = args.last().map(String::as_str).unwrap_or_default();
                    let event = Event::Connection(crate::ConnectionEvent::RealNameChanged {
                        realname: peer_avatar::without_mark(realname).to_owned(),
                    });
                    self.emit(event).await?;
                }
                ControlFlow::Continue(true)
            }
            IrcCommand::Raw(verb, args)
                if verb == "FAIL" && args.first().is_some_and(|c| c == "SETNAME") =>
            {
                self.pending_setname = self.pending_setname.saturating_sub(1);
                let detail = args
                    .last()
                    .filter(|_| args.len() > 1)
                    .cloned()
                    .unwrap_or_default();
                self.emit(Event::Connection(crate::ConnectionEvent::RealNameFailed(
                    RealNameFailure::Rejected(detail),
                )))
                .await?;
                ControlFlow::Continue(true)
            }
            _ => ControlFlow::Continue(false),
        }
    }

    /// Avatar metadata, CTCP AVATAR and other CTCP, which are not chat.
    /// `Continue(true)` means the message goes no further.
    async fn consume_avatar_and_ctcp(
        &mut self,
        message: &IrcMessage,
        replayed: bool,
    ) -> ControlFlow<(), bool> {
        if self.metadata_enabled {
            let handled = self.metadata.observe(
                message,
                tokio::time::Instant::now(),
                &self.current_nick,
                |channel| self.roster.members.is_joined(channel),
            );
            if let Some(handled) = handled {
                for note in handled.notes {
                    self.note(note).await;
                }
                self.emit_merged(handled.events).await?;
                return ControlFlow::Continue(true);
            }
        }
        // A WHO reply naming a remembered mask restores its picture before
        // `observe` can queue a lookup for the mark it carries. A reply
        // comes from the server, so it counts as replayed unless it is in
        // a history batch.
        if !self.replay.in_history_batch(message)
            && let Some(peers) = self.peers.as_mut()
            && let Some(event) =
                peers.remembered_who(message, &self.current_nick, &self.roster.presence)
        {
            self.emit(event).await?;
        }
        // CTCP AVATAR and replies to our own lookups are
        // not chat and not server lines.
        if let Some(peers) = self.peers.as_mut()
            && let Some(handled) = peers.observe(
                message,
                &self.current_nick,
                &self.roster.presence,
                replayed,
                tokio::time::Instant::now(),
            )
        {
            self.send_commands(handled.send).await?;
            for note in handled.notes {
                self.note(note).await;
            }
            self.emit_all(handled.events).await?;
            return ControlFlow::Continue(true);
        }
        // Other CTCP requests and replies become one
        // readable server line, answered when asked.
        if let Some(handled) = self.ctcp.observe(
            message,
            self.isupport.casemapping,
            &self.current_nick,
            replayed,
            tokio::time::Instant::now(),
        ) {
            self.send_commands(handled.send).await?;
            self.emit_all(handled.events).await?;
            return ControlFlow::Continue(true);
        }
        ControlFlow::Continue(false)
    }

    /// Turns the message into events for the application.
    async fn deliver(
        &mut self,
        message: IrcMessage,
        replayed: bool,
        in_history_batch: bool,
    ) -> Flow {
        // A line from a history batch describes the past: it must not
        // change what we know or ask about the user now (accounts, avatars,
        // lookups). Only live lines drive those lifecycles.
        let live = !in_history_batch;
        // Peer avatars follow who is present before metadata's events for
        // the same message are looked at, so a departed user's peer state
        // cannot stand in for their metadata.
        // Departures and renames of the diagnosis go first, so that what the
        // same message says about a name is recorded after them.
        let mut lifecycle = self.gone_users(&message, live);
        if let Some(peers) = self.peers.as_mut().filter(|_| live) {
            lifecycle.extend(peers.lifecycle(&message, &self.roster.presence, &self.current_nick));
            if !replayed {
                lifecycle.extend(peers.joined(&message, &self.current_nick));
            }
        }
        // The speaker's user@host, for the remembered pictures.
        let speaker_identity = self
            .peers
            .as_ref()
            .filter(|_| !replayed)
            .and_then(|peers| peers.unseen_speaker_identity(&message));
        let metadata_events = if self.metadata_enabled && live {
            // Only our own departure ends the synchronization; others
            // leaving are handled by `metadata.lifecycle`.
            let left = match &message.command {
                IrcCommand::PART(channel, _) => message
                    .source_nickname()
                    .is_some_and(|nick| self.isupport.casemapping.same(nick, &self.current_nick))
                    .then_some(channel),
                IrcCommand::KICK(channel, nickname, _) => self
                    .isupport
                    .casemapping
                    .same(nickname, &self.current_nick)
                    .then_some(channel),
                _ => None,
            };
            if let Some(channel) = left.filter(|_| !in_history_batch) {
                self.metadata.forget_channel(channel);
            }
            let handled = self.metadata.lifecycle(
                &message,
                &self.roster.presence,
                &self.current_nick,
                replayed,
                tokio::time::Instant::now(),
            );
            for note in handled.notes {
                self.note(note).await;
            }
            handled.events
        } else {
            Vec::new()
        };
        lifecycle.extend(merged(&mut self.peers, metadata_events));
        let whois_reply = self.whois.observe(&message, &self.isupport);
        self.track_own_membership(&message, in_history_batch)
            .await?;
        let mode_events = self.track_channel_modes(&message, in_history_batch).await;
        // Echoes, ACKs and errors of messages we sent.
        if self.observe_echoes(&message, in_history_batch).await? {
            return ControlFlow::Continue(());
        }
        // Our WHOX reply is not a server line.
        if self.track_accounts
            && let Some(reply) = self.accounts.observe_who(&message)
        {
            self.emit_all(reply).await?;
            if let Some(command) = self.accounts.next_who(tokio::time::Instant::now()) {
                self.send_commands(vec![command]).await?;
            }
            return ControlFlow::Continue(());
        }
        let mut account_events = if self.track_accounts && live {
            self.accounts
                .observe(&message, &self.current_nick, &self.roster.presence)
        } else {
            Vec::new()
        };
        let server_time = tags::server_time(&message, self.negotiation.enabled(cap::SERVER_TIME));
        let names_end = matches!(
            &message.command,
            IrcCommand::Response(Response::RPL_ENDOFNAMES, _)
        );
        let mut regain_steps = Vec::new();
        let translated = translate_message(
            &mut self.roster,
            &mut self.replay,
            &self.isupport,
            &self.current_nick,
            message,
            server_time,
            self.batch_negotiated,
        );
        for event in translated
            .into_iter()
            .chain(whois_reply.map(|info| Event::Whois(crate::WhoisEvent::Whois(Box::new(info)))))
        {
            match &event {
                Event::Connection(crate::ConnectionEvent::Registered { nickname })
                | Event::Connection(crate::ConnectionEvent::NickChanged { nickname }) => {
                    self.current_nick = nickname.clone();
                    self.publish_relay_prefix();
                }
                // Someone speaking live may be asked about
                // their avatar; nobody else is.
                Event::Message(crate::MessageEvent::ChannelMessage {
                    sender,
                    replayed: false,
                    ..
                })
                | Event::Message(crate::MessageEvent::PrivateMessage {
                    sender,
                    replayed: false,
                    ..
                }) => {
                    let (remembered, note) = match self.peers.as_mut() {
                        Some(peers) => (
                            speaker_identity.as_ref().and_then(|(user, host)| {
                                peers.remembered(
                                    sender,
                                    user,
                                    host,
                                    &self.current_nick,
                                    Some(&self.roster.presence),
                                )
                            }),
                            peers.speaker(sender, &self.current_nick, &self.roster.presence),
                        ),
                        None => (None, None),
                    };
                    if let Some(event) = remembered {
                        self.emit_all(vec![event]).await?;
                    }
                    if let Some(note) = note {
                        self.note(note).await;
                    }
                }
                _ => {}
            }
            match &event {
                Event::Channel(crate::ChannelEvent::Joined { channel }) => {
                    self.regain.joined(channel)
                }
                Event::Channel(crate::ChannelEvent::Parted { channel })
                | Event::Channel(crate::ChannelEvent::OwnParted { channel, .. }) => {
                    regain_steps.extend(self.regain.parted(channel))
                }
                Event::Channel(crate::ChannelEvent::Topic { channel, topic, .. }) => {
                    self.regain.topic(channel, topic)
                }
                Event::Roster(crate::RosterEvent::Names { channel, .. }) => {
                    regain_steps.extend(self.regain_summary(channel, names_end))
                }
                Event::Roster(crate::RosterEvent::ChannelActivity {
                    channel, members, ..
                }) if !members.is_empty() => {
                    regain_steps.extend(self.regain_summary(channel, false))
                }
                Event::Roster(crate::RosterEvent::ChannelActivity {
                    channel,
                    kind: ChannelActivityKind::JoinFailed { .. },
                    ..
                }) => regain_steps.extend(self.regain.join_failed(channel)),
                _ => {}
            }
            if self.track_accounts {
                match &event {
                    Event::Roster(crate::RosterEvent::Names { channel, users }) => {
                        account_events.extend(self.accounts.names(channel, users))
                    }
                    Event::Channel(crate::ChannelEvent::Joined { channel }) => {
                        self.accounts.joined(channel)
                    }
                    _ => {}
                }
            }
            let dropped = match &event {
                Event::Roster(crate::RosterEvent::UserNickChanged { from: nick, .. })
                | Event::Roster(crate::RosterEvent::UserQuit { nickname: nick, .. }) => {
                    self.drop_paced_to(nick)
                }
                _ => 0,
            };
            self.emit(event).await?;
            if dropped > 0 {
                self.emit(Event::Diagnostic(crate::DiagnosticEvent::ServerLine(
                    format!(
                        "{dropped} waiting line(s) not sent: the user left or changed nickname."
                    ),
                )))
                .await?;
            }
        }
        self.emit_all(account_events).await?;
        self.emit_all(mode_events).await?;
        self.send_mode_queries().await?;
        if self.track_accounts
            && let Some(command) = self.accounts.next_who(tokio::time::Instant::now())
        {
            self.send_commands(vec![command]).await?;
        }
        self.emit_all(lifecycle).await?;
        self.apply_regain(regain_steps).await?;
        if self
            .regain
            .next_deadline()
            .is_some_and(|at| at <= tokio::time::Instant::now())
        {
            self.poll_regain().await?;
        }
        // After the JOIN's own events, so the channel exists
        // in the application before its history is asked for.
        if self.history_enabled {
            self.send_next_history().await?;
        }
        ControlFlow::Continue(())
    }

    /// Tells the regain logic how big `channel`'s roster is and what we are
    /// in it.
    fn regain_summary(&mut self, channel: &str, complete: bool) -> Vec<regain::Step> {
        let Some(summary) =
            self.roster
                .members
                .summary(channel, &self.current_nick, &self.isupport.prefixes)
        else {
            return Vec::new();
        };
        self.regain
            .summary(channel, summary, complete, tokio::time::Instant::now())
    }

    /// Acts on what the settled channels, or a timed-out attempt, call for.
    async fn poll_regain(&mut self) -> Flow {
        let ready = self.registration.registered
            && !self.registration.awaiting_nick
            && self.alive_check.is_none()
            && self.held.is_empty();
        let mapping = self.isupport.casemapping;
        let modes = &self.channel_modes;
        let steps = self
            .regain
            .poll(tokio::time::Instant::now(), ready, |channel| {
                modes.flags(channel, mapping)
            });
        self.apply_regain(steps).await
    }

    /// Carries out `steps`.
    async fn apply_regain(&mut self, steps: Vec<regain::Step>) -> Flow {
        for step in steps {
            match step {
                regain::Step::Rejoin(channel) => {
                    self.note(format!(
                        "Rejoining {channel} to regain operator status: only we are in it and \
                         we have no operator status."
                    ))
                    .await;
                    self.send_commands(vec![IrcCommand::PART(channel, None)])
                        .await?;
                }
                regain::Step::Join(channel) => {
                    self.send_commands(vec![IrcCommand::JOIN(channel, None, None)])
                        .await?;
                }
                regain::Step::Restore {
                    channel,
                    flags,
                    topic,
                } => {
                    let mut commands = Vec::new();
                    if !flags.is_empty() {
                        commands.push(IrcCommand::Raw(
                            "MODE".into(),
                            vec![channel.clone(), format!("+{flags}")],
                        ));
                    }
                    if let Some(topic) = topic {
                        commands.push(IrcCommand::TOPIC(channel, Some(topic)));
                    }
                    self.send_commands(commands).await?;
                }
                regain::Step::Status(channel, status) => {
                    self.emit(Event::Channel(crate::ChannelEvent::OpRegain {
                        channel,
                        status,
                    }))
                    .await?;
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// Asks for the modes of own joins (also after a reconnect), a few
    /// unanswered at a time so a join burst is paced by the replies and
    /// timeouts, not by incoming traffic; until the reply arrives the modes
    /// are unknown. Raw: the typed command would leave a trailing space.
    async fn send_mode_queries(&mut self) -> Flow {
        let queries = self
            .channel_modes
            .take_queries(tokio::time::Instant::now())
            .into_iter()
            .map(|channel| IrcCommand::Raw("MODE".into(), vec![channel]))
            .collect();
        self.send_commands(queries).await
    }

    async fn on_mode_query_deadline(&mut self) -> Flow {
        self.send_mode_queries().await
    }

    /// Whether `nickname` is ours under the connection's casemapping.
    fn is_own_nick(&self, nickname: &str) -> bool {
        self.isupport.casemapping.same(nickname, &self.current_nick)
    }

    /// Whether `message` was sent by us, under the connection's casemapping.
    fn is_own_source(&self, message: &IrcMessage) -> bool {
        message
            .source_nickname()
            .is_some_and(|source| self.is_own_nick(source))
    }

    /// The flags of a joined channel after `message`. Leaving or joining
    /// ourselves discards what was known.
    async fn track_channel_modes(&mut self, message: &IrcMessage, in_history: bool) -> Vec<Event> {
        // A past join or part of ours says nothing about the channels we are in now.
        let own = self.is_own_source(message) && !in_history;
        match &message.command {
            IrcCommand::JOIN(channel, _, _) if own => {
                if let Some(note) = self
                    .channel_modes
                    .joined(channel, self.isupport.casemapping)
                {
                    self.note(note).await;
                }
            }
            IrcCommand::PART(channel, _) if own => {
                self.channel_modes.left(channel, self.isupport.casemapping);
            }
            IrcCommand::KICK(channel, nickname, _) if !in_history && self.is_own_nick(nickname) => {
                self.channel_modes.left(channel, self.isupport.casemapping);
            }
            _ => {}
        }
        self.channel_modes
            .observe(
                message,
                &self.isupport,
                self.replay.in_history_batch(message),
            )
            .map(|(channel, flags)| {
                Event::Channel(crate::ChannelEvent::ChannelModes {
                    channel,
                    label: chanmodes::label(&flags),
                })
            })
            .into_iter()
            .collect()
    }

    /// Our own joins, parts and kicks decide which channels have history.
    async fn track_own_membership(&mut self, message: &IrcMessage, in_history: bool) -> Flow {
        if in_history {
            return ControlFlow::Continue(());
        }
        if self.history_enabled && self.is_own_source(message) {
            match &message.command {
                IrcCommand::JOIN(channel, _, _) => {
                    if let Some(note) = self.history.enqueue(self.isupport.casemapping, channel) {
                        self.note(note).await;
                    }
                }
                IrcCommand::PART(channel, _) => {
                    for finished in self.history.forget(self.isupport.casemapping, channel) {
                        self.finish_history(finished).await?;
                    }
                }
                _ => {}
            }
        }
        if let IrcCommand::KICK(channel, nickname, _) = &message.command
            && self.is_own_nick(nickname)
        {
            for finished in self.history.forget(self.isupport.casemapping, channel) {
                self.finish_history(finished).await?;
            }
        }
        ControlFlow::Continue(())
    }

    /// `Continue(true)` means the server's echo or ACK consumed the message.
    async fn observe_echoes(
        &mut self,
        message: &IrcMessage,
        in_history_batch: bool,
    ) -> ControlFlow<(), bool> {
        let mut echo_events = self.echoes.expire(tokio::time::Instant::now());
        if !self.negotiation.enabled(cap::ECHO_MESSAGE) && !self.echoes.outstanding().is_empty() {
            echo_events.extend(self.echoes.reset());
        }
        // ACK/error replies are not history just because their prefix is the
        // server; only a tracked history batch blocks echo reconciliation.
        let echoed = if in_history_batch {
            None
        } else {
            self.echoes.observe(
                self.isupport.casemapping,
                message,
                &self.current_nick,
                self.negotiation.enabled(cap::LABELED_RESPONSE),
            )
        };
        let consumed = echoed.is_some();
        echo_events.extend(echoed.unwrap_or_default());
        self.emit_all(echo_events).await?;
        ControlFlow::Continue(consumed)
    }

    async fn on_metadata_deadline(&mut self) -> Flow {
        let handled = self.metadata.tick(tokio::time::Instant::now(), |channel| {
            self.roster.members.is_joined(channel)
        });
        for command in handled.send {
            let message = IrcMessage::from(command);
            let line = self.transcript.line(&message);
            if self.sender.send(message).is_ok() {
                self.transcript.record(WireDirection::Sent, line).await;
            }
        }
        for note in handled.notes {
            self.note(note).await;
        }
        self.emit_merged(handled.events).await
    }

    async fn on_echo_deadline(&mut self) -> Flow {
        let expired = self.echoes.expire(tokio::time::Instant::now());
        self.emit_all(expired).await
    }

    async fn on_history_deadline(&mut self) -> Flow {
        if let Some(history::Observed::Finished(finished)) =
            self.history.tick(tokio::time::Instant::now())
        {
            self.finish_history(finished).await?;
            self.send_next_history().await?;
        }
        ControlFlow::Continue(())
    }

    async fn on_peer_deadline(&mut self) -> Flow {
        let handled = self
            .peers
            .as_mut()
            .map(|peers| {
                peers.tick(
                    tokio::time::Instant::now(),
                    &self.current_nick,
                    &self.roster.presence,
                )
            })
            .unwrap_or_default();
        self.send_commands(handled.send).await
    }

    async fn on_registration_timeout(&mut self) {
        self.note("IRC registration timed out.").await;
        if let Some(stage) = self.negotiation.sasl_stage() {
            self.note(format!("SASL did not finish: {stage}.")).await;
        }
        let event = self.registration.refusal.take().map_or_else(
            || {
                Event::Connection(crate::ConnectionEvent::Disconnected(
                    "Registration timed out.".into(),
                ))
            },
            |reason| Event::Connection(crate::ConnectionEvent::Refused(reason)),
        );
        let _ = self.events.send(event).await;
    }
}

/// Sends the next queued history request, if any may go out now, and
/// reports it. `false` means the connection or the event channel failed.
async fn request_history(
    sender: &Sender,
    events: &EventSender,
    transcript: &Transcript,
    history: &mut history::HistoryRequests,
    registered: bool,
) -> bool {
    if !registered {
        return true;
    }
    let Some((channel, page, command)) = history.next_request(tokio::time::Instant::now()) else {
        return true;
    };
    if let Err(detail) = send_all(sender, transcript, vec![command]).await {
        let _ = events
            .send(Event::Connection(crate::ConnectionEvent::Disconnected(
                detail,
            )))
            .await;
        return false;
    }
    // Only recent history needs its place reserved; an older page goes
    // before everything the conversation holds.
    let resumed = match page {
        history::Page::Latest => false,
        history::Page::Resume => true,
        history::Page::Before { .. } | history::Page::Targets { .. } => return true,
    };
    events
        .send(Event::History(crate::HistoryEvent::HistoryRequested {
            channel,
            resumed,
        }))
        .await
        .is_ok()
}

/// Reports a finished history request. `false` means the event channel
/// closed.
async fn history_finished(
    events: &EventSender,
    started: Instant,
    finished: history::Finished,
) -> bool {
    if let Some(note) = &finished.note {
        diagnostic(events, started, note.clone()).await;
    }
    let status = finished.older_status();
    let event = match finished.page {
        history::Page::Latest | history::Page::Resume => {
            Event::History(crate::HistoryEvent::ChannelHistory {
                channel: finished.channel,
                incomplete: finished.incomplete,
            })
        }
        history::Page::Before { request } => {
            Event::History(crate::HistoryEvent::OlderChannelHistory {
                channel: finished.channel,
                request,
                status,
            })
        }
        // Its peers were queued when the reply ended; nothing to report.
        history::Page::Targets { .. } => return true,
    };
    events.send(event).await.is_ok()
}

/// Lets the peer avatars see metadata's avatar events (they do not ask
/// users who have a metadata avatar) and passes them on unchanged.
fn merged(peers: &mut Option<peer_avatar::PeerAvatars>, events: Vec<Event>) -> Vec<Event> {
    if let Some(peers) = peers {
        peers.observe_metadata(&events);
    }
    events
}

/// Sends commands the worker made itself and records them in the
/// transcript; `Err` means the link failed.
async fn send_all(
    sender: &Sender,
    transcript: &Transcript,
    commands: Vec<IrcCommand>,
) -> Result<(), String> {
    for command in commands {
        let message = IrcMessage::from(command);
        let line = transcript.line(&message);
        if let Err(error) = sender.send(message) {
            return Err(transcript.failure("Send failed", &error).await);
        }
        transcript.record(WireDirection::Sent, line).await;
    }
    Ok(())
}

/// Who is in the joined channels: the members with their roles
/// (`members`) and the per-user index the other trackers ask (`presence`).
/// Both follow the server's lines through [`RosterTracker::apply`].
#[derive(Default)]
struct RosterTracker {
    members: members::MemberTable,
    presence: presence::PresenceIndex,
}

impl RosterTracker {
    fn rekey(&mut self, mapping: CaseMapping) {
        self.members.rekey(mapping);
        self.presence.rekey(mapping);
    }

    /// Applies `message` and returns what changed in the member lists.
    /// Called after the trackers that need the membership as it was before
    /// the line have looked at it. Each change comes with the channel whose
    /// list it changed.
    fn apply(
        &mut self,
        message: &IrcMessage,
        isupport: &Isupport,
        is_own: impl Fn(&str) -> bool,
    ) -> Vec<(String, MemberChange)> {
        let actor = message.source_nickname();
        match &message.command {
            IrcCommand::JOIN(channel, _, _) => match actor {
                Some(actor) if is_own(actor) => {
                    if self.members.own_join(channel) {
                        self.presence.own_join(channel);
                    }
                    Vec::new()
                }
                Some(actor) if self.members.join(channel, actor) => {
                    self.presence.join(channel, actor);
                    vec![(
                        channel.clone(),
                        MemberChange::Joined {
                            nickname: actor.to_owned(),
                        },
                    )]
                }
                _ => Vec::new(),
            },
            IrcCommand::PART(channel, _) => match actor {
                Some(actor) if is_own(actor) => {
                    self.forget_channel(channel);
                    Vec::new()
                }
                Some(actor) => self.left(channel, actor),
                None => Vec::new(),
            },
            IrcCommand::KICK(channel, nickname, _) => {
                if is_own(nickname) {
                    self.forget_channel(channel);
                    Vec::new()
                } else {
                    self.left(channel, nickname)
                }
            }
            IrcCommand::QUIT(_) => {
                let Some(actor) = actor else {
                    return Vec::new();
                };
                self.presence.quit(actor);
                self.members
                    .quit(actor)
                    .into_iter()
                    .map(|(channel, nickname)| (channel, MemberChange::Left { nickname }))
                    .collect()
            }
            IrcCommand::NICK(new_nick) => {
                let Some(actor) = actor else {
                    return Vec::new();
                };
                self.presence.rename(actor, new_nick);
                self.members
                    .rename(actor, new_nick)
                    .into_iter()
                    .flat_map(|renamed| {
                        let channel = renamed.channel;
                        let renamed_change = MemberChange::Renamed {
                            from: renamed.from,
                            to: new_nick.clone(),
                        };
                        // Left out of the list for a limit: gone for the app too.
                        let dropped = (!renamed.kept).then(|| {
                            (
                                channel.clone(),
                                MemberChange::Left {
                                    nickname: new_nick.clone(),
                                },
                            )
                        });
                        std::iter::once((channel, renamed_change)).chain(dropped)
                    })
                    .collect()
            }
            IrcCommand::ChannelMODE(channel, modes) => {
                let Some(changes) = isupport.mode_changes(modes) else {
                    return Vec::new();
                };
                self.members
                    .mode(channel, &changes, &isupport.prefixes)
                    .into_iter()
                    .map(|member| (channel.clone(), MemberChange::Role(member)))
                    .collect()
            }
            IrcCommand::Response(Response::RPL_NAMREPLY, args) if args.len() == 4 => {
                self.members
                    .names_reply(&args[2], &args[3], &isupport.prefixes);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// The whole list of a channel, when `message` ends its NAMES reply.
    fn names_end(&mut self, message: &IrcMessage, isupport: &Isupport) -> Option<Event> {
        let IrcCommand::Response(Response::RPL_ENDOFNAMES, args) = &message.command else {
            return None;
        };
        let channel = args.iter().find(|arg| ChanTypes::ALL.is_channel(arg))?;
        // Only a channel we joined has a list, so an arbitrary
        // end-of-NAMES cannot grow the tables.
        let users = self.members.names_end(channel, &isupport.prefixes)?;
        self.presence.replace_channel(channel, &users);
        Some(Event::Roster(crate::RosterEvent::Names {
            channel: channel.clone(),
            users,
        }))
    }

    fn left(&mut self, channel: &str, nickname: &str) -> Vec<(String, MemberChange)> {
        match self.members.part(channel, nickname) {
            Some(listed) => {
                self.presence.part(channel, nickname);
                vec![(channel.to_owned(), MemberChange::Left { nickname: listed })]
            }
            None => Vec::new(),
        }
    }

    fn forget_channel(&mut self, channel: &str) {
        self.members.forget_channel(channel);
        self.presence.remove_channel(channel);
    }
}

/// Collects WHOIS numerics per nickname until end-of-WHOIS.
#[derive(Default)]
struct WhoisCollector {
    pending: HashMap<String, WhoisInfo>,
    /// Bytes of channel entries held by `pending`.
    channel_bytes: usize,
    /// Bytes of `extra` held by `pending`.
    extra_bytes: usize,
}

impl WhoisCollector {
    fn observe(&mut self, message: &IrcMessage, isupport: &Isupport) -> Option<WhoisInfo> {
        let (code, args) = match &message.command {
            IrcCommand::Response(response, args) => (*response as u16, args),
            IrcCommand::Raw(command, args) => (command.parse::<u16>().ok()?, args),
            _ => return None,
        };
        let nickname = args.get(1)?;
        let key = nickname.to_lowercase();
        let arg = |index: usize| args.get(index).filter(|value| !value.is_empty()).cloned();
        if code == 318 {
            let info = self.pending.remove(&key).unwrap_or_else(|| WhoisInfo {
                nickname: nickname.clone(),
                ..Default::default()
            });
            self.channel_bytes = self.channel_bytes.saturating_sub(
                info.channels
                    .iter()
                    .map(|channel| channel.entry.len())
                    .sum(),
            );
            self.extra_bytes -= info.extra.iter().map(String::len).sum::<usize>();
            return Some(info);
        }
        // RPL_AWAY also answers PRIVMSG, so it only joins a WHOIS in progress.
        if code == 301 {
            if let Some(info) = self.pending.get_mut(&key) {
                info.away = args.last().cloned();
            }
            return None;
        }
        if !matches!(
            code,
            276 | 307 | 311..=313 | 317 | 319 | 320 | 330 | 335 | 338 | 378 | 379 | 671
        ) {
            return None;
        }
        if !self.pending.contains_key(&key) && self.pending.len() >= MAX_PENDING_WHOIS {
            return None;
        }
        let info = self.pending.entry(key).or_insert_with(|| WhoisInfo {
            nickname: nickname.clone(),
            ..Default::default()
        });
        match code {
            311 => {
                info.nickname = nickname.clone();
                info.username = arg(2);
                info.host = arg(3);
                let real = if args.len() > 5 { args.last() } else { None };
                info.avatar_mark = real.is_some_and(|real| peer_avatar::advertises_avatar(real));
                info.realname = real.map(|real| peer_avatar::without_mark(real).to_owned());
            }
            312 => {
                info.server = arg(2);
                info.server_info = arg(3);
            }
            313 => info.operator = args.last().cloned(),
            317 => {
                info.idle_seconds = args.get(2).and_then(|value| value.parse().ok());
                info.signon = args.get(3).and_then(|value| value.parse().ok());
            }
            319 => {
                if let Some(list) = args.last() {
                    for entry in list.split_whitespace() {
                        if info.channels.len() >= MAX_WHOIS_ITEMS {
                            break;
                        }
                        let bytes = entry.len();
                        if bytes > MAX_WHOIS_CHANNEL_BYTES.saturating_sub(self.channel_bytes) {
                            continue;
                        }
                        info.channels.push(WhoisChannel::read(entry, isupport));
                        self.channel_bytes += bytes;
                    }
                }
            }
            330 => info.account = arg(2),
            _ if info.extra.len() < MAX_WHOIS_ITEMS => {
                let line = args[2..].join(" ");
                if line.len() <= MAX_WHOIS_EXTRA_BYTES.saturating_sub(self.extra_bytes) {
                    self.extra_bytes += line.len();
                    info.extra.push(line);
                }
            }
            _ => {}
        }
        None
    }
}

/// A 417 or 400 reply as an event. The text is the server's last parameter,
/// so a server cannot make it anything but text.
fn command_rejection(message: &IrcMessage) -> Option<Event> {
    let (code, args) = match &message.command {
        IrcCommand::Response(Response::ERR_UNKNOWNERROR, args) => (400, args),
        IrcCommand::Raw(verb, args) if verb == "417" => (417, args),
        _ => return None,
    };
    // `<nick> [<command>] :<text>`; the nick comes first.
    let rest = args.get(1..).unwrap_or_default();
    let (reason, command) = match rest {
        [] => return None,
        [reason] => (reason, None),
        [command, .., reason] if code == 400 => (reason, Some(command.clone())),
        [.., reason] => (reason, None),
    };
    Some(Event::Diagnostic(crate::DiagnosticEvent::CommandRejected {
        code,
        command,
        reason: reason.clone(),
    }))
}

/// The channel topic a server line states or changes, if it is one.
fn topic_event(
    message: &IrcMessage,
    types: ChanTypes,
    server_time: Option<SystemTime>,
) -> Option<Event> {
    let (channel, topic) = match &message.command {
        IrcCommand::Response(Response::RPL_TOPIC, args) => {
            (args.get(1)?, args.get(2).cloned().unwrap_or_default())
        }
        IrcCommand::Response(Response::RPL_NOTOPIC, args) => (args.get(1)?, String::new()),
        IrcCommand::TOPIC(channel, topic) => (channel, topic.clone().unwrap_or_default()),
        _ => return None,
    };
    let changed_by = match &message.command {
        IrcCommand::TOPIC(..) => message.source_nickname().map(str::to_owned),
        _ => None,
    };
    types.is_channel(channel).then(|| {
        Event::Channel(crate::ChannelEvent::Topic {
            channel: channel.clone(),
            topic,
            changed_by,
            server_time,
        })
    })
}

/// Translates a user's PRIVMSG or NOTICE addressed to `current_nick`.
fn private_message(
    mapping: CaseMapping,
    message: &IrcMessage,
    current_nick: &str,
    replayed: bool,
    server_time: Option<SystemTime>,
) -> Option<Event> {
    let (target, text, notice) = match &message.command {
        IrcCommand::PRIVMSG(target, text) => (target, text, false),
        IrcCommand::NOTICE(target, text) => (target, text, true),
        _ => return None,
    };
    // Servers and services without a user mask (`:irc.example NOTICE me`)
    // are not conversations.
    let Some(Prefix::Nickname(sender, _, _)) = &message.prefix else {
        return None;
    };
    let ctcp = text.starts_with('\u{1}');
    if ctcp && !text.starts_with("\u{1}ACTION ") {
        return None;
    }
    // Our own line to someone else, relayed by a bouncer.
    if crate::text::same_nickname(mapping, sender, current_nick)
        && !crate::text::same_nickname(mapping, target, current_nick)
        && valid_nickname(target)
    {
        return Some(Event::Message(crate::MessageEvent::OwnPrivateMessage {
            target: target.clone(),
            // Another client's IDENTIFY, or its playback, is hidden too.
            text: echo_text(target, text.clone()),
            notice,
            server_time,
            msgid: tags::msgid(message).map(str::to_owned),
            replayed,
        }));
    }
    if !crate::text::same_nickname(mapping, target, current_nick) {
        return None;
    }
    Some(Event::Message(crate::MessageEvent::PrivateMessage {
        sender: sender.clone(),
        text: text.clone(),
        notice,
        server_time,
        msgid: tags::msgid(message).map(str::to_owned),
        account: tags::account(message).map(str::to_owned),
        replayed,
    }))
}

#[allow(clippy::too_many_arguments)]
fn translate_message(
    roster: &mut RosterTracker,
    replay: &mut replay::ReplayTracker,
    isupport: &Isupport,
    current_nick: &str,
    message: IrcMessage,
    server_time: Option<SystemTime>,
    batch_negotiated: bool,
) -> Vec<Event> {
    let casemapping = isupport.casemapping;
    let types = isupport.chantypes;
    let is_own = |nickname: &str| casemapping.same(nickname, current_nick);
    let own_source = message.source_nickname().is_some_and(is_own);
    // TAGMSG carries only tags. None is shown yet: no chat row, unread
    // mark, notification or preview; the transcript still records it.
    replay.observe(&message);
    let in_history = replay.in_history_batch(&message);
    if matches!(&message.command, IrcCommand::Raw(verb, _) if verb.eq_ignore_ascii_case("TAGMSG")) {
        return Vec::new();
    }
    // Negotiated batch framing is not chat either; it stays in the
    // transcript. Unsolicited BATCH lines keep appearing in the server log
    // as they always did.
    if batch_negotiated && matches!(message.command, IrcCommand::BATCH(..)) {
        return Vec::new();
    }
    let actor = message.source_nickname().map(str::to_owned);
    let mut activity = match &message.command {
        IrcCommand::JOIN(channel, _, _) => actor.as_ref().map(|actor| {
            let mask = message.prefix.as_ref().and_then(|prefix| {
                let prefix = prefix.to_string();
                prefix
                    .strip_prefix(actor)
                    .and_then(|suffix| suffix.strip_prefix('!'))
                    .filter(|mask| !mask.is_empty())
                    .map(str::to_owned)
            });
            Event::Roster(crate::RosterEvent::ChannelActivity {
                channel: channel.clone(),
                actor: actor.clone(),
                kind: ChannelActivityKind::Joined { mask },
                server_time,
                replayed: in_history,
                members: Vec::new(),
            })
        }),
        IrcCommand::PART(channel, reason) if !own_source || in_history => {
            actor.as_ref().map(|actor| {
                Event::Roster(crate::RosterEvent::ChannelActivity {
                    channel: channel.clone(),
                    actor: actor.clone(),
                    kind: ChannelActivityKind::Left {
                        reason: reason.clone(),
                    },
                    server_time,
                    replayed: in_history,
                    members: Vec::new(),
                })
            })
        }
        IrcCommand::KICK(channel, target, reason) => {
            Some(Event::Roster(crate::RosterEvent::ChannelActivity {
                channel: channel.clone(),
                actor: actor.clone().unwrap_or_else(|| "server".into()),
                kind: ChannelActivityKind::Kicked {
                    target: target.clone(),
                    reason: reason.clone(),
                    own: is_own(target),
                },
                server_time,
                replayed: in_history,
                members: Vec::new(),
            }))
        }
        IrcCommand::Response(
            response @ (Response::ERR_CHANNELISFULL
            | Response::ERR_INVITEONLYCHAN
            | Response::ERR_BANNEDFROMCHAN
            | Response::ERR_BADCHANNELKEY),
            args,
        ) => match args.as_slice() {
            [_, channel, reason, ..] if types.is_channel(channel) => {
                Some(Event::Roster(crate::RosterEvent::ChannelActivity {
                    channel: channel.clone(),
                    actor: "server".into(),
                    kind: ChannelActivityKind::JoinFailed {
                        banned: *response == Response::ERR_BANNEDFROMCHAN,
                        bad_key: *response == Response::ERR_BADCHANNELKEY,
                        reason: reason.clone(),
                    },
                    server_time,
                    replayed: in_history,
                    members: Vec::new(),
                }))
            }
            _ => None,
        },
        IrcCommand::ChannelMODE(channel, modes) => {
            Some(Event::Roster(crate::RosterEvent::ChannelActivity {
                channel: channel.clone(),
                actor: actor.clone().unwrap_or_else(|| "server".into()),
                kind: ChannelActivityKind::ModeChanged {
                    modes: mode_words(modes).join(" "),
                    privileges: privilege_changes(isupport.mode_changes(modes)),
                },
                server_time,
                // Only a history batch: a server's own live line has no
                // user mask but is not a replay.
                replayed: in_history,
                members: Vec::new(),
            }))
        }
        _ => None,
    };
    // A line replayed from history describes the past: it must not change
    // who is in the channel now or what role they hold.
    let (member_changes, names) = if in_history {
        (Vec::new(), None)
    } else {
        (
            roster.apply(&message, isupport, is_own),
            roster.names_end(&message, isupport),
        )
    };
    // The channels a QUIT or NICK changed (only those that listed the user),
    // each with the changes to its list.
    let mut changed_channels: Vec<(String, Vec<MemberChange>)> = Vec::new();
    // JOIN, PART, KICK and MODE name their one channel; a QUIT or NICK has no
    // activity of its own.
    if let Some(Event::Roster(crate::RosterEvent::ChannelActivity { members, .. })) = &mut activity
    {
        members.extend(member_changes.iter().map(|(_, change)| change.clone()));
    } else {
        for (channel, change) in member_changes {
            match changed_channels
                .iter_mut()
                .find(|(seen, _)| *seen == channel)
            {
                Some((_, changes)) => changes.push(change),
                None => changed_channels.push((channel, vec![change])),
            }
        }
    }
    // A past QUIT or NICK still shows in the channels that list the user, but
    // changes nothing: look the channels up without touching the roster.
    if in_history
        && let (IrcCommand::QUIT(_) | IrcCommand::NICK(_), Some(actor)) = (&message.command, &actor)
    {
        changed_channels.extend(
            roster
                .presence
                .channels_of(actor)
                .into_iter()
                .map(|channel| (channel.to_owned(), Vec::new())),
        );
    }
    let replayed = replay.replayed(&message);
    if let Some(private) =
        private_message(casemapping, &message, current_nick, replayed, server_time)
    {
        return vec![private];
    }
    let mut translated = match &message.command {
        IrcCommand::Response(Response::RPL_WELCOME, args) => {
            vec![Event::Connection(crate::ConnectionEvent::Registered {
                nickname: args
                    .first()
                    .cloned()
                    .unwrap_or_else(|| current_nick.to_owned()),
            })]
        }
        // Our own past joins, parts and kicks change where we are now in no way;
        // the channel activity shows them.
        IrcCommand::JOIN(..) | IrcCommand::PART(..) if own_source && in_history => Vec::new(),
        IrcCommand::KICK(_, nickname, _) if in_history && is_own(nickname) => Vec::new(),
        IrcCommand::JOIN(channel, _, _) if own_source => {
            let channel = channel.clone();
            vec![Event::Channel(crate::ChannelEvent::Joined { channel })]
        }
        IrcCommand::PART(channel, reason) if own_source => {
            vec![Event::Channel(crate::ChannelEvent::OwnParted {
                channel: channel.clone(),
                actor: actor.clone().unwrap_or_else(|| current_nick.to_owned()),
                reason: reason.clone(),
                server_time,
            })]
        }
        IrcCommand::KICK(channel, nickname, _) if is_own(nickname) => {
            vec![Event::Channel(crate::ChannelEvent::Parted {
                channel: channel.clone(),
            })]
        }
        // A past rename changes nobody's current nickname.
        IrcCommand::NICK(_) if in_history => Vec::new(),
        IrcCommand::NICK(nickname) if own_source => {
            vec![Event::Connection(crate::ConnectionEvent::NickChanged {
                nickname: nickname.clone(),
            })]
        }
        IrcCommand::NICK(nickname) => match message.source_nickname() {
            Some(from) => vec![Event::Roster(crate::RosterEvent::UserNickChanged {
                from: from.to_owned(),
                to: nickname.clone(),
            })],
            None => Vec::new(),
        },
        IrcCommand::PRIVMSG(target, text) | IrcCommand::NOTICE(target, text)
            if types.is_channel(target) =>
        {
            let sender = message.source_nickname().unwrap_or("server");
            vec![Event::Message(crate::MessageEvent::ChannelMessage {
                channel: target.clone(),
                sender: sender.to_owned(),
                text: text.clone(),
                notice: matches!(message.command, IrcCommand::NOTICE(_, _)),
                server_time,
                msgid: tags::msgid(&message).map(str::to_owned),
                account: tags::account(&message).map(str::to_owned),
                replayed,
            })]
        }
        // The member list comes from `RosterTracker::apply` below.
        IrcCommand::Response(Response::RPL_ENDOFNAMES, _) => Vec::new(),
        _ => {
            let mut events = topic_event(&message, types, server_time)
                .into_iter()
                .collect::<Vec<_>>();
            let shown =
                without_channel_key(&message).or_else(|| without_authenticate_data(&message));
            events.push(Event::Diagnostic(crate::DiagnosticEvent::ServerLine(
                tags::untagged_line(shown.as_ref().unwrap_or(&message)),
            )));
            events.extend(command_rejection(&message));
            events
        }
    };
    if let Some(activity) = activity {
        translated.push(activity);
    }
    if let IrcCommand::QUIT(reason) = &message.command
        && let Some(actor) = &actor
    {
        if !in_history {
            translated.push(Event::Roster(crate::RosterEvent::UserQuit {
                nickname: actor.clone(),
                reason: reason.clone(),
            }));
        }
        translated.extend(changed_channels.into_iter().map(|(channel, members)| {
            Event::Roster(crate::RosterEvent::ChannelActivity {
                channel,
                actor: actor.clone(),
                kind: ChannelActivityKind::Quit {
                    reason: reason.clone(),
                },
                server_time,
                replayed: in_history,
                members,
            })
        }));
    } else if let IrcCommand::NICK(to) = &message.command
        && let Some(actor) = &actor
    {
        translated.extend(changed_channels.into_iter().map(|(channel, members)| {
            Event::Roster(crate::RosterEvent::ChannelActivity {
                channel,
                actor: actor.clone(),
                kind: ChannelActivityKind::NickChanged { to: to.clone() },
                server_time,
                replayed: in_history,
                members,
            })
        }));
    }
    translated.extend(names);
    translated
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
