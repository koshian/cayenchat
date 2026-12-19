// SPDX-License-Identifier: MPL-2.0
//! GPUI-free IRC connection configuration and credential reads.

use cayenchat_irc_core::{
    ChannelEncoding, CharRefMode, Connection, ConnectionConfig, Events, Ircv3Options,
    SaslCredentials,
};
use cayenchat_storage::{CredentialError, CredentialStore, SaslMechanism, Secret, ServerProfile};

/// A profile cannot start a connection until it has a username.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigurationError {
    UsernameRequired,
}

/// Starts an IRC connection through the shared host runtime.
pub fn connect(config: ConnectionConfig) -> Result<Connection, String> {
    Connection::connect(config)
}

/// One bounded read from an IRC worker. A closed batch can still contain the
/// final events the worker sent before it stopped.
pub struct EventBatch {
    pub events: Vec<cayenchat_irc_core::Event>,
    pub closed: bool,
}

pub const EVENT_BATCH_LIMIT: usize = 256;

pub async fn receive_batch(events: &mut Events) -> EventBatch {
    let first = events.recv().await;
    let closed = first.is_none();
    let mut batch: Vec<_> = first.into_iter().collect();
    while batch.len() < EVENT_BATCH_LIMIT
        && let Some(event) = events.try_recv()
    {
        batch.push(event);
    }
    EventBatch {
        events: batch,
        closed,
    }
}

/// Builds the non-secret portion of an IRC connection from a saved profile.
/// A host can map the error to its own language without coupling this crate to
/// a UI localization system.
pub fn connection_config(
    profile: &ServerProfile,
    shared_avatar: Option<String>,
) -> Result<ConnectionConfig, ConfigurationError> {
    if profile.username.is_empty() {
        return Err(ConfigurationError::UsernameRequired);
    }
    let mut config = ConnectionConfig::tls(
        profile.host.clone(),
        profile.nickname.clone(),
        profile.channels(),
    );
    config.username = profile.username.clone();
    config.realname = profile.realname.clone();
    config.quit_message = profile.quit_message.clone();
    config.sleep_quit_message = profile.sleep_quit_message.clone();
    config.part_message = profile.part_message.clone();
    config.port = profile.port;
    config.use_tls = profile.use_tls;
    config.verify_tls_certificates = profile.verify_tls_certificates;
    config.allow_plaintext_pass = profile.allow_plaintext_pass;
    config.regain_ops = profile.regain_ops;
    config.nick_collision = nick_collision(profile.nick_collision);
    config.alternate_nicknames = cayenchat_storage::parse_alt_nicks(&profile.alt_nicks);
    config.encoding = profile.encoding.label().into();
    config.char_refs = char_ref_mode(profile.char_refs);
    config.channel_encodings = channel_encodings(profile);
    config.ircv3 = ircv3_options(profile.ircv3);
    config.shared_avatar = shared_avatar;
    if profile.sasl_enabled {
        config.sasl = Some(SaslCredentials {
            mechanism: sasl_mechanism(profile.sasl_mechanism),
            username: profile.sasl_username.clone(),
            password: String::new(),
        });
    }
    Ok(config)
}

pub fn sasl_mechanism(mechanism: SaslMechanism) -> cayenchat_irc_core::SaslMechanism {
    use cayenchat_irc_core::SaslMechanism as Wire;
    match mechanism {
        SaslMechanism::Plain => Wire::Plain,
        SaslMechanism::ScramSha1 => Wire::ScramSha1,
        SaslMechanism::ScramSha256 => Wire::ScramSha256,
        SaslMechanism::ScramSha512 => Wire::ScramSha512,
        SaslMechanism::EcdsaNist256pChallenge => Wire::EcdsaNist256pChallenge,
    }
}

pub fn nick_collision(
    choice: cayenchat_storage::NickCollision,
) -> cayenchat_irc_core::NickCollision {
    use cayenchat_irc_core::NickCollision as Core;
    use cayenchat_storage::NickCollision as Saved;
    match choice {
        Saved::Underscore => Core::Underscore,
        Saved::Underscores => Core::Underscores,
        Saved::Digits => Core::Digits,
        Saved::Alternates => Core::Alternates,
        Saved::Dialog => Core::Dialog,
    }
}

pub fn char_ref_mode(mode: cayenchat_storage::CharRefMode) -> CharRefMode {
    match mode {
        cayenchat_storage::CharRefMode::Auto => CharRefMode::Auto,
        cayenchat_storage::CharRefMode::Iso2022Jp => CharRefMode::Iso2022Jp,
        cayenchat_storage::CharRefMode::Off => CharRefMode::Off,
    }
}

pub fn channel_encodings(profile: &ServerProfile) -> Vec<ChannelEncoding> {
    profile
        .channel_charsets
        .iter()
        .map(|entry| ChannelEncoding {
            channel: entry.channel.clone(),
            decode: entry.decode.map(|encoding| encoding.label().to_owned()),
            encode: entry.encode.map(|encoding| encoding.label().to_owned()),
            char_refs: entry.char_refs.map(char_ref_mode),
        })
        .collect()
}

/// Applies changed per-channel character settings to an open connection.
/// Every saved channel is set, and one the connection had but the profile no
/// longer has is cleared. `UTF8ONLY` rejects non-UTF-8 overrides, so those
/// are retried with only UTF-8 values retained.
pub fn follow_channel_settings(
    connection: &Connection,
    before: &[ChannelEncoding],
    profile: &ServerProfile,
) {
    let after = channel_encodings(profile);
    for gone in before
        .iter()
        .filter(|old| !after.iter().any(|new| new.channel == old.channel))
    {
        let _ = connection.set_channel_encoding(&gone.channel, None, None, None);
    }
    for entry in after.iter().filter(|new| !before.contains(new)) {
        let (decode, encode) = (entry.decode.as_deref(), entry.encode.as_deref());
        if connection
            .set_channel_encoding(&entry.channel, decode, encode, entry.char_refs)
            .is_err()
        {
            fn utf8(label: Option<&str>) -> Option<&str> {
                label.filter(|label| label.eq_ignore_ascii_case("UTF-8"))
            }
            let _ = connection.set_channel_encoding(
                &entry.channel,
                utf8(decode),
                utf8(encode),
                entry.char_refs,
            );
        }
    }
}

pub fn ircv3_options(preferences: cayenchat_storage::Ircv3Preferences) -> Ircv3Options {
    Ircv3Options {
        message_tags: preferences.message_tags,
        server_time: preferences.server_time,
        batch: preferences.batch,
        metadata: true,
        peer_avatars: preferences.peer_avatars,
        chathistory: preferences.chathistory,
        confirmed_sending: preferences.confirmed_sending,
        accounts: preferences.accounts,
    }
}

/// Reads only credentials whose saved marks are set. Invalid SASL keys are
/// treated as missing and never returned to the connection builder.
pub fn saved_connection_secrets(
    profile: &ServerProfile,
    store: &CredentialStore,
) -> Result<(Option<Secret>, Option<Secret>), CredentialError> {
    let server = if profile.server_password_saved() {
        store.get(&profile.server_password_key())?
    } else {
        None
    };
    let sasl = if profile.sasl_enabled && profile.sasl_secret_saved() {
        store.get(&profile.sasl_secret_key())?
    } else {
        None
    };
    let sasl = sasl.filter(|secret| {
        !profile.sasl_mechanism.uses_key() || cayenchat_irc_core::sasl_key_is_valid(secret.expose())
    });
    Ok((server, sasl))
}
