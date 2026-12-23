// SPDX-License-Identifier: MPL-2.0
//! Secrets sent to a server as they are, stored together with the server
//! they were saved for (D090).
//!
//! A server password, SASL password or channel key is kept under the name
//! `bound/…` with its [`Destination`] in the same entry, so the two cannot
//! drift apart however many programs write, and whatever a backend cached.
//! [`CredentialStore::get_for`] hands the value out only for a destination
//! that entry allows. An entry under the old name, with no destination,
//! comes from an earlier version and is used only once the user has approved
//! it ([`CredentialStore::bind_unbound`]).

use serde::{Deserialize, Serialize};

use super::{CredentialError, CredentialStore, Secret, SecretKey};

/// Where a secret may be sent: the host as [`Destination::new`] folds it,
/// and the protection the connection had when it was saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Destination {
    pub host: String,
    pub tls: bool,
    pub verified: bool,
}

impl Destination {
    /// The host is folded as [`crate::ServerProfile::host_differs`] does.
    pub fn new(host: &str, use_tls: bool, verify_certificates: bool) -> Self {
        Self {
            host: host.trim().to_lowercase(),
            tls: use_tls,
            verified: use_tls && verify_certificates,
        }
    }

    /// Whether a secret saved for `self` may be sent to `now`: the same
    /// host, no less protected than it was. The port does not matter.
    pub fn allows(&self, now: &Self) -> bool {
        self.host == now.host && (!self.tls || now.tls) && (!self.verified || now.verified)
    }
}

/// A secret as saved with its destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bound {
    pub destination: Destination,
    pub value: Secret,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    #[serde(flatten)]
    destination: Destination,
    value: String,
}

impl Bound {
    fn encode(value: &Secret, destination: &Destination) -> Result<Secret, CredentialError> {
        serde_json::to_string(&Entry {
            destination: destination.clone(),
            value: value.expose().to_owned(),
        })
        .map(Secret::new)
        .map_err(|_| CredentialError::Format("could not encode a credential".into()))
    }

    /// Errors never include what was read.
    fn decode(stored: &Secret) -> Result<Self, CredentialError> {
        let entry: Entry = serde_json::from_str(stored.expose())
            .map_err(|_| CredentialError::Format("a stored credential is not valid".into()))?;
        Ok(Self {
            destination: entry.destination,
            value: Secret::new(entry.value),
        })
    }
}

/// What the store holds of a secret for a connection to one destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stored {
    Found(Secret),
    /// Saved for another destination, or with more protection: not to be sent.
    Elsewhere,
    /// Saved by an earlier version, with no destination: not to be sent
    /// until the user approves it.
    Unbound(Secret),
    Missing,
}

impl Stored {
    /// The value that may be sent.
    pub fn found(self) -> Option<Secret> {
        match self {
            Self::Found(value) => Some(value),
            _ => None,
        }
    }
}

impl CredentialStore {
    /// What the store holds of `key` for a connection to `destination`. An
    /// entry that may not be sent is read once more from below any cache,
    /// since another program may have saved since. A key whose secret is not
    /// sent as it is (see [`SecretKey::is_host_bound`]) is returned as found.
    pub fn get_for(
        &self,
        key: &SecretKey,
        destination: &Destination,
    ) -> Result<Stored, CredentialError> {
        if !key.is_host_bound() {
            return Ok(self.get(key)?.map_or(Stored::Missing, Stored::Found));
        }
        let read = || -> Result<Stored, CredentialError> {
            if let Some(stored) = self.get(&key.bound())? {
                let bound = Bound::decode(&stored)?;
                return Ok(if bound.destination.allows(destination) {
                    Stored::Found(bound.value)
                } else {
                    Stored::Elsewhere
                });
            }
            Ok(match self.get(key)? {
                Some(value) if !value.is_empty() => Stored::Unbound(value),
                _ => Stored::Missing,
            })
        };
        match read()? {
            Stored::Elsewhere | Stored::Unbound(_) => {
                self.forget(key);
                read()
            }
            stored => Ok(stored),
        }
    }

    /// Whether anything is stored for `key`, for whatever destination.
    pub fn holds(&self, key: &SecretKey) -> Result<bool, CredentialError> {
        Ok((key.is_host_bound() && self.get(&key.bound())?.is_some()) || self.get(key)?.is_some())
    }

    /// The entry of `key` with its destination, read from below any cache.
    pub fn binding(&self, key: &SecretKey) -> Result<Option<Bound>, CredentialError> {
        self.forget(key);
        self.get(&key.bound())?
            .map(|stored| Bound::decode(&stored))
            .transpose()
    }

    /// Stores `value` to be sent to `destination` only, or deletes the secret
    /// when `value` is empty.
    pub fn set_for(
        &self,
        key: &SecretKey,
        value: &Secret,
        destination: &Destination,
    ) -> Result<(), CredentialError> {
        self.set_for_if(key, value, destination, || true)
    }

