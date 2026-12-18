// SPDX-License-Identifier: MPL-2.0
//! Who is in each joined channel, and with which ranks.
//!
//! The worker keeps this from the server's lines. Every change is returned as a
//! small delta
//! (who joined, left, was renamed or changed role); the whole list is only
//! handed out at the end of a NAMES reply ([`MemberTable::names_end`]).
//! A member's ranks are a set of `PREFIX` mode letters kept with the member,
//! so a NICK carries them over by itself; the server's `PREFIX`
//! (`isupport`) says which symbol and order they have.
//!
//! A table exists only for a channel we are in: our own JOIN starts an empty
//! one, and our own PART or KICK drops it, so nothing of an earlier stay
//! mixes into the next one. Nicknames use the connection's [`CaseMapping`];
//! channel events resolve to the own-JOIN spelling, with an unambiguous folded
//! fallback for server replies that vary their spelling.

use std::collections::HashMap;

use crate::CaseMapping;
use cayenchat_model::Member as Listed;

use crate::isupport::{ModeChange, Prefixes, Ranks};
use crate::text::nickname_key;

/// Most channels with a member table per connection.
const MAX_CHANNELS: usize = 2_000;
/// Most members in one channel.
const MAX_MEMBERS_PER_CHANNEL: usize = 50_000;
/// Most members over all channels of a connection.
const MAX_MEMBERS_TOTAL: usize = 100_000;
/// Most bytes charged for the members of one channel.
const MAX_BYTES_PER_CHANNEL: usize = 16 * 1024 * 1024;
/// Most bytes charged for the members of all channels of a connection.
const MAX_BYTES_TOTAL: usize = 32 * 1024 * 1024;
/// Bytes charged per member besides its nickname: the entry, its roles and
/// the slack of the map.
const ENTRY_OVERHEAD: usize = 128;

/// Bytes charged for a member called `nickname`: the nickname twice (the
/// entry and its map key) and a fixed share.
fn cost(nickname: &str) -> usize {
    ENTRY_OVERHEAD + 2 * nickname.len()
}

struct Member {
    /// As the last NAMES, JOIN or NICK spelled it.
    nickname: String,
    ranks: Ranks,
}

#[derive(Default)]
struct Channel {
    /// As our own JOIN spelled it.
    name: String,
    members: HashMap<String, Member>,
    /// The end of a NAMES reply came: the next reply starts a new list.
    names_done: bool,
    /// Bytes charged for `members`.
    bytes: usize,
    /// A member was left out for a limit: the list is not the channel's.
    truncated: bool,
}

/// Every member of `table` as the member list takes it.
fn listed(table: &Channel, prefixes: &Prefixes) -> Vec<Listed> {
    table
        .members
        .values()
        .map(|member| prefixes.member(&member.nickname, member.ranks))
        .collect()
}

/// A member renamed in one channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Renamed {
    /// As our own JOIN spelled it.
    pub channel: String,
    /// The nickname as it was listed.
    pub from: String,
    /// The member is still listed (under the new name).
    pub kept: bool,
}

/// What the regain logic needs of a roster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Summary {
    pub members: usize,
    /// Members were left out for a limit: `members` is a lower bound.
    pub truncated: bool,
    /// Whether we have operator status or more, `None` when we are not
    /// listed.
    pub own: Option<bool>,
}

#[derive(Default)]
pub(crate) struct MemberTable {
    mapping: CaseMapping,
    channels: HashMap<String, Channel>,
    folded_channels: HashMap<String, Vec<String>>,
    total: usize,
    total_bytes: usize,
}

impl Channel {
    /// Takes `key` out, giving its share back to the channel and to the
    /// connection totals.
    fn remove(&mut self, total: &mut usize, total_bytes: &mut usize, key: &str) -> Option<Member> {
        let member = self.members.remove(key)?;
        let freed = cost(&member.nickname);
        self.bytes = self.bytes.saturating_sub(freed);
        *total = total.saturating_sub(1);
        *total_bytes = total_bytes.saturating_sub(freed);
        Some(member)
    }

    /// Lists `member` under `key`, replacing what was there. Whether it
    /// fits the limits of the channel and of the connection: if not, it is
    /// left out (what it replaces too) and the list is marked incomplete.
    fn insert(
        &mut self,
        total: &mut usize,
        total_bytes: &mut usize,
        key: String,
        member: Member,
    ) -> bool {
        self.remove(total, total_bytes, &key);
        let price = cost(&member.nickname);
        if self.members.len() >= MAX_MEMBERS_PER_CHANNEL
            || *total >= MAX_MEMBERS_TOTAL
            || self.bytes + price > MAX_BYTES_PER_CHANNEL
            || *total_bytes + price > MAX_BYTES_TOTAL
        {
            self.truncated = true;
            return false;
        }
        self.bytes += price;
        *total += 1;
        *total_bytes += price;
        self.members.insert(key, member);
        true
    }
}

