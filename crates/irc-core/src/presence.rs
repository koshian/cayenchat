// SPDX-License-Identifier: MPL-2.0
//! Who is present in which joined channel, indexed both ways.
//!
//! The index lives in the connection's worker next to the published rosters
//! and is fed from them: a channel's NAMES snapshot replaces its membership,
//! while the lines that name a user (NICK, QUIT) carry the user's identity
//! across snapshots. A [`UserId`] therefore survives a snapshot being applied
//! again and a NICK in any number of channels, and a nickname that reappears
//! after QUIT or after leaving every channel we share is a new presence.
//!
//! Ids are never reused within a connection and are not meant to be kept
//! across connections. Nicknames use the connection's case mapping; channel
//! membership stays keyed by the own-JOIN spelling through late mapping
//! changes, with folded lookup used only to resolve an unambiguous reply.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::CaseMapping;
use cayenchat_model::Member;
use irc_proto::{Command as IrcCommand, Message as IrcMessage};

use crate::text::nickname_key;

/// One user's presence on this connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct UserId(u64);

struct Presence {
    key: String,
    /// The nickname as the last roster or NICK spelled it.
    nick: String,
    /// Shares the key allocation with [`Members::key`]; a user is in few
    /// channels, so a vector is smaller than a set.
    channels: Vec<Arc<str>>,
}

#[derive(Default)]
struct Members {
    key: Arc<str>,
    name: String,
    users: HashSet<UserId>,
}

#[derive(Default)]
pub(crate) struct PresenceIndex {
    next: u64,
    by_nick: HashMap<String, UserId>,
    users: HashMap<UserId, Presence>,
    channels: HashMap<String, Members>,
    folded_channels: HashMap<String, Vec<String>>,
    /// How the server compares names (`CASEMAPPING`), nicknames included.
    casemapping: CaseMapping,
}

impl PresenceIndex {
    fn channel_key(&self, channel: &str) -> String {
        channel.to_owned()
    }

    /// Resolves an incoming channel to one JOIN-owned membership. The
    /// spelling of our own JOIN wins; a folded fallback is used only when
    /// it identifies one joined spelling.
    fn resolve_channel_key(&self, channel: &str) -> Option<String> {
        let exact = self.channel_key(channel);
        if self.channels.contains_key(&exact) {
            return Some(exact);
        }
        let folded = self.casemapping.fold(channel);
        let matches = self.folded_channels.get(&folded)?;
        (matches.len() == 1).then(|| matches[0].clone())
    }

    /// Starts a fresh presence bucket for one own JOIN spelling.
    pub(crate) fn own_join(&mut self, channel: &str) {
        let key = self.channel_key(channel);
        if !self.channels.contains_key(&key)
            && self
                .folded_channels
                .get(&self.casemapping.fold(channel))
                .is_some_and(|matches| matches.len() > 1)
        {
            return;
        }
        if let Some(old_key) = self.resolve_channel_key(channel)
            && let Some(old) = self.channels.remove(&old_key)
        {
            self.remove_folded_key(&old_key, &old.name);
            for id in old.users {
                self.leave(id, &old_key);
            }
        }
        let arc_key: Arc<str> = Arc::from(key.as_str());
        self.channels.insert(
            key.clone(),
            Members {
                key: arc_key,
                name: channel.to_owned(),
                ..Members::default()
            },
        );
        self.folded_channels
            .entry(self.casemapping.fold(channel))
            .or_default()
            .push(key);
    }

    fn remove_folded_key(&mut self, key: &str, channel: &str) {
        let folded = self.casemapping.fold(channel);
        if let Some(keys) = self.folded_channels.get_mut(&folded) {
            keys.retain(|candidate| candidate != key);
            if keys.is_empty() {
                self.folded_channels.remove(&folded);
            }
        }
    }

