// SPDX-License-Identifier: MPL-2.0
//! GPUI-free IRC connection configuration and credential handling.

use crate::{Session, session::Refusal};
use std::collections::BTreeMap;

use cayenchat_irc_core::{
    ChannelEncoding, CharRefMode, Connection, ConnectionConfig, Events, Ircv3Options,
    SaslCredentials,
};
use cayenchat_storage::{
    CredentialBackendKind, CredentialError, CredentialStore, SaslMechanism, Secret, SecretKey,
    ServerProfile, Settings, credentials::CredentialBackend,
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

/// Reads only the keys marked for auto-join in `profile`.
pub fn stored_channel_keys(profile: &ServerProfile, store: &CredentialStore) -> StoredKeys {
    let mut stored = StoredKeys {
        keys: BTreeMap::new(),
        complete: true,
    };
    for channel in profile.channels_to_read_keys_for() {
        match store.get(&SecretKey::channel_key(&profile.id, &channel)) {
            Ok(Some(key)) if cayenchat_irc_core::valid_channel_key(key.expose()) => {
                stored.keys.insert(channel, key.expose().to_owned());
            }
            Ok(_) => {}
            Err(_) => stored.complete = false,
        }
    }
    stored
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
    server: Option<Result<Option<Secret>, CredentialError>>,
    sasl: Option<Result<Option<Secret>, CredentialError>>,
    keys: StoredKeys,
    destination_changed: bool,
}

pub struct ReconnectCredentials {
    pub config: ConnectionConfig,
    pub missing: MissingCredentials,
    pub server_found: Option<bool>,
    pub sasl_found: Option<bool>,
    pub errors: Vec<CredentialError>,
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

    /// `load` reads the saved settings, around the read of the store (see
    /// [`read_between`]).
    pub fn job<L>(&self, load: L) -> impl FnOnce(&CredentialStore) -> ReconnectSecrets + use<L>
    where
        L: Fn() -> Result<Option<Settings>, String>,
    {
        let profile = self.profile.clone();
        let profile_id = self.profile_id.clone();
        let config = self.config.clone();
        let refused = self.refused;
        // A password carried over from the refused connection wins over the
        // stored one, so that one is not read.
        let server_carried = self.config.server_password.is_some();
        let sasl_carried = self
            .config
            .sasl
            .as_ref()
            .is_some_and(|credentials| !credentials.password.is_empty());
        move |store| {
            let p = profile.as_ref();
            let (server, sasl) = p.map(|p| credential_keys(p, refused)).unwrap_or_default();
            let server = server.filter(|_| !server_carried);
            let sasl = sasl.filter(|_| !sasl_carried);
            let ((server, sasl, keys), moved) =
                read_between(&[(&profile_id, &config)], store, load, || {
                    (
                        server.map(|key| store.get(&key)),
                        sasl.map(|key| store.get(&key)),
                        p.map(|p| stored_channel_keys(p, store)).unwrap_or_default(),
                    )
                });
            let read = [&server, &sasl]
                .into_iter()
                .any(|secret| matches!(secret, Some(Ok(Some(_)))))
                || !keys.keys.is_empty();
            ReconnectSecrets {
                destination_changed: read && !moved.is_empty(),
                server,
                sasl,
                keys,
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
        if read.destination_changed {
            return Err(ReadError::SettingsChanged);
        }
        // Reconnect can recover a key missing from the last read. Only a
        // complete refresh may remove a key from the running configuration.
        read.keys.complete = false;
        update_keys_if_valid(&mut self.config, read.keys);
        let server_refused = matches!(self.refused, Some(Refusal::Server { .. }));
        let mut errors = Vec::new();
        let mut unpack = |read: Option<Result<Option<Secret>, _>>| match read {
            Some(Ok(secret)) => (Some(secret.is_some()), secret),
            Some(Err(error)) => {
                errors.push(error);
                (None, None)
            }
            None => (None, None),
        };
        let (server_found, server) = unpack(read.server);
        let (sasl_found, sasl) = unpack(read.sasl);
        let sasl = sasl.filter(|s| {
            !uses_sasl_key(&self.config) || cayenchat_irc_core::sasl_key_is_valid(s.expose())
        });
        let missing = fill_secrets(
            &mut self.config,
            server.as_ref(),
            sasl.as_ref(),
            server_refused || session.server_password_used,
        );
        Ok(ReconnectCredentials {
            config: self.config,
            missing,
            server_found,
            sasl_found,
            errors,
        })
    }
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

impl PasswordSave {
    pub fn job(
        profile: &ServerProfile,
        server: Option<Secret>,
        sasl: Option<Secret>,
    ) -> impl FnOnce(&CredentialStore) -> Self + use<> {
        let server_key = profile.server_password_key();
        let sasl_key = profile.sasl_password_key();
        move |store| {
            let mut error = None;
            let mut save = |key, value: Option<Secret>| {
                value.is_some_and(|secret| match store.set(key, &secret) {
                    Ok(()) => true,
                    Err(e) => {
                        error.get_or_insert(e);
                        false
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

/// Reads only credentials whose saved marks are set. Invalid SASL keys are
/// treated as missing and never returned to the connection builder.
pub fn saved_connection_secrets(
    profile: &ServerProfile,
    store: &CredentialStore,
) -> Result<(Option<Secret>, Option<Secret>), CredentialError> {
    let (server, sasl) = credential_keys(profile, None);
    let load = |key| store.get(&key);
    let server = server.map(load).transpose()?.flatten();
    let sasl = sasl.map(load).transpose()?.flatten();
    let sasl = sasl.filter(|secret| {
        !profile.sasl_mechanism.uses_key() || cayenchat_irc_core::sasl_key_is_valid(secret.expose())
    });
    Ok((server, sasl))
}

/// The [`DestinationMark`](cayenchat_storage::DestinationMark) of a saved
/// profile that still sends its secrets where `config` goes, under the same
/// authentication and transport policy.
fn saved_mark(profile_id: &str, config: &ConnectionConfig, saved: &Settings) -> Option<u64> {
    let mut now = saved.profile(profile_id)?.clone();
    // Without TLS there is no certificate to check, and a saved file always
    // holds the default.
    if !config.use_tls {
        now.verify_tls_certificates = config.verify_tls_certificates;
    }
    matches_profile(&now, config).then_some(now.destination_mark.0)
}

/// Runs `read` on the credential store between two reads of the saved
/// settings (`load`). Returns what it read and, of `destinations` (profile ID
/// and the configuration its secrets would go with), the IDs whose secrets
/// must not be sent.
///
/// The settings file and the credential store share no transaction, and
/// entries are named by profile ID, so another client may have moved a
/// profile and saved the new server's secrets while this one holds an older
/// copy of it. A new destination is saved before its secrets (D090), with a
/// new mark: a secret can be for another destination only if the file did not
/// name this one, or changed its mark, around the read. A missing or
/// unreadable file vouches for nothing. What the store kept from an earlier
/// read is let go first, so that `read` gets what is stored within that span.
pub fn read_between<T>(
    destinations: &[(&str, &ConnectionConfig)],
    store: &CredentialStore,
    load: impl Fn() -> Result<Option<Settings>, String>,
    read: impl FnOnce() -> T,
) -> (T, Vec<String>) {
    let before = load();
    store.forget_reads();
    let value = read();
    let after = load();
    let moved = destinations
        .iter()
        .filter(|(id, config)| {
            let mark = |saved: &Result<Option<Settings>, String>| {
                saved_mark(id, config, saved.as_ref().ok()?.as_ref()?)
            };
            let first = mark(&before);
            first.is_none() || first != mark(&after)
        })
        .map(|(id, _)| (*id).to_owned())
        .collect();
    (value, moved)
}

/// What the store holds for a connection made from a profile.
pub struct SavedCredentials {
    pub secrets: Result<(Option<Secret>, Option<Secret>), CredentialError>,
    pub keys: StoredKeys,
}

/// [`saved_connection_secrets`] and [`stored_channel_keys`] of `profile`.
/// `None` when something was read that [`read_between`] does not let a
/// connection made from this copy of the profile send.
pub fn read_saved_credentials(
    profile: &ServerProfile,
    store: &CredentialStore,
    load: impl Fn() -> Result<Option<Settings>, String>,
) -> Option<SavedCredentials> {
    let (credentials, moved) = read_for_profile(profile, store, load, || SavedCredentials {
        secrets: saved_connection_secrets(profile, store),
        keys: stored_channel_keys(profile, store),
    });
    let read = matches!(&credentials.secrets, Ok((server, sasl)) if server.is_some() || sasl.is_some())
        || !credentials.keys.keys.is_empty();
    (!read || !moved).then_some(credentials)
}

/// [`stored_channel_keys`] under the same rule as [`read_saved_credentials`];
/// held back keys make an incomplete read, which removes nothing.
pub fn read_saved_channel_keys(
    profile: &ServerProfile,
    store: &CredentialStore,
    load: impl Fn() -> Result<Option<Settings>, String>,
) -> StoredKeys {
    let (keys, moved) =
        read_for_profile(profile, store, load, || stored_channel_keys(profile, store));
    if moved && !keys.keys.is_empty() {
        return StoredKeys::default();
    }
    keys
}

/// [`read_between`] for the connection made from `profile`.
fn read_for_profile<T>(
    profile: &ServerProfile,
    store: &CredentialStore,
    load: impl Fn() -> Result<Option<Settings>, String>,
    read: impl FnOnce() -> T,
) -> (T, bool) {
    // A profile that makes no configuration makes no connection either.
    let config = connection_config(profile, None).ok();
    let destinations: Vec<_> = config
        .iter()
        .map(|config| (profile.id.as_str(), config))
        .collect();
    let (value, moved) = read_between(&destinations, store, load, read);
    (value, !moved.is_empty())
}

/// Builds a connection configuration from a saved profile, its saved
/// credentials and its marked auto-join keys. An unreadable store is reported
/// to the host as `readable == false`; missing values remain available for a
/// credential prompt.
pub fn prepare_saved_config(
    profile: &ServerProfile,
    shared_avatar: Option<String>,
    secrets: Result<(Option<Secret>, Option<Secret>), CredentialError>,
    keys: StoredKeys,
    server_needed: bool,
) -> Result<(ConnectionConfig, MissingCredentials, bool), PreparationError> {
    let readable = secrets.is_ok();
    let (server, sasl) = secrets.unwrap_or_default();
    let mut config =
        connection_config(profile, shared_avatar).map_err(PreparationError::Configuration)?;
    let missing = fill_secrets(&mut config, server.as_ref(), sasl.as_ref(), server_needed);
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
        let save = PasswordSave::job(&profile, None, Some(Secret::new("test-value")));
        profile.sasl_mechanism = SaslMechanism::EcdsaNist256pChallenge;
        let result = save(&store);
        assert!(result.error.is_none());
        assert!(result.record(&mut profile));
        assert!(profile.sasl_password_saved());
        assert!(!profile.sasl_secret_saved());
        assert!(store.get(&profile.sasl_password_key()).unwrap().is_some());
        assert!(store.get(&profile.sasl_key_key()).unwrap().is_none());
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
                server: Some(Ok(Some(Secret::new("test-value")))),
                sasl: None,
                keys: StoredKeys::default(),
                destination_changed: false,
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
        let result = request.job(|| Ok(Some(Settings::default())))(&store);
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
    fn secrets_are_not_read_out_for_a_destination_the_settings_no_longer_name() {
        use cayenchat_storage::{CredentialBackendKind, credentials::MemoryBackend};
        let mut profile = ServerProfile {
            host: "irc.example".into(),
            username: "me".into(),
            use_tls: true,
            server_saved: true,
            channels: "#a".into(),
            ..Default::default()
        };
        profile.note_channel_key("#a", true);
        profile.keyed_channels = Some(vec!["#a".into()]);
        let store = CredentialStore::with_backend(std::sync::Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        let saved = |profile: ServerProfile| {
            move || {
                let mut settings = Settings::default();
                settings.servers = vec![profile.clone()];
                Ok(Some(settings))
            }
        };
        let moved = ServerProfile {
            host: "elsewhere.example".into(),
            ..profile.clone()
        };
        // Nothing read, nothing to hold back.
        assert!(read_saved_credentials(&profile, &store, saved(moved.clone())).is_some());

        for key in [
            profile.server_password_key(),
            SecretKey::channel_key(&profile.id, "#a"),
        ] {
            store.set(&key, &Secret::new("test-value")).unwrap();
            assert!(read_saved_credentials(&profile, &store, saved(profile.clone())).is_some());
            for changed in [
                moved.clone(),
                ServerProfile {
                    port: profile.port.wrapping_add(1),
                    ..profile.clone()
                },
                ServerProfile {
                    verify_tls_certificates: !profile.verify_tls_certificates,
                    ..profile.clone()
                },
                ServerProfile {
                    id: "another".into(),
                    ..profile.clone()
                },
            ] {
                assert!(read_saved_credentials(&profile, &store, saved(changed)).is_none());
            }
            assert!(
                read_saved_credentials(&profile, &store, || Err("unreadable".into())).is_none()
            );

            let mut session = Session::new(profile.id.clone());
            let config = connection_config(&profile, None).unwrap();
            let request = ReconnectRead::begin(&mut session, Some(&profile), config, None).unwrap();
            let result = request.job(saved(moved.clone()))(&store);
            assert!(matches!(
                request.finish(&mut session, Some(&profile), Some(result)),
                Err(ReadError::SettingsChanged)
            ));
            store.delete(&key).unwrap();
        }
    }

    /// What another client does to the settings file while the store is read.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Meanwhile {
        /// Moves the profile, saves the new server's secret, which is what is
        /// read, then deletes it and moves the profile back.
        MovedAndBack,
        /// The file is gone.
        Removed,
    }

    struct OtherClient {
        inner: cayenchat_storage::credentials::MemoryBackend,
        path: std::path::PathBuf,
        on: SecretKey,
        meanwhile: Meanwhile,
    }

    impl CredentialBackend for OtherClient {
        fn kind(&self) -> CredentialBackendKind {
            self.inner.kind()
        }

        fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
            if *key != self.on {
                return self.inner.get(key);
            }
            if self.meanwhile == Meanwhile::Removed {
                let value = self.inner.get(key);
                std::fs::remove_file(&self.path).unwrap();
                return value;
            }
            let original = cayenchat_storage::load_from(&self.path).unwrap().unwrap();
            let mut moved = original.clone();
            moved.servers[0].host = "moved.example".into();
            cayenchat_storage::save_to(&self.path, &moved).unwrap();
            self.inner.set(key, &Secret::new("for-b")).unwrap();
            let value = self.inner.get(key);
            self.inner.delete(key).unwrap();
            // The copy from before the move, as a client that held it saves it.
            cayenchat_storage::save_to(&self.path, &original).unwrap();
            value
        }

        fn set(&self, key: &SecretKey, secret: &Secret) -> Result<(), CredentialError> {
            self.inner.set(key, secret)
        }

        fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
            self.inner.delete(key)
        }
    }

    #[test]
    fn a_change_that_is_undone_or_a_removed_file_during_the_read_sends_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let load = || cayenchat_storage::load_from(&path);
        let plain = ServerProfile {
            id: "test".into(),
            host: "irc.example".into(),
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
            for meanwhile in [Meanwhile::MovedAndBack, Meanwhile::Removed] {
                let save = || {
                    let mut settings = Settings::default();
                    settings.servers = vec![profile.clone()];
                    cayenchat_storage::save_to(&path, &settings).unwrap();
                };
                let backend = OtherClient {
                    inner: cayenchat_storage::credentials::MemoryBackend::new(
                        CredentialBackendKind::System,
                    ),
                    path: path.clone(),
                    on: key.clone(),
                    meanwhile,
                };
                backend.set(&key, &Secret::new("for-a")).unwrap();
                let store = CredentialStore::with_backend(std::sync::Arc::new(backend));

                save();
                assert!(
                    read_saved_credentials(&profile, &store, load).is_none(),
                    "{key:?} {meanwhile:?}"
                );

                save();
                store.set(&key, &Secret::new("for-a")).unwrap();
                let mut session = Session::new(profile.id.clone());
                let config = connection_config(&profile, None).unwrap();
                let request =
                    ReconnectRead::begin(&mut session, Some(&profile), config, None).unwrap();
                let result = request.job(load)(&store);
                assert!(
                    matches!(
                        request.finish(&mut session, Some(&profile), Some(result)),
                        Err(ReadError::SettingsChanged)
                    ),
                    "{key:?} {meanwhile:?}"
                );
            }
        }
    }

    /// The operating system's store, which the backends of two programs share.
    #[derive(Default)]
    struct SharedEntries(std::sync::Mutex<BTreeMap<String, String>>);

    impl cayenchat_storage::credentials::EntryStore for SharedEntries {
        fn read(&self, name: &str) -> Result<Option<String>, CredentialError> {
            Ok(self.0.lock().unwrap().get(name).cloned())
        }

        fn write(&self, name: &str, value: &str) -> Result<(), CredentialError> {
            self.0.lock().unwrap().insert(name.into(), value.into());
            Ok(())
        }

        fn remove(&self, name: &str) -> Result<(), CredentialError> {
            self.0.lock().unwrap().remove(name);
            Ok(())
        }
    }

    /// What a backend kept from an earlier read may be for where the profile
    /// pointed then.
    #[test]
    fn a_secret_cached_while_a_server_was_moved_is_not_sent_to_the_old_one() {
        use cayenchat_storage::credentials::{EntryBackend, VaultBackend};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let load = || cayenchat_storage::load_from(&path);
        let profile = |id: &str| ServerProfile {
            id: id.into(),
            host: "irc.example".into(),
            username: "me".into(),
            use_tls: true,
            server_saved: true,
            ..Default::default()
        };
        let mut original = Settings::default();
        original.servers = vec![profile("first"), profile("second")];
        let (first, second) = (&original.servers[0], &original.servers[1]);
        let mut moved = original.clone();
        moved.servers[1].host = "moved.example".into();
        let key = second.server_password_key();
        let password = |profile: &ServerProfile, store: &CredentialStore| {
            read_saved_credentials(profile, store, load).map(|read| {
                let (server, _) = read.secrets.unwrap();
                server.unwrap().expose().to_owned()
            })
        };

        for vault in [false, true] {
            let entries = std::sync::Arc::new(SharedEntries::default());
            let open = || {
                CredentialStore::with_backend(if vault {
                    let lock = directory.path().join("credentials.lock");
                    std::sync::Arc::new(VaultBackend::new(entries.clone()).with_lock_file(lock))
                        as std::sync::Arc<dyn CredentialBackend>
                } else {
                    std::sync::Arc::new(EntryBackend::new(entries.clone()))
                })
            };
            let (client, other) = (open(), open());
            let save = |settings: &Settings, value: &str| {
                other.delete(&key).unwrap();
                cayenchat_storage::save_to(&path, settings).unwrap();
                other.set(&key, &Secret::new(value)).unwrap();
            };
            other
                .set(&first.server_password_key(), &Secret::new("for-first"))
                .unwrap();

            // Read while the second server is moved, then retried after it is
            // moved back.
            save(&moved, "for-b");
            assert_eq!(password(second, &client), None, "vault: {vault}");
            save(&original, "for-a");
            assert_eq!(password(second, &client).as_deref(), Some("for-a"));

            // Loaded with another profile's secret before its own read.
            save(&moved, "for-b");
            assert_eq!(password(first, &client).as_deref(), Some("for-first"));
            client.get(&key).unwrap();
            save(&original, "for-a");
            assert_eq!(password(second, &client).as_deref(), Some("for-a"));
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
            Ok((
                Some(Secret::new("server-secret")),
                Some(Secret::new("sasl-secret")),
            )),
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
            Ok((None, None)),
            StoredKeys::default(),
            false,
        )
        .unwrap();

        assert!(readable);
        assert!(missing.sasl);
        assert!(config.sasl.is_some_and(|sasl| sasl.password.is_empty()));
    }
}
