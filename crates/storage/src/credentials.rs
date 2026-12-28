// SPDX-License-Identifier: MPL-2.0
//! Application-wide credential storage.
//!
//! Every secret CayenChat keeps (IRC server and SASL passwords, image uploader
//! tokens) goes through [`CredentialStore`]. The store has two backends:
//!
//! - [`CredentialBackendKind::System`]: the operating system's credential store
//!   (macOS Keychain, Windows Credential Manager, or a freedesktop Secret Service
//!   such as GNOME Keyring or KWallet on Linux and other Unix desktops).
//! - [`CredentialBackendKind::LocalFile`]: an unencrypted JSON file in the user
//!   configuration directory, readable only by the user (`0600` on Unix). It
//!   exists for desktops without a Secret Service and is never chosen silently.
//!
//! Secrets are addressed by [`SecretKey`], built from stable internal IDs, and
//! carried as [`Secret`], whose `Debug` output is redacted.

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

pub mod leftovers;

use serde::{Deserialize, Deserializer, Serialize};

/// Service name under which system-store entries are filed. Test builds use
/// their own, so they never read or overwrite a user's saved passwords.
#[cfg(not(feature = "test-build"))]
pub const SERVICE: &str = "CayenChat";
#[cfg(feature = "test-build")]
pub const SERVICE: &str = "CayenChat Test Build";
const SECRETS_FILE_VERSION: u32 = 1;
/// Account label for uploader tokens; one account per provider for now.
pub const DEFAULT_UPLOADER_ACCOUNT: &str = "default";

/// A credential value. It never appears in `Debug` output and is overwritten
/// when dropped (best effort: copies made by the OS or libraries are not).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The plaintext value, for handing to a protocol or HTTP client.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // SAFETY: zero bytes are valid UTF-8, so the string stays valid.
        unsafe { self.0.as_bytes_mut() }.fill(0);
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self)
    }
}

/// Stable logical name of a secret. Built from internal profile/provider IDs,
/// never from nicknames, hostnames or display labels.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SecretKey {
    /// IRC `PASS` for a server profile.
    ServerPassword { profile: String },
    /// SASL PLAIN password for a server profile.
    SaslPassword { profile: String },
    /// The P-256 private key of SASL ECDSA-NIST256P-CHALLENGE for a server
    /// profile (base64 of the 32 byte scalar).
    SaslKey { profile: String },
    /// Token authenticating an external image uploader account.
    UploaderToken { provider: String, account: String },
    /// HTTP Basic password for a FILEHOST endpoint on a connection profile.
    FileHostBasic { profile: String },
    /// HTTP Bearer token for a FILEHOST endpoint on a connection profile.
    FileHostBearer { profile: String },
    /// The `+k` key of a channel on a server profile. `channel` is the name
    /// folded by [`SecretKey::channel_key`].
    ChannelKey { profile: String, channel: String },
    /// The API key of the external translation server (#1390).
    TranslationServerKey,
    /// The API key of the external translation server of Cayenslate (#1587),
    /// kept apart from CayenChat's: each product's server, and so its key,
    /// is its own setting, and neither product deletes or replaces the
    /// other's.
    CayenslateServerKey,
    /// The API key of the external translation server the translation service
    /// holds (D131). It is the service's own entry: the two products' older
    /// keys are never read in its place, only copied on the user's choice.
    TranslationServiceKey,
}

impl SecretKey {
    pub fn server_password(profile: &str) -> Self {
        Self::ServerPassword {
            profile: profile.to_owned(),
        }
    }

    pub fn sasl_password(profile: &str) -> Self {
        Self::SaslPassword {
            profile: profile.to_owned(),
        }
    }

    pub fn sasl_key(profile: &str) -> Self {
        Self::SaslKey {
            profile: profile.to_owned(),
        }
    }

    pub fn uploader_token(provider: &str) -> Self {
        Self::UploaderToken {
            provider: provider.to_owned(),
            account: DEFAULT_UPLOADER_ACCOUNT.to_owned(),
        }
    }

    pub fn filehost_basic(profile: &str) -> Self {
        Self::FileHostBasic {
            profile: profile.to_owned(),
        }
    }

    pub fn filehost_bearer(profile: &str) -> Self {
        Self::FileHostBearer {
            profile: profile.to_owned(),
        }
    }

    /// The `+k` key of `channel` on a server profile. The name is lowercased
    /// (ASCII) so the entry does not depend on a server's case mapping, which
    /// is unknown when a connection starts; a server that folds more than
    /// that just finds no saved key and asks for one.
    pub fn channel_key(profile: &str, channel: &str) -> Self {
        Self::ChannelKey {
            profile: profile.to_owned(),
            channel: channel.to_ascii_lowercase(),
        }
    }

    /// The name used in every backend, e.g. `connection/ircnet/sasl-password`.
    pub fn name(&self) -> String {
        match self {
            Self::ServerPassword { profile } => format!("connection/{profile}/server-password"),
            Self::SaslPassword { profile } => format!("connection/{profile}/sasl-password"),
            Self::SaslKey { profile } => format!("connection/{profile}/sasl-key"),
            Self::UploaderToken { provider, account } => {
                format!("uploader/{provider}/{account}/credential")
            }
            Self::FileHostBasic { profile } => format!("connection/{profile}/filehost-basic"),
            Self::FileHostBearer { profile } => format!("connection/{profile}/filehost-bearer"),
            Self::ChannelKey { profile, channel } => {
                format!("connection/{profile}/channel-key/{channel}")
            }
            Self::TranslationServerKey => "translation/server/api-key".to_owned(),
            Self::CayenslateServerKey => "cayenslate/server/api-key".to_owned(),
            Self::TranslationServiceKey => "translation-service/server/api-key".to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialBackendKind {
    /// Keychain, Credential Manager or Secret Service.
    #[default]
    System,
    /// Plain file in the user configuration directory.
    LocalFile,
}

/// Errors carry only sanitized descriptions, never secret values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CredentialError {
    /// The backend cannot be used on this system or session.
    Unavailable(String),
    /// The backend exists but refused access (for example, it is locked).
    Access(String),
    /// Reading or writing the local credential file failed.
    Io(String),
    /// Stored data is not in the expected format.
    Format(String),
    /// The saved settings no longer send this entry where the secret was
    /// typed for, so it was not stored (#1874).
    DestinationChanged,
    /// The store being switched to still holds a left-behind original that the
    /// switch would not overwrite, so it might put a deleted or older secret
    /// back in use (#2017).
    StaleOriginals,
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(detail) => write!(f, "Credential storage is unavailable: {detail}"),
            Self::Access(detail) => write!(f, "Credential storage refused access: {detail}"),
            Self::Io(detail) => write!(f, "Could not access the credential file: {detail}"),
            Self::Format(detail) => write!(f, "Stored credentials are unreadable: {detail}"),
            Self::DestinationChanged => f.write_str("The server settings were changed elsewhere"),
            Self::StaleOriginals => {
                f.write_str("The other store holds old credentials this switch would not replace")
            }
        }
    }
}

impl std::error::Error for CredentialError {}

/// A place secrets are kept. Implementations must not log secret values.
pub trait CredentialBackend: Send + Sync {
    fn kind(&self) -> CredentialBackendKind;
    /// Whether secrets live only in this process's memory (tests), so that
    /// nothing reaches the operating system or the disk.
    fn is_memory(&self) -> bool {
        false
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError>;
    /// What the store itself holds now, past anything this process remembers
    /// of it, such as what it has just written.
    fn read_back(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        self.get(key)
    }
    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError>;
    /// Removes the secret; a missing secret is not an error.
    fn delete(&self, key: &SecretKey) -> Result<(), CredentialError>;
    /// Stores several secrets, or deletes those given as `None`. An error
    /// comes with the range of the writes in doubt: those before it were made,
    /// those after it were not tried. A backend that keeps the secrets
    /// together writes them at once (#2083); when that write fails nothing was
    /// stored, so the range is empty, at the start.
    fn set_all(
        &self,
        secrets: &[(&SecretKey, Option<&Secret>)],
    ) -> Result<(), (Range<usize>, CredentialError)> {
        for (index, (key, value)) in secrets.iter().enumerate() {
            match value {
                Some(value) => self.set(key, value),
                None => self.delete(key),
            }
            .map_err(|error| (index..index + 1, error))?;
        }
        Ok(())
    }
    /// Removes several secrets and returns those that could not be removed.
    fn delete_all(&self, keys: &[SecretKey]) -> Vec<SecretKey> {
        keys.iter()
            .filter(|key| self.delete(key).is_err())
            .cloned()
            .collect()
    }
    /// The lock file [`CredentialStore`] holds around each write and delete,
    /// and across the steps of [`CredentialStore::set_if`]. `None` when no
    /// other program shares this backend.
    fn write_lock_file(&self) -> Option<PathBuf> {
        None
    }
}

/// The application's credential store.
#[derive(Clone)]
pub struct CredentialStore {
    backend: Arc<dyn CredentialBackend>,
    /// Writes and deletes through this store (and its clones) that failed.
    write_failures: Arc<AtomicUsize>,
    /// The write locks of [`CredentialStore::lock_for_switch`], held until
    /// its stores are dropped; their writes then take no lock of their own.
    held: Option<Arc<[ProgramsLock]>>,
}

impl fmt::Debug for CredentialStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialStore")
            .field("kind", &self.kind())
            .finish()
    }
}

impl CredentialStore {
    /// Opens the chosen backend. Opening never falls back to another backend.
    pub fn open(kind: CredentialBackendKind) -> Self {
        match kind {
            CredentialBackendKind::System => Self::with_backend(SystemBackend::shared()),
            CredentialBackendKind::LocalFile => Self::with_backend(Arc::new(
                LocalFileBackend::new(local_credentials_path().unwrap_or_default()),
            )),
        }
    }

    pub fn with_backend(backend: Arc<dyn CredentialBackend>) -> Self {
        Self {
            backend,
            write_failures: Arc::default(),
            held: None,
        }
    }

    /// `stores` with their write locks held until all returned stores are
    /// dropped: no other program writes, deletes or switches meanwhile. Use
    /// only the returned stores; a write through any other one waits.
    pub fn lock_for_switch(stores: &[Self]) -> Result<Vec<Self>, CredentialError> {
        let mut paths: Vec<PathBuf> = stores
            .iter()
            .filter_map(|store| store.backend.write_lock_file())
            .collect();
        // Stores usually share one file, which a second lock would wait for
        // forever. Sorted, so that two switches cannot wait for each other.
        paths.sort();
        paths.dedup();
        let locks: Arc<[ProgramsLock]> = paths
            .iter()
            .map(|path| ProgramsLock::take(Some(path)))
            .collect::<Result<Vec<_>, _>>()?
            .into();
        Ok(stores
            .iter()
            .map(|store| Self {
                held: Some(locks.clone()),
                ..store.clone()
            })
            .collect())
    }