impl MemberTable {
    fn channel_key(&self, channel: &str) -> String {
        channel.to_owned()
    }

    /// Resolves an incoming channel to one JOIN-owned roster. The spelling
    /// of our own JOIN wins; a folded fallback is safe only when it is
    /// unambiguous, so an ambiguous name changes nothing.
    fn resolve_channel_key(&self, channel: &str) -> Option<String> {
        let exact = self.channel_key(channel);
        if self.channels.contains_key(&exact) {
            return Some(exact);
        }
        let folded = self.mapping.fold(channel);
        let matches = self.folded_channels.get(&folded)?;
        (matches.len() == 1).then(|| matches[0].clone())
    }

    fn key(&self, nickname: &str) -> String {
        nickname_key(self.mapping, nickname)
    }

    /// Compares names with `mapping` from now on, re-keying what is held.
    /// Nicknames that fold alike within one JOIN-owned roster become one.
    pub(crate) fn rekey(&mut self, mapping: CaseMapping) {
        if self.mapping == mapping {
            return;
        }
        self.mapping = mapping;
        for old in self.channels.values_mut() {
            let mut members = HashMap::new();
            for (_, member) in std::mem::take(&mut old.members) {
                members.insert(nickname_key(mapping, &member.nickname), member);
            }
            old.members = members;
            old.bytes = old.members.values().map(|m| cost(&m.nickname)).sum();
        }
        self.total = self
            .channels
            .values()
            .map(|channel| channel.members.len())
            .sum();
        self.total_bytes = self.channels.values().map(|channel| channel.bytes).sum();
        self.folded_channels.clear();
        for (key, channel) in &self.channels {
            self.folded_channels
                .entry(mapping.fold(&channel.name))
                .or_default()
                .push(key.clone());
        }
    }

    /// Whether `channel` has no exact spelling but folds like several joined
    /// ones, so no single roster can be named for it.
    fn is_ambiguous(&self, channel: &str) -> bool {
        !self.channels.contains_key(&self.channel_key(channel))
            && self
                .folded_channels
                .get(&self.mapping.fold(channel))
                .is_some_and(|matches| matches.len() > 1)
    }

    /// Our own JOIN: a new, empty table for `channel`, whatever an earlier
    /// stay left. An ambiguous spelling changes nothing and returns false.
    pub(crate) fn own_join(&mut self, channel: &str) -> bool {
        if self.is_ambiguous(channel) {
            return false;
        }
        let key = self.channel_key(channel);
        if let Some(old) = self.resolve_channel_key(channel) {
            self.forget_key(&old);
        }
        if self.channels.len() >= MAX_CHANNELS {
            return false;
        }
        self.channels.insert(
            key.clone(),
            Channel {
                name: channel.to_owned(),
                ..Channel::default()
            },
        );
        self.folded_channels
            .entry(self.mapping.fold(channel))
            .or_default()
            .push(key);
        true
    }

    /// We left `channel` (PART, KICK) or it is otherwise gone.
    pub(crate) fn forget_channel(&mut self, channel: &str) {
        if let Some(key) = self.resolve_channel_key(channel) {
            self.forget_key(&key);
        }
    }