    /// Compares channel names with `casemapping` from now on, re-keying the
    /// nicknames held. JOIN-owned channel memberships remain separate.
    pub(crate) fn rekey(&mut self, casemapping: CaseMapping) {
        if self.casemapping == casemapping {
            return;
        }
        self.casemapping = casemapping;
        self.folded_channels.clear();
        for (key, channel) in &self.channels {
            self.folded_channels
                .entry(casemapping.fold(&channel.name))
                .or_default()
                .push(key.clone());
        }
        // Nicknames are keyed the same way. Two users the new mapping folds
        // alike keep one entry (the lowest id); the server announces its
        // mapping before anyone is seen, so this is empty in practice.
        self.by_nick.clear();
        let mut ids: Vec<UserId> = self.users.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            if let Some(presence) = self.users.get_mut(&id) {
                presence.key = nickname_key(casemapping, &presence.nick);
                self.by_nick.entry(presence.key.clone()).or_insert(id);
            }
        }
    }

    pub(crate) fn user(&self, nickname: &str) -> Option<UserId> {
        self.by_nick
            .get(&nickname_key(self.casemapping, nickname))
            .copied()
    }

    /// Whether `nickname` is in `channel`.
    pub(crate) fn in_channel(&self, channel: &str, nickname: &str) -> bool {
        let Some(channel) = self.resolve_channel_key(channel) else {
            return false;
        };
        self.user(nickname).is_some_and(|id| {
            self.channels
                .get(&channel)
                .is_some_and(|members| members.users.contains(&id))
        })
    }

    /// The memberships holding `nickname`, as keys folded with the current
    /// case mapping (not the own-JOIN spellings the memberships are stored under).
    pub(crate) fn channel_keys_of(&self, nickname: &str) -> Vec<String> {
        self.user(nickname)
            .and_then(|id| self.users.get(&id))
            .into_iter()
            .flat_map(|presence| &presence.channels)
            .map(|key| self.casemapping.fold(key))
            .collect()
    }

    /// The users (as spelled) in `channel` and in no other channel.
    pub(crate) fn only_in(&self, channel: &str) -> Vec<String> {
        let Some(key) = self.resolve_channel_key(channel) else {
            return Vec::new();
        };
        let mut only: Vec<String> = self
            .channels
            .get(&key)
            .into_iter()
            .flat_map(|members| &members.users)
            .filter_map(|id| self.users.get(id))
            .filter(|presence| presence.channels.len() == 1)
            .map(|presence| presence.nick.clone())
            .collect();
        only.sort_unstable();
        only
    }

    /// The nicknames we no longer share a channel with after `message`, a
    /// QUIT, PART or KICK from `actor` (other commands name no one). `ours`
    /// tells our own nickname. When we leave, that is everyone only we
    /// shared through the channel; when someone else leaves, that person
    /// unless they are still in another channel. Call it before the index
    /// applies the message.
    pub(crate) fn departed(
        &self,
        message: &IrcMessage,
        actor: &str,
        ours: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        match &message.command {
            IrcCommand::QUIT(_) if !ours(actor) => vec![actor.to_owned()],
            IrcCommand::PART(channel, _) | IrcCommand::KICK(channel, _, _) => {
                let leaving = match &message.command {
                    IrcCommand::KICK(_, nickname, _) => nickname.as_str(),
                    _ => actor,
                };
                if ours(leaving) {
                    let mut only = self.only_in(channel);
                    only.retain(|nick| !ours(nick));
                    only
                } else if self.shares(leaving, Some(channel)) {
                    Vec::new()
                } else {
                    vec![leaving.to_owned()]
                }
            }
            _ => Vec::new(),
        }
    }

    /// Whether `nickname` is in a channel other than `except`.
    pub(crate) fn shares(&self, nickname: &str, except: Option<&str>) -> bool {
        let except = except.and_then(|channel| self.resolve_channel_key(channel));
        self.user(nickname)
            .and_then(|id| self.users.get(&id))
            .is_some_and(|presence| {
                presence
                    .channels
                    .iter()
                    .any(|channel| Some(&**channel) != except.as_deref())
            })
    }

    /// The channels (as spelled when their membership was last replaced)
    /// holding `nickname`.
    #[cfg(test)]
    pub(crate) fn channels_of(&self, nickname: &str) -> Vec<&str> {
        let mut channels: Vec<&str> = self
            .user(nickname)
            .and_then(|id| self.users.get(&id))
            .into_iter()
            .flat_map(|presence| &presence.channels)
            .filter_map(|key| self.channels.get(&**key))
            .map(|members| members.name.as_str())
            .collect();
        channels.sort_unstable();
        channels
    }

    /// The id of `nickname`, a new one when it is not known; the spelling is
    /// the latest seen.
    fn id_of(&mut self, nickname: &str) -> UserId {
        let key = nickname_key(self.casemapping, nickname);
        if let Some(id) = self.by_nick.get(&key).copied() {
            if let Some(presence) = self.users.get_mut(&id)
                && presence.nick != nickname
            {
                presence.nick = nickname.to_owned();
            }
            return id;
        }
        let id = UserId(self.next);
        self.next += 1;
        self.by_nick.insert(key.clone(), id);
        self.users.insert(
            id,
            Presence {
                key,
                nick: nickname.to_owned(),
                channels: Vec::new(),
            },
        );
        id
    }

    /// `nickname` joined `channel`, which must be one we hold.
    pub(crate) fn join(&mut self, channel: &str, nickname: &str) {
        let Some(channel_key) = self.resolve_channel_key(channel) else {
            return;
        };
        let id = self.id_of(nickname);
        let Some(entry) = self.channels.get_mut(&channel_key) else {
            return;
        };
        entry.users.insert(id);
        let key = entry.key.clone();
        if let Some(presence) = self.users.get_mut(&id)
            && !presence.channels.contains(&key)
        {
            presence.channels.push(key);
        }
    }

    /// `nickname` left `channel` but not the network.
    pub(crate) fn part(&mut self, channel: &str, nickname: &str) {
        let Some(channel_key) = self.resolve_channel_key(channel) else {
            return;
        };
        let Some(id) = self.user(nickname) else {
            return;
        };
        if let Some(entry) = self.channels.get_mut(&channel_key)
            && entry.users.remove(&id)
        {
            self.leave(id, &channel_key);
        }
    }

    /// Replaces the membership of `channel` with `members`. Users already
    /// known keep their id.
    pub(crate) fn replace_channel(&mut self, channel: &str, members: &[Member]) {
        let Some(channel_key) = self.resolve_channel_key(channel) else {
            return;
        };
        let mut present = HashSet::new();
        for member in members {
            let nickname = &member.nickname;
            if nickname.is_empty() {
                continue;
            }
            let id = self.id_of(nickname);
            present.insert(id);
        }
        let Some(entry) = self.channels.get_mut(&channel_key) else {
            return;
        };
        let key = entry.key.clone();
        let departed: Vec<UserId> = entry.users.difference(&present).copied().collect();
        for id in &present {
            if let Some(presence) = self.users.get_mut(id)
                && !presence.channels.contains(&key)
            {
                presence.channels.push(key.clone());
            }
        }
        entry.users = present;
        for id in departed {
            self.leave(id, &channel_key);
        }
    }

    /// Forgets `channel` and everybody only there (we left it).
    pub(crate) fn remove_channel(&mut self, channel: &str) {
        let Some(channel_key) = self.resolve_channel_key(channel) else {
            return;
        };
        if let Some(members) = self.channels.remove(&channel_key) {
            self.remove_folded_key(&channel_key, &members.name);
            for id in members.users {
                self.leave(id, &channel_key);
            }
        }
    }

    /// `old` is now called `new`; the presence is the same.
    pub(crate) fn rename(&mut self, old: &str, new: &str) {
        let Some(id) = self.by_nick.remove(&nickname_key(self.casemapping, old)) else {
            return;
        };
        let key = nickname_key(self.casemapping, new);
        // A stale holder of the new name (it quit unseen) is another presence.
        // A case-only change maps to the same key and keeps this presence.
        if let Some(stale) = self.by_nick.remove(&key)
            && stale != id
        {
            self.forget(stale);
        }
        self.by_nick.insert(key.clone(), id);
        if let Some(presence) = self.users.get_mut(&id) {
            presence.key = key;
            presence.nick = new.to_owned();
        }
    }

    /// Builds the index the published `rosters` describe.
    #[cfg(test)]
    pub(crate) fn from_rosters(rosters: &HashMap<String, Vec<String>>) -> Self {
        let mut index = Self::default();
        for (channel, members) in rosters {
            let members: Vec<Member> = members
                .iter()
                .map(|name| Member::plain(name.trim_start_matches(['~', '&', '@', '%', '+'])))
                .collect();
            index.own_join(channel);
            index.replace_channel(channel, &members);
        }
        index
    }

    /// `nickname` left the network.
    pub(crate) fn quit(&mut self, nickname: &str) {
        if let Some(id) = self.user(nickname) {
            self.forget(id);
        }
    }

    fn forget(&mut self, id: UserId) {
        if let Some(presence) = self.users.remove(&id) {
            if self.by_nick.get(&presence.key) == Some(&id) {
                self.by_nick.remove(&presence.key);
            }
            for channel in presence.channels {
                if let Some(members) = self.channels.get_mut(&*channel) {
                    members.users.remove(&id);
                }
            }
        }
    }

    fn leave(&mut self, id: UserId, channel_key: &str) {
        let Some(presence) = self.users.get_mut(&id) else {
            return;
        };
        presence
            .channels
            .retain(|channel| &**channel != channel_key);
        if presence.channels.is_empty() {
            self.forget(id);
        }
    }

    /// Both directions agree and nothing is orphaned.
    #[cfg(test)]
    fn consistent(&self) -> bool {
        self.users.iter().all(|(id, presence)| {
            !presence.channels.is_empty()
                && self.by_nick.get(&presence.key) == Some(id)
                && presence.channels.iter().all(|channel| {
                    self.channels
                        .get(&**channel)
                        .is_some_and(|members| members.users.contains(id))
                })
        }) && self.by_nick.len() == self.users.len()
            && self.channels.iter().all(|(_, members)| {
                members.users.iter().all(|id| {
                    self.users.get(id).is_some_and(|presence| {
                        presence
                            .channels
                            .iter()
                            .any(|c| **c == *self.channel_key(&members.name))
                    })
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Members of a snapshot; their ranks do not matter here.
    fn names(list: &[&str]) -> Vec<Member> {
        list.iter()
            .map(|name| Member::plain(name.trim_start_matches(['~', '&', '@', '%', '+'])))
            .collect()
    }

    fn snapshot(index: &mut PresenceIndex, channel: &str, members: &[Member]) {
        if !index.channels.contains_key(&index.channel_key(channel)) {
            let folded = index.casemapping.fold(channel);
            if !index
                .channels
                .values()
                .any(|entry| index.casemapping.fold(&entry.name) == folded)
            {
                index.own_join(channel);
            }
        }
        index.replace_channel(channel, members);
    }

    #[test]
    fn reapplying_a_snapshot_keeps_ids() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#a", &names(&["@bob", "carol"]));
        let bob = index.user("bob");
        assert!(bob.is_some());
        snapshot(&mut index, "#a", &names(&["bob", "carol", "dave"]));
        assert_eq!(index.user("BOB"), bob);
        assert!(index.consistent());
    }

    #[test]
    fn channels_the_server_keeps_apart_have_their_own_members() {
        let mut index = PresenceIndex::default();
        index.rekey(CaseMapping::Ascii);
        snapshot(&mut index, "#foo[1]", &names(&["bob"]));
        snapshot(&mut index, "#foo{1}", &names(&["carol"]));
        assert!(index.in_channel("#foo[1]", "bob"));
        assert!(!index.in_channel("#foo{1}", "bob"));
        assert!(index.consistent());
        index.remove_channel("#foo{1}");
        assert!(index.in_channel("#foo[1]", "bob"));
        assert!(index.user("carol").is_none());

        // A mapping change does not merge independent own JOINs.
        snapshot(&mut index, "#foo{1}", &names(&["carol"]));
        index.rekey(CaseMapping::Rfc1459);
        assert!(index.in_channel("#foo{1}", "carol"));
        assert!(!index.in_channel("#foo[1]", "carol"));
        // A spelling that matches neither exactly, with both joined, is
        // ambiguous: it resolves to nothing and removes nothing.
        assert!(!index.in_channel("#FOO{1}", "carol"));
        index.remove_channel("#FOO{1}");
        assert!(index.in_channel("#foo{1}", "carol"));
        index.remove_channel("#foo{1}");
        assert!(index.in_channel("#foo[1]", "bob"));
        assert!(!index.in_channel("#foo[1]", "carol"));
        index.part("#foo[1]", "bob");
        assert!(index.user("bob").is_none());
        assert!(index.user("carol").is_none());
        assert!(index.consistent());
    }

    #[test]
    fn leaving_a_late_collision_drops_only_its_own_membership() {
        for (leave, stay, leaving_user, staying_user) in [
            ("#room[", "#room{", "alice", "bob"),
            ("#room{", "#room[", "bob", "alice"),
        ] {
            let mut index = PresenceIndex::default();
            index.rekey(CaseMapping::Ascii);
            snapshot(&mut index, leave, &names(&[leaving_user, "carol"]));
            snapshot(&mut index, stay, &names(&[staying_user, "carol"]));
            index.rekey(CaseMapping::Rfc1459);

            let message: IrcMessage = format!(":me!u@h PART {leave}").parse().unwrap();
            assert_eq!(
                index.departed(&message, "me", |nick| nick == "me"),
                [leaving_user]
            );
            index.remove_channel(leave);
            assert!(index.user(leaving_user).is_none());
            assert!(index.in_channel(stay, staying_user));
            assert!(index.shares("carol", None));
            assert!(!index.shares("carol", Some(stay)));
            assert!(index.consistent());
        }
    }

    #[test]
    fn channel_spelling_does_not_split_membership() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#Room", &names(&["bob"]));
        assert!(index.in_channel("#room", "bob"));
        snapshot(&mut index, "#room", &names(&["bob", "carol"]));
        assert_eq!(index.channels_of("bob").len(), 1);
        assert!(!index.shares("bob", Some("#ROOM")));
        assert!(index.consistent());
    }

    #[test]
    fn nicknames_follow_the_casemapping() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#a", &names(&["me[m]", "bob"]));
        // RFC 1459 until announced: the brace spelling is the same user.
        let bracket = index.user("me[m]");
        assert!(bracket.is_some());
        assert_eq!(index.user("ME{M}"), bracket);
        // Re-keyed under ASCII: only the spelling (and case) it has.
        index.rekey(CaseMapping::Ascii);
        assert_eq!(index.user("ME[M]"), bracket);
        assert!(index.user("me{m}").is_none());
        index.quit("me[m]");
        assert!(index.user("me[m]").is_none());
        assert!(index.user("bob").is_some());
        assert!(index.consistent());
        // A fresh index under ASCII keeps them apart from the start.
        let mut ascii = PresenceIndex::default();
        ascii.rekey(CaseMapping::Ascii);
        snapshot(&mut ascii, "#a", &names(&["me[m]", "me{m}"]));
        assert_ne!(ascii.user("me[m]"), ascii.user("me{m}"));
        assert!(ascii.consistent());
    }

    #[test]
    fn nick_keeps_the_id_across_channels() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#a", &names(&["@bob"]));
        snapshot(&mut index, "#b", &names(&["bob", "carol"]));
        let bob = index.user("bob");
        index.rename("bob", "robert");
        // The library's snapshots arrive afterwards, one channel at a time.
        snapshot(&mut index, "#a", &names(&["@robert"]));
        assert_eq!(index.user("robert"), bob);
        assert_eq!(index.user("bob"), None);
        snapshot(&mut index, "#b", &names(&["robert", "carol"]));
        assert_eq!(index.user("robert"), bob);
        assert_eq!(index.channels_of("robert"), ["#a", "#b"]);
        assert!(index.consistent());
    }

    #[test]
    fn rejoining_after_the_last_shared_channel_is_new() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#a", &names(&["bob"]));
        snapshot(&mut index, "#b", &names(&["bob"]));
        let first = index.user("bob");
        snapshot(&mut index, "#a", &names(&[]));
        assert_eq!(index.user("bob"), first);
        assert!(!index.shares("bob", Some("#b")));
        snapshot(&mut index, "#b", &names(&[]));
        assert_eq!(index.user("bob"), None);
        snapshot(&mut index, "#a", &names(&["bob"]));
        assert_ne!(index.user("bob"), first);
        assert!(index.consistent());
    }

    #[test]
    fn quit_ends_the_presence_everywhere() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#a", &names(&["bob", "carol"]));
        snapshot(&mut index, "#b", &names(&["bob"]));
        let first = index.user("bob");
        index.quit("bob");
        assert_eq!(index.user("bob"), None);
        assert!(!index.in_channel("#a", "bob"));
        snapshot(&mut index, "#a", &names(&["bob", "carol"]));
        assert_ne!(index.user("bob"), first);
        assert!(index.consistent());
    }

    #[test]
    fn leaving_a_channel_forgets_only_its_sole_members() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#a", &names(&["bob", "carol"]));
        snapshot(&mut index, "#b", &names(&["bob"]));
        index.remove_channel("#A");
        assert!(index.user("carol").is_none());
        assert_eq!(index.channels_of("bob"), ["#b"]);
        assert!(index.consistent());
    }

    #[test]
    fn an_unjoined_names_snapshot_does_not_create_a_membership() {
        let mut index = PresenceIndex::default();
        index.rekey(CaseMapping::Ascii);
        index.own_join("#room[");
        index.replace_channel("#room{", &names(&["bob"]));

        assert!(index.channels_of("bob").is_empty());
        assert_eq!(index.channels.len(), 1);
    }

    #[test]
    fn rename_over_a_stale_name_replaces_it() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#a", &names(&["bob", "robert"]));
        let bob = index.user("bob");
        index.rename("bob", "robert");
        assert_eq!(index.user("robert"), bob);
        assert!(index.consistent());
    }

    #[test]
    fn case_only_rename_keeps_the_presence() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#a", &names(&["bob"]));
        snapshot(&mut index, "#b", &names(&["bob"]));
        let bob = index.user("bob");
        index.rename("bob", "BOB");
        assert_eq!(index.user("BOB"), bob);
        assert!(bob.is_some());
        assert_eq!(index.channels_of("BOB").len(), 2);
        assert!(index.consistent());
    }

    #[test]
    fn sole_members_and_channel_keys_follow_the_channels() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#Room", &names(&["@me", "Bob", "carol"]));
        snapshot(&mut index, "#b", &names(&["me", "carol"]));
        assert_eq!(index.only_in("#ROOM"), ["Bob"]);
        assert_eq!(index.only_in("#b"), Vec::<String>::new());
        assert_eq!(index.channel_keys_of("CAROL").len(), 2);
        assert!(index.channel_keys_of("zed").is_empty());
        index.rename("Bob", "Robert");
        assert_eq!(index.only_in("#room"), ["Robert"]);
    }

    #[test]
    fn empty_entries_from_padded_names_are_skipped() {
        let mut index = PresenceIndex::default();
        snapshot(&mut index, "#a", &names(&["@", "bob"]));
        assert!(index.user("").is_none());
        assert!(index.consistent());
    }
}