    /// How many writes and deletes through this store, or a clone of it,
    /// have failed so far. A caller that cannot see each result compares the
    /// count before and after (the quit that waits for them, #982).
    pub fn write_failures(&self) -> usize {
        self.write_failures.load(Ordering::SeqCst)
    }

    fn counted(&self, result: Result<(), CredentialError>) -> Result<(), CredentialError> {
        if result.is_err() {
            self.write_failures.fetch_add(1, Ordering::SeqCst);
        }
        result
    }

    pub fn kind(&self) -> CredentialBackendKind {
        self.backend.kind()
    }

    /// Whether this store keeps secrets in memory only. Tests check it before
    /// storing anything, so a test cannot reach a real store unnoticed.
    pub fn is_memory(&self) -> bool {
        self.backend.is_memory()
    }

    pub fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        self.backend.get(key)
    }

    /// [`CredentialBackend::read_back`]: what to check a write by.
    pub fn read_back(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        self.backend.read_back(key)
    }

    pub fn contains(&self, key: &SecretKey) -> Result<bool, CredentialError> {
        Ok(self.get(key)?.is_some())
    }

    /// Stores `value`, or deletes the secret when `value` is empty.
    pub fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
        let _writes = self.lock_writes()?;
        self.put(key, value)
    }

    pub fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
        let _writes = self.lock_writes()?;
        self.counted(self.backend.delete(key))
    }

    /// [`Self::set`] for several secrets under one write lock.
    fn set_all(
        &self,
        secrets: &[(&SecretKey, &Secret)],
    ) -> Result<(), (Range<usize>, CredentialError)> {
        // With nothing to store, the store is not touched (and nobody asked).
        if secrets.is_empty() {
            return Ok(());
        }
        let _writes = self.lock_writes().map_err(|error| (0..0, error))?;
        let secrets: Vec<_> = secrets
            .iter()
            .map(|(key, value)| (*key, to_store(value)))
            .collect();
        self.backend.set_all(&secrets).inspect_err(|_| {
            self.write_failures.fetch_add(1, Ordering::SeqCst);
        })
    }

    /// [`CredentialBackend::delete_all`] under one write lock.
    fn delete_all(&self, keys: &[SecretKey]) -> Vec<SecretKey> {
        if keys.is_empty() {
            return Vec::new();
        }
        let Ok(_writes) = self.lock_writes() else {
            return keys.to_vec();
        };
        let left = self.backend.delete_all(keys);
        self.write_failures.fetch_add(left.len(), Ordering::SeqCst);
        left
    }

    /// Deletes the secret only if `wanted` holds, asked under the lock of
    /// [`Self::set_if`].
    pub fn delete_if(
        &self,
        key: &SecretKey,
        wanted: impl Fn() -> bool,
    ) -> Result<(), CredentialError> {
        let _writes = self.lock_writes()?;
        if !wanted() {
            return self.refused();
        }
        self.counted(self.backend.delete(key))
    }

    /// Stores `value` only if `wanted` holds, asked before and again after
    /// the write (which can wait for the user to unlock the store); an entry
    /// no longer wanted is deleted. No other write or delete through a
    /// `CredentialStore`, of this program or another, comes between these
    /// steps, so the delete cannot remove a later writer's secret.
    pub fn set_if(
        &self,
        key: &SecretKey,
        value: &Secret,
        wanted: impl Fn() -> bool,
    ) -> Result<(), CredentialError> {
        let _writes = self.lock_writes()?;
        if !wanted() {
            return self.refused();
        }
        self.put(key, value)?;
        if !wanted() {
            self.counted(self.backend.delete(key))?;
            return self.refused();
        }
        Ok(())
    }

    /// A write or delete turned away by its condition is a failed write too
    /// ([`Self::write_failures`]).
    fn refused(&self) -> Result<(), CredentialError> {
        self.counted(Err(CredentialError::DestinationChanged))
    }

    fn lock_writes(&self) -> Result<ProgramsLock, CredentialError> {
        let path = match self.held {
            Some(_) => None,
            None => self.backend.write_lock_file(),
        };
        ProgramsLock::take(path.as_deref())
            .inspect_err(|_| _ = self.write_failures.fetch_add(1, Ordering::SeqCst))
    }

    fn put(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
        self.counted(match to_store(value) {
            Some(value) => self.backend.set(key, value),
            None => self.backend.delete(key),
        })
    }
}

/// What a store keeps for `value`: nothing when it is empty, so saving an
/// empty value deletes the secret.
fn to_store(value: &Secret) -> Option<&Secret> {
    (!value.is_empty()).then_some(value)
}

/// Secrets copied by [`copy_secrets`] whose originals are still in the source.
#[derive(Debug, Default)]
pub struct Copied {
    keys: Vec<SecretKey>,
    /// The old backend could not be read, so nothing was copied from it.
    pub source_unavailable: bool,
}

impl Copied {
    pub fn count(&self) -> usize {
        self.keys.len()
    }

    /// Every key that was copied.
    pub fn keys(&self) -> &[SecretKey] {
        &self.keys
    }

    /// Deletes the originals from `from` and returns the keys whose original
    /// could not be deleted. A leftover original must not fail the switch (the
    /// new store is already committed), but the caller has to tell the user
    /// and keep a record of them (`leftovers`, #1208), since a plaintext
    /// original may remain. Error values are dropped, never shown.
    #[must_use]
    pub fn remove_originals(&self, from: &CredentialStore) -> Vec<SecretKey> {
        from.delete_all(&self.keys)
    }

    /// Deletes the copies from `to` after a switch was abandoned, so no secret
    /// is left in a store that is not in use, and returns the keys whose copy
    /// could not be deleted. The originals are intact, but the caller has to
    /// record what is left or tell the user (#2059).
    #[must_use]
    pub fn remove_copies(&self, to: &CredentialStore) -> Vec<SecretKey> {
        // The same deletion as for the originals, on the copies.
        self.remove_originals(to)
    }
}

/// Why [`copy_secrets`] failed.
#[derive(Debug)]
pub struct CopyError {
    pub error: CredentialError,
    /// Keys whose copy could not be removed again, so they may still be in
    /// the target. The caller has to keep a record of them (`leftovers`).
    pub left: Vec<SecretKey>,
}

impl From<CredentialError> for CopyError {
    fn from(error: CredentialError) -> Self {
        Self {
            error,
            left: Vec::new(),
        }
    }
}

/// Copies `keys` from `from` to `to` and leaves the originals in place, so the
/// caller can commit the switch (save the settings) before removing them. An
/// unusable source is reported rather than blocking a switch away from it; one
/// that answered and then fails is an error, so that no secret is passed over.
/// `recorded` is the originals earlier switches left behind: nothing is
/// copied if `to` holds one this switch would not overwrite
/// ([`leftovers::Leftovers::check_overwritten`]), decided from the same reads
/// of `from` as the copy. If a copy fails, the copies made so far are removed
/// again, including the failed one if it was stored anyway (see
/// [`CopyError`]).
pub fn copy_secrets(
    from: &CredentialStore,
    to: &CredentialStore,
    keys: &[SecretKey],
    recorded: &leftovers::Leftovers,
) -> Result<Copied, CopyError> {
    let mut found = Vec::new();
    let mut copied = Copied::default();
    for (index, key) in keys.iter().enumerate() {
        match from.get(key) {
            Ok(Some(value)) => found.push((key, value)),
            Ok(None) => {}
            Err(CredentialError::Unavailable(_)) if index == 0 => {
                copied.source_unavailable = true;
                break;
            }
            Err(error) => return Err(error.into()),
        }
    }
    recorded.check_overwritten(to, |key| found.iter().any(|(found, _)| *found == key))?;
    let writes: Vec<_> = found.iter().map(|(key, value)| (*key, value)).collect();
    copied.keys = writes.iter().map(|(key, _)| (*key).clone()).collect();
    if let Err((doubtful, error)) = to.set_all(&writes) {
        // What was stored for sure is removed again, and what could not be
        // is reported.
        copied.keys.truncate(doubtful.start);
        let mut left = copied.remove_copies(to);
        for (key, value) in &writes[doubtful] {
            // A failed write can still have stored the value (the local file
            // is renamed into place before its directory is flushed, #2049),
            // so it is deleted if it reads back. The read is under the write
            // lock, so a later writer's secret is never the one deleted.
            let other_value = Cell::new(false);
            let removed = to.delete_if(key, || {
                to.get(key).is_ok_and(|stored| {
                    let ours = stored.is_some_and(|stored| stored.expose() == value.expose());
                    other_value.set(!ours);
                    ours
                })
            });
            // Unreadable or not deleted: it may still be there.
            if removed.is_err() && !other_value.get() {
                left.push((*key).clone());
            }
        }
        return Err(CopyError { error, left });
    }
    Ok(copied)
}

/// Raw named entries in the operating system store, below the layouts that
/// [`SystemBackend::shared`] picks, so those layouts can be tested with a fake.
pub trait EntryStore: Send + Sync {
    fn read(&self, name: &str) -> Result<Option<String>, CredentialError>;
    fn write(&self, name: &str, value: &str) -> Result<(), CredentialError>;
    /// Removes the entry; a missing entry is not an error.
    fn remove(&self, name: &str) -> Result<(), CredentialError>;
}

/// Entries under [`SERVICE`] through the `keyring` crate.
struct KeyringEntries;

impl EntryStore for KeyringEntries {
    fn read(&self, name: &str) -> Result<Option<String>, CredentialError> {
        match system_entry(name)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(map_keyring_error(error)),
        }
    }

    /// On macOS this adds the item, or updates it when it exists, in one
    /// call. `keyring` would first look the item up with its data, which asks
    /// for the login password once more before the write itself does.
    #[cfg(target_os = "macos")]
    fn write(&self, name: &str, value: &str) -> Result<(), CredentialError> {
        security_framework::passwords::set_generic_password(SERVICE, name, value.as_bytes())
            .map_err(|error| CredentialError::Access(with_os_status(&error)))
    }

    #[cfg(not(target_os = "macos"))]
    fn write(&self, name: &str, value: &str) -> Result<(), CredentialError> {
        system_entry(name)?
            .set_password(value)
            .map_err(map_keyring_error)
    }

    fn remove(&self, name: &str) -> Result<(), CredentialError> {
        match system_entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(map_keyring_error(error)),
        }
    }
}

