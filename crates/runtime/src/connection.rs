// SPDX-License-Identifier: MPL-2.0
//! GPUI-free IRC connection configuration and credential handling.

use crate::{Session, session::Refusal};
use std::collections::BTreeMap;

use cayenchat_irc_core::{
    ChannelEncoding, CharRefMode, Connection, ConnectionConfig, Events, Ircv3Options,
    SaslCredentials,
};
use cayenchat_storage::{
    CredentialBackendKind, CredentialError, CredentialStore, Destination, SaslMechanism, Secret,
    SecretKey, ServerProfile, Settings, Stored, credentials::CredentialBackend,
};

/// Saved channel keys for a profile's marked auto-join channels.
#[derive(Default)]
pub struct StoredKeys {
    pub keys: BTreeMap<String, String>,
    /// False when any key read failed, so missing keys cannot be treated as absent.
    pub complete: bool,
}

/// Secrets a saved connection still needs from its host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MissingCredentials {
    pub server: bool,
    pub sasl: bool,
    pub key: bool,
}

impl MissingCredentials {
    pub fn any(self) -> bool {
        self.server || self.sasl
    }

    pub fn sasl_secret(self) -> bool {
        self.sasl || self.key
    }
}

/// Adds available secrets and reports which required values remain absent.
pub fn fill_secrets(
    config: &mut ConnectionConfig,
    server: Option<&Secret>,
    sasl: Option<&Secret>,
    server_needed: bool,
) -> MissingCredentials {
    if let Some(password) = server.filter(|value| !value.is_empty()) {
        config.server_password = Some(password.expose().to_owned());
    }
    if let (Some(credentials), Some(password)) =
        (config.sasl.as_mut(), sasl.filter(|value| !value.is_empty()))
    {
        credentials.password = password.expose().to_owned();
    }
    let sasl_missing = config
        .sasl
        .as_ref()
        .is_some_and(|credentials| credentials.password.is_empty());
    let keyed = uses_sasl_key(config);
    MissingCredentials {
        server: server_needed && config.server_password.is_none(),
        sasl: sasl_missing && !keyed,
        key: sasl_missing && keyed,
    }
}

pub fn uses_sasl_key(config: &ConnectionConfig) -> bool {
    config.sasl.as_ref().is_some_and(|credentials| {
        credentials.mechanism == cayenchat_irc_core::SaslMechanism::EcdsaNist256pChallenge
    })
}

/// The server and SASL passwords `config` sends, which a refusal of the
/// other one carries over (D068). A saved mark does not mean the store holds
/// this value: it can be a correction typed without saving.
pub fn sent_passwords(config: &ConnectionConfig) -> (Option<Secret>, Option<Secret>) {
    let server = config
        .server_password
        .as_deref()
        .filter(|password| !password.is_empty())
        .map(Secret::new);
    // A key is always in the store; nothing of it is kept for a dialog.
    let sasl = config
        .sasl
        .as_ref()
        .filter(|_| !uses_sasl_key(config))
        .map(|credentials| credentials.password.as_str())
        .filter(|password| !password.is_empty())
        .map(Secret::new);
    (server, sasl)
}

/// Validates configurations whose SASL secret is still being requested.
pub fn while_missing_sasl<R>(
    config: &mut ConnectionConfig,
    check: impl FnOnce(&mut ConnectionConfig) -> R,
) -> R {
    let placeholder = config
        .sasl
        .as_mut()
        .filter(|credentials| credentials.password.is_empty())
        .map(|credentials| credentials.password = "-".into())
        .is_some();
    let result = check(config);
    if placeholder && let Some(credentials) = config.sasl.as_mut() {
        credentials.password.clear();
    }
    result
}

/// Where `config` connects, for the secrets stored with their destination.
pub fn destination(config: &ConnectionConfig) -> Destination {
    Destination::new(&config.host, config.use_tls, config.verify_tls_certificates)
}

/// Reads only the keys marked for auto-join in `profile`.
pub fn stored_channel_keys(profile: &ServerProfile, store: &CredentialStore) -> StoredKeys {
    stored_channel_keys_for(profile, &profile.destination(), store)
}

/// [`stored_channel_keys`] for a connection to `destination`. A key saved for
/// another one, or not yet approved, is left out (D090).
fn stored_channel_keys_for(
    profile: &ServerProfile,
    destination: &Destination,
    store: &CredentialStore,
) -> StoredKeys {
    let mut stored = StoredKeys {
        keys: BTreeMap::new(),
        complete: true,
    };
    for channel in profile.channels_to_read_keys_for() {
        match store.get_for(&SecretKey::channel_key(&profile.id, &channel), destination) {
            Ok(Stored::Found(key)) if cayenchat_irc_core::valid_channel_key(key.expose()) => {
                stored.keys.insert(channel, key.expose().to_owned());
            }
            Ok(_) => {}
            Err(_) => stored.complete = false,
        }
    }
    stored
}

/// The secrets of `profile` saved by an earlier version, with no destination.
/// They are not sent until the user approves them for this server
/// ([`approve_unbound`]). A store that cannot be read reports none; the read
/// for the connection reports the error.
pub fn unbound_secrets(
    profile: &ServerProfile,
    store: &CredentialStore,
) -> Vec<(SecretKey, Secret)> {
    let (server, sasl) = credential_keys(profile, None);
    let destination = profile.destination();
    let keys: Vec<_> = server
        .into_iter()
        .chain(sasl)
        .chain(profile.channel_key_secret_keys())
        .filter(SecretKey::is_host_bound)
        .collect();
    let entries: Vec<_> = keys
        .iter()
        .cloned()
        .map(|key| (key, destination.clone()))
        .collect();
    store
        .get_many_for(&entries)
        .unwrap_or_default()
        .into_iter()
        .zip(keys)
        .filter_map(|(stored, key)| match stored {
            Stored::Unbound(value) => Some((key, value)),
            _ => None,
        })
        .collect()
}

