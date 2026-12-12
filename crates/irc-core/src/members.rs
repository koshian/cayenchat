// SPDX-License-Identifier: MPL-2.0
//! Who is in each joined channel, and with which role.
//!
//! The worker keeps this from the server's lines instead of asking the `irc`
//! client for its channel lists. Every change is returned as a small delta
//! (who joined, left, was renamed or changed role); the whole list is only
//! handed out at the end of a NAMES reply ([`MemberTable::names_end`]).
//! A member's roles are a set of [`Role`]s kept with the member, so a NICK
//! carries them over by itself.
//!
//! A table exists only for a channel we are in: our own JOIN starts an empty
//! one, and our own PART or KICK drops it, so nothing of an earlier stay
//! mixes into the next one. Nicknames and channel names are compared with
//! the connection's [`CaseMapping`].

use std::collections::HashMap;

use cayenchat_model::names::CaseMapping;

use crate::chanmodes::ModeChange;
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

/// A member's highest role in a channel, lowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Member,
    Voice,
    HalfOp,
    Oper,
    Admin,
    Owner,
}

impl Role {
    /// The prefix NAMES shows for the role (none for a plain member).
    pub fn prefix(self) -> Option<char> {
        match self {
            Self::Member => None,
            Self::Voice => Some('+'),
            Self::HalfOp => Some('%'),
            Self::Oper => Some('@'),
            Self::Admin => Some('&'),
            Self::Owner => Some('~'),
        }
    }

    fn from_prefix(prefix: char) -> Option<Self> {
        Some(match prefix {
            '+' => Self::Voice,
            '%' => Self::HalfOp,
            '@' => Self::Oper,
            '&' => Self::Admin,
            '~' => Self::Owner,
            _ => return None,
        })
    }

    fn from_mode(letter: char) -> Option<Self> {
        Some(match letter {
            'v' => Self::Voice,
            'h' => Self::HalfOp,
            'o' => Self::Oper,
            'a' => Self::Admin,
            'q' => Self::Owner,
            _ => return None,
        })
    }

    /// Operator status or more; only voice is less. A half-op counts too.
    pub fn is_privileged(self) -> bool {
        self >= Self::HalfOp
    }
}

/// The roles a member holds, one bit each (`Member` is implied).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Roles(u8);

impl Roles {
    fn set(&mut self, role: Role, on: bool) {
        let bit = 1 << (role as u8);
        if on {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
    }

    fn highest(self) -> Role {
        [
            Role::Owner,
            Role::Admin,
            Role::Oper,
            Role::HalfOp,
            Role::Voice,
        ]
        .into_iter()
        .find(|role| self.0 & (1 << (*role as u8)) != 0)
        .unwrap_or(Role::Member)
    }
}

struct Member {
    /// As the last NAMES, JOIN or NICK spelled it.
    nickname: String,
    roles: Roles,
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

/// What a MODE line changed for a member's highest role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoleChange {
    pub nickname: String,
    pub role: Role,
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
    /// Our own role, `None` when we are not listed.
    pub own: Option<Role>,
}

#[derive(Default)]
pub(crate) struct MemberTable {
    mapping: CaseMapping,
    channels: HashMap<String, Channel>,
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

/// A NAMES entry as nickname and roles: the prefixes (several with
/// `multi-prefix`) come first, `userhost-in-names` appends `!user@host`.
fn parse_entry(entry: &str) -> Option<(&str, Roles)> {
    let mut roles = Roles::default();
    let rest = entry.trim_start_matches(|ch| {
        Role::from_prefix(ch)
            .inspect(|role| roles.set(*role, true))
            .is_some()
    });
    let nickname = rest.split_once('!').map_or(rest, |(nickname, _)| nickname);
    (!nickname.is_empty()).then_some((nickname, roles))
}

impl MemberTable {
    fn channel_key(&self, channel: &str) -> String {
        self.mapping.fold(channel)
    }

    fn key(&self, nickname: &str) -> String {
        nickname_key(self.mapping, nickname)
    }

    /// Compares names with `mapping` from now on, re-keying what is held.
    /// Members that fold alike under it become one.
    pub(crate) fn rekey(&mut self, mapping: CaseMapping) {
        if self.mapping == mapping {
            return;
        }
        self.mapping = mapping;
        let mut channels: HashMap<String, Channel> = HashMap::new();
        for (_, old) in std::mem::take(&mut self.channels) {
            let merged = channels.entry(mapping.fold(&old.name)).or_default();
            if merged.name.is_empty() {
                merged.name.clone_from(&old.name);
            }
            merged.names_done |= old.names_done;
            merged.truncated |= old.truncated;
            for (_, member) in old.members {
                merged
                    .members
                    .insert(nickname_key(mapping, &member.nickname), member);
            }
            merged.bytes = merged.members.values().map(|m| cost(&m.nickname)).sum();
        }
        self.total = channels.values().map(|channel| channel.members.len()).sum();
        self.total_bytes = channels.values().map(|channel| channel.bytes).sum();
        self.channels = channels;
    }

