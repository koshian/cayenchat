// SPDX-License-Identifier: MPL-2.0
//! A channel key is eligible for storage only after the matching JOIN.
//! The host owns the credential store and its asynchronous I/O.

use crate::{KeyJoin, Session};
use cayenchat_model::names::NameRule;
use cayenchat_storage::Secret;

/// JOINs tracked per server, so a long auto-join list does not grow it
/// without bound.
const MAX_TRACKED: usize = 256;

/// What the store is asked to do once a JOIN worked.
pub enum StoreChange {
    Save(Secret),
    Forget,
}

impl Session {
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