    /// [`Self::set_for`] under the conditions of [`Self::set_if`].
    pub fn set_for_if(
        &self,
        key: &SecretKey,
        value: &Secret,
        destination: &Destination,
        wanted: impl Fn() -> bool,
    ) -> Result<(), CredentialError> {
        if !key.is_host_bound() {
            return self.set_if(key, value, wanted);
        }
        let _writes = self.lock_writes()?;
        if !wanted() {
            return self.refused();
        }
        if value.is_empty() {
            return self.remove(key);
        }
        self.write_bound(key, value, destination, &wanted)
    }

    /// Binds a secret saved by an earlier version to `destination`, which the
    /// user has approved. Nothing happens to it unless it is still `shown`,
    /// and `wanted` still holds. The old entry goes only once the new one is
    /// stored. A key bound meanwhile is left as it is.
    pub fn bind_unbound(
        &self,
        key: &SecretKey,
        shown: &Secret,
        destination: &Destination,
        wanted: impl Fn() -> bool,
    ) -> Result<(), CredentialError> {
        let _writes = self.lock_writes()?;
        self.forget(key);
        if self.get(&key.bound())?.is_some() {
            return Ok(());
        }
        if self.get(key)?.as_ref() != Some(shown) || !wanted() {
            return self.refused();
        }
        self.write_bound(key, shown, destination, &wanted)
    }

    /// Moves bound secrets to the destinations the user has approved for
    /// them. Nothing moves unless every entry is still as shown and `wanted`
    /// holds; a write that fails puts the ones already moved back.
    pub fn rebind_all(
        &self,
        moves: &[(SecretKey, Bound, Destination)],
        wanted: impl Fn() -> bool,
    ) -> Result<(), CredentialError> {
        let _writes = self.lock_writes()?;
        for (key, shown, _) in moves {
            if self.binding(key)?.as_ref() != Some(shown) {
                return self.refused();
            }
        }
        if !wanted() {
            return self.refused();
        }
        let put = |key: &SecretKey, value: &Secret, destination: &Destination| {
            let entry = Bound::encode(value, destination)?;
            self.counted(self.backend.set(&key.bound(), &entry))
        };
        for (at, (key, shown, destination)) in moves.iter().enumerate() {
            if let Err(error) = put(key, &shown.value, destination) {
                for (key, shown, _) in &moves[..at] {
                    let _ = put(key, &shown.value, &shown.destination);
                }
                return Err(error);
            }
        }
        Ok(())
    }