/// The operating system credential store.
pub struct SystemBackend;

impl SystemBackend {
    /// Checks that the store can be reached, by looking up an entry that never
    /// exists. On Linux this fails without a Secret Service provider. Looking
    /// up a missing entry never asks the user for permission.
    pub fn probe() -> Result<(), CredentialError> {
        let entry = system_entry("availability-probe")?;
        match entry.get_password() {
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(map_keyring_error(error)),
        }
    }

    /// The one system backend of this process, so that on macOS the vault is
    /// read once however many [`CredentialStore`]s are opened.
    ///
    /// On macOS every secret lives in one Keychain item ([`VaultBackend`]):
    /// the legacy Keychain asks for the login password once per item whenever
    /// the app's signature is not on the item's access list, which is after
    /// every update of an ad hoc signed build. Elsewhere each secret is its
    /// own entry ([`EntryBackend`]); Credential Manager limits entry size and
    /// Secret Service unlocks a whole collection at once.
    pub fn shared() -> Arc<dyn CredentialBackend> {
        static SHARED: OnceLock<Arc<dyn CredentialBackend>> = OnceLock::new();
        SHARED
            .get_or_init(|| {
                let entries: Arc<dyn EntryStore> = Arc::new(KeyringEntries);
                let lock = local_credentials_path()
                    .ok()
                    .map(|path| lock_file_beside(&path));
                if cfg!(target_os = "macos") {
                    let vault = VaultBackend::new(entries);
                    Arc::new(match lock {
                        Some(lock) => vault.with_lock_file(lock),
                        None => vault,
                    })
                } else {
                    let own = EntryBackend::new(entries);
                    Arc::new(match lock {
                        Some(lock) => own.with_lock_file(lock),
                        None => own,
                    })
                }
            })
            .clone()
    }
}

fn system_entry(name: &str) -> Result<keyring::Entry, CredentialError> {
    keyring::Entry::new(SERVICE, name).map_err(map_keyring_error)
}

/// What the system said, with its error code where the text has none (macOS),
/// for the user to report (#2016).
fn platform_detail(error: &(dyn std::error::Error + Send + Sync + 'static)) -> String {
    #[cfg(target_os = "macos")]
    if let Some(error) = error.downcast_ref::<security_framework::base::Error>() {
        return with_os_status(error);
    }
    error.to_string()
}

#[cfg(target_os = "macos")]
fn with_os_status(error: &security_framework::base::Error) -> String {
    format!("{error} (OSStatus {})", error.code())
}

/// Keeps platform detail but drops any payload, which may hold secret bytes.
fn map_keyring_error(error: keyring::Error) -> CredentialError {
    use keyring::Error as E;
    match error {
        E::NoDefaultStore => {
            CredentialError::Unavailable("no system credential store was found".into())
        }
        E::NotSupportedByStore(detail) => CredentialError::Unavailable(detail),
        E::PlatformFailure(detail) => CredentialError::Unavailable(platform_detail(&*detail)),
        E::NoStorageAccess(detail) => CredentialError::Access(platform_detail(&*detail)),
        E::BadEncoding(_) | E::BadDataFormat(..) => {
            CredentialError::Format("the stored value is not valid text".into())
        }
        E::NoEntry => CredentialError::Format("missing entry".into()),
        E::BadStoreFormat(detail) => CredentialError::Format(detail),
        E::TooLong(name, limit) => {
            CredentialError::Format(format!("{name} exceeds the platform limit of {limit}"))
        }
        E::Invalid(name, reason) => CredentialError::Format(format!("{name}: {reason}")),
        E::Ambiguous(_) => CredentialError::Format("several matching entries exist".into()),
        _ => CredentialError::Unavailable("unexpected credential store error".into()),
    }
}

/// One entry per secret. Nothing is kept: every call asks the store, so what
/// another program saved or deleted counts at once (#2017).
pub struct EntryBackend {
    entries: Arc<dyn EntryStore>,
    /// See [`VaultBackend::with_lock_file`].
    lock_path: Option<PathBuf>,
}

impl EntryBackend {
    pub fn new(entries: Arc<dyn EntryStore>) -> Self {
        Self {
            entries,
            lock_path: None,
        }
    }

    /// Writes through a [`CredentialStore`] take a lock file beside `path`.
    pub fn with_lock_file(mut self, path: PathBuf) -> Self {
        self.lock_path = Some(path);
        self
    }
}

impl CredentialBackend for EntryBackend {
    fn kind(&self) -> CredentialBackendKind {
        CredentialBackendKind::System
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        Ok(self.entries.read(&key.name())?.map(Secret::new))
    }

    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
        self.entries.write(&key.name(), value.expose())
    }

    fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
        self.entries.remove(&key.name())
    }

    fn write_lock_file(&self) -> Option<PathBuf> {
        self.lock_path.as_deref().map(write_lock_beside)
    }
}

/// Name of the entry that holds every secret for [`VaultBackend`].
pub const VAULT_ENTRY: &str = "secrets";

/// Every secret in one store entry, kept after it is read, so the store asks
/// for permission once instead of once per secret. It is read again for a
/// write, and when another program wrote it (a stamp file beside the lock
/// file, [`VaultBackend::with_lock_file`], changes); every read of the entry
/// takes that lock, so it never keeps what a write is about to replace. A
/// change made by other means (Keychain Access) is seen after a restart.
/// Unchanged values are not written back. Secrets saved as separate entries
/// by earlier versions move into the vault the first time they are asked
/// for.
pub struct VaultBackend {
    entries: Arc<dyn EntryStore>,
    state: Mutex<VaultState>,
    /// The lock file the programs of the user take around a write.
    lock_path: Option<PathBuf>,
}

/// A lock across the programs of the user (CayenChat and Cayenslate, #1587)
/// for a read-modify-write of the credentials: without it, two programs that
/// read the same contents each write back their own change and the later
/// write deletes the earlier. It is a lock on a file of its own beside the
/// credentials, released when dropped or when the process ends, so a program
/// that dies holding it blocks no one. When the file cannot be locked the
/// write is refused, so nothing is overwritten without it. With no path
/// there is nothing to lock (a vault without a file of its own).
struct ProgramsLock(#[allow(dead_code)] Option<fs::File>);

impl ProgramsLock {
    fn take(path: Option<&Path>) -> Result<Self, CredentialError> {
        let Some(path) = path else {
            return Ok(Self(None));
        };
        let io = |error: std::io::Error| CredentialError::Io(error.kind().to_string());
        if let Some(directory) = path.parent() {
            let _ = crate::private_file::create_dir(directory);
        }
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(io)?;
        file.lock().map_err(io)?;
        Ok(Self(Some(file)))
    }
}

/// The lock file beside a credential file.
fn lock_file_beside(path: &Path) -> PathBuf {
    path.with_extension("lock")
}

/// The lock file of [`CredentialBackend::write_lock_file`]. It is not the
/// [`lock_file_beside`] one, which a backend takes inside each call while
/// the store already holds this one.
fn write_lock_beside(path: &Path) -> PathBuf {
    path.with_extension("write.lock")
}

#[derive(Default)]
struct VaultState {
    /// `None` until the vault entry has been read.
    secrets: Option<BTreeMap<String, String>>,
    /// [`VaultBackend::stamp`] when `secrets` was read or written.
    stamp: Option<Vec<u8>>,
    /// Names already looked up, or cleared, as separate entries.
    separate_checked: BTreeSet<String>,
}

impl VaultBackend {
    pub fn new(entries: Arc<dyn EntryStore>) -> Self {
        Self {
            entries,
            state: Mutex::new(VaultState::default()),
            lock_path: None,
        }
    }

    /// Writes of this vault take the lock file at `path` (see [`ProgramsLock`]).
    pub fn with_lock_file(mut self, path: PathBuf) -> Self {
        self.lock_path = Some(path);
        self
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VaultState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether what was read is still what the store holds.
    fn is_current(&self, state: &VaultState) -> Result<bool, CredentialError> {
        Ok(state.secrets.is_some() && state.stamp == self.stamp()?)
    }

    /// The vault, read again unless current. The caller holds
    /// [`ProgramsLock`], so no write is under way during the read.
    fn loaded<'a>(
        &self,
        state: &'a mut VaultState,
    ) -> Result<&'a mut BTreeMap<String, String>, CredentialError> {
        let stamp = self.stamp()?;
        if state.secrets.is_none() || state.stamp != stamp {
            state.secrets = None;
            state.stamp = stamp;
            let secrets = match self.entries.read(VAULT_ENTRY)? {
                Some(text) => SecretsFile::decode(text.as_bytes(), "the stored credentials")?,
                None => BTreeMap::new(),
            };
            state.secrets = Some(secrets);
        }
        Ok(state.secrets.as_mut().expect("vault loaded above"))
    }

    /// The vault as the store holds it now, replacing what this process read
    /// earlier. A write starts from this, not from the copy kept since the
    /// first read: another program of the user (CayenChat and Cayenslate
    /// share the entry, #1587) may have saved a secret since, and writing
    /// the old copy back whole would delete it. A write is rare, so the
    /// extra read costs little. The caller holds
    /// [`ProgramsLock`] from here to the write, so two programs do not
    /// start from the same copy.
    fn reload<'a>(
        &self,
        state: &'a mut VaultState,
    ) -> Result<&'a mut BTreeMap<String, String>, CredentialError> {
        state.secrets = None;
        self.loaded(state)
    }

    /// Writes `secrets` as the vault; memory changes only after it is stored.
    fn store(
        &self,
        state: &mut VaultState,
        secrets: BTreeMap<String, String>,
    ) -> Result<(), CredentialError> {
        let text = SecretsFile::encode(secrets.clone())?;
        // Before the write, so that other programs read again even if this
        // one dies right after it. None reads in between: a read takes the
        // lock the caller holds.
        self.touch_stamp()?;
        self.entries.write(VAULT_ENTRY, &text)?;
        state.stamp = self.stamp().ok().flatten();
        state.secrets = Some(secrets);
        Ok(())
    }

    /// Removes a separate entry an earlier version may have left. It is not
    /// asked for again once gone; a failed removal is tried again next time,
    /// since the entry would bring its secret back after a restart.
    fn remove_separate(&self, state: &mut VaultState, name: &str) -> Result<(), CredentialError> {
        if !state.separate_checked.contains(name) {
            self.entries.remove(name)?;
            state.separate_checked.insert(name.to_owned());
        }
        Ok(())
    }

    /// Removes `keys` with one read and at most one write of the vault, and
    /// returns those that failed, with why.
    fn remove_all(&self, keys: &[SecretKey]) -> Vec<(SecretKey, CredentialError)> {
        let mut state = self.lock();
        let all_failed = |error: CredentialError| {
            keys.iter()
                .map(|key| (key.clone(), error.clone()))
                .collect()
        };
        let _programs = match ProgramsLock::take(self.lock_path.as_deref()) {
            Ok(lock) => lock,
            Err(error) => return all_failed(error),
        };
        let mut secrets = match self.reload(&mut state) {
            Ok(secrets) => secrets.clone(),
            Err(error) => return all_failed(error),
        };
        let held = secrets.len();
        for key in keys {
            secrets.remove(&key.name());
        }
        let unwritten = if secrets.len() == held {
            None
        } else {
            self.store(&mut state, secrets).err()
        };
        let mut failed = Vec::new();
        for key in keys {
            let name = key.name();
            // After a failed write the vault still holds what it held.
            if let Some(error) = &unwritten
                && state
                    .secrets
                    .as_ref()
                    .is_some_and(|held| held.contains_key(&name))
            {
                failed.push((key.clone(), error.clone()));
            } else {
                // Another process may have created an old-format item since the last read.
                state.separate_checked.remove(&name);
                if let Err(error) = self.remove_separate(&mut state, &name) {
                    failed.push((key.clone(), error));
                }
            }
        }
        failed
    }

    /// The file that changes with every write of the vault, by any program.
    fn stamp_path(&self) -> Option<PathBuf> {
        self.lock_path
            .as_deref()
            .map(|path| path.with_extension("stamp"))
    }

    /// The stamp as it is now; `None` when nothing was written yet, or when
    /// no other program shares this vault.
    fn stamp(&self) -> Result<Option<Vec<u8>>, CredentialError> {
        let Some(path) = self.stamp_path() else {
            return Ok(None);
        };
        match fs::read(path) {
            Ok(stamp) => Ok(Some(stamp)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(CredentialError::Io(error.kind().to_string())),
        }
    }

    fn touch_stamp(&self) -> Result<(), CredentialError> {
        let Some(path) = self.stamp_path() else {
            return Ok(());
        };
        let stamp = uuid::Uuid::new_v4().to_string();
        crate::private_file::write(&path, stamp.as_bytes(), crate::private_file::Flush::Skip)
            .map_err(|error| CredentialError::Io(error.kind().to_string()))
    }
}

