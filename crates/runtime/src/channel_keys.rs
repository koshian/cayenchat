// SPDX-License-Identifier: MPL-2.0
//! A channel key is eligible for storage only after the matching JOIN.
//! The host owns the credential store and its asynchronous I/O.

use crate::{KeyJoin, Session, connection::matches_profile};
use cayenchat_irc_core::ConnectionConfig;
use cayenchat_model::names::NameRule;
use cayenchat_storage::{
    CredentialError, CredentialStore, Destination, Secret, SecretKey, ServerProfile, Settings,
    credentials::ReadGroup,
};
use std::collections::{BTreeMap, HashSet};

/// JOINs tracked per server, so a long auto-join list does not grow it
/// without bound.
pub const MAX_TRACKED: usize = 256;

/// What the store is asked to do once a JOIN worked.
pub enum StoreChange {
    Save(Secret),
    Forget,
}

impl StoreChange {
    /// Carries the change out only while the saved settings (`load`) still
    /// send this profile's secrets to where `joined` connected: another
    /// client may have moved the profile since, and the entry is then the new
    /// server's (#1878). Checked under the store's write lock, as
    /// [`set_secret_for`](crate::connection::set_secret_for) does.
    ///
    /// A key is bound to `connected`, where the connection that used it was
    /// really made: `joined` follows settings meant for the next one.
    pub fn apply<L>(
        self,
        store: &CredentialStore,
        profile: &str,
        channel: &str,
        joined: &ConnectionConfig,
        connected: &Destination,
        load: L,
    ) -> Result<(), CredentialError>
    where
        L: Fn() -> Result<Option<Settings>, String>,
    {
        let key = SecretKey::channel_key(profile, channel);
        let unchanged = || still_names(&load, profile, joined);
        match self {
            Self::Save(typed) => store.set_for_if(&key, &typed, connected, unchanged),
            Self::Forget => store.delete_if(&key, unchanged),
        }
    }
}

/// Whether the saved settings (`load`) still send `profile`'s secrets to where
/// `connected` goes. A missing or unreadable file does not.
pub fn still_names<L>(load: L, profile: &str, connected: &ConnectionConfig) -> bool
where
    L: Fn() -> Result<Option<Settings>, String>,
{
    let Ok(Some(settings)) = load() else {
        return false;
    };
    let Some(mut saved) = settings.profile(profile).cloned() else {
        return false;
    };
    // Without TLS there is no certificate to check, and a saved file always
    // holds the default.
    if !connected.use_tls {
        saved.verify_tls_certificates = connected.verify_tls_certificates;
    }
    matches_profile(&saved, connected)
}

/// The store executes writes in queue order, but the host may receive their
/// results in any order. Keep this alongside the profiles across reconnects.
#[derive(Default)]
pub struct KeyNoteOrders {
    next: u64,
    pending: BTreeMap<(String, String), Writes>,
}

#[derive(Default)]
struct Writes {
    outstanding: usize,
    last_success: u64,
}

impl KeyNoteOrders {
    /// Pair every queue operation with one completion, including failures.
    pub fn queue(&mut self, profile: &str, channel: &str) -> u64 {
        let id = (profile.to_owned(), channel.to_ascii_lowercase());
        self.pending.entry(id).or_default().outstanding += 1;
        self.next += 1;
        self.next
    }

