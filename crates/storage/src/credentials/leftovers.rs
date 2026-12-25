// SPDX-License-Identifier: MPL-2.0
//! The originals a switch of the credential backend could not delete (#1208).
//!
//! After a switch the copies in the new store are the live secrets, and the
//! originals in the old store are only leftovers, plaintext ones when the old
//! store was the local file. The switch itself stands whatever happens to
//! them, so the ones that remain are written to a small file beside the
//! credential file and survive a restart: the settings window keeps warning
//! about them and can try the deletion again.
//!
//! The record holds only the names of the keys (internal profile IDs and
//! channel names, the same names every backend files secrets under), never a
//! value, a hash or a part of one. A retry deletes an original only after it
//! has read it and the live copy and found them equal, so it never removes a
//! secret that is not also safe in the store in use, and never one that was
//! changed or re-created since the switch.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::{CredentialBackendKind, CredentialError, CredentialStore, SecretKey};

const VERSION: u32 = 1;

/// Where the record is: next to the local credential file.
pub fn path() -> Result<PathBuf, String> {
    super::local_credentials_path().map(|path| path.with_file_name("credential-leftovers.json"))
}

/// Keys whose original is still in a store, per store.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leftovers {
    #[serde(default)]
    system: Vec<SecretKey>,
    #[serde(default)]
    local_file: Vec<SecretKey>,
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    #[serde(flatten)]
    leftovers: Leftovers,
}

/// What a retry did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Retried {
    /// Originals deleted now.
    pub removed: usize,
    /// Originals that were already gone.
    pub gone: usize,
    /// Originals kept because the live store does not hold the same value, so
    /// they cannot be shown to be a safe copy (changed, removed or never
    /// copied since the switch). They need a person.
    pub unconfirmed: usize,
    /// Originals kept because a store could not be read or the delete failed.
    pub failed: usize,
}

impl Leftovers {
    fn list(&self, kind: CredentialBackendKind) -> &Vec<SecretKey> {
        match kind {
            CredentialBackendKind::System => &self.system,
            CredentialBackendKind::LocalFile => &self.local_file,
        }
    }

    fn list_mut(&mut self, kind: CredentialBackendKind) -> &mut Vec<SecretKey> {
        match kind {
            CredentialBackendKind::System => &mut self.system,
            CredentialBackendKind::LocalFile => &mut self.local_file,
        }
    }

    /// The keys whose original `kind`'s store may still hold, whether or not
    /// that store is the one in use.
    pub fn keys(&self, kind: CredentialBackendKind) -> &[SecretKey] {
        self.list(kind)
    }

    /// Every store other than `live` that may still hold an original, with its
    /// keys. What `live` holds is what is in use, not a leftover.
    pub fn pending(
        &self,
        live: CredentialBackendKind,
    ) -> impl Iterator<Item = (CredentialBackendKind, &[SecretKey])> {
        [
            CredentialBackendKind::System,
            CredentialBackendKind::LocalFile,
        ]
        .into_iter()
        .filter(move |kind| *kind != live)
        .map(|kind| (kind, self.list(kind).as_slice()))
        .filter(|(_, keys)| !keys.is_empty())
    }

    /// Whether anything is recorded for a store other than `live`.
    pub fn has_pending(&self, live: CredentialBackendKind) -> bool {
        self.pending(live).next().is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.system.is_empty() && self.local_file.is_empty()
    }

    /// Records that `keys` may still be in `kind`'s store.
    pub fn add(&mut self, kind: CredentialBackendKind, keys: &[SecretKey]) {
        let list = self.list_mut(kind);
        list.extend(keys.iter().cloned());
        list.sort();
        list.dedup();
    }

    /// Drops what is recorded for `kind`'s store: it became the store in use,
    /// so what it holds is live, not a leftover.
    pub fn forget(&mut self, kind: CredentialBackendKind) {
        self.list_mut(kind).clear();
    }

    /// Drops the recorded `keys` of `kind`'s store (they were deleted).
    pub fn remove(&mut self, kind: CredentialBackendKind, keys: &[SecretKey]) {
        self.list_mut(kind).retain(|key| !keys.contains(key));
    }