impl CredentialBackend for VaultBackend {
    fn kind(&self) -> CredentialBackendKind {
        CredentialBackendKind::System
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        let name = key.name();
        let mut state = self.lock();
        if self.is_current(&state)? {
            if let Some(value) = state.secrets.as_ref().and_then(|all| all.get(&name)) {
                return Ok(Some(Secret::new(value.clone())));
            }
            if state.separate_checked.contains(&name) {
                return Ok(None);
            }
        }
        // Held over the read of the vault, so that no write is half done, and
        // from the read of an old entry to its move, so that a delete by
        // another program cannot come between and be undone. Reading without
        // it could keep a value that a writer is about to replace.
        let _programs = ProgramsLock::take(self.lock_path.as_deref())?;
        if let Some(value) = self.loaded(&mut state)?.get(&name) {
            return Ok(Some(Secret::new(value.clone())));
        }
        if state.separate_checked.contains(&name) {
            return Ok(None);
        }
        // Looking up a missing entry does not prompt, so this costs nothing
        // once every old entry has moved.
        let Some(value) = self.entries.read(&name)? else {
            state.separate_checked.insert(name);
            return Ok(None);
        };
        let mut secrets = self.reload(&mut state)?.clone();
        secrets.insert(name.clone(), value.clone());
        if self.store(&mut state, secrets).is_ok() {
            let _ = self.remove_separate(&mut state, &name);
        }
        Ok(Some(Secret::new(value)))
    }

    fn read_back(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        let mut state = self.lock();
        let _programs = ProgramsLock::take(self.lock_path.as_deref())?;
        let secrets = self.reload(&mut state)?;
        Ok(secrets.get(&key.name()).cloned().map(Secret::new))
    }

    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
        self.set_all(&[(key, Some(value))])
            .map_err(|(_, error)| error)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
        match self.remove_all(std::slice::from_ref(key)).pop() {
            Some((_, error)) => Err(error),
            None => Ok(()),
        }
    }

    fn set_all(
        &self,
        secrets: &[(&SecretKey, Option<&Secret>)],
    ) -> Result<(), (Range<usize>, CredentialError)> {
        // There is one write of the vault, so a failure stores nothing.
        let nothing_stored = |error| (0..0, error);
        let mut state = self.lock();
        let _programs = ProgramsLock::take(self.lock_path.as_deref()).map_err(nothing_stored)?;
        let mut next = self.reload(&mut state).map_err(nothing_stored)?.clone();
        for (key, value) in secrets {
            let name = key.name();
            match value {
                Some(value) => _ = next.insert(name, value.expose().to_owned()),
                // A deletion that leaves the old entry has not happened, so
                // it fails before anything is written.
                None => {
                    next.remove(&name);
                    self.remove_separate(&mut state, &name)
                        .map_err(nothing_stored)?;
                }
            }
        }
        if state.secrets.as_ref() != Some(&next) {
            self.store(&mut state, next).map_err(nothing_stored)?;
        }
        for (key, _) in secrets {
            // The vault has the value now, so a leftover does no harm.
            let _ = self.remove_separate(&mut state, &key.name());
        }
        Ok(())
    }

    fn delete_all(&self, keys: &[SecretKey]) -> Vec<SecretKey> {
        self.remove_all(keys)
            .into_iter()
            .map(|(key, _)| key)
            .collect()
    }

    fn write_lock_file(&self) -> Option<PathBuf> {
        self.lock_path.as_deref().map(write_lock_beside)
    }
}

/// Where the local credential file lives: `$XDG_CONFIG_HOME/cayenchat` (or
/// `~/.config/cayenchat`) on Linux and other Unix desktops, the CayenChat
/// configuration directory elsewhere.
pub fn local_credentials_path() -> Result<PathBuf, String> {
    #[cfg(feature = "test-build")]
    {
        Ok(crate::test_build_directory()?.join("credentials.json"))
    }
    #[cfg(all(unix, not(target_os = "macos"), not(feature = "test-build")))]
    {
        let directory = xdg_config_home(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME").map(PathBuf::from),
        )
        .ok_or("Could not find the user configuration directory.")?;
        Ok(directory.join("cayenchat").join("credentials.json"))
    }
    #[cfg(all(not(all(unix, not(target_os = "macos"))), not(feature = "test-build")))]
    {
        let directory =
            dirs::config_dir().ok_or("Could not find the user configuration directory.")?;
        Ok(directory.join("CayenChat").join("credentials.json"))
    }
}

/// The XDG Base Directory rule: a relative or empty `XDG_CONFIG_HOME` is
/// ignored in favor of `$HOME/.config`.
#[cfg_attr(
    any(not(all(unix, not(target_os = "macos"))), feature = "test-build"),
    allow(dead_code)
)]
fn xdg_config_home(xdg: Option<std::ffi::OsString>, home: Option<PathBuf>) -> Option<PathBuf> {
    xdg.map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home.map(|home| home.join(".config")))
}

/// The JSON layout shared by the local credential file and the vault entry.
#[derive(Serialize, Deserialize)]
struct SecretsFile {
    version: u32,
    secrets: BTreeMap<String, String>,
}

impl SecretsFile {
    /// `what` names the source in errors, which never include its contents.
    fn decode(bytes: &[u8], what: &str) -> Result<BTreeMap<String, String>, CredentialError> {
        let file: SecretsFile = serde_json::from_slice(bytes)
            .map_err(|_| CredentialError::Format(format!("{what} are not valid")))?;
        if file.version != SECRETS_FILE_VERSION {
            return Err(CredentialError::Format(format!(
                "unsupported credential file version {}",
                file.version
            )));
        }
        Ok(file.secrets)
    }

    fn encode(secrets: BTreeMap<String, String>) -> Result<String, CredentialError> {
        serde_json::to_string_pretty(&SecretsFile {
            version: SECRETS_FILE_VERSION,
            secrets,
        })
        .map_err(|_| CredentialError::Format("could not encode credentials".into()))
    }
}

/// Unencrypted secrets in a user-only file. Encrypting them with a key kept
/// beside them would add no real protection, so this does not pretend to.
pub struct LocalFileBackend {
    path: PathBuf,
    lock: Mutex<()>,
}

impl LocalFileBackend {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read(&self) -> Result<BTreeMap<String, String>, CredentialError> {
        if self.path.as_os_str().is_empty() {
            return Err(CredentialError::Unavailable(
                "no user configuration directory".into(),
            ));
        }
        #[cfg(unix)]
        restrict_existing_file(&self.path)?;
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeMap::new());
            }
            Err(error) => return Err(CredentialError::Io(error.kind().to_string())),
        };
        SecretsFile::decode(&bytes, "the credential file contents")
    }

    fn write(&self, secrets: BTreeMap<String, String>) -> Result<(), CredentialError> {
        let bytes = SecretsFile::encode(secrets)?.into_bytes();
        crate::private_file::write(&self.path, &bytes, crate::private_file::Flush::Disk)
            .map_err(|error| CredentialError::Io(error.kind().to_string()))
    }
}

/// Removes group/other access from an existing credential file.
#[cfg(unix)]
fn restrict_existing_file(path: &Path) -> Result<(), CredentialError> {
    use std::os::unix::fs::PermissionsExt;
    match fs::metadata(path) {
        Ok(metadata) if metadata.permissions().mode() & 0o077 != 0 => {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                .map_err(|error| CredentialError::Io(error.kind().to_string()))
        }
        _ => Ok(()),
    }
}