    fn forget_key(&mut self, key: &str) {
        if let Some(old) = self.channels.remove(key) {
            let folded = self.mapping.fold(&old.name);
            if let Some(keys) = self.folded_channels.get_mut(&folded) {
                keys.retain(|candidate| candidate != key);
                if keys.is_empty() {
                    self.folded_channels.remove(&folded);
                }
            }
            self.total = self.total.saturating_sub(old.members.len());
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
    }

    /// One RPL_NAMREPLY of `channel` with its space separated `entries`. The
    /// first reply after an end of NAMES starts a new list; a nickname listed
    /// twice keeps its last entry.
    pub(crate) fn names_reply(&mut self, channel: &str, entries: &str, prefixes: &Prefixes) {
        let Some(key) = self.resolve_channel_key(channel) else {
            return;
        };
        let mapping = self.mapping;
        let Some(table) = self.channels.get_mut(&key) else {
            return;
        };
        if std::mem::take(&mut table.names_done) {
            self.total = self.total.saturating_sub(table.members.len());
            self.total_bytes = self.total_bytes.saturating_sub(table.bytes);
            table.members = HashMap::new();
            table.bytes = 0;
            table.truncated = false;
        }
        for entry in entries.split(' ') {
            let Some((nickname, ranks)) = prefixes.parse_entry(entry) else {
                continue;
            };
            let member_key = nickname_key(mapping, nickname);
            let member = Member {
                nickname: nickname.to_owned(),
                ranks,
            };
            table.insert(&mut self.total, &mut self.total_bytes, member_key, member);
        }
    }

    /// The end of NAMES for `channel`: every member (with the highest rank
    /// only), or `None` for a channel we are not in.
    pub(crate) fn names_end(&mut self, channel: &str, prefixes: &Prefixes) -> Option<Vec<Listed>> {
        let key = self.resolve_channel_key(channel)?;
        let table = self.channels.get_mut(&key)?;
        table.names_done = true;
        Some(listed(table, prefixes))
    }

    /// The channels whose list has been handed out, which a changed `PREFIX`
    /// hands out again with [`MemberTable::names_end`]. A list still being
    /// received is handed out at its end.
    pub(crate) fn listed_channels(&self) -> Vec<String> {
        self.channels
            .values()
            .filter(|table| table.names_done)
            .map(|table| table.name.clone())
            .collect()
    }

    /// Another user joined. Whether that changed the table.
    pub(crate) fn join(&mut self, channel: &str, nickname: &str) -> bool {
        if nickname.is_empty() {
            return false;
        }
        let Some(key) = self.resolve_channel_key(channel) else {
            return false;
        };
        let member_key = self.key(nickname);
        let Some(table) = self.channels.get_mut(&key) else {
            return false;
        };
        // Already listed (a JOIN during NAMES): keep the roles it has.
        if table.members.contains_key(&member_key) {
            return false;
        }
        let member = Member {
            nickname: nickname.to_owned(),
            ranks: Ranks::default(),
        };
        table.insert(&mut self.total, &mut self.total_bytes, member_key, member)
    }

    /// Another user left `channel` (PART, KICK). Returns the nickname as it
    /// was listed.
    pub(crate) fn part(&mut self, channel: &str, nickname: &str) -> Option<String> {
        let key = self.resolve_channel_key(channel)?;
        let member_key = self.key(nickname);
        let removed = self.channels.get_mut(&key)?.remove(
            &mut self.total,
            &mut self.total_bytes,
            &member_key,
        )?;
        Some(removed.nickname)
    }

    /// A user left the network: the channels (as spelled by our JOIN) they
    /// were removed from, with the nickname as listed in each.
    pub(crate) fn quit(&mut self, nickname: &str) -> Vec<(String, String)> {
        let member_key = self.key(nickname);
        let mut gone = Vec::new();
        for table in self.channels.values_mut() {
            if let Some(removed) = table.remove(&mut self.total, &mut self.total_bytes, &member_key)
            {
                gone.push((table.name.clone(), removed.nickname));
            }
        }
        gone
    }

    /// `old` is now `new` in every channel that listed it: those channels
    /// with the nickname as it was listed. Roles stay with the member. A
    /// stale entry already called `new` is replaced. A new spelling that no
    /// longer fits the limits drops the member from that channel's list
    /// (`Renamed::kept` is false).
    pub(crate) fn rename(&mut self, old: &str, new: &str) -> Vec<Renamed> {
        if new.is_empty() {
            return Vec::new();
        }
        let old_key = self.key(old);
        let new_key = self.key(new);
        let mut moved = Vec::new();
        for table in self.channels.values_mut() {
            let Some(mut member) = table.remove(&mut self.total, &mut self.total_bytes, &old_key)
            else {
                continue;
            };
            let from = std::mem::replace(&mut member.nickname, new.to_owned());
            let kept = table.insert(
                &mut self.total,
                &mut self.total_bytes,
                new_key.clone(),
                member,
            );
            moved.push(Renamed {
                channel: table.name.clone(),
                from,
                kept,
            });
        }
        moved
    }

    /// Applies the role changes of a MODE line; returns each member whose
    /// highest rank changed, as now listed.
    pub(crate) fn mode(
        &mut self,
        channel: &str,
        changes: &[ModeChange],
        prefixes: &Prefixes,
    ) -> Vec<Listed> {
        let Some(key) = self.resolve_channel_key(channel) else {
            return Vec::new();
        };
        let mapping = self.mapping;
        let Some(table) = self.channels.get_mut(&key) else {
            return Vec::new();
        };
        // Each member touched, as listed before the line.
        let mut touched: Vec<(String, Listed)> = Vec::new();
        for change in changes {
            let Some(target) = &change.argument else {
                continue;
            };
            if !prefixes.pairs(change.letter) {
                continue;
            }
            let member_key = nickname_key(mapping, target);
            let Some(member) = table.members.get_mut(&member_key) else {
                continue;
            };
            if !touched.iter().any(|(key, _)| *key == member_key) {
                touched.push((member_key, prefixes.member(&member.nickname, member.ranks)));
            }
            member.ranks.set(change.letter, change.granted);
        }
        // A member set and cleared in one line ends where it began.
        touched
            .into_iter()
            .filter_map(|(key, before)| {
                let member = table.members.get(&key)?;
                let now = prefixes.member(&member.nickname, member.ranks);
                (now != before).then_some(now)
            })
            .collect()
    }

    /// Whether we are in `channel`, under the connection's case mapping.
    pub(crate) fn is_joined(&self, channel: &str) -> bool {
        self.resolve_channel_key(channel).is_some()
    }

    /// The channels held, as our own JOIN spelled them.
    pub(crate) fn channel_names(&self) -> Vec<String> {
        self.channels
            .values()
            .map(|table| table.name.clone())
            .collect()
    }

    /// How many members `channel` has and our role in it.
    pub(crate) fn summary(&self, channel: &str, own: &str, prefixes: &Prefixes) -> Option<Summary> {
        let table = self.channels.get(&self.resolve_channel_key(channel)?)?;
        Some(Summary {
            members: table.members.len(),
            truncated: table.truncated,
            own: table
                .members
                .get(&self.key(own))
                .map(|m| prefixes.is_privileged(m.ranks)),
        })
    }

    /// The symbol `nickname` is shown with in `channel`, if it is a member.
    #[cfg(test)]
    pub(crate) fn symbol_of(&self, channel: &str, nickname: &str) -> Option<Option<char>> {
        let table = self.channels.get(&self.resolve_channel_key(channel)?)?;
        table
            .members
            .get(&self.key(nickname))
            .map(|member| Prefixes::default().symbol(member.ranks))
    }

    #[cfg(test)]
    pub(crate) fn len(&self, channel: &str) -> Option<usize> {
        self.channels
            .get(&self.channel_key(channel))
            .map(|table| table.members.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(granted: bool, letter: char, target: &str) -> ModeChange {
        ModeChange {
            granted,
            letter,
            argument: Some(target.to_owned()),
        }
    }

    fn joined(entries: &str) -> MemberTable {
        let mut table = MemberTable::default();
        table.own_join("#a");
        reply(&mut table, entries);
        table
    }

    fn reply(table: &mut MemberTable, entries: &str) {
        table.names_reply("#a", entries, &Prefixes::default());
    }

    fn labels(members: Vec<Listed>) -> Vec<String> {
        members.iter().map(|m| m.label().into_owned()).collect()
    }

    fn end(table: &mut MemberTable, channel: &str) -> Option<Vec<String>> {
        table.names_end(channel, &Prefixes::default()).map(labels)
    }

    fn modes(table: &mut MemberTable, changes: &[ModeChange]) -> Vec<String> {
        labels(table.mode("#a", changes, &Prefixes::default()))
    }

    fn summary(table: &MemberTable, channel: &str, own: &str) -> Option<Summary> {
        table.summary(channel, own, &Prefixes::default())
    }

    fn sorted(mut names: Vec<String>) -> Vec<String> {
        names.sort();
        names
    }

    #[test]
    fn names_keep_the_highest_role_and_skip_padding() {
        let mut table = joined("@+op  +voice ~&owner!u@h plain");
        let names = sorted(end(&mut table, "#a").unwrap());
        assert_eq!(names, ["+voice", "@op", "plain", "~owner"]);
        assert_eq!(end(&mut table, "#other"), None);
    }

    #[test]
    fn a_nickname_listed_twice_keeps_the_last_entry() {
        let table = joined("@bob Bob");
        assert_eq!(table.len("#a"), Some(1));
        assert_eq!(table.symbol_of("#a", "bob"), Some(None));
    }

    #[test]
    fn a_symbol_the_server_does_not_give_ranks_is_part_of_the_nickname() {
        let mut table = joined("@bob =bob");
        let mut names = sorted(end(&mut table, "#a").unwrap());
        assert_eq!(names, ["=bob", "@bob"]);
        assert_eq!(table.part("#a", "=bob"), Some("=bob".to_owned()));
        names = end(&mut table, "#a").unwrap();
        assert_eq!(names, ["@bob"]);
    }

    #[test]
    fn a_new_reply_after_the_end_starts_a_new_list() {
        let mut table = joined("alice bob");
        end(&mut table, "#a");
        reply(&mut table, "carol");
        assert_eq!(end(&mut table, "#a").unwrap(), ["carol"]);
    }

    #[test]
    fn a_rename_keeps_the_roles() {
        let mut table = joined("@+alice bob");
        assert_eq!(
            table.rename("Alice", "alice2"),
            [Renamed {
                channel: "#a".to_owned(),
                from: "alice".to_owned(),
                kept: true
            }]
        );
        assert_eq!(table.symbol_of("#a", "alice2"), Some(Some('@')));
        // The voice survives the loss of the op.
        let changed = modes(&mut table, &[change(false, 'o', "alice2")]);
        assert_eq!(changed, ["+alice2"]);
        assert_eq!(table.symbol_of("#a", "alice"), None);
    }

    #[test]
    fn join_part_and_quit_change_the_table_once() {
        let mut table = joined("alice");
        assert!(table.join("#a", "bob"));
        assert!(!table.join("#a", "BOB"));
        assert!(!table.join("#unknown", "bob"));
        assert_eq!(table.part("#a", "BOB"), Some("bob".to_owned()));
        assert_eq!(table.part("#a", "bob"), None);
        assert_eq!(table.quit("alice"), [("#a".to_owned(), "alice".to_owned())]);
        assert_eq!(table.len("#a"), Some(0));
        assert_eq!(table.total, 0);
    }

    #[test]
    fn mode_reports_only_changes_of_the_highest_role() {
        let mut table = joined("alice bob");
        // PREFIX was not announced: only `o` and `v` are paired with a
        // member.
        let changed = modes(
            &mut table,
            &[
                change(true, 'v', "alice"),
                change(true, 'o', "alice"),
                change(true, 'b', "bob"),
                change(true, 'q', "bob"),
                change(true, 'o', "nobody"),
            ],
        );
        assert_eq!(changed, ["@alice"]);
        // Set and cleared in one line: nothing to report.
        let changed = modes(
            &mut table,
            &[change(true, 'v', "bob"), change(false, 'v', "bob")],
        );
        assert!(changed.is_empty());
    }

    #[test]
    fn leaving_forgets_the_list_and_a_rejoin_starts_empty() {
        let mut table = joined("@alice bob");
        table.forget_channel("#a");
        assert_eq!(table.len("#a"), None);
        assert_eq!(table.total, 0);
        assert!(!table.join("#a", "carol"));
        table.own_join("#a");
        assert_eq!(table.len("#a"), Some(0));
        assert_eq!(table.symbol_of("#a", "alice"), None);
    }

    #[test]
    fn summary_gives_the_size_and_our_role() {
        let table = joined("@me alice");
        assert_eq!(
            summary(&table, "#a", "ME"),
            Some(Summary {
                members: 2,
                truncated: false,
                own: Some(true)
            })
        );
        assert_eq!(summary(&table, "#b", "me"), None);
    }

    #[test]
    fn rekey_merges_nicknames_that_fold_alike_within_a_membership() {
        let mut table = MemberTable {
            mapping: CaseMapping::Ascii,
            ..MemberTable::default()
        };
        table.own_join("#a");
        reply(&mut table, "nick[1] nick{1}");
        assert_eq!(table.len("#a"), Some(2));
        table.rekey(CaseMapping::Rfc1459);
        assert_eq!(table.len("#a"), Some(1));
        assert_eq!(table.total, 1);
    }

    #[test]
    fn leaving_one_rekeyed_channel_keeps_the_other_roster_live() {
        let mut table = MemberTable::default();
        table.rekey(CaseMapping::Ascii);
        table.own_join("#room[");
        table.names_reply("#room[", "alice", &Prefixes::default());
        table.own_join("#room{");
        table.names_reply("#room{", "bob", &Prefixes::default());

        table.rekey(CaseMapping::Rfc1459);
        table.forget_channel("#room{");

        assert_eq!(table.channel_names().len(), 1);
        assert_eq!(table.len("#room["), Some(1));
        assert_eq!(table.part("#room[", "alice").as_deref(), Some("alice"));
        assert_eq!(table.len("#room["), Some(0));
    }

    #[test]
    fn an_ambiguous_own_join_changes_nothing() {
        let mut table = MemberTable::default();
        table.rekey(CaseMapping::Ascii);
        table.own_join("#room[");
        table.names_reply("#room[", "alice", &Prefixes::default());
        table.own_join("#room{");
        table.names_reply("#room{", "bob", &Prefixes::default());
        table.rekey(CaseMapping::Rfc1459);

        assert!(!table.own_join("#ROOM{"));
        assert_eq!(table.channel_names().len(), 2);
        assert_eq!(table.len("#room["), Some(1));
        assert_eq!(table.len("#room{"), Some(1));

        table.forget_channel("#room[");
        assert_eq!(table.channel_names().len(), 1);
        assert_eq!(table.part("#room{", "bob").as_deref(), Some("bob"));
        // One row left: the folded spelling now resolves uniquely.
        assert!(table.own_join("#ROOM{"));
        assert_eq!(table.channel_names().len(), 1);
    }

    #[test]
    fn members_are_bounded() {
        let mut table = MemberTable::default();
        table.own_join("#a");
        let entries: Vec<String> = (0..MAX_MEMBERS_PER_CHANNEL + 5)
            .map(|n| format!("n{n}"))
            .collect();
        reply(&mut table, &entries.join(" "));
        assert_eq!(table.len("#a"), Some(MAX_MEMBERS_PER_CHANNEL));
        assert!(!table.join("#a", "late"));
        assert!(summary(&table, "#a", "me").unwrap().truncated);
    }

    #[test]
    fn bytes_are_bounded_and_given_back() {
        let mut table = MemberTable::default();
        table.own_join("#a");
        // Long names: the channel byte budget runs out before the count.
        let long = "x".repeat(400);
        let entries: Vec<String> = (0..MAX_BYTES_PER_CHANNEL / cost(&format!("{long}00000")) + 50)
            .map(|n| format!("{long}{n:05}"))
            .collect();
        reply(&mut table, &entries.join(" "));
        let held = table.len("#a").unwrap();
        assert!(held < entries.len());
        assert!(table.channels["#a"].bytes <= MAX_BYTES_PER_CHANNEL);
        assert!(summary(&table, "#a", "me").unwrap().truncated);
        assert!(!table.join("#a", &format!("{long}zzzzz")));
        // A leaving member gives its share back.
        assert!(table.part("#a", &entries[0]).is_some());
        assert!(table.join("#a", &format!("{long}zzzzz")));
        assert_eq!(table.total_bytes, table.channels["#a"].bytes);
        // A new list starts complete again.
        end(&mut table, "#a");
        reply(&mut table, "alice");
        assert!(!summary(&table, "#a", "me").unwrap().truncated);
        assert_eq!(table.total_bytes, cost("alice"));
        table.forget_channel("#a");
        assert_eq!((table.total, table.total_bytes), (0, 0));
    }

    #[test]
    fn a_rename_that_no_longer_fits_drops_the_member() {
        let mut table = joined("alice");
        let long = "y".repeat(400);
        // Fill the channel budget with members, leaving no room to grow.
        table.channels.get_mut("#a").unwrap().bytes = MAX_BYTES_PER_CHANNEL - cost("alice");
        table.total_bytes = MAX_BYTES_PER_CHANNEL;
        let moved = table.rename("alice", &long);
        assert_eq!(moved.len(), 1);
        assert!(!moved[0].kept);
        assert_eq!(table.len("#a"), Some(0));
        assert!(summary(&table, "#a", "me").unwrap().truncated);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod formal_model_tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[derive(Clone)]
    enum Event {
        Join(String),
        MemberJoin(String, String),
        Names(String, Vec<(String, String)>),
        NamesEnd(String),
        Part(String, String),
        Kick(String, String),
        Leave(String),
        Quit(String),
        Nick(String, String),
        Mode(String, String, String),
    }

    impl Event {
        fn assert_wire_field(field: &str) {
            assert!(
                !field
                    .chars()
                    .any(|ch| matches!(ch, '|' | ',' | ':' | ' ' | '\r' | '\n' | '\0')),
                "formal model test field contains a reserved delimiter"
            );
        }

        fn line(&self) -> String {
            match self {
                Self::Join(channel) => {
                    Self::assert_wire_field(channel);
                    format!("join|{channel}")
                }
                Self::MemberJoin(channel, nick) => {
                    Self::assert_wire_field(channel);
                    Self::assert_wire_field(nick);
                    format!("member-join|{channel}|{nick}")
                }
                Self::Names(channel, members) => {
                    Self::assert_wire_field(channel);
                    for (nick, ranks) in members {
                        Self::assert_wire_field(nick);
                        assert!(ranks.chars().all(|ch| matches!(ch, 'o' | 'v')));
                    }
                    format!(
                        "names|{channel}|{}",
                        members
                            .iter()
                            .map(|(nick, ranks)| format!("{nick}:{ranks}"))
                            .collect::<Vec<_>>()
                            .join(",")
                    )
                }
                Self::NamesEnd(channel) | Self::Leave(channel) => {
                    Self::assert_wire_field(channel);
                    format!(
                        "{}|{channel}",
                        if matches!(self, Self::Leave(_)) {
                            "leave"
                        } else {
                            "names-end"
                        }
                    )
                }
                Self::Part(channel, nick) | Self::Kick(channel, nick) => {
                    Self::assert_wire_field(channel);
                    Self::assert_wire_field(nick);
                    format!(
                        "{}|{channel}|{nick}",
                        if matches!(self, Self::Part(_, _)) {
                            "part"
                        } else {
                            "kick"
                        }
                    )
                }
                Self::Quit(nick) => {
                    Self::assert_wire_field(nick);
                    format!("quit|{nick}")
                }
                Self::Nick(old, new) => {
                    Self::assert_wire_field(old);
                    Self::assert_wire_field(new);
                    format!("nick|{old}|{new}")
                }
                Self::Mode(channel, nick, mode) => {
                    Self::assert_wire_field(channel);
                    Self::assert_wire_field(nick);
                    assert!(matches!(mode.as_str(), "+o" | "-o" | "+v" | "-v"));
                    format!("mode|{channel}|{nick}|{mode}")
                }
            }
        }

        fn apply(&self, table: &mut MemberTable) -> Option<String> {
            let mut public_observation = None;
            match self {
                Self::Join(channel) => {
                    table.own_join(channel);
                }
                Self::MemberJoin(channel, nick) => {
                    table.join(channel, nick);
                }
                Self::Names(channel, members) => {
                    let prefixes = Prefixes::default();
                    let entries = members
                        .iter()
                        .map(|(nick, ranks)| {
                            let op = ranks.contains('o');
                            let voice = ranks.contains('v');
                            match (op, voice) {
                                (true, true) => format!("@+{nick}"),
                                (true, false) => format!("@{nick}"),
                                (false, true) => format!("+{nick}"),
                                (false, false) => nick.clone(),
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    table.names_reply(channel, &entries, &prefixes);
                }
                Self::NamesEnd(channel) => {
                    public_observation =
                        table
                            .names_end(channel, &Prefixes::default())
                            .map(|members| {
                                let mut observations = members;
                                observations.sort_by_key(|member| member.nickname.clone());
                                let observations: Vec<_> = observations
                                    .iter()
                                    .map(|member| {
                                        format!(
                                            "{}:{}:{}",
                                            member.nickname,
                                            member
                                                .symbol
                                                .map(|symbol| symbol.to_string())
                                                .unwrap_or_default(),
                                            u8::from(member.operator)
                                        )
                                    })
                                    .collect();
                                observations.join(",")
                            });
                }
                Self::Part(channel, nick) => {
                    table.part(channel, nick);
                }
                Self::Kick(channel, nick) => {
                    table.part(channel, nick);
                }
                Self::Leave(channel) => table.forget_channel(channel),
                Self::Quit(nick) => {
                    table.quit(nick);
                }
                Self::Nick(old, new) => {
                    table.rename(old, new);
                }
                Self::Mode(channel, nick, mode) => {
                    let (granted, letter) = (mode.starts_with('+'), mode.chars().nth(1).unwrap());
                    table.mode(
                        channel,
                        &[ModeChange {
                            granted,
                            letter,
                            argument: Some(nick.clone()),
                        }],
                        &Prefixes::default(),
                    );
                }
            }
            public_observation
        }
    }

    fn actual_snapshot(table: &MemberTable) -> String {
        let mut channels: Vec<_> = table.channels.values().collect();
        channels.sort_by_key(|channel| channel.name.clone());
        channels
            .into_iter()
            .map(|channel| {
                let mut members: Vec<_> = channel.members.values().collect();
                members.sort_by_key(|member| member.nickname.clone());
                let members = members
                    .into_iter()
                    .map(|member| {
                        let mut ranks = String::new();
                        if member.ranks.test_holds('o') {
                            ranks.push('o');
                        }
                        if member.ranks.test_holds('v') {
                            ranks.push('v');
                        }
                        format!("{ranks}:{}", member.nickname)
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                format!("{}|{members}", channel.name)
            })
            .collect::<Vec<_>>()
            .join(";")
    }

    fn observations_match(expected: &str, actual: &str) -> bool {
        expected == actual
    }

    fn observation_diagnostic(expected: &str, actual: &str, case: usize, event: usize) -> String {
        let expected_lines: Vec<_> = expected.lines().collect();
        let actual_lines: Vec<_> = actual.lines().collect();
        let first_line = event * 4;
        let expected_event = (first_line..first_line + 4)
            .map(|line| expected_lines.get(line).copied().unwrap_or("<missing>"))
            .collect::<Vec<_>>()
            .join("\n");
        let actual_event = (first_line..first_line + 4)
            .map(|line| actual_lines.get(line).copied().unwrap_or("<missing>"))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "member model mismatch in case {case}, event {event} (expected {} observations, actual {} observations)\nexpected observation:\n{expected_event}\nactual observation:\n{actual_event}",
            expected_lines.len() / 4,
            actual_lines.len() / 4
        )
    }

    fn generated_sequences() -> Vec<Vec<Event>> {
        let mut cases = vec![
            vec![
                Event::Join("#a".into()),
                Event::Names(
                    "#a".into(),
                    vec![("alice".into(), "ov".into()), ("bob".into(), "".into())],
                ),
                Event::NamesEnd("#a".into()),
                Event::Nick("alice".into(), "carol".into()),
                Event::MemberJoin("#a".into(), "alice".into()),
                Event::MemberJoin("#a".into(), "dave".into()),
                Event::Mode("#a".into(), "carol".into(), "-o".into()),
                Event::Part("#a".into(), "bob".into()),
                Event::Kick("#a".into(), "carol".into()),
                Event::Leave("#a".into()),
                Event::Join("#a".into()),
            ],
            vec![
                Event::Join("#a".into()),
                Event::Names(
                    "#a".into(),
                    vec![("n^".into(), "o".into()), ("nz".into(), "v".into())],
                ),
                Event::NamesEnd("#a".into()),
            ],
        ];
        // A tiny fixed-seed generator keeps failures repeatable without an
        // additional random-number dependency.
        let mut seed = 0x1617_2026_u64;
        for _ in 0..64 {
            let mut sequence = vec![Event::Join("#a".into()), Event::Join("#b".into())];
            for _ in 0..40 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let nick = ["alice", "bob", "carol"][(seed as usize >> 8) % 3];
                let other = ["alice", "bob", "carol"][(seed as usize >> 16) % 3];
                let channel = ["#a", "#b"][(seed as usize >> 24) % 2];
                sequence.push(match seed % 10 {
                    0 => Event::Join(channel.into()),
                    1 => Event::MemberJoin(channel.into(), nick.into()),
                    2 => Event::Names(
                        channel.into(),
                        vec![(
                            nick.into(),
                            ["", "o", "v", "ov"][(seed as usize >> 32) % 4].into(),
                        )],
                    ),
                    3 => Event::NamesEnd(channel.into()),
                    4 => Event::Part(channel.into(), nick.into()),
                    5 => Event::Kick(channel.into(), nick.into()),
                    6 => Event::Leave(channel.into()),
                    7 => Event::Quit(nick.into()),
                    8 => Event::Nick(nick.into(), other.into()),
                    _ => Event::Mode(
                        channel.into(),
                        nick.into(),
                        ["+o", "-o", "+v", "-v"][(seed as usize >> 40) % 4].into(),
                    ),
                });
            }
            cases.push(sequence);
        }
        cases
    }

    #[test]
    fn lean_reference_model_matches_member_table_for_fixed_seed_sequences() {
        let mut input = String::new();
        let mut actual = String::new();
        let mut checked_events = Vec::new();
        let mut case_ranges = Vec::new();
        for sequence in generated_sequences() {
            let case_start = checked_events.len();
            input.push_str("reset\n");
            let mut table = MemberTable::default();
            for event in sequence {
                input.push_str(&event.line());
                input.push('\n');
                checked_events.push(event.line());
                let public = event.apply(&mut table).unwrap_or_else(|| "-".into());
                input.push_str("check\n");
                actual.push_str("--snapshot--\n");
                actual.push_str(&actual_snapshot(&table));
                actual.push_str("\n--public--\n");
                actual.push_str(&public);
                actual.push('\n');
            }
            case_ranges.push((case_start, checked_events.len()));
        }
        let mut child = Command::new("lean")
            .args(["--run", "MemberModel.lean"])
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../formalization"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("Lean 4 must be installed from formalization/lean-toolchain");
        let mut stdin = child.stdin.take().unwrap();
        let input_bytes = input.into_bytes();
        let writer = std::thread::spawn(move || stdin.write_all(&input_bytes));
        let output = child.wait_with_output().unwrap();
        let write_result = writer.join().expect("Lean stdin writer thread panicked");
        assert!(
            output.status.success() && write_result.is_ok(),
            "Lean model failed (status: {}, stdin write: {:?})\ninput events:\n{}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            write_result,
            checked_events.join("\n"),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = String::from_utf8_lossy(&output.stdout).into_owned();
        if !observations_match(&expected, &actual) {
            let expected_lines: Vec<_> = expected.lines().collect();
            let actual_lines: Vec<_> = actual.lines().collect();
            let mismatch = expected_lines
                .iter()
                .zip(&actual_lines)
                .enumerate()
                .find(|(_, (expected, actual))| expected != actual)
                .map(|(line, _)| line / 4)
                .unwrap_or_else(|| expected_lines.len().min(actual_lines.len()) / 4);
            let (case_index, (start, end)) = case_ranges
                .iter()
                .enumerate()
                .find(|(_, (start, end))| (*start..*end).contains(&mismatch))
                .unwrap_or_else(|| (case_ranges.len() - 1, case_ranges.last().unwrap()));
            let commands = checked_events[*start..*end].join("\n");
            panic!(
                "{} (seed 0x1617_2026)\ninput events:\n{commands}",
                observation_diagnostic(&expected, &actual, case_index, mismatch)
            );
        }
    }

    #[test]
    fn comparison_rejects_an_intentional_difference() {
        let expected = "--snapshot--\n#a|o:alice\n--public--\nalice:@:1\n";
        let actual = "--snapshot--\n#a|o:alice\n--public--\nalice:@:0\n";
        assert!(!observations_match(expected, actual));
        let diagnostic = observation_diagnostic(expected, actual, 0, 0);
        assert!(diagnostic.contains("case 0, event 0"));
        assert!(diagnostic.contains("alice:@:1"));
        assert!(diagnostic.contains("alice:@:0"));

        let missing = observation_diagnostic(expected, "", 0, 0);
        assert!(missing.contains("expected 1 observations, actual 0 observations"));
        assert!(missing.contains("<missing>"));
    }

    #[test]
    #[should_panic(expected = "formal model test field contains a reserved delimiter")]
    fn event_codec_rejects_reserved_delimiters() {
        Event::MemberJoin("#a".into(), "x|y".into()).line();
    }
}