    /// Our own JOIN: a new, empty table for `channel`, whatever an earlier
    /// stay left.
    pub(crate) fn own_join(&mut self, channel: &str) {
        let key = self.channel_key(channel);
        self.forget_key(&key);
        if self.channels.len() >= MAX_CHANNELS {
            return;
        }
        self.channels.insert(
            key,
            Channel {
                name: channel.to_owned(),
                ..Channel::default()
            },
        );
    }

    /// We left `channel` (PART, KICK) or it is otherwise gone.
    pub(crate) fn forget_channel(&mut self, channel: &str) {
        let key = self.channel_key(channel);
        self.forget_key(&key);
    }

    fn forget_key(&mut self, key: &str) {
        if let Some(old) = self.channels.remove(key) {
            self.total = self.total.saturating_sub(old.members.len());
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
    }

    /// One RPL_NAMREPLY of `channel` with its space separated `entries`. The
    /// first reply after an end of NAMES starts a new list; a nickname listed
    /// twice keeps its last entry.
    pub(crate) fn names_reply(&mut self, channel: &str, entries: &str) {
        let key = self.channel_key(channel);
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
            let Some((nickname, roles)) = parse_entry(entry) else {
                continue;
            };
            let member_key = nickname_key(mapping, nickname);
            let member = Member {
                nickname: nickname.to_owned(),
                roles,
            };
            table.insert(&mut self.total, &mut self.total_bytes, member_key, member);
        }
    }

    /// The end of NAMES for `channel`: every member as `<prefix><nickname>`
    /// (the highest role only), or `None` for a channel we are not in.
    pub(crate) fn names_end(&mut self, channel: &str) -> Option<Vec<String>> {
        let key = self.channel_key(channel);
        let table = self.channels.get_mut(&key)?;
        table.names_done = true;
        Some(
            table
                .members
                .values()
                .map(|member| {
                    let prefix = member.roles.highest().prefix();
                    prefix
                        .into_iter()
                        .chain(member.nickname.chars())
                        .collect::<String>()
                })
                .collect(),
        )
    }

    /// Another user joined. Whether that changed the table.
    pub(crate) fn join(&mut self, channel: &str, nickname: &str) -> bool {
        if nickname.is_empty() {
            return false;
        }
        let key = self.channel_key(channel);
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
            roles: Roles::default(),
        };
        table.insert(&mut self.total, &mut self.total_bytes, member_key, member)
    }