impl CredentialBackend for LocalFileBackend {
    fn kind(&self) -> CredentialBackendKind {
        CredentialBackendKind::LocalFile
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.read()?.remove(&key.name()).map(Secret::new))
    }

    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let _programs = ProgramsLock::take(Some(&lock_file_beside(&self.path)))?;
        let mut secrets = self.read()?;
        secrets.insert(key.name(), value.expose().to_owned());
        self.write(secrets)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let _programs = ProgramsLock::take(Some(&lock_file_beside(&self.path)))?;
        let mut secrets = self.read()?;
        if secrets.remove(&key.name()).is_some() {
            self.write(secrets)?;
        }
        Ok(())
    }

    fn write_lock_file(&self) -> Option<PathBuf> {
        (!self.path.as_os_str().is_empty()).then(|| write_lock_beside(&self.path))
    }
}

/// In-memory backend for tests and fakes. `unavailable` makes every call fail
/// the way a missing Secret Service does.
pub struct MemoryBackend {
    kind: CredentialBackendKind,
    unavailable: bool,
    fail_deletes: AtomicBool,
    secrets: Mutex<BTreeMap<String, String>>,
}

impl MemoryBackend {
    pub fn new(kind: CredentialBackendKind) -> Self {
        Self {
            kind,
            unavailable: false,
            fail_deletes: AtomicBool::new(false),
            secrets: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn unavailable(kind: CredentialBackendKind) -> Self {
        Self {
            unavailable: true,
            ..Self::new(kind)
        }
    }

    /// Reads and writes work but every delete fails.
    pub fn failing_deletes(kind: CredentialBackendKind) -> Self {
        Self {
            fail_deletes: AtomicBool::new(true),
            ..Self::new(kind)
        }
    }

    /// Makes deletes fail or work again (a store that recovers).
    pub fn set_failing_deletes(&self, failing: bool) {
        self.fail_deletes.store(failing, Ordering::SeqCst);
    }

    fn check(&self) -> Result<(), CredentialError> {
        if self.unavailable {
            Err(CredentialError::Unavailable("test backend".into()))
        } else {
            Ok(())
        }
    }
}

impl CredentialBackend for MemoryBackend {
    fn kind(&self) -> CredentialBackendKind {
        self.kind
    }

    fn is_memory(&self) -> bool {
        true
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        self.check()?;
        let secrets = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        Ok(secrets.get(&key.name()).cloned().map(Secret::new))
    }

    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
        self.check()?;
        let mut secrets = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        secrets.insert(key.name(), value.expose().to_owned());
        Ok(())
    }

    fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
        self.check()?;
        if self.fail_deletes.load(Ordering::SeqCst) {
            return Err(CredentialError::Access("test delete failure".into()));
        }
        let mut secrets = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        secrets.remove(&key.name());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory(kind: CredentialBackendKind) -> CredentialStore {
        CredentialStore::with_backend(Arc::new(MemoryBackend::new(kind)))
    }

    #[test]
    fn keys_use_stable_ids() {
        assert_eq!(
            SecretKey::server_password("custom-1").name(),
            "connection/custom-1/server-password"
        );
        assert_eq!(
            SecretKey::sasl_password("ircnet").name(),
            "connection/ircnet/sasl-password"
        );
        assert_eq!(
            SecretKey::sasl_key("ircnet").name(),
            "connection/ircnet/sasl-key"
        );
        assert_eq!(
            SecretKey::uploader_token("imgbb").name(),
            "uploader/imgbb/default/credential"
        );
        assert_eq!(
            SecretKey::channel_key("ircnet", "#Secret").name(),
            "connection/ircnet/channel-key/#secret"
        );
        assert_eq!(
            SecretKey::TranslationServerKey.name(),
            "translation/server/api-key"
        );
        assert_eq!(
            SecretKey::channel_key("ircnet", "#SECRET"),
            SecretKey::channel_key("ircnet", "#secret")
        );
        assert_ne!(
            SecretKey::channel_key("a", "#x"),
            SecretKey::channel_key("b", "#x")
        );
        assert_eq!(
            SecretKey::filehost_basic("ircnet").name(),
            "connection/ircnet/filehost-basic"
        );
        assert_eq!(
            SecretKey::filehost_bearer("ircnet").name(),
            "connection/ircnet/filehost-bearer"
        );
    }

    #[test]
    fn secrets_are_redacted_in_debug_output() {
        let secret = Secret::new("hunter2");
        assert_eq!(format!("{secret:?}"), "Secret([redacted])");
        assert!(!format!("{:?}", Some(secret)).contains("hunter2"));
    }

    #[test]
    fn store_sets_gets_and_deletes() {
        let store = memory(CredentialBackendKind::System);
        let server = SecretKey::server_password("ircnet");
        let sasl = SecretKey::sasl_password("ircnet");
        store.set(&server, &Secret::new("pass")).unwrap();
        store.set(&sasl, &Secret::new("sasl")).unwrap();
        assert_eq!(store.get(&server).unwrap().unwrap().expose(), "pass");
        assert_eq!(store.get(&sasl).unwrap().unwrap().expose(), "sasl");
        store.delete(&server).unwrap();
        assert!(store.get(&server).unwrap().is_none());
        // An empty value deletes rather than storing an empty password.
        store.set(&sasl, &Secret::default()).unwrap();
        assert!(!store.contains(&sasl).unwrap());
        store.delete(&sasl).unwrap();
    }

    #[test]
    fn migration_moves_secrets_between_backends() {
        let system = memory(CredentialBackendKind::System);
        let local = memory(CredentialBackendKind::LocalFile);
        let keys = [
            SecretKey::server_password("ircnet"),
            SecretKey::sasl_password("ircnet"),
            SecretKey::uploader_token("imgbb"),
        ];
        system.set(&keys[0], &Secret::new("pass")).unwrap();
        system.set(&keys[2], &Secret::new("token")).unwrap();
        let copied = copy_secrets(&system, &local, &keys, &Default::default()).unwrap();
        // The switch is committed (settings saved) before the originals go.
        assert!(copied.remove_originals(&system).is_empty());
        assert_eq!(copied.count(), 2);
        assert!(!copied.source_unavailable);
        assert!(system.get(&keys[0]).unwrap().is_none());
        assert_eq!(local.get(&keys[0]).unwrap().unwrap().expose(), "pass");
        assert_eq!(local.get(&keys[2]).unwrap().unwrap().expose(), "token");
        assert!(local.get(&keys[1]).unwrap().is_none());
    }

    #[test]
    fn copying_keeps_originals_until_they_are_removed() {
        let system = memory(CredentialBackendKind::System);
        let local = memory(CredentialBackendKind::LocalFile);
        let key = SecretKey::channel_key("ircnet", "#a");
        system.set(&key, &Secret::new("k")).unwrap();
        let copied = copy_secrets(
            &system,
            &local,
            std::slice::from_ref(&key),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(copied.count(), 1);
        // The switch is not committed yet: the store in use still has it.
        assert!(system.get(&key).unwrap().is_some());
        assert_eq!(local.get(&key).unwrap().unwrap().expose(), "k");
        // Abandoned: the copy goes, the original stays.
        assert!(copied.remove_copies(&local).is_empty());
        assert!(local.get(&key).unwrap().is_none());
        assert!(system.get(&key).unwrap().is_some());
        // Committed: the original goes, the copy stays.
        let copied = copy_secrets(
            &system,
            &local,
            std::slice::from_ref(&key),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(copied.count(), 1);
        assert!(copied.remove_originals(&system).is_empty());
        assert!(system.get(&key).unwrap().is_none());
        assert!(local.get(&key).unwrap().is_some());
    }

    #[test]
    fn a_failed_copy_leaves_originals_and_no_copies() {
        let system = memory(CredentialBackendKind::System);
        let broken = CredentialStore::with_backend(Arc::new(MemoryBackend::unavailable(
            CredentialBackendKind::LocalFile,
        )));
        let key = SecretKey::sasl_password("ircnet");
        system.set(&key, &Secret::new("x")).unwrap();
        assert!(
            copy_secrets(
                &system,
                &broken,
                std::slice::from_ref(&key),
                &Default::default()
            )
            .is_err()
        );
        assert_eq!(system.get(&key).unwrap().unwrap().expose(), "x");
    }

    /// A backend whose writes start failing after `allowed` successes.
    struct FailingAfter {
        inner: MemoryBackend,
        allowed: Mutex<usize>,
    }

    impl CredentialBackend for FailingAfter {
        fn kind(&self) -> CredentialBackendKind {
            self.inner.kind()
        }

        fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
            self.inner.get(key)
        }

        fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
            let mut allowed = self.allowed.lock().unwrap();
            if *allowed == 0 {
                return Err(CredentialError::Unavailable("write refused".into()));
            }
            *allowed -= 1;
            self.inner.set(key, value)
        }

        fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
            self.inner.delete(key)
        }
    }

    #[test]
    fn a_copy_failing_midway_removes_the_copies_made_and_keeps_every_original() {
        let system = memory(CredentialBackendKind::System);
        let keys = [
            SecretKey::sasl_password("ircnet"),
            SecretKey::channel_key("ircnet", "#a"),
            SecretKey::channel_key("ircnet", "#b"),
        ];
        for key in &keys {
            system.set(key, &Secret::new("v")).unwrap();
        }
        let target = Arc::new(FailingAfter {
            inner: MemoryBackend::new(CredentialBackendKind::LocalFile),
            allowed: Mutex::new(2),
        });
        let to = CredentialStore::with_backend(target.clone());
        assert!(copy_secrets(&system, &to, &keys, &Default::default()).is_err());
        for key in &keys {
            assert!(system.contains(key).unwrap(), "original of {key:?} kept");
            assert!(!to.contains(key).unwrap(), "copy of {key:?} removed");
        }
    }

    #[test]
    fn a_copy_that_cannot_be_removed_again_is_reported() {
        let system = memory(CredentialBackendKind::System);
        let keys = [
            SecretKey::sasl_password("ircnet"),
            SecretKey::server_password("ircnet"),
        ];
        for key in &keys {
            system.set(key, &Secret::new("v")).unwrap();
        }
        let to = CredentialStore::with_backend(Arc::new(FailingAfter {
            inner: MemoryBackend::failing_deletes(CredentialBackendKind::LocalFile),
            allowed: Mutex::new(1),
        }));
        let failed = copy_secrets(&system, &to, &keys, &Default::default()).unwrap_err();
        // Only the copy that was made, not the one that was never written.
        assert_eq!(failed.left, &keys[..1]);
        assert!(matches!(failed.error, CredentialError::Unavailable(_)));
    }

    /// A backend whose `set` returns an error, after storing the value when
    /// `stores` is set, as a failed directory flush does (#2049).
    struct FailingSet {
        inner: MemoryBackend,
        stores: bool,
        unreadable: bool,
    }