    /// The caller holds the write lock. The old entry, which nothing reads
    /// once there is a bound one, is removed after the write.
    fn write_bound(
        &self,
        key: &SecretKey,
        value: &Secret,
        destination: &Destination,
        wanted: &impl Fn() -> bool,
    ) -> Result<(), CredentialError> {
        let entry = Bound::encode(value, destination)?;
        self.counted(self.backend.set(&key.bound(), &entry))?;
        if !wanted() {
            self.counted(self.backend.delete(&key.bound()))?;
            return self.refused();
        }
        self.forget(key);
        self.counted(self.backend.delete(key))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    use super::*;
    use crate::credentials::{EntryBackend, EntryStore, VaultBackend};

    /// The system's entries, shared by the programs of one user. Writes can
    /// be made to fail.
    #[derive(Default)]
    struct Entries {
        held: Mutex<BTreeMap<String, String>>,
        full: Mutex<bool>,
    }

    impl EntryStore for Entries {
        fn read(&self, name: &str) -> Result<Option<String>, CredentialError> {
            Ok(self.held.lock().unwrap().get(name).cloned())
        }
        fn write(&self, name: &str, value: &str) -> Result<(), CredentialError> {
            if *self.full.lock().unwrap() {
                return Err(CredentialError::Io("full".into()));
            }
            self.held.lock().unwrap().insert(name.into(), value.into());
            Ok(())
        }
        fn remove(&self, name: &str) -> Result<(), CredentialError> {
            self.held.lock().unwrap().remove(name);
            Ok(())
        }
    }

    /// Two programs over the same entries, each with its own cache, for both
    /// layouts of the system store.
    fn clients(entries: &Arc<Entries>) -> [[CredentialStore; 2]; 2] {
        let entry = || CredentialStore::with_backend(Arc::new(EntryBackend::new(entries.clone())));
        let vault = || CredentialStore::with_backend(Arc::new(VaultBackend::new(entries.clone())));
        [[entry(), entry()], [vault(), vault()]]
    }

    fn at(host: &str) -> Destination {
        Destination::new(host, true, true)
    }

    fn password() -> SecretKey {
        SecretKey::server_password("p")
    }

    #[test]
    fn a_destination_allows_the_same_host_no_less_protected() {
        let saved = at(" IRC.Example.org ");
        assert!(saved.allows(&at("irc.example.org")));
        assert!(!saved.allows(&at("irc.other.org")));
        assert!(!saved.allows(&Destination::new("irc.example.org", false, true)));
        assert!(!saved.allows(&Destination::new("irc.example.org", true, false)));
        // Turning protection on never asks again.
        assert!(Destination::new("irc.example.org", false, false).allows(&saved));
        assert!(Destination::new("irc.example.org", true, false).allows(&saved));
    }

    /// #1870: another program saves the password of a server it moved the
    /// profile to, after this one read the settings and whatever it cached.
    #[test]
    fn a_password_saved_for_another_server_is_never_found() {
        for layout in 0..2 {
            let entries = Arc::new(Entries::default());
            let [first, other] = clients(&entries).into_iter().nth(layout).unwrap();
            let key = password();
            first
                .set_for(&key, &Secret::new("old"), &at("a.example"))
                .unwrap();
            other
                .set_for(&key, &Secret::new("new"), &at("b.example"))
                .unwrap();
            // Cached or read now, the old value goes only to the old server.
            let found = first.get_for(&key, &at("a.example")).unwrap().found();
            assert!(found.is_none_or(|value| value.expose() == "old"));

            let fresh = clients(&entries).into_iter().nth(layout).unwrap();
            assert_eq!(
                fresh[0].get_for(&key, &at("a.example")).unwrap(),
                Stored::Elsewhere
            );
        }
    }

    #[test]
    fn an_entry_saved_since_it_was_cached_is_read_again_before_refusing() {
        for layout in 0..2 {
            let entries = Arc::new(Entries::default());
            let [first, other] = clients(&entries).into_iter().nth(layout).unwrap();
            let key = password();
            first
                .set_for(&key, &Secret::new("old"), &at("a.example"))
                .unwrap();
            other
                .set_for(&key, &Secret::new("new"), &at("b.example"))
                .unwrap();
            assert_eq!(
                first.get_for(&key, &at("b.example")).unwrap(),
                Stored::Found(Secret::new("new"))
            );
        }
    }

    #[test]
    fn an_entry_without_a_server_waits_for_approval() {
        let entries = Arc::new(Entries::default());
        let [[store, _], _] = clients(&entries);
        let key = password();
        let here = at("a.example");
        store.set(&key, &Secret::new("legacy")).unwrap();
        let shown = Secret::new("legacy");
        assert_eq!(
            store.get_for(&key, &here).unwrap(),
            Stored::Unbound(shown.clone())
        );

        // Refused, or a write that fails: the old entry stays.
        assert!(store.bind_unbound(&key, &shown, &here, || false).is_err());
        *entries.full.lock().unwrap() = true;
        assert!(store.bind_unbound(&key, &shown, &here, || true).is_err());
        *entries.full.lock().unwrap() = false;
        assert_eq!(store.get(&key).unwrap(), Some(shown.clone()));
        assert!(store.binding(&key).unwrap().is_none());

        // Not the value that was shown.
        let other = Secret::new("other");
        assert!(store.bind_unbound(&key, &other, &here, || true).is_err());

        store.bind_unbound(&key, &shown, &here, || true).unwrap();
        assert_eq!(store.get_for(&key, &here).unwrap(), Stored::Found(shown));
        assert!(!entries.held.lock().unwrap().contains_key(&key.name()));
    }

    #[test]
    fn a_move_to_another_server_applies_only_to_what_was_shown() {
        let entries = Arc::new(Entries::default());
        let [[store, other], _] = clients(&entries);
        let key = password();
        store
            .set_for(&key, &Secret::new("value"), &at("a.example"))
            .unwrap();
        let channel = SecretKey::channel_key("p", "#a");
        store
            .set_for(&channel, &Secret::new("join"), &at("a.example"))
            .unwrap();
        let moves = || {
            [&channel, &key].map(|key| {
                let shown = store.binding(key).unwrap().unwrap();
                (key.clone(), shown, at("b.example"))
            })
        };
        let stale = moves();
        other
            .set_for(&key, &Secret::new("newer"), &at("a.example"))
            .unwrap();
        // One changed entry moves none, not even those before it.
        assert!(store.rebind_all(&stale, || true).is_err());
        assert!(store.rebind_all(&moves(), || false).is_err());
        for key in [&channel, &key] {
            let bound = store.binding(key).unwrap().unwrap();
            assert_eq!(bound.destination, at("a.example"));
        }
        store.rebind_all(&moves(), || true).unwrap();
        assert_eq!(
            store.get_for(&key, &at("b.example")).unwrap(),
            Stored::Found(Secret::new("newer"))
        );
    }

    #[test]
    fn deleting_removes_the_entry_with_its_server() {
        let entries = Arc::new(Entries::default());
        let [[store, _], _] = clients(&entries);
        let key = password();
        store.set(&key, &Secret::new("legacy")).unwrap();
        store
            .set_for(&key, &Secret::new("value"), &at("a.example"))
            .unwrap();
        store.delete(&key).unwrap();
        assert!(!store.holds(&key).unwrap());
        assert!(entries.held.lock().unwrap().is_empty());
    }
}