/// Binds the `unbound` secrets the user was shown to the server of
/// `typed_for`, while the saved settings (`load`) still send them there.
pub fn approve_unbound<L>(
    store: &CredentialStore,
    typed_for: &ServerProfile,
    unbound: &[(SecretKey, Secret)],
    load: L,
) -> Result<(), CredentialError>
where
    L: Fn() -> Result<Option<Settings>, String>,
{
    let destination = typed_for.destination();
    store.bind_unbound_all(unbound, &destination, || {
        still_sent_to_all(typed_for, unbound, &load)
    })
}

/// Adds saved keys to a connection configuration, dropping the keys if the
/// complete configuration fails validation.
pub fn use_saved_channel_keys(config: &mut ConnectionConfig, keys: BTreeMap<String, String>) {
    while_missing_sasl(config, |config| {
        config.channel_keys = keys;
        if config.validate().is_err() {
            config.channel_keys.clear();
        }
    });
}

/// A profile cannot start a connection until it has a username.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigurationError {
    UsernameRequired,
}

#[derive(Debug)]
pub enum PreparationError {
    Configuration(ConfigurationError),
    Invalid(String),
}

/// A single receiver, tagged with the generation that installed it.
pub struct Pump {
    pub events: Events,
    pub generation: u64,
    pub watch: cayenchat_app::lifecycle::Effect,
}