    impl CredentialBackend for FailingSet {
        fn kind(&self) -> CredentialBackendKind {
            self.inner.kind()
        }

        fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
            if self.unreadable {
                return Err(CredentialError::Io("read refused".into()));
            }
            self.inner.get(key)
        }

        fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
            if self.stores {
                self.inner.set(key, value)?;
            }
            Err(CredentialError::Io("flush failed".into()))
        }

        fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
            self.inner.delete(key)
        }
    }

    /// Copies `"new"` into a [`FailingSet`] that already holds `before`, and
    /// returns what is reported as left and what the target then holds.
    fn copy_into_failing(
        inner: MemoryBackend,
        before: Option<&str>,
        stores: bool,
        unreadable: bool,
    ) -> (Vec<SecretKey>, Option<String>) {
        let system = memory(CredentialBackendKind::System);
        let key = SecretKey::sasl_password("ircnet");
        system.set(&key, &Secret::new("new")).unwrap();
        if let Some(before) = before {
            inner.set(&key, &Secret::new(before)).unwrap();
        }
        let target = Arc::new(FailingSet {
            inner,
            stores,
            unreadable,
        });
        let to = CredentialStore::with_backend(target.clone());
        let failed = copy_secrets(
            &system,
            &to,
            std::slice::from_ref(&key),
            &Default::default(),
        )
        .unwrap_err();
        assert!(system.contains(&key).unwrap());
        let held = target.inner.get(&key).unwrap();
        (failed.left, held.map(|value| value.expose().to_owned()))
    }

    #[test]
    fn a_copy_stored_by_a_failed_write_is_removed_or_reported() {
        let kind = CredentialBackendKind::LocalFile;
        let key = SecretKey::sasl_password("ircnet");
        let (left, held) = copy_into_failing(MemoryBackend::new(kind), None, true, false);
        assert!(left.is_empty() && held.is_none());

        let inner = MemoryBackend::failing_deletes(kind);
        let (left, held) = copy_into_failing(inner, None, true, false);
        assert_eq!(left, std::slice::from_ref(&key));
        assert_eq!(held.as_deref(), Some("new"));
    }

    #[test]
    fn a_failed_write_does_not_delete_another_value_in_the_target() {
        let inner = MemoryBackend::new(CredentialBackendKind::LocalFile);
        let (left, held) = copy_into_failing(inner, Some("earlier"), false, false);
        assert!(left.is_empty());
        assert_eq!(held.as_deref(), Some("earlier"));

        // Unreadable: what is there cannot be told, so it is only reported.
        let inner = MemoryBackend::new(CredentialBackendKind::LocalFile);
        let (left, held) = copy_into_failing(inner, Some("earlier"), false, true);
        assert_eq!(left, [SecretKey::sasl_password("ircnet")]);
        assert_eq!(held.as_deref(), Some("earlier"));
    }

    /// A local file whose `set` fails after storing the value, and where
    /// another program writes the key right after it is read back.
    struct RacedReadBack {
        inner: LocalFileBackend,
        path: PathBuf,
        writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    }

    impl CredentialBackend for RacedReadBack {
        fn kind(&self) -> CredentialBackendKind {
            self.inner.kind()
        }

        fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
            let read = self.inner.get(key);
            let other =
                CredentialStore::with_backend(Arc::new(LocalFileBackend::new(self.path.clone())));
            let key = key.clone();
            let (done, finished) = std::sync::mpsc::channel();
            *self.writer.lock().unwrap() = Some(std::thread::spawn(move || {
                other.set(&key, &Secret::new("newer")).unwrap();
                let _ = done.send(());
            }));
            // Long enough for the write to land if nothing holds it back.
            let _ = finished.recv_timeout(std::time::Duration::from_millis(500));
            read
        }

        fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
            self.inner.set(key, value)?;
            Err(CredentialError::Io("flush failed".into()))
        }

        fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
            self.inner.delete(key)
        }

        fn write_lock_file(&self) -> Option<PathBuf> {
            self.inner.write_lock_file()
        }
    }

    #[test]
    fn a_write_made_while_a_failed_copy_is_removed_is_kept() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("credentials.json");
        let system = memory(CredentialBackendKind::System);
        let key = SecretKey::sasl_password("ircnet");
        system.set(&key, &Secret::new("new")).unwrap();
        let target = Arc::new(RacedReadBack {
            inner: LocalFileBackend::new(path.clone()),
            path,
            writer: Mutex::new(None),
        });
        let to = CredentialStore::with_backend(target.clone());
        let failed = copy_secrets(
            &system,
            &to,
            std::slice::from_ref(&key),
            &Default::default(),
        )
        .unwrap_err();
        target
            .writer
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .join()
            .unwrap();
        assert!(failed.left.is_empty());
        let held = target.inner.get(&key).unwrap().unwrap();
        assert_eq!(held.expose(), "newer");
        assert_eq!(system.get(&key).unwrap().unwrap().expose(), "new");
    }

    #[test]
    fn unavailable_backend_fails_without_fallback() {
        let broken = CredentialStore::with_backend(Arc::new(MemoryBackend::unavailable(
            CredentialBackendKind::System,
        )));
        let key = SecretKey::sasl_password("ircnet");
        assert!(matches!(
            broken.set(&key, &Secret::new("x")),
            Err(CredentialError::Unavailable(_))
        ));
        let local = memory(CredentialBackendKind::LocalFile);
        let copied = copy_secrets(&broken, &local, &[key], &Default::default()).unwrap();
        assert!(copied.remove_originals(&broken).is_empty());
        assert!(copied.source_unavailable);
        assert_eq!(copied.count(), 0);
    }

    #[test]
    fn local_file_round_trip_and_permissions() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cayenchat").join("credentials.json");
        let backend = LocalFileBackend::new(path.clone());
        let store = CredentialStore::with_backend(Arc::new(backend));
        let key = SecretKey::server_password("custom-1");
        assert!(store.get(&key).unwrap().is_none());
        store.set(&key, &Secret::new("local-secret")).unwrap();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "local-secret");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("connection/custom-1/server-password"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let dir_mode = fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(dir_mode & 0o077, 0);
            // A file made readable by others is restricted again before use.
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            store.get(&key).unwrap();
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        store.delete(&key).unwrap();
        assert!(store.get(&key).unwrap().is_none());
        assert!(!fs::read_to_string(&path).unwrap().contains("local-secret"));
        // No temporary files are left behind: the file and its lock files.
        let mut names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "credentials.json",
                "credentials.lock",
                "credentials.write.lock"
            ]
        );
    }

    #[test]
    fn local_file_write_is_refused_when_the_programs_lock_is_unavailable() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("credentials.json");
        fs::write(&path, r#"{"irc":"keep"}"#).unwrap();
        // A directory where the lock file belongs cannot be locked.
        fs::create_dir(lock_file_beside(&path)).unwrap();
        let backend = LocalFileBackend::new(path.clone());
        let key = SecretKey::server_password("x");
        assert!(backend.set(&key, &Secret::new("v".to_owned())).is_err());
        assert!(backend.delete(&key).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"irc":"keep"}"#);
    }

    #[test]
    fn local_file_errors_do_not_contain_secrets() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("credentials.json");
        fs::write(&path, "{\"version\":1,\"secrets\":{\"a\":\"leak-me\"").unwrap();
        let store = CredentialStore::with_backend(Arc::new(LocalFileBackend::new(path)));
        let error = store.get(&SecretKey::sasl_password("a")).unwrap_err();
        assert!(!error.to_string().contains("leak-me"));
        assert!(!format!("{error:?}").contains("leak-me"));
    }

    /// OS entries in memory. `prompts` counts reads of existing entries, the
    /// reads that make macOS ask for the login password.
    #[derive(Default)]
    struct FakeEntries {
        entries: Mutex<BTreeMap<String, String>>,
        prompts: Mutex<usize>,
        writes: Mutex<usize>,
        /// How many of the next writes are refused.
        refuse_writes: Mutex<usize>,
        refused_writes: Mutex<usize>,
        /// An entry whose removal is refused.
        refuse_remove: Mutex<Option<String>>,
    }

    impl FakeEntries {
        fn prompts(&self) -> usize {
            *self.prompts.lock().unwrap()
        }

        fn writes(&self) -> usize {
            *self.writes.lock().unwrap()
        }

        fn names(&self) -> Vec<String> {
            self.entries.lock().unwrap().keys().cloned().collect()
        }
    }

    impl EntryStore for FakeEntries {
        fn read(&self, name: &str) -> Result<Option<String>, CredentialError> {
            let value = self.entries.lock().unwrap().get(name).cloned();
            if value.is_some() {
                *self.prompts.lock().unwrap() += 1;
            }
            Ok(value)
        }

        fn write(&self, name: &str, value: &str) -> Result<(), CredentialError> {
            let mut refuse = self.refuse_writes.lock().unwrap();
            if *refuse > 0 {
                *refuse -= 1;
                *self.refused_writes.lock().unwrap() += 1;
                return Err(CredentialError::Access("test write refusal".into()));
            }
            *self.writes.lock().unwrap() += 1;
            self.entries
                .lock()
                .unwrap()
                .insert(name.to_owned(), value.to_owned());
            Ok(())
        }

        fn remove(&self, name: &str) -> Result<(), CredentialError> {
            if self.refuse_remove.lock().unwrap().as_deref() == Some(name) {
                return Err(CredentialError::Access("test removal refusal".into()));
            }
            self.entries.lock().unwrap().remove(name);
            Ok(())
        }
    }

    fn vault(entries: &Arc<FakeEntries>) -> CredentialStore {
        CredentialStore::with_backend(Arc::new(VaultBackend::new(entries.clone())))
    }

    #[test]
    fn vault_reads_the_store_once_for_all_secrets() {
        let entries = Arc::new(FakeEntries::default());
        let keys = [
            SecretKey::server_password("ircnet"),
            SecretKey::sasl_password("ircnet"),
            SecretKey::uploader_token("imgbb"),
        ];
        let first = vault(&entries);
        for (index, key) in keys.iter().enumerate() {
            first
                .set(key, &Secret::new(format!("secret-{index}")))
                .unwrap();
        }
        assert_eq!(entries.names(), [VAULT_ENTRY]);

        let before = entries.prompts();
        // A new process: every lookup, present or not, costs one prompt.
        let second = vault(&entries);
        for (index, key) in keys.iter().enumerate() {
            let value = second.get(key).unwrap().unwrap();
            assert_eq!(value.expose(), format!("secret-{index}"));
            assert!(second.contains(key).unwrap());
        }
        assert!(!second.contains(&SecretKey::sasl_password("other")).unwrap());
        assert!(!second.contains(&SecretKey::sasl_password("other")).unwrap());
        assert_eq!(entries.prompts() - before, 1);
    }

    /// CayenChat and Cayenslate are two processes over one vault (#1587): a
    /// secret one saves after the other has read the vault is not deleted by
    /// the other's next write, and each product's translation server key is
    /// its own.
    #[test]
    fn vault_writes_keep_what_another_process_saved() {
        let entries = Arc::new(FakeEntries::default());
        let chat = vault(&entries);
        let slate = vault(&entries);
        let password = SecretKey::sasl_password("ircnet");
        chat.set(&SecretKey::TranslationServerKey, &Secret::new("chat-key"))
            .unwrap();
        // Cayenslate reads the vault now, and CayenChat saves a password after.
        assert!(
            slate
                .get(&SecretKey::CayenslateServerKey)
                .unwrap()
                .is_none()
        );
        chat.set(&password, &Secret::new("pass")).unwrap();
        slate
            .set(&SecretKey::CayenslateServerKey, &Secret::new("slate-key"))
            .unwrap();

        let fresh = vault(&entries);
        assert_eq!(fresh.get(&password).unwrap().unwrap().expose(), "pass");
        assert_eq!(
            fresh
                .get(&SecretKey::TranslationServerKey)
                .unwrap()
                .unwrap()
                .expose(),
            "chat-key"
        );
        assert_eq!(
            fresh
                .get(&SecretKey::CayenslateServerKey)
                .unwrap()
                .unwrap()
                .expose(),
            "slate-key"
        );
        // Deleting one product's key leaves the other's.
        slate.delete(&SecretKey::CayenslateServerKey).unwrap();
        let after = vault(&entries);
        assert!(
            after
                .get(&SecretKey::CayenslateServerKey)
                .unwrap()
                .is_none()
        );
        assert!(
            after
                .get(&SecretKey::TranslationServerKey)
                .unwrap()
                .is_some()
        );
        assert_ne!(
            SecretKey::CayenslateServerKey.name(),
            SecretKey::TranslationServerKey.name()
        );
    }

    /// Vault accesses of each step of a switch to the local file and back
    /// (#2083): every read of the entry and every write may ask the user.
    #[test]
    fn a_switch_reads_and_writes_the_vault_once_per_step() {
        let entries = Arc::new(FakeEntries::default());
        let keys = [
            SecretKey::server_password("ircnet"),
            SecretKey::sasl_password("ircnet"),
            SecretKey::uploader_token("imgbb"),
        ];
        for key in &keys {
            vault(&entries).set(key, &Secret::new(key.name())).unwrap();
        }
        // A new process.
        let system = vault(&entries);
        let local = memory(CredentialBackendKind::LocalFile);
        let mut seen = (entries.prompts(), entries.writes());
        let mut step = || {
            let now = (entries.prompts(), entries.writes());
            let used = (now.0 - seen.0, now.1 - seen.1);
            seen = now;
            used
        };
        let show = |store: &CredentialStore| {
            for key in &keys {
                assert!(store.contains(key).unwrap());
            }
        };

        show(&system);
        assert_eq!(step(), (1, 0), "showing the settings");
        show(&system);
        assert_eq!(step(), (0, 0), "showing them again");

        let copied = copy_secrets(&system, &local, &keys, &Default::default()).unwrap();
        assert_eq!(step(), (0, 0), "reading what to move out");
        assert!(copied.remove_originals(&system).is_empty());
        assert_eq!(step(), (1, 1), "removing the originals");

        let copied = copy_secrets(&local, &system, &keys, &Default::default()).unwrap();
        assert_eq!(step(), (1, 1), "saving what moves back");
        assert!(copied.remove_originals(&local).is_empty());
        assert_eq!(step(), (0, 0), "removing the local originals");
        show(&system);
        assert_eq!(step(), (0, 0), "showing them after the switch");
        // What reached the store, as another process reads it.
        let stored = vault(&entries);
        for key in &keys {
            assert_eq!(stored.get(key).unwrap().unwrap().expose(), key.name());
        }
    }

    /// A refused write of the whole vault stored nothing, so nothing is
    /// removed afterwards: what the target already held stays, and the store
    /// is not asked again (#2083).
    #[test]
    fn a_refused_vault_write_leaves_what_the_vault_already_held() {
        let keys = [
            SecretKey::server_password("ircnet"),
            SecretKey::sasl_password("ircnet"),
            SecretKey::uploader_token("imgbb"),
        ];
        // Refused once, and every time.
        for refusals in [1, usize::MAX] {
            let entries = Arc::new(FakeEntries::default());
            let local = memory(CredentialBackendKind::LocalFile);
            for key in &keys {
                local.set(key, &Secret::new(key.name())).unwrap();
            }
            for key in &keys[1..] {
                vault(&entries).set(key, &Secret::new(key.name())).unwrap();
            }
            let system = vault(&entries);
            let (reads, writes) = (entries.prompts(), entries.writes());

            *entries.refuse_writes.lock().unwrap() = refusals;
            let failed = copy_secrets(&local, &system, &keys, &Default::default()).unwrap_err();

            assert!(failed.left.is_empty());
            assert_eq!(entries.prompts() - reads, 1);
            assert_eq!(entries.writes(), writes);
            assert_eq!(*entries.refused_writes.lock().unwrap(), 1);
            assert_eq!(system.write_failures(), 1);
            let stored = vault(&entries);
            assert!(!stored.contains(&keys[0]).unwrap());
            for key in &keys[1..] {
                assert_eq!(stored.get(key).unwrap().unwrap().expose(), key.name());
            }
            for key in &keys {
                assert!(local.contains(key).unwrap());
            }
        }
    }

    /// An empty value in the source deletes the secret from the target, as
    /// saving it does, instead of being stored as an empty password.
    #[test]
    fn copying_an_empty_value_deletes_it_from_the_target() {
        let empty = SecretKey::server_password("ircnet");
        let filled = SecretKey::sasl_password("ircnet");
        let source = MemoryBackend::new(CredentialBackendKind::LocalFile);
        source.set(&empty, &Secret::default()).unwrap();
        source.set(&filled, &Secret::new("sasl")).unwrap();
        let source = CredentialStore::with_backend(Arc::new(source));
        let entries = Arc::new(FakeEntries::default());

        for target in [vault(&entries), memory(CredentialBackendKind::System)] {
            target.set(&empty, &Secret::new("old")).unwrap();
            let writes = entries.writes();
            copy_secrets(
                &source,
                &target,
                &[empty.clone(), filled.clone()],
                &Default::default(),
            )
            .unwrap();
            assert!(!target.contains(&empty).unwrap());
            assert_eq!(target.get(&filled).unwrap().unwrap().expose(), "sasl");
            assert!(entries.writes() - writes <= 1);
        }
        assert!(!vault(&entries).contains(&empty).unwrap());
    }

    /// An empty value whose old separate entry cannot be removed fails the
    /// copy, or the old password would come back after a restart.
    #[test]
    fn copying_an_empty_value_fails_while_the_old_entry_cannot_be_removed() {
        let empty = SecretKey::server_password("ircnet");
        let filled = SecretKey::sasl_password("ircnet");
        let other = SecretKey::uploader_token("imgbb");
        let source = MemoryBackend::new(CredentialBackendKind::LocalFile);
        source.set(&empty, &Secret::default()).unwrap();
        source.set(&filled, &Secret::new("sasl")).unwrap();
        let source = CredentialStore::with_backend(Arc::new(source));
        let entries = Arc::new(FakeEntries::default());
        vault(&entries).set(&other, &Secret::new("kept")).unwrap();
        entries.write(&empty.name(), "old").unwrap();
        *entries.refuse_remove.lock().unwrap() = Some(empty.name());
        let target = vault(&entries);
        let keys = [empty.clone(), filled.clone()];
        let writes = entries.writes();

        // Trying again in the same run fails again.
        for _ in 0..2 {
            let failed = copy_secrets(&source, &target, &keys, &Default::default()).unwrap_err();
            assert!(failed.left.is_empty());
        }

        assert_eq!(entries.writes(), writes);
        assert!(source.contains(&filled).unwrap());
        assert_eq!(
            vault(&entries).get(&other).unwrap().unwrap().expose(),
            "kept"
        );

        *entries.refuse_remove.lock().unwrap() = None;
        copy_secrets(&source, &target, &keys, &Default::default()).unwrap();
        let reopened = vault(&entries);
        assert!(!reopened.contains(&empty).unwrap());
        assert_eq!(reopened.get(&filled).unwrap().unwrap().expose(), "sasl");
    }

    /// The batched write and delete keep the originals and report every key
    /// when the vault cannot be written (#2083).
    #[test]
    fn a_switch_with_an_unwritable_vault_keeps_originals_and_reports_them() {
        let entries = Arc::new(FakeEntries::default());
        let system = vault(&entries);
        let local = memory(CredentialBackendKind::LocalFile);
        let keys = [
            SecretKey::server_password("ircnet"),
            SecretKey::sasl_password("ircnet"),
        ];
        for key in &keys {
            local.set(key, &Secret::new("dummy")).unwrap();
        }

        *entries.refuse_writes.lock().unwrap() = usize::MAX;
        let failed = copy_secrets(&local, &system, &keys, &Default::default()).unwrap_err();
        assert!(failed.left.is_empty());
        for key in &keys {
            assert!(local.contains(key).unwrap());
            assert!(!system.contains(key).unwrap());
        }

        *entries.refuse_writes.lock().unwrap() = 0;
        let copied = copy_secrets(&local, &system, &keys, &Default::default()).unwrap();
        *entries.refuse_writes.lock().unwrap() = usize::MAX;
        let failures = system.write_failures();
        assert_eq!(copied.remove_copies(&system), keys);
        assert_eq!(system.write_failures() - failures, keys.len());
        for key in &keys {
            assert!(system.contains(key).unwrap());
        }
    }

    #[test]
    fn vault_skips_unchanged_writes_and_deletes() {
        let entries = Arc::new(FakeEntries::default());
        let store = vault(&entries);
        let key = SecretKey::sasl_password("ircnet");
        store.set(&key, &Secret::new("pass")).unwrap();
        store.set(&key, &Secret::new("pass")).unwrap();
        store.delete(&SecretKey::server_password("ircnet")).unwrap();
        assert_eq!(entries.writes(), 1);
        store.delete(&key).unwrap();
        assert_eq!(entries.writes(), 2);
        assert!(vault(&entries).get(&key).unwrap().is_none());
    }

    #[test]
    fn vault_moves_separate_entries_in_once() {
        let entries = Arc::new(FakeEntries::default());
        let old = SecretKey::sasl_password("ircnet");
        let stale = SecretKey::server_password("ircnet");
        entries.write(&old.name(), "old-sasl").unwrap();
        entries.write(&stale.name(), "old-pass").unwrap();

        let store = vault(&entries);
        assert_eq!(store.get(&old).unwrap().unwrap().expose(), "old-sasl");
        // Replacing or deleting a secret also drops its old separate entry.
        store.delete(&stale).unwrap();
        assert_eq!(entries.names(), [VAULT_ENTRY]);
        assert!(store.get(&stale).unwrap().is_none());

        let prompts = entries.prompts();
        let next = vault(&entries);
        assert_eq!(next.get(&old).unwrap().unwrap().expose(), "old-sasl");
        assert!(next.get(&stale).unwrap().is_none());
        assert_eq!(entries.prompts(), prompts + 1);
    }

    #[test]
    fn vault_rejects_unreadable_data_without_leaking_it() {
        let entries = Arc::new(FakeEntries::default());
        entries
            .write(VAULT_ENTRY, "{\"secrets\":\"leak-me\"")
            .unwrap();
        let error = vault(&entries)
            .get(&SecretKey::sasl_password("a"))
            .unwrap_err();
        assert!(matches!(error, CredentialError::Format(_)));
        assert!(!format!("{error} {error:?}").contains("leak-me"));
    }

    /// Two programs over one OS store: each sees what the other saved,
    /// changed and deleted, whatever it read before.
    fn programs_see_each_others_changes(open: impl Fn() -> CredentialStore) {
        let (one, other) = (open(), open());
        let key = SecretKey::sasl_password("ircnet");
        let value = |store: &CredentialStore| {
            store
                .get(&key)
                .unwrap()
                .map(|secret| secret.expose().to_owned())
        };
        assert_eq!(value(&one), None);
        other.set(&key, &Secret::new("first")).unwrap();
        assert_eq!(value(&one).as_deref(), Some("first"));
        other.set(&key, &Secret::new("second")).unwrap();
        assert_eq!(value(&one).as_deref(), Some("second"));
        other.delete(&key).unwrap();
        assert_eq!(value(&one), None);
        // Nor does a remembered value or absence skip a write or a delete.
        one.set(&key, &Secret::new("second")).unwrap();
        assert_eq!(value(&other).as_deref(), Some("second"));
        assert_eq!(value(&one).as_deref(), Some("second"));
        other.delete(&key).unwrap();
        one.set(&key, &Secret::new("second")).unwrap();
        assert_eq!(value(&other).as_deref(), Some("second"));
        one.delete(&key).unwrap();
        assert_eq!(value(&other), None);
        other.set(&key, &Secret::new("third")).unwrap();
        one.delete(&key).unwrap();
        assert_eq!(value(&other), None);
    }

    #[test]
    fn entry_backends_see_each_others_changes() {
        let entries = Arc::new(FakeEntries::default());
        programs_see_each_others_changes(|| {
            CredentialStore::with_backend(Arc::new(EntryBackend::new(entries.clone())))
        });
    }

    #[test]
    fn vaults_see_each_others_changes_and_read_again_only_after_one() {
        let directory = tempfile::tempdir().unwrap();
        let lock = directory.path().join("credentials.lock");
        let entries = Arc::new(FakeEntries::default());
        let open = || {
            CredentialStore::with_backend(Arc::new(
                VaultBackend::new(entries.clone()).with_lock_file(lock.clone()),
            ))
        };
        programs_see_each_others_changes(open);

        let (one, other) = (open(), open());
        let key = SecretKey::server_password("ircnet");
        other.set(&key, &Secret::new("kept")).unwrap();
        assert!(one.contains(&key).unwrap());
        let prompts = entries.prompts();
        assert!(one.contains(&key).unwrap());
        assert!(!one.contains(&SecretKey::sasl_key("ircnet")).unwrap());
        assert_eq!(entries.prompts(), prompts);
    }

    /// Entries whose next vault write waits for a reader of another vault
    /// that starts during it, after the stamp was replaced.
    #[derive(Default)]
    struct ReadDuringWrite {
        inner: FakeEntries,
        reader: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        running: Mutex<Option<std::thread::JoinHandle<()>>>,
    }

    impl EntryStore for ReadDuringWrite {
        fn read(&self, name: &str) -> Result<Option<String>, CredentialError> {
            self.inner.read(name)
        }

        fn write(&self, name: &str, value: &str) -> Result<(), CredentialError> {
            if let Some(reader) = self.reader.lock().unwrap().take() {
                *self.running.lock().unwrap() = Some(std::thread::spawn(reader));
                // Long enough for an unlocked read to finish.
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            self.inner.write(name, value)
        }

        fn remove(&self, name: &str) -> Result<(), CredentialError> {
            self.inner.remove(name)
        }
    }

    #[test]
    fn a_vault_read_during_a_write_waits_for_it() {
        let directory = tempfile::tempdir().unwrap();
        let lock = directory.path().join("credentials.lock");
        let entries = Arc::new(ReadDuringWrite::default());
        let open = || {
            CredentialStore::with_backend(Arc::new(
                VaultBackend::new(entries.clone()).with_lock_file(lock.clone()),
            ))
        };
        let (writer, other) = (open(), open());
        let key = SecretKey::sasl_password("ircnet");
        writer.set(&key, &Secret::new("old")).unwrap();
        let (during, asked) = (other.clone(), key.clone());
        *entries.reader.lock().unwrap() = Some(Box::new(move || {
            during.get(&asked).unwrap();
        }));
        writer.delete(&key).unwrap();
        let reader = entries.running.lock().unwrap().take().unwrap();
        reader.join().unwrap();
        assert!(!other.contains(&key).unwrap());
    }

    #[test]
    fn a_locked_switch_holds_back_other_writers_until_it_ends() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("credentials.json");
        let open = || CredentialStore::with_backend(Arc::new(LocalFileBackend::new(path.clone())));
        let key = SecretKey::sasl_password("ircnet");
        open().set(&key, &Secret::new("v")).unwrap();
        // Both stores use one lock file, taken once.
        let locked = CredentialStore::lock_for_switch(&[open(), open()]).unwrap();
        let [from, to] = &locked[..] else {
            panic!("two stores");
        };
        let (done, deleted) = std::sync::mpsc::channel();
        let (other, asked) = (open(), key.clone());
        let writer = std::thread::spawn(move || {
            done.send(other.delete(&asked)).unwrap();
        });
        let wait = std::time::Duration::from_millis(200);
        assert!(deleted.recv_timeout(wait).is_err(), "not during the switch");
        assert!(from.contains(&key).unwrap());
        // The switch's own writes go on.
        to.set(&key, &Secret::new("moved")).unwrap();
        drop(locked);
        writer.join().unwrap();
        assert_eq!(deleted.recv().unwrap(), Ok(()));
        assert!(!open().contains(&key).unwrap());
    }

    #[test]
    fn a_stamp_that_cannot_be_read_is_an_error_not_an_absent_secret() {
        let directory = tempfile::tempdir().unwrap();
        let lock = directory.path().join("credentials.lock");
        fs::create_dir(lock.with_extension("stamp")).unwrap();
        let entries = Arc::new(FakeEntries::default());
        let vault = VaultBackend::new(entries).with_lock_file(lock);
        assert!(matches!(
            vault.get(&SecretKey::sasl_password("ircnet")),
            Err(CredentialError::Io(_))
        ));
    }

    /// A vault whose lock cannot be taken is not read: what a writer is
    /// about to replace must not be kept.
    #[test]
    fn a_vault_that_cannot_be_locked_is_not_read() {
        let directory = tempfile::tempdir().unwrap();
        let lock = directory.path().join("credentials.lock");
        fs::create_dir(&lock).unwrap();
        let entries = Arc::new(FakeEntries::default());
        let vault = VaultBackend::new(entries).with_lock_file(lock);
        assert!(matches!(
            vault.get(&SecretKey::sasl_password("ircnet")),
            Err(CredentialError::Io(_))
        ));
    }

    /// Answers one read, then stops.
    struct FailingReads(MemoryBackend, AtomicUsize);

    impl CredentialBackend for FailingReads {
        fn kind(&self) -> CredentialBackendKind {
            self.0.kind()
        }
        fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
            if self.1.fetch_add(1, Ordering::SeqCst) > 0 {
                return Err(CredentialError::Unavailable("gone".into()));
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

    #[test]
    fn a_source_that_fails_midway_stops_the_switch() {
        let from = CredentialStore::with_backend(Arc::new(FailingReads(
            MemoryBackend::new(CredentialBackendKind::System),
            AtomicUsize::new(0),
        )));
        let to = memory(CredentialBackendKind::LocalFile);
        let keys = [
            SecretKey::server_password("ircnet"),
            SecretKey::sasl_password("ircnet"),
        ];
        from.set(&keys[0], &Secret::new("pass")).unwrap();
        assert!(copy_secrets(&from, &to, &keys, &Default::default()).is_err());
        assert!(!to.contains(&keys[0]).unwrap());
    }

    /// Touches the real OS store, so it only runs on request:
    /// `cargo test -p cayenchat-storage -- --ignored`. Without a Secret
    /// Service (for example in a container without D-Bus) the probe must
    /// report the store as unavailable instead of failing another way.
    #[test]
    #[ignore]
    fn system_store_probe_reports_availability() {
        match SystemBackend::probe() {
            Ok(()) => {}
            Err(error) => {
                assert!(
                    matches!(
                        error,
                        CredentialError::Unavailable(_) | CredentialError::Access(_)
                    ),
                    "{error:?}"
                );
                eprintln!("system store unavailable: {error}");
            }
        }
    }

    // XDG paths are Unix paths; `/xdg` is not absolute on Windows.
    #[cfg(unix)]
    #[test]
    fn xdg_config_home_is_respected() {
        assert_eq!(
            xdg_config_home(Some("/xdg".into()), Some("/home/u".into())),
            Some(PathBuf::from("/xdg"))
        );
        assert_eq!(
            xdg_config_home(Some("relative".into()), Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.config"))
        );
        assert_eq!(
            xdg_config_home(None, Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.config"))
        );
        assert_eq!(xdg_config_home(None, None), None);
    }
}