/// Cost of the index against scanning the published rosters. Ignored; run with
/// `cargo test --release -p cayenchat-irc-core presence_cost -- --ignored --nocapture`.
#[cfg(test)]
mod cost {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    struct Counting;
    static LIVE: AtomicUsize = AtomicUsize::new(0);

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            LIVE.fetch_add(layout.size(), Ordering::Relaxed);
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    fn live() -> usize {
        LIVE.load(Ordering::Relaxed)
    }

    fn scan(rosters: &HashMap<String, Vec<Member>>, channel: &str, nick: &str) -> bool {
        rosters.get(channel).is_some_and(|members| {
            members
                .iter()
                .any(|member| member.nickname.eq_ignore_ascii_case(nick))
        })
    }

    #[test]
    #[ignore]
    fn presence_cost() {
        // (channels, members each, distinct users): overlap grows as users shrink.
        for (channels, members, distinct) in [
            (10, 50, 500),
            (10, 50, 100),
            (20, 5_000, 100_000),
            (20, 5_000, 20_000),
        ] {
            let before = live();
            let mut rosters: HashMap<String, Vec<Member>> = HashMap::new();
            for c in 0..channels {
                let list = (0..members)
                    .map(|m| {
                        let user = (c * 7919 + m * 31) % distinct;
                        let mut member = Member::plain(format!("user{user}"));
                        member.operator = m % 10 == 0;
                        member.symbol = member.operator.then_some('@');
                        member
                    })
                    .collect();
                rosters.insert(format!("#perf{c:02}"), list);
            }
            let roster_bytes = live() - before;

            let before = live();
            let mut index = PresenceIndex::default();
            let start = Instant::now();
            for (name, list) in &rosters {
                index.own_join(name);
                index.replace_channel(name, list);
            }
            let first = start.elapsed();
            let index_bytes = live() - before;
            let start = Instant::now();
            for (name, list) in &rosters {
                index.replace_channel(name, list);
            }
            let again = start.elapsed();

            let probes: Vec<String> = (0..200)
                .map(|i| format!("user{}", i * 13 % distinct))
                .collect();
            let names: Vec<&String> = rosters.keys().collect();
            let start = Instant::now();
            let mut hits = 0;
            for nick in &probes {
                for name in &names {
                    hits += usize::from(scan(&rosters, name, nick));
                }
            }
            let scan_time = start.elapsed() / probes.len() as u32;
            let start = Instant::now();
            let mut hits_index = 0;
            for nick in &probes {
                for name in &names {
                    hits_index += usize::from(index.in_channel(name, nick));
                }
            }
            let index_time = start.elapsed() / probes.len() as u32;
            assert_eq!(hits, hits_index);

            // Cost of NICK and QUIT in the index alone.
            let start = Instant::now();
            for nick in &probes {
                index.rename(nick, &format!("{nick}_"));
            }
            let rename = start.elapsed() / probes.len() as u32;
            let start = Instant::now();
            for nick in &probes {
                index.quit(&format!("{nick}_"));
            }
            let quit = start.elapsed() / probes.len() as u32;
            assert!(index.consistent());

            println!(
                "{channels}x{members} users={distinct} roster={} KiB index={} KiB \
                 first={first:?} reapply={again:?} \
                 lookup(all channels): scan={scan_time:?} index={index_time:?} \
                 rename={rename:?} quit={quit:?}",
                roster_bytes / 1024,
                index_bytes / 1024,
            );
        }
    }

    #[test]
    #[ignore]
    fn channel_resolution_cost() {
        let mut index = PresenceIndex::default();
        let mut folded_lookup = HashMap::new();
        for n in 0..2_000 {
            let name = format!("#perf{n:04}");
            index.own_join(&name);
            folded_lookup.insert(index.casemapping.fold(&name), name);
        }
        let cases = [
            ("exact", "#perf1999"),
            ("folded", "#PERF1999"),
            ("missing", "#absent"),
        ];
        for (label, query) in cases {
            let expected = folded_lookup.get(&index.casemapping.fold(query));
            assert_eq!(index.resolve_channel_key(query).as_ref(), expected);
            let start = Instant::now();
            for _ in 0..100_000 {
                std::hint::black_box(index.resolve_channel_key(query));
            }
            let indexed = start.elapsed();
            let start = Instant::now();
            for _ in 0..100_000 {
                std::hint::black_box(folded_lookup.get(&index.casemapping.fold(query)));
            }
            let baseline = start.elapsed();
            println!("{label}: indexed={indexed:?} folded-map-baseline={baseline:?}");
        }
    }
}
