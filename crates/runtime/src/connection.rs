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
    SecretKey, ServerProfile, Settings, Stored,
    credentials::{CredentialBackend, ReadGroup},
};

/// Saved channel keys for a profile's marked auto-join channels.
#[derive(Default)]
pub struct StoredKeys {
    pub keys: BTreeMap<String, String>,
    /// Channels whose key could not be read, which is not the same as having
    /// none, or one that may not be sent.
    pub unread: Vec<String>,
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

/// Reads only the keys marked for auto-join in `profile`. A key saved for
/// another server, or not yet approved, is left out (D090).
pub fn stored_channel_keys(profile: &ServerProfile, store: &CredentialStore) -> StoredKeys {
    read_secrets(Some(profile), None, None, &profile.destination(), store).keys
}

/// The one grouped read of a connection's secrets: the `server` and `sasl`
/// entries asked for and the auto-join keys of `profile`, each checked
/// against `destination`.
fn read_secrets(
    profile: Option<&ServerProfile>,
    server: Option<SecretKey>,
    sasl: Option<SecretKey>,
    destination: &Destination,
    store: &CredentialStore,
) -> ReconnectSecrets {
    let id = profile.map(|p| p.id.as_str()).unwrap_or_default();
    // Each key is stored under a folded name, while a JOIN looks it up by the
    // name as the profile spells it.
    let channels = profile
        .map(|p| p.channels_to_read_keys_for())
        .unwrap_or_default();
    let entries: Vec<_> = server
        .iter()
        .chain(&sasl)
        .cloned()
        .chain(channels.iter().map(|c| SecretKey::channel_key(id, c)))
        .map(|key| (key, destination.clone()))
        .collect();
    let mut values = store.get_many_for(&entries).into_iter();
    let mut unbound = Vec::new();
    let mut note = |key: &SecretKey, read: &Result<Stored, CredentialError>| {
        if let Ok(Stored::Unbound(secret)) = read {
            unbound.push((key.clone(), secret.clone()));
        }
    };
    let mut password =
        |key: Option<SecretKey>| key.and_then(|key| values.next().inspect(|read| note(&key, read)));
    let server = password(server);
    let sasl = password(sasl);
    let mut keys = StoredKeys {
        keys: BTreeMap::new(),
        unread: Vec::new(),
    };
    for (channel, read) in channels.into_iter().zip(values) {
        note(&SecretKey::channel_key(id, &channel), &read);
        match read {
            Ok(Stored::Found(key)) if cayenchat_irc_core::valid_channel_key(key.expose()) => {
                keys.keys.insert(channel, key.expose().to_owned());
            }
            Ok(_) => {}
            Err(_) => keys.unread.push(channel),
        }
    }
    ReconnectSecrets {
        server,
        sasl,
        keys,
        unbound,
    }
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
    let connected_to = destination(&config);
    let mut connection = Connection::connect(config)?;
    configure(&connection);
    let events = connection.take_events().ok_or("No IRC event receiver")?;
    session.irc = Some(connection);
    session.connected_to = Some(connected_to);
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
    let keys = profiles.into_iter().flat_map(|profile| {
        let (server, sasl) = credential_keys(profile, None);
        let channels = profile.channels_to_read_keys_for().into_iter();
        server
            .into_iter()
            .chain(sasl)
            .chain(channels.map(|name| SecretKey::channel_key(&profile.id, &name)))
    });
    let mut entries = BTreeMap::new();
    let mut group = ReadGroup::default();
    for key in keys {
        // Copied with its destination, which the reads of the copy check. The
        // entry of an earlier version is read only when there is none.
        if key.is_host_bound() {
            let bound = key.bound();
            let read = group.read(|| store.get(&bound));
            let absent = matches!(read, Ok(None));
            entries.insert(bound.name(), read);
            if !absent {
                continue;
            }
        }
        entries.insert(key.name(), group.read(|| store.get(&key)));
    }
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
    /// Saved by an earlier version, to be approved before they are sent.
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
            // The settings may have changed where this one goes. A password is
            // handed on only if the refused connection shows it may be (D090);
            // otherwise it is read or asked for like any other.
            if may_follow(session, &config) {
                match rejection {
                    Refusal::Server { .. } => fill_secrets(&mut config, None, sasl.as_ref(), false),
                    Refusal::Sasl => fill_secrets(&mut config, server.as_ref(), None, false),
                };
            }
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
            let profile = profile.as_ref();
            let (server, sasl) = profile
                .map(|p| credential_keys(p, refused))
                .unwrap_or_default();
            read_secrets(
                profile,
                server.filter(|_| !server_carried),
                sasl.filter(|_| !sasl_carried),
                &destination,
                store,
            )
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
        let read = result.ok_or(ReadError::Stopped)?;
        // Only what this read allows is sent. The configuration came with the
        // keys of the last connection; one of those stands in for a key that
        // could not be read now only if that connection shows it may be sent
        // to this one (D090).
        let previous = std::mem::take(&mut self.config.channel_keys);
        let mut keys = read.keys.keys;
        if may_follow(session, &self.config) {
            for channel in read.keys.unread {
                if let Some(key) = previous.get(&channel) {
                    keys.insert(channel, key.clone());
                }
            }
        }
        use_saved_channel_keys(&mut self.config, keys);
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

/// Whether what the session's last connection was sent may be sent again to
/// where `config` connects.
fn may_follow(session: &Session, config: &ConnectionConfig) -> bool {
    session
        .connected_to
        .as_ref()
        .is_some_and(|connected| connected.allows(&destination(config)))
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

/// Reads only credentials whose saved marks are set. Invalid SASL keys are
/// treated as missing and never returned to the connection builder. A password
/// that cannot be read fails `secrets`; a channel key only its own key.
pub fn saved_profile_credentials(
    profile: &ServerProfile,
    store: &CredentialStore,
) -> SavedProfileCredentials {
    let (server, sasl) = credential_keys(profile, None);
    let read = read_secrets(Some(profile), server, sasl, &profile.destination(), store);
    let secrets = read.server.transpose().and_then(|server| {
        let sasl = read.sasl.transpose()?;
        Ok(SavedSecrets {
            server_held: server.as_ref().is_some_and(held_back),
            sasl_held: sasl.as_ref().is_some_and(held_back),
            server: server.and_then(Stored::found),
            sasl: sasl.and_then(Stored::found).filter(|secret| {
                !profile.sasl_mechanism.uses_key()
                    || cayenchat_irc_core::sasl_key_is_valid(secret.expose())
            }),
        })
    });
    SavedProfileCredentials {
        secrets,
        keys: read.keys,
        unbound: read.unbound,
    }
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
            let saved = saved_profile_credentials(&profile, &store);
            let (startup, ..) =
                prepare_saved_config(&profile, None, saved.secrets, saved.keys, false).unwrap();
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

    /// A key is stored under a folded name; a JOIN looks it up by the name
    /// the profile spells, at startup and on reconnect alike.
    #[test]
    fn startup_and_reconnect_read_keys_by_the_profiles_spelling() {
        let mut profile = ServerProfile {
            id: "test".into(),
            host: "irc.example".into(),
            nickname: "me".into(),
            username: "me".into(),
            use_tls: true,
            channels: "#MiXeD,#broken".into(),
            server_saved: true,
            ..Default::default()
        };
        profile.note_channel_key("#MiXeD", true);
        profile.note_channel_key("#broken", true);
        let store = CredentialStore::with_backend(std::sync::Arc::new(
            cayenchat_storage::credentials::MemoryBackend::new(CredentialBackendKind::System),
        ));
        store
            .set_for(
                &SecretKey::channel_key("test", "#MiXeD"),
                &Secret::new("key"),
                &profile.destination(),
            )
            .unwrap();
        // One entry that cannot be read, beside a password of an earlier
        // version, which must still be asked about.
        store
            .set(
                &SecretKey::channel_key("test", "#broken").bound(),
                &Secret::new("not an entry"),
            )
            .unwrap();
        store
            .set(&profile.server_password_key(), &Secret::new("legacy"))
            .unwrap();

        let startup = saved_profile_credentials(&profile, &store);
        assert_eq!(startup.keys.keys.get("#MiXeD").unwrap(), "key");
        assert_eq!(startup.keys.unread, ["#broken"]);
        assert!(startup.secrets.unwrap().server_held);
        assert_eq!(startup.unbound.len(), 1);

        let mut session = Session::new(profile.id.clone());
        let config = connection_config(&profile, None).unwrap();
        let request = ReconnectRead::begin(&mut session, Some(&profile), config, None).unwrap();
        let read = request.job()(&store);
        let ready = request
            .finish(&mut session, Some(&profile), Some(read))
            .unwrap();
        assert_eq!(ready.config.channel_keys.get("#MiXeD").unwrap(), "key");
        assert_eq!(ready.unbound.len(), 1);
        assert!(ready.errors.is_empty());
    }

    /// A store whose channel key reads can be made to fail.
    struct Unreadable(cayenchat_storage::credentials::MemoryBackend, bool);

    impl CredentialBackend for Unreadable {
        fn kind(&self) -> CredentialBackendKind {
            self.0.kind()
        }
        fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
            if self.1 && key.name().starts_with("bound/") {
                return Err(CredentialError::Access("locked".into()));
            }
            self.0.get(key)
        }
        fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
            self.0.set(key, value)
        }
        fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
            self.0.delete(key)
        }
    }