    /// Another user left `channel` (PART, KICK). Returns the nickname as it
    /// was listed.
    pub(crate) fn part(&mut self, channel: &str, nickname: &str) -> Option<String> {
        let key = self.channel_key(channel);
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
    /// highest role changed, with the new one.
    pub(crate) fn mode(&mut self, channel: &str, changes: &[ModeChange]) -> Vec<RoleChange> {
        let key = self.channel_key(channel);
        let mapping = self.mapping;
        let Some(table) = self.channels.get_mut(&key) else {
            return Vec::new();
        };
        // Each member touched, with the role held before the line.
        let mut touched: Vec<(String, Role)> = Vec::new();
        for change in changes {
            let (Some(role), Some(target)) = (Role::from_mode(change.letter), &change.argument)
            else {
                continue;
            };
            let member_key = nickname_key(mapping, target);
            let Some(member) = table.members.get_mut(&member_key) else {
                continue;
            };
            if !touched.iter().any(|(key, _)| *key == member_key) {
                touched.push((member_key, member.roles.highest()));
            }
            member.roles.set(role, change.granted);
        }
        // A member set and cleared in one line ends where it began.
        touched
            .into_iter()
            .filter_map(|(key, before)| {
                let member = table.members.get(&key)?;
                let role = member.roles.highest();
                (role != before).then(|| RoleChange {
                    nickname: member.nickname.clone(),
                    role,
                })
            })
            .collect()
    }

    /// Whether we are in `channel`, under the connection's case mapping.
    pub(crate) fn is_joined(&self, channel: &str) -> bool {
        self.channels.contains_key(&self.channel_key(channel))
    }

    /// The channels held, as our own JOIN spelled them.
    pub(crate) fn channel_names(&self) -> Vec<String> {
        self.channels
            .values()
            .map(|table| table.name.clone())
            .collect()
    }

    /// How many members `channel` has and our role in it.
    pub(crate) fn summary(&self, channel: &str, own: &str) -> Option<Summary> {
        let table = self.channels.get(&self.channel_key(channel))?;
        Some(Summary {
            members: table.members.len(),
            truncated: table.truncated,
            own: table.members.get(&self.key(own)).map(|m| m.roles.highest()),
        })
    }

    /// The nickname as listed in `channel`, if it is a member.
    #[cfg(test)]
    pub(crate) fn role_of(&self, channel: &str, nickname: &str) -> Option<Role> {
        let table = self.channels.get(&self.channel_key(channel))?;
        table
            .members
            .get(&self.key(nickname))
            .map(|member| member.roles.highest())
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
        table.names_reply("#a", entries);
        table
    }

    fn sorted(mut names: Vec<String>) -> Vec<String> {
        names.sort();
        names
    }

    #[test]
    fn names_keep_the_highest_role_and_skip_padding() {
        let mut table = joined("@+op  +voice ~&owner!u@h plain");
        let names = sorted(table.names_end("#a").unwrap());
        assert_eq!(names, ["+voice", "@op", "plain", "~owner"]);
        assert_eq!(table.names_end("#other"), None);
    }

    #[test]
    fn a_nickname_listed_twice_keeps_the_last_entry() {
        let table = joined("@bob Bob");
        assert_eq!(table.len("#a"), Some(1));
        assert_eq!(table.role_of("#a", "bob"), Some(Role::Member));
    }

    #[test]
    fn a_new_reply_after_the_end_starts_a_new_list() {
        let mut table = joined("alice bob");
        table.names_end("#a");
        table.names_reply("#a", "carol");
        assert_eq!(table.names_end("#a").unwrap(), ["carol"]);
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
        assert_eq!(table.role_of("#a", "alice2"), Some(Role::Oper));
        // The voice survives the loss of the op.
        let changed = table.mode("#a", &[change(false, 'o', "alice2")]);
        assert_eq!(
            changed,
            [RoleChange {
                nickname: "alice2".into(),
                role: Role::Voice
            }]
        );
        assert_eq!(table.role_of("#a", "alice"), None);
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
        let changed = table.mode(
            "#a",
            &[
                change(true, 'v', "alice"),
                change(true, 'o', "alice"),
                change(true, 'b', "bob"),
                change(true, 'o', "nobody"),
            ],
        );
        assert_eq!(
            changed,
            [RoleChange {
                nickname: "alice".into(),
                role: Role::Oper
            }]
        );
        // Set and cleared in one line: nothing to report.
        let changed = table.mode("#a", &[change(true, 'v', "bob"), change(false, 'v', "bob")]);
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
        assert_eq!(table.role_of("#a", "alice"), None);
    }

    #[test]
    fn summary_gives_the_size_and_our_role() {
        let table = joined("@me alice");
        assert_eq!(
            table.summary("#a", "ME"),
            Some(Summary {
                members: 2,
                truncated: false,
                own: Some(Role::Oper)
            })
        );
        assert_eq!(table.summary("#b", "me"), None);
    }

    #[test]
    fn rekey_merges_members_that_fold_alike() {
        let mut table = MemberTable {
            mapping: CaseMapping::Ascii,
            ..MemberTable::default()
        };
        table.own_join("#a");
        table.names_reply("#a", "nick[1] nick{1}");
        assert_eq!(table.len("#a"), Some(2));
        table.rekey(CaseMapping::Rfc1459);
        assert_eq!(table.len("#a"), Some(1));
        assert_eq!(table.total, 1);
    }

    #[test]
    fn members_are_bounded() {
        let mut table = MemberTable::default();
        table.own_join("#a");
        let entries: Vec<String> = (0..MAX_MEMBERS_PER_CHANNEL + 5)
            .map(|n| format!("n{n}"))
            .collect();
        table.names_reply("#a", &entries.join(" "));
        assert_eq!(table.len("#a"), Some(MAX_MEMBERS_PER_CHANNEL));
        assert!(!table.join("#a", "late"));
        assert!(table.summary("#a", "me").unwrap().truncated);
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
        table.names_reply("#a", &entries.join(" "));
        let held = table.len("#a").unwrap();
        assert!(held < entries.len());
        assert!(table.channels["#a"].bytes <= MAX_BYTES_PER_CHANNEL);
        assert!(table.summary("#a", "me").unwrap().truncated);
        assert!(!table.join("#a", &format!("{long}zzzzz")));
        // A leaving member gives its share back.
        assert!(table.part("#a", &entries[0]).is_some());
        assert!(table.join("#a", &format!("{long}zzzzz")));
        assert_eq!(table.total_bytes, table.channels["#a"].bytes);
        // A new list starts complete again.
        table.names_end("#a");
        table.names_reply("#a", "alice");
        assert!(!table.summary("#a", "me").unwrap().truncated);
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
        assert!(table.summary("#a", "me").unwrap().truncated);
    }
}
