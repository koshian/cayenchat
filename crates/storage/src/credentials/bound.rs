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
//! it ([`CredentialStore::bind_unbound_all`]).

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

/// The reads of one group. A store that refuses or cannot be used is not
/// asked again for the rest, which get the same error.
#[derive(Default)]
pub struct ReadGroup(Option<CredentialError>);

impl ReadGroup {
    pub fn read<T>(
        &mut self,
        read: impl FnOnce() -> Result<T, CredentialError>,
    ) -> Result<T, CredentialError> {
        if let Some(error) = &self.0 {
            return Err(error.clone());
        }
        let read = read();
        if let Err(error @ (CredentialError::Access(_) | CredentialError::Unavailable(_))) = &read {
            self.0 = Some(error.clone());
        }
        read
    }
}

impl CredentialStore {
    /// [`Self::get_for`] for several secrets, each with its own result, so
    /// one unreadable entry hides no other. A store that refuses or cannot be
    /// used is not asked again for the rest. Only entries saved for another
    /// server are read once more, all after one refresh, so a vault is not
    /// reopened once per secret.
    pub fn get_many_for(
        &self,
        entries: &[(SecretKey, Destination)],
    ) -> Vec<Result<Stored, CredentialError>> {
        // Both passes read through one group, so neither asks a store that
        // has refused.
        let mut group = ReadGroup::default();
        let mut read = |(key, destination): &(SecretKey, Destination)| {
            group.read(|| self.classify(key, destination))
        };
        let mut result: Vec<_> = entries.iter().map(&mut read).collect();
        let elsewhere: Vec<_> = (0..entries.len())
            .filter(|&at| matches!(result[at], Ok(Stored::Elsewhere)))
            .collect();
        if !elsewhere.is_empty() {
            let refresh: Vec<_> = elsewhere.iter().map(|&at| entries[at].0.clone()).collect();
            self.forget_many(&refresh);
            for at in elsewhere {
                // A re-read that fails leaves the mismatch standing: this is
                // not an entry whose server is unknown.
                if let Ok(again) = read(&entries[at]) {
                    result[at] = Ok(again);
                }
            }
        }
        result
    }

    /// What the store holds of `key` for a connection to `destination`. An
    /// entry that may not be sent is read once more from below any cache,
    /// since another program may have saved since. A key whose secret is not
    /// sent as it is (see [`SecretKey::is_host_bound`]) is returned as found.
    pub fn get_for(
        &self,
        key: &SecretKey,
        destination: &Destination,
    ) -> Result<Stored, CredentialError> {
        match self.classify(key, destination)? {
            Stored::Elsewhere | Stored::Unbound(_) => {
                self.forget(key);
                self.classify(key, destination)
            }
            stored => Ok(stored),
        }
    }

    fn classify(
        &self,
        key: &SecretKey,
        destination: &Destination,
    ) -> Result<Stored, CredentialError> {
        if !key.is_host_bound() {
            return Ok(self.get(key)?.map_or(Stored::Missing, Stored::Found));
        }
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
    }

    /// Whether anything is stored for `key`, for whatever destination.
    pub fn holds(&self, key: &SecretKey) -> Result<bool, CredentialError> {
        Ok((key.is_host_bound() && self.get(&key.bound())?.is_some()) || self.get(key)?.is_some())
    }

    /// The entry of `key` with its destination, read from below any cache.
    /// For several keys use [`Self::bindings`].
    pub fn binding(&self, key: &SecretKey) -> Result<Option<Bound>, CredentialError> {
        Ok(self.bindings(std::slice::from_ref(key))?.pop().flatten())
    }