    /// Before a switch from `from` to `to`: refuses it while `to` holds a
    /// recorded original whose secret cannot be found in `from`, the store in
    /// use (deleted there, or `from` cannot be read). Switching might bring a
    /// deleted secret back, and the record cannot tell the original from a
    /// value saved there since, so nothing is deleted: a person removes it.
    pub fn check_deleted(
        &self,
        from: &CredentialStore,
        to: &CredentialStore,
    ) -> Result<(), CredentialError> {
        for key in self.list(to.kind()) {
            if to.get(key)?.is_none() {
                continue;
            }
            match from.get(key) {
                Ok(Some(_)) => {}
                Ok(None) | Err(CredentialError::Unavailable(_)) => {
                    return Err(CredentialError::StaleOriginals);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Reads the record. A missing file is an empty record; a file that
    /// cannot be read or understood is an error, which the caller shows
    /// instead of treating it as "nothing left".
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.kind().to_string()),
        };
        let file: File = serde_json::from_slice(&bytes)
            .map_err(|_| "the record of leftover credentials is not valid".to_owned())?;
        if file.version != VERSION {
            return Err(format!(
                "unsupported leftover credential record version {}",
                file.version
            ));
        }
        Ok(file.leftovers)
    }

    /// Writes the record to disk, replacing the old one whole. An empty
    /// record removes the file.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if self.is_empty() {
            return match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.kind().to_string()),
            };
        }
        let bytes = serde_json::to_vec_pretty(&File {
            version: VERSION,
            leftovers: self.clone(),
        })
        .map_err(|_| "could not encode the record of leftover credentials".to_owned())?;
        crate::private_file::write(path, &bytes, crate::private_file::Flush::Disk)
            .map_err(|error| error.kind().to_string())
    }

    /// Tries to delete the originals recorded for `old`'s store and updates
    /// the record. Nothing is deleted unless `old` is not the store in use
    /// (`live`), and an original is deleted only when `live` holds a secret of
    /// the same key with the same value: then deleting it loses nothing, and a
    /// value that was changed, removed or re-created since the switch (a
    /// reused ID) is left to a person. Error values are dropped, never shown.
    pub fn retry(&mut self, old: &CredentialStore, live: &CredentialStore) -> Retried {
        let mut result = Retried::default();
        let keys = self.list(old.kind()).clone();
        if old.kind() == live.kind() {
            // The store became the one in use again; its secrets are live.
            self.forget(old.kind());
            return result;
        }
        let mut done = Vec::new();
        for key in &keys {
            let original = match old.get(key) {
                Ok(Some(original)) => original,
                Ok(None) => {
                    result.gone += 1;
                    done.push(key.clone());
                    continue;
                }
                Err(_) => {
                    result.failed += 1;
                    continue;
                }
            };
            match live.get(key) {
                Ok(Some(copy)) if copy.expose() == original.expose() => {}
                Ok(_) => {
                    result.unconfirmed += 1;
                    continue;
                }
                Err(_) => {
                    result.failed += 1;
                    continue;
                }
            }
            if old.delete(key).is_ok() {
                result.removed += 1;
                done.push(key.clone());
            } else {
                result.failed += 1;
            }
        }
        self.remove(old.kind(), &done);
        result
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::credentials::{MemoryBackend, Secret};

    fn key(profile: &str) -> SecretKey {
        SecretKey::server_password(profile)
    }

    fn store(backend: &Arc<MemoryBackend>) -> CredentialStore {
        CredentialStore::with_backend(backend.clone())
    }

    #[test]
    fn a_missing_record_is_empty_and_a_damaged_one_is_an_error() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("leftovers.json");
        assert_eq!(Leftovers::load(&path), Ok(Leftovers::default()));
        fs::write(&path, b"{ not json").unwrap();
        assert!(Leftovers::load(&path).is_err());
        fs::write(&path, br#"{"version":99}"#).unwrap();
        assert!(Leftovers::load(&path).is_err());
    }

    #[test]
    fn the_record_holds_names_only_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("leftovers.json");
        let mut record = Leftovers::default();
        record.add(
            CredentialBackendKind::LocalFile,
            &[key("ircnet"), SecretKey::channel_key("ircnet", "#Rust")],
        );
        record.save(&path).unwrap();
        assert_eq!(Leftovers::load(&path), Ok(record.clone()));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("ircnet") && text.contains("#rust"), "{text}");
        // An empty record removes the file.
        record.forget(CredentialBackendKind::LocalFile);
        record.save(&path).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn a_retry_deletes_an_original_only_when_the_live_copy_is_the_same() {
        let old_backend = Arc::new(MemoryBackend::new(CredentialBackendKind::LocalFile));
        let live_backend = Arc::new(MemoryBackend::new(CredentialBackendKind::System));
        let (old, live) = (store(&old_backend), store(&live_backend));
        let same = key("same");
        let changed = key("changed");
        let removed = key("removed");
        let gone = key("gone");
        for key in [&same, &changed, &removed] {
            old.set(key, &Secret::new("plain")).unwrap();
        }
        live.set(&same, &Secret::new("plain")).unwrap();
        live.set(&changed, &Secret::new("newer")).unwrap();
        let mut record = Leftovers::default();
        record.add(
            CredentialBackendKind::LocalFile,
            &[same.clone(), changed.clone(), removed.clone(), gone],
        );

        let retried = record.retry(&old, &live);

        assert_eq!(
            retried,
            Retried {
                removed: 1,
                gone: 1,
                unconfirmed: 2,
                failed: 0
            }
        );
        assert_eq!(old.get(&same).unwrap(), None);
        // Nothing the live store does not also hold, or holds differently, is
        // deleted, and the live values are untouched.
        assert!(old.get(&changed).unwrap().is_some());
        assert!(old.get(&removed).unwrap().is_some());
        assert_eq!(live.get(&same).unwrap().unwrap().expose(), "plain");
        assert_eq!(live.get(&changed).unwrap().unwrap().expose(), "newer");
        let mut left = vec![changed, removed];
        left.sort();
        assert_eq!(record.keys(CredentialBackendKind::LocalFile), left);
    }

    #[test]
    fn a_failing_delete_stays_recorded_and_a_later_retry_succeeds() {
        let old_backend = Arc::new(MemoryBackend::failing_deletes(
            CredentialBackendKind::LocalFile,
        ));
        let live_backend = Arc::new(MemoryBackend::new(CredentialBackendKind::System));
        let (old, live) = (store(&old_backend), store(&live_backend));
        let ircnet = key("ircnet");
        old.set(&ircnet, &Secret::new("plain")).unwrap();
        live.set(&ircnet, &Secret::new("plain")).unwrap();
        let mut record = Leftovers::default();
        record.add(
            CredentialBackendKind::LocalFile,
            std::slice::from_ref(&ircnet),
        );

        assert_eq!(record.retry(&old, &live).failed, 1);
        assert_eq!(
            record.keys(CredentialBackendKind::LocalFile),
            std::slice::from_ref(&ircnet)
        );

        old_backend.set_failing_deletes(false);
        assert_eq!(record.retry(&old, &live).removed, 1);
        assert!(record.is_empty());
        assert_eq!(old.get(&ircnet).unwrap(), None);
    }

    #[test]
    fn nothing_is_deleted_while_the_store_is_in_use_or_unreadable() {
        let old_backend = Arc::new(MemoryBackend::new(CredentialBackendKind::LocalFile));
        let old = store(&old_backend);
        let ircnet = key("ircnet");
        old.set(&ircnet, &Secret::new("plain")).unwrap();
        let mut record = Leftovers::default();
        record.add(
            CredentialBackendKind::LocalFile,
            std::slice::from_ref(&ircnet),
        );

        // The live store cannot be read: no proof, nothing deleted.
        let down = CredentialStore::with_backend(Arc::new(MemoryBackend::unavailable(
            CredentialBackendKind::System,
        )));
        assert_eq!(record.retry(&old, &down).failed, 1);
        assert!(old.get(&ircnet).unwrap().is_some());
        assert!(record.has_pending(CredentialBackendKind::System));

        // The old store is the one in use again: its secret is live and the
        // record about it is dropped without deleting anything.
        let retried = record.retry(&old, &old);
        assert_eq!(retried, Retried::default());
        assert!(old.get(&ircnet).unwrap().is_some());
        assert!(record.is_empty());
    }

    #[test]
    fn what_a_store_in_use_holds_is_not_pending() {
        let mut record = Leftovers::default();
        record.add(CredentialBackendKind::LocalFile, &[key("a")]);
        assert!(record.has_pending(CredentialBackendKind::System));
        assert!(!record.has_pending(CredentialBackendKind::LocalFile));
    }
}