    /// The `JOIN` a server receives from `config` once it registered it.
    fn auto_join(session: &mut Session, config: ConnectionConfig) -> String {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut config = config;
        config.port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let wait = std::time::Duration::from_secs(10);
            stream.set_read_timeout(Some(wait)).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line.starts_with("USER ") {
                    stream
                        .write_all(b":s 001 me :hi\r\n:s 422 me :no MOTD\r\n")
                        .unwrap();
                } else if line.starts_with("JOIN ") {
                    return line.trim_end().to_owned();
                }
            }
        });
        let pump = connect(session, config, |_| {}).unwrap();
        let line = server.join().unwrap();
        drop(pump);
        line
    }

    /// #1870: a reconnect sends only a key that its own read allows. The
    /// configuration it starts from still holds the last connection's.
    #[test]
    fn a_reconnect_sends_no_key_left_over_from_the_last_connection() {
        let mut profile = ServerProfile {
            id: "test".into(),
            host: "127.0.0.1".into(),
            nickname: "me".into(),
            username: "me".into(),
            use_tls: false,
            channels: "#a".into(),
            ..Default::default()
        };
        profile.note_channel_key("#a", true);
        let here = profile.destination();
        let elsewhere = Destination::new("moved.example", false, false);
        let protected = Destination::new("127.0.0.1", true, true);
        let keyed = "JOIN #a old";
        let bare = "JOIN #a";
        // Saved for, readable, where the last connection was made, sent.
        for (saved_for, readable, connected, expected) in [
            (&here, true, Some(&here), keyed),
            (&elsewhere, true, Some(&here), bare),
            (&protected, true, Some(&protected), bare),
            // The store cannot be read: the key of the last connection
            // stands in only if that one shows it may be sent here.
            (&here, false, Some(&here), keyed),
            (&here, false, Some(&elsewhere), bare),
            (&here, false, None, bare),
        ] {
            let memory =
                cayenchat_storage::credentials::MemoryBackend::new(CredentialBackendKind::System);
            let key = SecretKey::channel_key("test", "#a");
            let value = Secret::new("old");
            let writing = std::sync::Arc::new(Unreadable(memory, false));
            CredentialStore::with_backend(writing.clone())
                .set_for(&key, &value, saved_for)
                .unwrap();
            let Ok(Unreadable(memory, _)) = std::sync::Arc::try_unwrap(writing) else {
                panic!("the store is shared");
            };
            let store =
                CredentialStore::with_backend(std::sync::Arc::new(Unreadable(memory, !readable)));
            let mut session = Session::new(profile.id.clone());
            session.connected_to = connected.cloned();
            let mut config = connection_config(&profile, None).unwrap();
            config.channel_keys.insert("#a".into(), "old".into());
            let request = ReconnectRead::begin(&mut session, Some(&profile), config, None).unwrap();
            let read = request.job()(&store);
            let ready = request
                .finish(&mut session, Some(&profile), Some(read))
                .unwrap();
            assert_eq!(
                auto_join(&mut session, ready.config),
                expected,
                "{saved_for:?} {readable} {connected:?}"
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

    // #1870: verification switched off while registering keeps the password
    // the refused connection sent from the retry, typed or saved.
    #[test]
    fn a_password_follows_a_refusal_only_to_a_connection_it_may_be_sent_to() {
        use cayenchat_storage::{CredentialBackendKind, credentials::MemoryBackend};
        let mut profile = ServerProfile {
            host: "irc.example".into(),
            username: "me".into(),
            sasl_enabled: true,
            sasl_username: "account".into(),
            server_saved: true,
            sasl_saved: true,
            use_tls: true,
            verify_tls_certificates: true,
            ..Default::default()
        };
        let verified = profile.destination();
        let store = CredentialStore::with_backend(std::sync::Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        for key in [profile.server_password_key(), profile.sasl_password_key()] {
            store
                .set_for(&key, &Secret::new("saved"), &verified)
                .unwrap();
        }
        for (refusal, verify) in [
            (Refusal::Sasl, true),
            (Refusal::Sasl, false),
            (Refusal::Server { sent: true }, true),
            (Refusal::Server { sent: true }, false),
        ] {
            profile.verify_tls_certificates = verify;
            let mut session = Session::new(profile.id.clone());
            session.connected_to = Some(verified.clone());
            session.server_password_used = true;
            session.sent_secrets = (Some(Secret::new("typed")), Some(Secret::new("typed")));
            let config = connection_config(&profile, None).unwrap();
            let request =
                ReconnectRead::begin(&mut session, Some(&profile), config, Some(refusal)).unwrap();
            let read = request.job()(&store);
            let ready = request
                .finish(&mut session, Some(&profile), Some(read))
                .unwrap();
            let sasl = ready.config.sasl.unwrap().password;
            let other = match refusal {
                Refusal::Sasl => ready.config.server_password.unwrap_or_default(),
                Refusal::Server { .. } => sasl,
            };
            assert_eq!(
                other,
                if verify { "typed" } else { "" },
                "{refusal:?} {verify}"
            );
        }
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
        session.connected_to = Some(profile.destination());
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
    fn the_copy_for_an_embedded_client_stops_at_a_refusal() {
        use cayenchat_storage::credentials::{EntryStore, VaultBackend};
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Default)]
        struct Refusing(AtomicUsize);
        impl EntryStore for Refusing {
            fn read(&self, _: &str) -> Result<Option<String>, CredentialError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Err(CredentialError::Access("refused".into()))
            }
            fn write(&self, _: &str, _: &str) -> Result<(), CredentialError> {
                unreachable!("a copy writes nothing")
            }
            fn remove(&self, _: &str) -> Result<(), CredentialError> {
                unreachable!("a copy removes nothing")
            }
        }

        let mut profile = ServerProfile {
            id: "test".into(),
            channels: "#a,#b,#c,#d".into(),
            server_saved: true,
            ..Default::default()
        };
        for channel in ["#a", "#b", "#c", "#d"] {
            profile.note_channel_key(channel, true);
        }
        let entries = std::sync::Arc::new(Refusing::default());
        let store =
            CredentialStore::with_backend(std::sync::Arc::new(VaultBackend::new(entries.clone())));
        let copy = credential_snapshot([&profile], &store);
        assert_eq!(entries.0.load(Ordering::SeqCst), 1);
        // What was not asked for still reads as failed, not as missing.
        let saved = saved_profile_credentials(&profile, &copy);
        assert!(matches!(saved.secrets, Err(CredentialError::Access(_))));
        assert_eq!(saved.keys.unread.len(), 4);
        assert_eq!(entries.0.load(Ordering::SeqCst), 1);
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