    /// Should the profile record this result? Only a later successful write
    /// supersedes it. Session::finish_key_write separately checks the connection.
    pub fn complete(&mut self, profile: &str, channel: &str, order: u64, success: bool) -> bool {
        let id = (profile.to_owned(), channel.to_ascii_lowercase());
        let Some(writes) = self.pending.get_mut(&id) else {
            return success;
        };
        let record = success && order > writes.last_success;
        if record {
            writes.last_success = order;
        }
        writes.outstanding -= 1;
        if writes.outstanding == 0 {
            self.pending.remove(&id);
        }
        record
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

/// The first read of a file without saved marks, which writes them down.
/// Only channel names and presence travel back from the credential worker,
/// never copies of keys.
///
/// A later read never removes a mark, even when it finds no key: the removal
/// would be written later and could undo the same mark saved again by another
/// client (#1905). Only deleting a key removes its mark.
pub struct KeyScan {
    profile: String,
    generation: u64,
    revision: u64,
    channels: Vec<(String, Presence)>,
}

enum Presence {
    Known(bool),
    Check,
    Unknown,
}

impl KeyScan {
    /// `None` when the marks exist already.
    pub fn new(
        session: &Session,
        profile: &ServerProfile,
        read: &[String],
        found: &BTreeMap<String, String>,
    ) -> Option<Self> {
        if !profile.channel_key_scan_pending() {
            return None;
        }
        let found: HashSet<String> = found.keys().map(|key| key.to_ascii_lowercase()).collect();
        let channels = read
            .iter()
            .map(|name| {
                let state = if found.contains(&name.to_ascii_lowercase()) {
                    Presence::Known(true)
                } else if session.key_read_failed.contains(&name.to_ascii_lowercase()) {
                    Presence::Unknown
                } else {
                    Presence::Check
                };
                (name.clone(), state)
            })
            .collect();
        Some(Self {
            profile: profile.id.clone(),
            generation: session.lifecycle.generation(),
            revision: session.channel_key_revision,
            channels,
        })
    }

    pub fn needs_read(&self) -> bool {
        self.channels
            .iter()
            .any(|(_, state)| matches!(state, Presence::Check))
    }

    /// Run on the store thread only if a missing key could be a read error.
    pub fn check(mut self, store: &CredentialStore) -> Self {
        let mut group = ReadGroup::default();
        for (name, state) in &mut self.channels {
            if matches!(state, Presence::Check) {
                // For whatever server: the note says that an entry exists.
                let key = SecretKey::channel_key(&self.profile, name);
                *state = match group.read(|| store.holds(&key)) {
                    Ok(held) => Presence::Known(held),
                    Err(_) => Presence::Unknown,
                };
            }
        }
        self
    }

    /// Returns whether to mark the profile dirty. An incomplete first scan
    /// must not hide unverified keys on subsequent connections.
    pub fn finish(self, session: &mut Session, profile: &mut ServerProfile) -> bool {
        if profile.id != self.profile
            || !profile.channel_key_scan_pending()
            || !session.key_refresh_current(&self.profile, self.generation, self.revision)
            || self.needs_read()
        {
            return false;
        }
        let mut complete = true;
        for (name, state) in &self.channels {
            if matches!(state, Presence::Unknown) {
                session.key_read_failed.insert(name.to_ascii_lowercase());
                complete = false;
            }
        }
        if !complete {
            return false;
        }
        profile.finish_channel_key_scan(
            self.channels
                .into_iter()
                .filter(|(_, state)| matches!(state, Presence::Known(true)))
                .map(|(name, _)| name),
        );
        true
    }
}

impl Session {
    /// Registration starts a new set of automatic JOINs.
    pub fn track_auto_joins(&mut self) {
        self.key_joins.clear();
        let Some(config) = &self.active_config else {
            return;
        };
        let joins: Vec<_> = config
            .channels
            .iter()
            .map(|name| KeyJoin::untyped(name, config.channel_keys.contains_key(name)))
            .collect();
        for join in joins {
            self.track_key_join(join);
        }
    }

    /// Consume every refusal, but request input only for a 475 that
    /// corresponds to a JOIN sent on this network.
    pub fn refused_key_join(
        &mut self,
        rule: NameRule,
        channel: &str,
        bad_key: bool,
    ) -> Option<KeyJoin> {
        self.take_key_join(rule, channel).filter(|_| bad_key)
    }

    /// Tracks `join`, replacing an earlier one for the same channel. Only names
    /// differing in ASCII case count as the same here: `#x[` and `#x{` are one
    /// channel under the default mapping but two under `ascii`, which the server
    /// may announce later.
    pub fn track_key_join(&mut self, join: KeyJoin) {
        let same = self
            .key_joins
            .iter()
            .position(|other| other.channel.eq_ignore_ascii_case(&join.channel));
        match same {
            Some(index) => self.key_joins[index] = join,
            None if self.key_joins.len() < MAX_TRACKED => self.key_joins.push(join),
            None => {}
        }
    }

    /// Consume exactly one pending attempt using the server's current rule.
    pub fn take_key_join(&mut self, rule: NameRule, channel: &str) -> Option<KeyJoin> {
        let index = self
            .key_joins
            .iter()
            .position(|join| rule.same(&join.channel, channel))?;
        Some(self.key_joins.remove(index))
    }

    /// Start a store write for a successful JOIN. Pass the connection
    /// generation and returned revision back to `finish_key_write`.
    pub fn confirm_key_join(
        &mut self,
        rule: NameRule,
        channel: &str,
    ) -> Option<(StoreChange, u64)> {
        let join = self.take_key_join(rule, channel)?;
        let change = match (join.typed, join.remember) {
            (Some(typed), true) => StoreChange::Save(typed),
            (Some(_), false) if join.stale => StoreChange::Forget,
            _ => return None,
        };
        self.channel_key_revision = self.channel_key_revision.wrapping_add(1);
        self.channel_key_write_revisions
            .insert(channel.to_ascii_lowercase(), self.channel_key_revision);
        self.channel_key_writes_pending = self.channel_key_writes_pending.saturating_add(1);
        Some((change, self.channel_key_revision))
    }

    /// A successful write invalidates older reads even after a reconnect.
    /// Only a current completion may change the running connection.
    pub fn finish_key_write(
        &mut self,
        profile: &str,
        channel: &str,
        generation: u64,
        revision: u64,
        success: bool,
    ) -> bool {
        if self.profile_id != profile {
            return false;
        }
        let name = channel.to_ascii_lowercase();
        self.channel_key_writes_pending = self.channel_key_writes_pending.saturating_sub(1);
        // The channel's latest write is over even when its connection is
        // gone; a newer write keeps its own entry.
        let latest = self.channel_key_write_revisions.get(&name) == Some(&revision);
        if latest {
            self.channel_key_write_revisions.remove(&name);
        }
        let current = latest && self.lifecycle.generation() == generation;
        if success {
            self.key_read_failed.remove(&name);
            self.channel_key_revision = self.channel_key_revision.wrapping_add(1);
        }
        current
    }

    pub fn key_refresh_current(&self, profile: &str, generation: u64, revision: u64) -> bool {
        self.profile_id == profile
            && self.channel_key_revision == revision
            && self.channel_key_writes_pending == 0
            && self.lifecycle.generation() == generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_follow_the_last_success_per_store_key_in_queue_order() {
        let mut notes = KeyNoteOrders::default();
        for success in [true, false] {
            let old = notes.queue("a", "#room");
            let other = notes.queue("b", "#room");
            let new = notes.queue("a", "#ROOM");
            assert_eq!(notes.complete("a", "#Room", new, success), success);
            assert!(notes.complete("b", "#room", other, true));
            assert_eq!(notes.complete("a", "#room", old, true), !success);
            assert!(notes.is_empty());
        }
    }

    #[test]
    fn a_stale_or_incomplete_scan_cannot_clear_a_saved_key() {
        use cayenchat_storage::{CredentialBackendKind, credentials::MemoryBackend};
        let mut profile = ServerProfile {
            keyed_channels: None,
            ..Default::default()
        };
        let mut session = Session::new(profile.id.clone());
        let read = ["#Room".to_owned()];
        let scan = |session: &Session, profile: &ServerProfile| {
            KeyScan::new(session, profile, &read, &BTreeMap::new())
        };
        let store = CredentialStore::with_backend(std::sync::Arc::new(MemoryBackend::unavailable(
            CredentialBackendKind::System,
        )));
        let late = scan(&session, &profile).unwrap().check(&store);
        session.lifecycle.connecting();
        assert!(!late.finish(&mut session, &mut profile));
        assert!(session.key_read_failed.is_empty());
        assert!(
            !scan(&session, &profile)
                .unwrap()
                .check(&store)
                .finish(&mut session, &mut profile)
        );
        assert!(!scan(&session, &profile).unwrap().needs_read());
        assert!(profile.channel_key_scan_pending());
        session.key_read_failed.clear();
        let found = BTreeMap::from([("#ROOM".into(), "test".into())]);
        let known = KeyScan::new(&session, &profile, &read, &found).unwrap();
        assert!(known.finish(&mut session, &mut profile));
        assert_eq!(profile.keyed_channels, Some(read.to_vec()));
        // Once the marks exist, a read has nothing to change (#1905).
        assert!(scan(&session, &profile).is_none());
    }

    #[test]
    fn only_the_matching_join_and_latest_write_can_change_a_key() {
        let mut session = Session::new("p".into());
        let generation = session.lifecycle.generation();
        let rule = NameRule::ascii_caseless(&[]);
        let join = |remember| KeyJoin {
            channel: "#room".into(),
            typed: Some(Secret::new("secret")),
            remember,
            stale: true,
        };
        session.track_key_join(join(true));
        assert!(session.confirm_key_join(rule, "#other").is_none());
        let (StoreChange::Save(_), first) = session.confirm_key_join(rule, "#ROOM").unwrap() else {
            panic!()
        };
        assert!(session.confirm_key_join(rule, "#room").is_none());
        session.track_key_join(join(false));
        let (StoreChange::Forget, second) = session.confirm_key_join(rule, "#room").unwrap() else {
            panic!()
        };
        assert!(!session.key_refresh_current("p", generation, second));
        assert!(session.finish_key_write("p", "#room", generation, second, true));
        assert!(!session.finish_key_write("p", "#ROOM", generation, first, true));
        assert!(!session.key_refresh_current("p", generation, second));
        assert!(session.key_refresh_current("p", generation, session.channel_key_revision));
    }

    /// #1809: a finished write gives up its revision entry even after a
    /// reconnect, but an older one leaves a newer write's entry alone.
    #[test]
    fn a_write_finished_after_a_reconnect_releases_only_its_own_revision() {
        let mut session = Session::new("p".into());
        let generation = session.lifecycle.generation();
        let rule = NameRule::ascii_caseless(&[]);
        let mut write = || {
            session.track_key_join(KeyJoin {
                channel: "#room".into(),
                typed: Some(Secret::new("secret")),
                remember: true,
                stale: false,
            });
            session.confirm_key_join(rule, "#room").unwrap().1
        };
        let (first, second) = (write(), write());
        session.lifecycle.connecting();
        assert!(!session.finish_key_write("p", "#room", generation, first, true));
        assert_eq!(session.channel_key_write_revisions.len(), 1);
        assert!(!session.finish_key_write("p", "#room", generation, second, true));
        assert!(session.channel_key_write_revisions.is_empty());
    }
}