/// Attach a new worker after `start::begin`. The host schedules the receiver
/// and the opening watchdog on its own executor.
pub fn connect(
    session: &mut crate::Session,
    config: ConnectionConfig,
    configure: impl FnOnce(&Connection),
) -> Result<Pump, String> {
    let mut connection = Connection::connect(config)?;
    configure(&connection);
    let events = connection.take_events().ok_or("No IRC event receiver")?;
    session.irc = Some(connection);
    Ok(Pump {
        events,
        generation: session.lifecycle.generation(),
        watch: session.lifecycle.watch(),
    })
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

/// Whether `config` still connects the way `profile` says: same server,
/// port, TLS and certificate policy, plaintext-password policy, and SASL
/// account and mechanism. The profile's stored secrets belong to that
/// configuration; a `config` that differs (the settings changed while the
/// session kept its old connection) must not be given them, or a password or
/// key could go to another server, into another mechanism, or under an
/// outdated transport policy.
pub fn matches_profile(profile: &ServerProfile, config: &ConnectionConfig) -> bool {
    let sasl = match (&config.sasl, profile.sasl_enabled) {
        (None, false) => true,
        (Some(credentials), true) => {
            credentials.username == profile.sasl_username
                && credentials.mechanism == sasl_mechanism(profile.sasl_mechanism)
        }
        _ => false,
    };
    sasl && config.host == profile.host
        && config.port == profile.port
        && config.use_tls == profile.use_tls
        && config.verify_tls_certificates == profile.verify_tls_certificates
        && config.allow_plaintext_pass == profile.allow_plaintext_pass
}

/// Whether two configurations connect to the same server, so that what one
/// learned about it (its `NICKLEN`) holds for the other.
pub fn same_server(a: &ConnectionConfig, b: &ConnectionConfig) -> bool {
    a.host == b.host && a.port == b.port && a.use_tls == b.use_tls
}

/// Rebuild from the current profile before reusing any earlier credentials.
pub fn rebuild_config(
    profile: &ServerProfile,
    opened: &ConnectionConfig,
    shared_avatar: Option<String>,
) -> Result<ConnectionConfig, ConfigurationError> {
    let mut config = connection_config(profile, shared_avatar)?;
    config.peer_avatar_cache = opened.peer_avatar_cache.clone();
    if same_server(opened, &config) {
        config.nicklen = opened.nicklen.clone();
    }
    if matches_profile(profile, opened) {
        config.resume_history.clone_from(&opened.resume_history);
        config.history_targets_since = opened.history_targets_since;
        config.server_password.clone_from(&opened.server_password);
        if let (Some(new), Some(old)) = (config.sasl.as_mut(), opened.sasl.as_ref()) {
            new.password.clone_from(&old.password);
        }
    }
    Ok(config)
}

/// Gives a running connection's keys the `stored` ones, unless the result
/// does not validate: then the keys it had stay. A complete read replaces
/// the keys; an incomplete one only adds what it found, so a store that
/// could not be read does not take the keys away. A running connection's
/// copy has no SASL password, so it is validated as if it had one.
pub fn update_keys_if_valid(config: &mut ConnectionConfig, stored: StoredKeys) {
    let new = if stored.complete {
        stored.keys
    } else {
        let mut merged = config.channel_keys.clone();
        merged.extend(stored.keys);
        merged
    };
    let before = std::mem::replace(&mut config.channel_keys, new);
    if while_missing_sasl(config, |config| config.validate()).is_err() {
        config.channel_keys = before;
    }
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

/// One rule for startup and reconnect. Never retrieve a refused secret.
fn credential_keys(
    profile: &ServerProfile,
    refused: Option<Refusal>,
) -> (Option<SecretKey>, Option<SecretKey>) {
    let server =
        profile.server_password_saved() && !matches!(refused, Some(Refusal::Server { .. }));
    let sasl =
        profile.sasl_enabled && profile.sasl_secret_saved() && refused != Some(Refusal::Sasl);
    (
        server.then(|| profile.server_password_key()),
        sasl.then(|| profile.sasl_secret_key()),
    )
}

/// A read-only copy of what connections with `profiles` would read from
/// `store` now, for a host whose settings stay as they are. The store names
/// its entries by profile ID alone, so a later read could return what another
/// program saved for a new destination. Failed reads stay failed in the copy.
pub fn credential_snapshot<'a>(
    profiles: impl IntoIterator<Item = &'a ServerProfile>,
    store: &CredentialStore,
) -> CredentialStore {
    let entries = profiles
        .into_iter()
        .flat_map(|profile| {
            let (server, sasl) = credential_keys(profile, None);
            let channels = profile.channels_to_read_keys_for().into_iter();
            server
                .into_iter()
                .chain(sasl)
                .chain(channels.map(|name| SecretKey::channel_key(&profile.id, &name)))
        })
        // Copied with their destinations, which the reads of the copy check.
        .flat_map(|key| {
            let bound = key.is_host_bound().then(|| key.bound());
            std::iter::once(key).chain(bound)
        })
        .map(|key| (key.name(), store.get(&key)))
        .collect();
    CredentialStore::with_backend(std::sync::Arc::new(Snapshot {
        kind: store.kind(),
        entries,
    }))
}

struct Snapshot {
    kind: CredentialBackendKind,
    entries: BTreeMap<String, Result<Option<Secret>, CredentialError>>,
}

impl CredentialBackend for Snapshot {
    fn kind(&self) -> CredentialBackendKind {
        self.kind
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        self.entries.get(&key.name()).cloned().unwrap_or(Ok(None))
    }
    fn set(&self, _: &SecretKey, _: &Secret) -> Result<(), CredentialError> {
        Err(read_only())
    }
    fn delete(&self, _: &SecretKey) -> Result<(), CredentialError> {
        Err(read_only())
    }
}

fn read_only() -> CredentialError {
    CredentialError::Access("the copy is read-only".into())
}

/// A reconnect keeps its original destination and authentication policy.
/// The store job runs on the host's credential worker, without a session borrow.
pub struct ReconnectRead {
    attempt: u64,
    generation: u64,
    profile_id: String,
    profile: Option<ServerProfile>,
    config: ConnectionConfig,
    refused: Option<Refusal>,
}

pub struct ReconnectSecrets {
    server: Option<Result<Stored, CredentialError>>,
    sasl: Option<Result<Stored, CredentialError>>,
    keys: StoredKeys,
    unbound: Vec<(SecretKey, Secret)>,
}

pub struct ReconnectCredentials {
    pub config: ConnectionConfig,
    pub missing: MissingCredentials,
    pub server_found: Option<bool>,
    pub sasl_found: Option<bool>,
    pub errors: Vec<CredentialError>,
    /// See [`unbound_secrets`].
    pub unbound: Vec<(SecretKey, Secret)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    Stale,
    SettingsChanged,
    Stopped,
}

impl ReconnectRead {
    pub fn begin(
        session: &mut Session,
        profile: Option<&ServerProfile>,
        mut config: ConnectionConfig,
        refused: Option<Refusal>,
    ) -> Result<Self, ReadError> {
        let attempt = session.lifecycle.new_attempt();
        if let Some(rejection) = refused {
            let (server, sasl) = std::mem::take(&mut session.sent_secrets);
            config.forget_secrets();
            match rejection {
                Refusal::Server { .. } => fill_secrets(&mut config, None, sasl.as_ref(), false),
                Refusal::Sasl => fill_secrets(&mut config, server.as_ref(), None, false),
            };
        }
        if profile.is_some_and(|p| p.id != session.profile_id || !matches_profile(p, &config)) {
            return Err(ReadError::SettingsChanged);
        }
        // Sleep holds an attempt that could connect without a dialog.
        if refused.is_none() {
            session.lifecycle.connect_after_read();
        }
        Ok(Self {
            attempt,
            generation: session.lifecycle.generation(),
            profile_id: session.profile_id.clone(),
            profile: profile.cloned(),
            config,
            refused,
        })
    }

    pub fn job(&self) -> impl FnOnce(&CredentialStore) -> ReconnectSecrets + use<> {
        let profile = self.profile.clone();
        let refused = self.refused;
        // A password carried over from the refused connection wins over the
        // stored one, so that one is not read.
        let server_carried = self.config.server_password.is_some();
        let sasl_carried = self
            .config
            .sasl
            .as_ref()
            .is_some_and(|credentials| !credentials.password.is_empty());
        // Checked against where this connection goes, not the profile.
        let destination = destination(&self.config);
        move |store| {
            let p = profile.as_ref();
            let (server, sasl) = p.map(|p| credential_keys(p, refused)).unwrap_or_default();
            let server = server.filter(|_| !server_carried);
            let sasl = sasl.filter(|_| !sasl_carried);
            let channel_keys: Vec<_> = p.map(|p| p.channels_to_read_keys_for()).unwrap_or_default();
            let mut keys = Vec::new();
            let server_key = server.clone();
            let sasl_key = sasl.clone();
            keys.extend(server);
            keys.extend(sasl);
            if let Some(profile) = p {
                keys.extend(
                    channel_keys
                        .iter()
                        .map(|channel| SecretKey::channel_key(&profile.id, channel)),
                );
            }
            let entries: Vec<_> = keys
                .iter()
                .cloned()
                .map(|key| (key, destination.clone()))
                .collect();
            let values = match store.get_many_for(&entries) {
                Ok(values) => values,
                Err(error) => {
                    return ReconnectSecrets {
                        server: server_key.map(|_| Err(error.clone())),
                        sasl: sasl_key.map(|_| Err(error)),
                        keys: StoredKeys {
                            keys: BTreeMap::new(),
                            complete: false,
                        },
                        unbound: Vec::new(),
                    };
                }
            };
            let mut values = values.into_iter();
            let server_count = server_key.is_some() as usize;
            let sasl_count = sasl_key.is_some() as usize;
            let server = server_key
                .as_ref()
                .map(|_| values.next().unwrap_or(Stored::Missing));
            let sasl = sasl_key
                .as_ref()
                .map(|_| values.next().unwrap_or(Stored::Missing));
            let mut stored_keys = StoredKeys {
                keys: BTreeMap::new(),
                complete: true,
            };
            let mut unbound = Vec::new();
            if let (Some(key), Some(Stored::Unbound(secret))) = (&server_key, &server) {
                unbound.push((key.clone(), secret.clone()));
            }
            if let (Some(key), Some(Stored::Unbound(secret))) = (&sasl_key, &sasl) {
                unbound.push((key.clone(), secret.clone()));
            }
            for (key, value) in keys.into_iter().skip(server_count + sasl_count).zip(values) {
                if let Stored::Found(secret) = &value
                    && cayenchat_irc_core::valid_channel_key(secret.expose())
                {
                    let channel = match &key {
                        SecretKey::ChannelKey { channel, .. } => channel.clone(),
                        _ => continue,
                    };
                    stored_keys.keys.insert(channel, secret.expose().to_owned());
                }
                if let Stored::Unbound(secret) = value {
                    unbound.push((key, secret));
                }
            }
            ReconnectSecrets {
                server: server.map(Ok),
                sasl: sasl.map(Ok),
                keys: stored_keys,
                unbound,
            }
        }
    }

    /// Never apply an old result or its saved marks to a replacement attempt.
    pub fn finish(
        mut self,
        session: &mut Session,
        current: Option<&ServerProfile>,
        result: Option<ReconnectSecrets>,
    ) -> Result<ReconnectCredentials, ReadError> {
        if self.profile_id != session.profile_id
            || self.generation != session.lifecycle.generation()
            || !session.lifecycle.attempt_wanted(self.attempt)
        {
            return Err(ReadError::Stale);
        }
        session.lifecycle.read_done();
        if current.map(|p| credential_keys(p, self.refused))
            != self
                .profile
                .as_ref()
                .map(|p| credential_keys(p, self.refused))
            || current.is_some_and(|p| p.id != self.profile_id || !matches_profile(p, &self.config))
        {
            return Err(ReadError::SettingsChanged);
        }
        let mut read = result.ok_or(ReadError::Stopped)?;
        // Reconnect can recover a key missing from the last read. Only a
        // complete refresh may remove a key from the running configuration.
        read.keys.complete = false;
        update_keys_if_valid(&mut self.config, read.keys);
        let server_refused = matches!(self.refused, Some(Refusal::Server { .. }));
        let mut errors = Vec::new();
        let mut unpack = |read: Option<Result<Stored, _>>| match read {
            Some(Ok(stored)) => Some(stored),
            Some(Err(error)) => {
                errors.push(error);
                None
            }
            None => None,
        };
        let server = unpack(read.server);
        let sasl = unpack(read.sasl);
        let server_found = server.as_ref().and_then(found_mark);
        let sasl_found = sasl.as_ref().and_then(found_mark);
        let server_held = server.as_ref().is_some_and(held_back);
        let server = server.and_then(Stored::found);
        let sasl = sasl.and_then(Stored::found).filter(|s| {
            !uses_sasl_key(&self.config) || cayenchat_irc_core::sasl_key_is_valid(s.expose())
        });
        let missing = fill_secrets(
            &mut self.config,
            server.as_ref(),
            sasl.as_ref(),
            server_refused || session.server_password_used || server_held,
        );
        Ok(ReconnectCredentials {
            config: self.config,
            missing,
            server_found,
            sasl_found,
            errors,
            unbound: read.unbound,
        })
    }
}

/// Whether the store holds the secret, for the saved mark. One that exists
/// but may not be sent says nothing: its mark stands.
fn found_mark(stored: &Stored) -> Option<bool> {
    match stored {
        Stored::Found(_) => Some(true),
        Stored::Missing => Some(false),
        Stored::Elsewhere | Stored::Unbound(_) => None,
    }
}

/// A saved secret that may not be sent: the connection needs it still.
fn held_back(stored: &Stored) -> bool {
    matches!(stored, Stored::Elsewhere | Stored::Unbound(_))
}

/// Reconcile a current read with the active mechanism. Unread fields and
/// errors leave the corresponding marks alone.
pub fn note_found(profile: &mut ServerProfile, server: Option<bool>, sasl: Option<bool>) -> bool {
    let server = server.filter(|&value| value != profile.server_password_saved());
    let sasl = sasl.filter(|&value| value != profile.sasl_secret_saved());
    if let Some(value) = server {
        profile.set_server_password_saved(value);
    }
    if let Some(value) = sasl {
        profile.set_sasl_secret_saved(value);
    }
    server.is_some() || sasl.is_some()
}

/// Outcome of storing the passwords selected in a prompt. Keep partial
/// successes even if another write failed.
#[derive(Default)]
pub struct PasswordSave {
    server: bool,
    sasl: bool,
    pub error: Option<CredentialError>,
}

/// Stores a secret typed for `typed_for` only while the saved settings
/// (`load`) still send it to the same place (D090).
///
/// Entries are named by profile ID, so another client may have moved the
/// profile since this copy was taken, and the secret would overwrite the new
/// server's and be sent there. The settings are read inside the store's write
/// lock, before and after the write ([`CredentialStore::set_if`]). There is
/// no transaction over the settings file and the store. A missing or
/// unreadable file vouches for nothing.
pub fn set_secret_for<L>(
    store: &CredentialStore,
    typed_for: &ServerProfile,
    key: &SecretKey,
    secret: &Secret,
    load: L,
) -> Result<(), CredentialError>
where
    L: Fn() -> Result<Option<Settings>, String>,
{
    store.set_for_if(key, secret, &typed_for.destination(), || {
        still_sent_to(typed_for, key, &load)
    })
}

/// Deletes a secret only while the saved settings (`load`) still send it
/// where `shown_for`, the copy the user asked from, does: after a move by
/// another client the entry holds the new server's secret (D090).
pub fn delete_secret_for<L>(
    store: &CredentialStore,
    shown_for: &ServerProfile,
    key: &SecretKey,
    load: L,
) -> Result<(), CredentialError>
where
    L: Fn() -> Result<Option<Settings>, String>,
{
    store.delete_if(key, || still_sent_to(shown_for, key, &load))
}

/// Whether the saved settings still send the secret `key` where `copy` does.
fn still_sent_to<L>(copy: &ServerProfile, key: &SecretKey, load: &L) -> bool
where
    L: Fn() -> Result<Option<Settings>, String>,
{
    let Ok(Some(saved)) = load() else {
        return false;
    };
    saved
        .profile(&copy.id)
        .is_some_and(|now| same_secret_destination(now, copy, key))
}

fn still_sent_to_all<L>(copy: &ServerProfile, entries: &[(SecretKey, Secret)], load: &L) -> bool
where
    L: Fn() -> Result<Option<Settings>, String>,
{
    let Ok(Some(saved)) = load() else {
        return false;
    };
    saved.profile(&copy.id).is_some_and(|now| {
        entries
            .iter()
            .all(|(key, _)| same_secret_destination(now, copy, key))
    })
}

/// Whether the secret named `key` is sent to the same place by `now` as by
/// `typed_for` (D090).
pub fn same_secret_destination(
    now: &ServerProfile,
    typed_for: &ServerProfile,
    key: &SecretKey,
) -> bool {
    // The manual FILEHOST credentials go to an endpoint of their own.
    let (new, old) = (&now.filehost, &typed_for.filehost);
    now.same_destination(typed_for)
        && (!matches!(
            key,
            SecretKey::FileHostBasic { .. } | SecretKey::FileHostBearer { .. }
        ) || (&new.url, new.auth, &new.username) == (&old.url, old.auth, &old.username))
}

impl PasswordSave {
    pub fn job<L>(
        profile: &ServerProfile,
        server: Option<Secret>,
        sasl: Option<Secret>,
        load: L,
    ) -> impl FnOnce(&CredentialStore) -> Self + use<L>
    where
        L: Fn() -> Result<Option<Settings>, String>,
    {
        let profile = profile.clone();
        move |store| {
            let server_key = profile.server_password_key();
            let sasl_key = profile.sasl_password_key();
            let mut error = None;
            let mut save = |key, value: Option<Secret>| {
                value.is_some_and(|secret| {
                    match set_secret_for(store, &profile, key, &secret, &load) {
                        Ok(()) => true,
                        Err(e) => {
                            error.get_or_insert(e);
                            false
                        }
                    }
                })
            };
            Self {
                server: save(&server_key, server),
                sasl: save(&sasl_key, sasl),
                error,
            }
        }
    }

    /// A prompt never writes a SASL private key, even if the user switched
    /// mechanisms before the worker finished.
    pub fn record(&self, profile: &mut ServerProfile) -> bool {
        let server = self.server && !profile.server_password_saved();
        let sasl = self.sasl && !profile.sasl_password_saved();
        if server {
            profile.set_server_password_saved(true);
        }
        if sasl {
            profile.set_sasl_password_saved(true);
        }
        server || sasl
    }
}

/// The passwords of a connection made from a saved profile.
#[derive(Default)]
pub struct SavedSecrets {
    pub server: Option<Secret>,
    pub sasl: Option<Secret>,
    /// A server password is saved, but not for this server, or not yet
    /// approved.
    pub server_held: bool,
    /// The same for the SASL password.
    pub sasl_held: bool,
}

/// All saved values a profile can use at startup, classified from one store
/// read so migration prompts and connection preparation share the same result.
pub struct SavedProfileCredentials {
    pub secrets: Result<SavedSecrets, CredentialError>,
    pub keys: StoredKeys,
    pub unbound: Vec<(SecretKey, Secret)>,
}

pub fn saved_profile_credentials(
    profile: &ServerProfile,
    store: &CredentialStore,
) -> SavedProfileCredentials {
    let (server_key, sasl_key) = credential_keys(profile, None);
    let channel_names = profile.channels_to_read_keys_for();
    let mut keys: Vec<_> = server_key
        .clone()
        .into_iter()
        .chain(sasl_key.clone())
        .collect();
    keys.extend(
        channel_names
            .iter()
            .map(|channel| SecretKey::channel_key(&profile.id, channel)),
    );
    let entries: Vec<_> = keys
        .iter()
        .cloned()
        .map(|key| (key, profile.destination()))
        .collect();
    let values = match store.get_many_for(&entries) {
        Ok(values) => values,
        Err(error) => {
            return SavedProfileCredentials {
                secrets: Err(error),
                keys: StoredKeys {
                    keys: BTreeMap::new(),
                    complete: false,
                },
                unbound: Vec::new(),
            };
        }
    };
    let mut values = values.into_iter();
    let server_stored = server_key.as_ref().and_then(|_| values.next());
    let sasl_stored = sasl_key.as_ref().and_then(|_| values.next());
    let server = server_stored.clone();
    let sasl = sasl_stored.clone();
    let server_held = server.as_ref().is_some_and(held_back);
    let sasl_held = sasl.as_ref().is_some_and(held_back);
    let server = server.and_then(Stored::found);
    let sasl = sasl.and_then(Stored::found).filter(|secret| {
        !profile.sasl_mechanism.uses_key() || cayenchat_irc_core::sasl_key_is_valid(secret.expose())
    });
    let mut stored_keys = StoredKeys {
        keys: BTreeMap::new(),
        complete: true,
    };
    let mut unbound = Vec::new();
    if let (Some(key), Some(Stored::Unbound(value))) = (&server_key, server_stored) {
        unbound.push((key.clone(), value));
    }
    if let (Some(key), Some(Stored::Unbound(value))) = (&sasl_key, sasl_stored) {
        unbound.push((key.clone(), value));
    }
    for (channel, value) in channel_names.into_iter().zip(values) {
        match value {
            Stored::Found(secret) if cayenchat_irc_core::valid_channel_key(secret.expose()) => {
                stored_keys.keys.insert(channel, secret.expose().to_owned());
            }
            Stored::Unbound(secret) => {
                unbound.push((SecretKey::channel_key(&profile.id, &channel), secret));
            }
            _ => {}
        }
    }
    SavedProfileCredentials {
        secrets: Ok(SavedSecrets {
            server,
            sasl,
            server_held,
            sasl_held,
        }),
        keys: stored_keys,
        unbound,
    }
}

/// Reads only credentials whose saved marks are set. Invalid SASL keys are
/// treated as missing and never returned to the connection builder.
pub fn saved_connection_secrets(
    profile: &ServerProfile,
    store: &CredentialStore,
) -> Result<SavedSecrets, CredentialError> {
    let (server, sasl) = credential_keys(profile, None);
    let destination = profile.destination();
    let load = |key| store.get_for(&key, &destination);
    let server = server.map(load).transpose()?;
    let sasl = sasl.map(load).transpose()?;
    let server_held = server.as_ref().is_some_and(held_back);
    let sasl_held = sasl.as_ref().is_some_and(held_back);
    let server = server.and_then(Stored::found);
    let sasl = sasl.and_then(Stored::found).filter(|secret| {
        !profile.sasl_mechanism.uses_key() || cayenchat_irc_core::sasl_key_is_valid(secret.expose())
    });
    Ok(SavedSecrets {
        server,
        sasl,
        server_held,
        sasl_held,
    })
}

/// Builds a connection configuration from a saved profile, its saved
/// credentials and its marked auto-join keys. An unreadable store is reported
/// to the host as `readable == false`; missing values remain available for a
/// credential prompt.
pub fn prepare_saved_config(
    profile: &ServerProfile,
    shared_avatar: Option<String>,
    secrets: Result<SavedSecrets, CredentialError>,
    keys: StoredKeys,
    server_needed: bool,
) -> Result<(ConnectionConfig, MissingCredentials, bool), PreparationError> {
    let readable = secrets.is_ok();
    let secrets = secrets.unwrap_or_default();
    let mut config =
        connection_config(profile, shared_avatar).map_err(PreparationError::Configuration)?;
    let missing = fill_secrets(
        &mut config,
        secrets.server.as_ref(),
        secrets.sasl.as_ref(),
        server_needed || secrets.server_held,
    );
    while_missing_sasl(&mut config, |config| {
        use_saved_channel_keys(config, keys.keys);
        config.validate()
    })
    .map_err(PreparationError::Invalid)?;
    Ok((config, missing, readable))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_saves_a_password_even_if_the_profile_now_uses_a_key() {
        use cayenchat_storage::{CredentialBackendKind, credentials::MemoryBackend};
        let store = CredentialStore::with_backend(std::sync::Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        let mut profile = ServerProfile::default();
        let mut settings = Settings::default();
        settings.servers = vec![profile.clone()];
        let load = move || Ok(Some(settings.clone()));
        let save = PasswordSave::job(&profile, None, Some(Secret::new("test-value")), load);
        profile.sasl_mechanism = SaslMechanism::EcdsaNist256pChallenge;
        let result = save(&store);
        assert!(result.error.is_none());
        assert!(result.record(&mut profile));
        assert!(profile.sasl_password_saved());
        assert!(!profile.sasl_secret_saved());
        assert!(store.holds(&profile.sasl_password_key()).unwrap());
        assert!(store.get(&profile.sasl_key_key()).unwrap().is_none());
    }

    #[test]
    fn a_secret_is_stored_only_while_the_settings_send_it_where_it_was_typed_for() {
        use cayenchat_storage::{CredentialBackendKind, credentials::MemoryBackend};
        use std::cell::Cell;
        let store = CredentialStore::with_backend(std::sync::Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        let typed_for = ServerProfile {
            host: "a.example".into(),
            ..Default::default()
        };
        let moved = ServerProfile {
            host: "b.example".into(),
            ..typed_for.clone()
        };
        let saved = |profile: &ServerProfile| {
            let mut settings = Settings::default();
            settings.servers = vec![profile.clone()];
            Ok(Some(settings))
        };
        let key = typed_for.server_password_key();
        let new = Secret::new("for-a");
        let refused = Err(CredentialError::DestinationChanged);
        let stored = || {
            store
                .binding(&key)
                .unwrap()
                .map(|bound| bound.value)
                .or_else(|| store.get(&key).unwrap())
                .map(|secret| secret.expose().to_owned())
        };

        // Moved before the write: the new server's entry stays.
        store.set(&key, &Secret::new("for-b")).unwrap();
        let write = set_secret_for(&store, &typed_for, &key, &new, || saved(&moved));
        assert_eq!(write, refused);
        assert_eq!(stored().as_deref(), Some("for-b"));
        assert_eq!(store.write_failures(), 1);
        for load in [Ok(None), Err("unreadable".to_owned())] {
            let write = set_secret_for(&store, &typed_for, &key, &new, || load.clone());
            assert_eq!(write, refused);
            assert_eq!(stored().as_deref(), Some("for-b"));
        }
        // Moved while the store was writing: nothing is left to send.
        let reads = Cell::new(0);
        let failures = store.write_failures();
        let write = set_secret_for(&store, &typed_for, &key, &new, || {
            reads.set(reads.get() + 1);
            saved(if reads.get() == 1 { &typed_for } else { &moved })
        });
        assert_eq!(write, refused);
        // The entry of an earlier version is not removed by a write that
        // was taken back.
        assert!(store.binding(&key).unwrap().is_none());
        assert_eq!(stored().as_deref(), Some("for-b"));
        assert_eq!(store.write_failures(), failures + 1);

        set_secret_for(&store, &typed_for, &key, &new, || saved(&typed_for)).unwrap();
        assert_eq!(stored().as_deref(), Some("for-a"));

        // The manual FILEHOST endpoint matters to its own credentials only.
        let mut endpoint = typed_for.clone();
        endpoint.filehost.url = "https://b.example/upload".into();
        set_secret_for(&store, &typed_for, &key, &new, || saved(&endpoint)).unwrap();
        for key in [
            typed_for.filehost_basic_key(),
            typed_for.filehost_bearer_key(),
        ] {
            let write = set_secret_for(&store, &typed_for, &key, &new, || saved(&endpoint));
            assert_eq!(write, refused);
            assert!(store.get(&key).unwrap().is_none());
        }
    }

    #[test]
    fn a_secret_is_deleted_only_while_the_settings_send_it_where_it_was_shown_for() {
        use cayenchat_storage::{CredentialBackendKind, credentials::MemoryBackend};
        let store = CredentialStore::with_backend(std::sync::Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        let shown_for = ServerProfile {
            host: "a.example".into(),
            ..Default::default()
        };
        let mut moved = Settings::default();
        moved.servers = vec![ServerProfile {
            host: "b.example".into(),
            ..shown_for.clone()
        }];
        let mut unmoved = Settings::default();
        unmoved.servers = vec![shown_for.clone()];
        let key = shown_for.sasl_key_key();
        store.set(&key, &Secret::new("for-b")).unwrap();

        for load in [Ok(Some(moved)), Ok(None), Err("unreadable".to_owned())] {
            let delete = delete_secret_for(&store, &shown_for, &key, || load.clone());
            assert_eq!(delete, Err(CredentialError::DestinationChanged));
            assert!(store.get(&key).unwrap().is_some());
        }
        delete_secret_for(&store, &shown_for, &key, || Ok(Some(unmoved.clone()))).unwrap();
        assert!(store.get(&key).unwrap().is_none());

        // A moved manual FILEHOST endpoint keeps its own credentials.
        let mut endpoint = unmoved.clone();
        endpoint.servers[0].filehost.url = "https://b.example/upload".into();
        let key = shown_for.filehost_bearer_key();
        store.set(&key, &Secret::new("for-b")).unwrap();
        let delete = delete_secret_for(&store, &shown_for, &key, || Ok(Some(endpoint.clone())));
        assert_eq!(delete, Err(CredentialError::DestinationChanged));
        assert!(store.get(&key).unwrap().is_some());
    }

    #[test]
    fn a_refused_write_does_not_delete_what_another_program_stores_meanwhile() {
        use cayenchat_storage::credentials::LocalFileBackend;
        use std::cell::Cell;
        use std::sync::mpsc;
        use std::time::Duration;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("credentials.json");
        let open = || {
            CredentialStore::with_backend(std::sync::Arc::new(LocalFileBackend::new(path.clone())))
        };
        let (ours, theirs) = (open(), open());
        let typed_for = ServerProfile {
            host: "a.example".into(),
            ..Default::default()
        };
        let key = typed_for.server_password_key();
        let (done, finished) = mpsc::channel();
        let other = Cell::new(None);
        let reads = Cell::new(0);
        // After our write the other program has moved the server and saves
        // the new server's password before we take ours back.
        let write = set_secret_for(&ours, &typed_for, &key, &Secret::new("for-a"), || {
            reads.set(reads.get() + 1);
            let mut profile = typed_for.clone();
            if reads.get() > 1 {
                profile.host = "b.example".into();
                let (theirs, key, done) = (theirs.clone(), key.clone(), done.clone());
                let (started, starting) = mpsc::channel();
                other.set(Some(std::thread::spawn(move || {
                    started.send(()).unwrap();
                    theirs.set(&key, &Secret::new("for-b")).unwrap();
                    let _ = done.send(());
                })));
                // It has to wait until we are done.
                starting.recv().unwrap();
                assert!(finished.recv_timeout(Duration::from_millis(200)).is_err());
            }
            let mut settings = Settings::default();
            settings.servers = vec![profile];
            Ok(Some(settings))
        });
        assert_eq!(write, Err(CredentialError::DestinationChanged));
        other.take().unwrap().join().unwrap();
        assert_eq!(ours.get(&key).unwrap().unwrap().expose(), "for-b");
    }

    /// Another program that, just before this one reads `on`, has moved the
    /// server and saved the secret of the new one.
    struct OtherClient {
        inner: std::sync::Arc<cayenchat_storage::credentials::MemoryBackend>,
        on: SecretKey,
    }

    impl CredentialBackend for OtherClient {
        fn kind(&self) -> CredentialBackendKind {
            self.inner.kind()
        }

        fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
            if *key == self.on.bound() {
                CredentialStore::with_backend(self.inner.clone()).set_for(
                    &self.on,
                    &Secret::new("for-b"),
                    &Destination::new("b.example", true, true),
                )?;
            }
            self.inner.get(key)
        }

        fn set(&self, key: &SecretKey, secret: &Secret) -> Result<(), CredentialError> {
            self.inner.set(key, secret)
        }

        fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
            self.inner.delete(key)
        }
    }

    /// #1870: the settings were read before the other program's change, so
    /// only what is stored with the secret can tell.
    #[test]
    fn a_secret_saved_for_a_new_server_during_a_read_is_not_sent_to_the_old_one() {
        let plain = ServerProfile {
            id: "test".into(),
            host: "a.example".into(),
            nickname: "me".into(),
            username: "me".into(),
            use_tls: true,
            channels: "#a".into(),
            ..Default::default()
        };
        let mut server = plain.clone();
        server.server_saved = true;
        let mut sasl = plain.clone();
        sasl.sasl_enabled = true;
        sasl.sasl_username = "account".into();
        sasl.sasl_saved = true;
        let mut channel = plain.clone();
        channel.note_channel_key("#a", true);
        let cases = [
            (server.server_password_key(), server),
            (sasl.sasl_password_key(), sasl),
            (SecretKey::channel_key("test", "#a"), channel),
        ];
        for (key, profile) in cases {
            let open = || {
                let inner =
                    std::sync::Arc::new(cayenchat_storage::credentials::MemoryBackend::new(
                        CredentialBackendKind::System,
                    ));
                CredentialStore::with_backend(inner.clone())
                    .set_for(&key, &Secret::new("for-a"), &profile.destination())
                    .unwrap();
                CredentialStore::with_backend(std::sync::Arc::new(OtherClient {
                    inner,
                    on: key.clone(),
                }))
            };
            let store = open();
            let (startup, ..) = prepare_saved_config(
                &profile,
                None,
                saved_connection_secrets(&profile, &store),
                stored_channel_keys(&profile, &store),
                false,
            )
            .unwrap();
            assert_eq!(startup.server_password, None, "{key:?}");
            assert!(startup.channel_keys.is_empty(), "{key:?}");
            assert!(
                startup
                    .sasl
                    .as_ref()
                    .is_none_or(|sasl| sasl.password.is_empty()),
                "{key:?}"
            );

            let store = open();
            let mut session = Session::new(profile.id.clone());
            let config = connection_config(&profile, None).unwrap();
            let request = ReconnectRead::begin(&mut session, Some(&profile), config, None).unwrap();
            let read = request.job()(&store);
            let ready = request
                .finish(&mut session, Some(&profile), Some(read))
                .unwrap();
            assert_eq!(ready.config.server_password, None, "{key:?}");
            assert!(ready.config.channel_keys.is_empty(), "{key:?}");
            assert!(
                ready
                    .config
                    .sasl
                    .as_ref()
                    .is_none_or(|sasl| sasl.password.is_empty()),
                "{key:?}"
            );
        }
    }

    #[test]
    fn reconnect_ignores_a_replaced_attempt_and_a_changed_destination() {
        let mut profile = ServerProfile {
            host: "irc.example".into(),
            username: "me".into(),
            server_saved: true,
            ..Default::default()
        };
        let config = connection_config(&profile, None).unwrap();
        let mut session = Session::new(profile.id.clone());
        let old = ReconnectRead::begin(&mut session, Some(&profile), config.clone(), None).unwrap();
        let current = ReconnectRead::begin(&mut session, Some(&profile), config, None).unwrap();
        let read = || {
            Some(ReconnectSecrets {
                server: Some(Ok(Stored::Found(Secret::new("test-value")))),
                sasl: None,
                keys: StoredKeys::default(),
                unbound: Vec::new(),
            })
        };
        assert!(matches!(
            old.finish(&mut session, Some(&profile), read()),
            Err(ReadError::Stale)
        ));
        profile.host = "elsewhere.example".into();
        assert!(matches!(
            current.finish(&mut session, Some(&profile), read()),
            Err(ReadError::SettingsChanged)
        ));
        assert_eq!(
            session.prepare_for_sleep(),
            cayenchat_app::lifecycle::Sleep::NoConnection
        );
    }

    #[test]
    fn a_new_generation_or_changed_saved_mark_invalidates_even_a_stopped_read() {
        let mut profile = ServerProfile {
            host: "irc.example".into(),
            username: "me".into(),
            server_saved: true,
            ..Default::default()
        };
        let config = connection_config(&profile, None).unwrap();
        let mut session = Session::new(profile.id.clone());
        let old = ReconnectRead::begin(&mut session, Some(&profile), config.clone(), None).unwrap();
        session.lifecycle.connecting();
        assert!(matches!(
            old.finish(&mut session, Some(&profile), None),
            Err(ReadError::Stale)
        ));
        let current = ReconnectRead::begin(&mut session, Some(&profile), config, None).unwrap();
        profile.set_server_password_saved(false);
        assert!(matches!(
            current.finish(&mut session, Some(&profile), None),
            Err(ReadError::SettingsChanged)
        ));
    }

    #[test]
    fn rejection_discards_only_the_refused_password_and_skips_its_saved_mark() {
        use cayenchat_storage::{CredentialBackendKind, credentials::MemoryBackend};
        let profile = ServerProfile {
            host: "irc.example".into(),
            username: "me".into(),
            sasl_enabled: true,
            sasl_username: "account".into(),
            server_saved: true,
            ..Default::default()
        };
        let store = CredentialStore::with_backend(std::sync::Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        store
            .set(&profile.server_password_key(), &Secret::new("rejected"))
            .unwrap();
        let mut session = Session::new(profile.id.clone());
        session.sent_secrets = (None, Some(Secret::new("unsaved")));
        let request = ReconnectRead::begin(
            &mut session,
            Some(&profile),
            connection_config(&profile, None).unwrap(),
            Some(Refusal::Server { sent: true }),
        )
        .unwrap();
        let result = request.job()(&store);
        assert!(result.server.is_none());
        let ready = request
            .finish(&mut session, Some(&profile), Some(result))
            .unwrap();
        assert!(ready.missing.server && !ready.missing.sasl);
        assert!(ready.server_found.is_none() && ready.sasl_found.is_none());
        assert!(ready.config.server_password.is_none());
        assert!(ready.config.sasl.is_some_and(|s| s.password == "unsaved"));
        assert!(session.sent_secrets.1.is_none());
    }

    #[test]
    fn old_secrets_require_the_same_destination_policy_and_sasl_identity() {
        let profile = ServerProfile {
            host: "irc.example".into(),
            username: "me".into(),
            nickname: "me".into(),
            sasl_enabled: true,
            sasl_username: "user".into(),
            ..Default::default()
        };
        let mut opened = connection_config(&profile, None).unwrap();
        opened.server_password = Some("server".into());
        opened.sasl.as_mut().unwrap().password = "account".into();
        let same = rebuild_config(&profile, &opened, None).unwrap();
        assert!(same.server_password.is_some());
        assert!(!same.sasl.unwrap().password.is_empty());
        for changed in [
            ServerProfile {
                host: "other.example".into(),
                ..profile.clone()
            },
            ServerProfile {
                verify_tls_certificates: !profile.verify_tls_certificates,
                ..profile.clone()
            },
            ServerProfile {
                allow_plaintext_pass: !profile.allow_plaintext_pass,
                ..profile.clone()
            },
            ServerProfile {
                sasl_username: "another".into(),
                ..profile
            },
        ] {
            let next = rebuild_config(&changed, &opened, None).unwrap();
            assert!(next.server_password.is_none());
            assert!(next.sasl.unwrap().password.is_empty());
        }
    }

    #[test]
    fn saved_profile_preparation_applies_credentials_and_reports_missing_values() {
        let profile = ServerProfile {
            id: "saved".into(),
            host: "irc.example".into(),
            use_tls: true,
            nickname: "me".into(),
            username: "me".into(),
            sasl_enabled: true,
            sasl_username: "account".into(),
            server_saved: true,
            sasl_saved: true,
            ..ServerProfile::default()
        };

        let (config, missing, readable) = prepare_saved_config(
            &profile,
            None,
            Ok(SavedSecrets {
                server: Some(Secret::new("server-secret")),
                sasl: Some(Secret::new("sasl-secret")),
                ..Default::default()
            }),
            StoredKeys::default(),
            false,
        )
        .unwrap();

        assert!(readable);
        assert!(!missing.any());
        assert_eq!(config.server_password.as_deref(), Some("server-secret"));
        assert_eq!(
            config.sasl.as_ref().map(|sasl| sasl.password.as_str()),
            Some("sasl-secret")
        );
    }

    #[test]
    fn missing_saved_sasl_secret_is_reported_without_invalidating_the_config() {
        let profile = ServerProfile {
            host: "irc.example".into(),
            use_tls: true,
            nickname: "me".into(),
            username: "me".into(),
            sasl_enabled: true,
            sasl_username: "account".into(),
            ..ServerProfile::default()
        };

        let (config, missing, readable) = prepare_saved_config(
            &profile,
            None,
            Ok(SavedSecrets::default()),
            StoredKeys::default(),
            false,
        )
        .unwrap();

        assert!(readable);
        assert!(missing.sasl);
        assert!(config.sasl.is_some_and(|sasl| sasl.password.is_empty()));
    }
}