    /// The entries of `keys` with their destinations, in the same order, read
    /// from below any cache. The cache is dropped once for all of them, so a
    /// vault is opened once however many there are, and the first failure
    /// ends the reads.
    pub fn bindings(&self, keys: &[SecretKey]) -> Result<Vec<Option<Bound>>, CredentialError> {
        self.forget_many(keys);
        keys.iter()
            .map(|key| {
                self.get(&key.bound())?
                    .map(|stored| Bound::decode(&stored))
                    .transpose()
            })
            .collect()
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

    /// Moves a shown set of earlier-version entries to bound ones. Nothing
    /// moves unless every one is still as shown and `wanted` holds; an old
    /// entry is removed only once all bound ones are stored.
    ///
    /// `wanted` is not asked again after the write: what is stored names the
    /// approved server, so a change made meanwhile cannot redirect it.
    pub fn bind_unbound_all(
        &self,
        entries: &[(SecretKey, Secret)],
        destination: &Destination,
        wanted: impl Fn() -> bool,
    ) -> Result<(), CredentialError> {
        let _writes = self.lock_writes()?;
        if !wanted() {
            return self.refused();
        }
        let bound: Vec<_> = entries
            .iter()
            .map(|(key, shown)| Bound::encode(shown, destination).map(|entry| (key.bound(), entry)))
            .collect::<Result<_, _>>()?;
        let old: Vec<_> = entries.iter().map(|(key, _)| key.clone()).collect();
        // Compared with what the store holds now, not an earlier read.
        self.forget_many(&old);
        if !self.counted_result(self.backend.replace_checked_many(entries, &bound, &old))? {
            return self.refused();
        }
        Ok(())
    }

    /// Moves bound secrets to the destinations the user has approved for
    /// them. Nothing moves unless every entry is still as shown and `wanted`
    /// holds; a write that fails puts the ones already moved back.
    pub fn rebind_all(
        &self,
        moves: &[(SecretKey, Bound, Destination)],
        wanted: impl Fn() -> bool,
    ) -> Result<(), CredentialError> {
        self.rebind_all_with_protection(moves, wanted, false)
    }

    /// Rebinds credentials after the user explicitly approved lowering the
    /// transport protection for the new destination.
    pub fn rebind_all_with_protection(
        &self,
        moves: &[(SecretKey, Bound, Destination)],
        wanted: impl Fn() -> bool,
        allow_weaker_protection: bool,
    ) -> Result<(), CredentialError> {
        let _writes = self.lock_writes()?;
        if !wanted() {
            return self.refused();
        }
        let mut expected = Vec::with_capacity(moves.len());
        let mut entries = Vec::with_capacity(moves.len());
        for (key, shown, destination) in moves {
            // A normal host-change approval retains the saved minimum. Only a
            // separate explicit confirmation may lower it.
            let destination = if allow_weaker_protection {
                destination.clone()
            } else {
                Destination {
                    tls: shown.destination.tls || destination.tls,
                    verified: shown.destination.verified || destination.verified,
                    ..destination.clone()
                }
            };
            expected.push((
                key.bound(),
                Bound::encode(&shown.value, &shown.destination)?,
            ));
            entries.push((key.bound(), Bound::encode(&shown.value, &destination)?));
        }
        // Compared with what the store holds now, not an earlier read.
        let keys: Vec<_> = moves.iter().map(|(key, ..)| key.clone()).collect();
        self.forget_many(&keys);
        if !self.counted_result(self.backend.replace_checked_many(&expected, &entries, &[]))? {
            return self.refused();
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
        deny_remove: Mutex<bool>,
        bound_writes_left: Mutex<Option<usize>>,
        /// One write fails after this many.
        fail_once: Mutex<Option<usize>>,
        /// Reads and writes asked of the store.
        asked: Mutex<(usize, usize)>,
    }

    impl EntryStore for Entries {
        fn read(&self, name: &str) -> Result<Option<String>, CredentialError> {
            self.asked.lock().unwrap().0 += 1;
            Ok(self.held.lock().unwrap().get(name).cloned())
        }
        fn write(&self, name: &str, value: &str) -> Result<(), CredentialError> {
            self.asked.lock().unwrap().1 += 1;
            if *self.full.lock().unwrap() {
                return Err(CredentialError::Io("full".into()));
            }
            let mut once = self.fail_once.lock().unwrap();
            if let Some(left) = once.as_mut() {
                if *left == 0 {
                    *once = None;
                    return Err(CredentialError::Io("full".into()));
                }
                *left -= 1;
            }
            if name.starts_with("bound/")
                && let Some(left) = self.bound_writes_left.lock().unwrap().as_mut()
            {
                if *left == 0 {
                    return Err(CredentialError::Io("full".into()));
                }
                *left -= 1;
            }
            self.held.lock().unwrap().insert(name.into(), value.into());
            Ok(())
        }
        fn remove(&self, name: &str) -> Result<(), CredentialError> {
            if *self.deny_remove.lock().unwrap() {
                return Err(CredentialError::Io("denied".into()));
            }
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
    fn legacy_entries_move_as_a_group_and_keep_their_sources_on_failure() {
        for layout in 0..2 {
            let entries = Arc::new(Entries::default());
            let [store, _] = clients(&entries).into_iter().nth(layout).unwrap();
            let keys = [
                password(),
                SecretKey::sasl_password("p"),
                SecretKey::channel_key("p", "#a"),
            ];
            let shown: Vec<_> = keys
                .iter()
                .map(|key| (key.clone(), Secret::new(format!("value-{}", key.name()))))
                .collect();
            for (key, value) in &shown {
                store.set(key, value).unwrap();
            }
            let dest = at("irc.example");
            // Whatever a program reads after a failed move, from below its
            // own cache, is what it held before.
            let unmoved = || {
                let fresh = clients(&entries).into_iter().nth(layout).unwrap();
                for (key, value) in &shown {
                    assert_eq!(
                        fresh[0].get_for(key, &dest).unwrap(),
                        Stored::Unbound(value.clone()),
                        "{layout} {key:?}"
                    );
                }
            };
            // Removing works, writing anything does not.
            *entries.full.lock().unwrap() = true;
            assert!(store.bind_unbound_all(&shown, &dest, || true).is_err());
            unmoved();
            *entries.full.lock().unwrap() = false;
            assert!(store.bind_unbound_all(&shown, &dest, || false).is_err());
            unmoved();
            // A store that fails part way through the new entries.
            if layout == 0 {
                *entries.bound_writes_left.lock().unwrap() = Some(1);
                assert!(store.bind_unbound_all(&shown, &dest, || true).is_err());
                *entries.bound_writes_left.lock().unwrap() = None;
                unmoved();
            }

            // Old entries that cannot be removed do not undo a stored move.
            *entries.deny_remove.lock().unwrap() = true;
            store.bind_unbound_all(&shown, &dest, || true).unwrap();
            for (key, value) in &shown {
                assert_eq!(
                    store.get_for(key, &dest).unwrap(),
                    Stored::Found(value.clone())
                );
                assert_eq!(
                    store.get_for(key, &at("other.example")).unwrap(),
                    Stored::Elsewhere
                );
            }
        }
    }

    #[test]
    fn one_unreadable_entry_hides_no_other() {
        let entries = Arc::new(Entries::default());
        let [[store, _], _] = clients(&entries);
        let channel = SecretKey::channel_key("p", "#a");
        store.set(&password(), &Secret::new("legacy")).unwrap();
        store
            .set(&channel.bound(), &Secret::new("not an entry"))
            .unwrap();
        let read = store.get_many_for(&[
            (channel, at("irc.example")),
            (password(), at("irc.example")),
        ]);
        assert!(matches!(read[0], Err(CredentialError::Format(_))));
        assert_eq!(read[1], Ok(Stored::Unbound(Secret::new("legacy"))));
    }

    #[test]
    fn a_store_that_refuses_the_re_read_is_not_asked_again() {
        use crate::credentials::{CredentialBackend, CredentialBackendKind, MemoryBackend};
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// Answers until it is told to forget, then refuses, counting how
        /// often it was asked since.
        struct Locking(MemoryBackend, Arc<AtomicUsize>, Arc<Mutex<bool>>);
        impl CredentialBackend for Locking {
            fn kind(&self) -> CredentialBackendKind {
                self.0.kind()
            }
            fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
                if *self.2.lock().unwrap() {
                    self.1.fetch_add(1, Ordering::SeqCst);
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
            fn forget(&self, _: &SecretKey) {
                *self.2.lock().unwrap() = true;
            }
        }
        let asked = Arc::new(AtomicUsize::new(0));
        let locked = Arc::new(Mutex::new(false));
        let store = CredentialStore::with_backend(Arc::new(Locking(
            MemoryBackend::new(CredentialBackendKind::System),
            asked.clone(),
            locked.clone(),
        )));
        let requests: Vec<_> = (0..10)
            .map(|n| {
                let key = SecretKey::channel_key("p", &format!("#{n}"));
                store
                    .set_for(&key, &Secret::new("join"), &at("a.example"))
                    .unwrap();
                (key, at("b.example"))
            })
            .collect();
        *locked.lock().unwrap() = false;
        let read = store.get_many_for(&requests);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(read.iter().all(|read| *read == Ok(Stored::Elsewhere)));
    }

    #[test]
    fn moving_a_secret_never_lowers_saved_transport_protection() {
        let entries = Arc::new(Entries::default());
        let [[store, _], _] = clients(&entries);
        let key = password();
        store
            .set_for(&key, &Secret::new("value"), &at("a.example"))
            .unwrap();
        let bound = store.binding(&key).unwrap().unwrap();
        store
            .rebind_all(
                &[(
                    key.clone(),
                    bound,
                    Destination::new("b.example", false, false),
                )],
                || true,
            )
            .unwrap();
        assert_eq!(
            store.binding(&key).unwrap().unwrap().destination,
            Destination::new("b.example", true, true)
        );
        assert_eq!(
            store
                .get_for(&key, &Destination::new("b.example", false, false))
                .unwrap(),
            Stored::Elsewhere
        );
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

    /// The reads and writes a vault asks of the system while a host change is
    /// confirmed do not grow with the number of secrets (#1870).
    #[test]
    fn a_host_change_opens_the_vault_as_often_for_any_number_of_secrets() {
        for channels in [1, 10] {
            let entries = Arc::new(Entries::default());
            let [_, [setup, store]] = clients(&entries);
            let mut keys = vec![password(), SecretKey::sasl_password("p")];
            keys.extend((0..channels).map(|n| SecretKey::channel_key("p", &format!("#{n}"))));
            for key in &keys {
                setup
                    .set_for(key, &Secret::new("value"), &at("a.example"))
                    .unwrap();
            }
            let since = |before: (usize, usize)| {
                let now = *entries.asked.lock().unwrap();
                (now.0 - before.0, now.1 - before.1)
            };
            let start = *entries.asked.lock().unwrap();
            let shown = store.bindings(&keys).unwrap();
            assert_eq!(since(start), (1, 0), "{channels}");

            // Declined: the connection that follows reads once more.
            let start = *entries.asked.lock().unwrap();
            let requests: Vec<_> = keys
                .iter()
                .map(|key| (key.clone(), at("b.example")))
                .collect();
            let read = store.get_many_for(&requests);
            assert!(read.iter().all(|read| *read == Ok(Stored::Elsewhere)));
            assert_eq!(since(start), (1, 0), "{channels}");

            // Accepted.
            let moves: Vec<_> = keys
                .iter()
                .zip(shown)
                .map(|(key, shown)| (key.clone(), shown.unwrap(), at("b.example")))
                .collect();
            let start = *entries.asked.lock().unwrap();
            store.rebind_all(&moves, || true).unwrap();
            assert_eq!(since(start), (1, 1), "{channels}");
            let start = *entries.asked.lock().unwrap();
            let read = store.get_many_for(&requests);
            assert!(read.iter().all(|read| matches!(read, Ok(Stored::Found(_)))));
            assert_eq!(since(start), (0, 0), "{channels}");
        }
    }

    #[test]
    fn a_failed_move_to_another_server_puts_back_what_it_wrote() {
        let entries = Arc::new(Entries::default());
        let [[store, _], _] = clients(&entries);
        let keys = [password(), SecretKey::sasl_password("p")];
        for key in &keys {
            store
                .set_for(key, &Secret::new("value"), &at("a.example"))
                .unwrap();
        }
        let moves: Vec<_> = keys
            .iter()
            .map(|key| {
                let shown = store.binding(key).unwrap().unwrap();
                (key.clone(), shown, at("b.example"))
            })
            .collect();
        *entries.fail_once.lock().unwrap() = Some(1);
        assert!(store.rebind_all(&moves, || true).is_err());
        let [[fresh, _], _] = clients(&entries);
        for key in &keys {
            assert_eq!(
                fresh.binding(key).unwrap().unwrap().destination,
                at("a.example")
            );
        }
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
