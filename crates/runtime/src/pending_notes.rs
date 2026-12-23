// SPDX-License-Identifier: MPL-2.0
//! Changes to a profile's notes of stored credentials that are not in the
//! settings file yet.
//!
//! Only what this client changed is kept, never a copy of its notes: another
//! client sharing the file may have written newer ones, which must survive
//! (#1898). The changes belong to the host they were made for: they are not
//! made to a profile that another client moved (D090, #1886).

use cayenchat_storage::ServerProfile;
use std::collections::BTreeMap;

#[derive(Default)]
pub struct PendingNotes {
    /// The profile's host when the changes below were made.
    host: String,
    /// The passwords of the old host were deleted: every note of them goes.
    forgot_host_bound: bool,
    /// The first channel key scan was finished.
    scanned: bool,
    remember_passwords: Option<bool>,
    server_saved: Option<bool>,
    sasl_saved: Option<bool>,
    sasl_key_saved: Option<bool>,
    /// Lowercased channel name to the name and whether its key is saved.
    channels: BTreeMap<String, (String, bool)>,
}

impl PendingNotes {
    /// Adds what differs between `before` and `after`; a later change of the
    /// same note replaces the earlier one.
    pub fn record(&mut self, before: &ServerProfile, after: &ServerProfile) {
        self.keep_for_host(after);
        let changed = |from: bool, to: bool| (from != to).then_some(to);
        for (note, from, to) in [
            (
                &mut self.remember_passwords,
                before.remember_passwords,
                after.remember_passwords,
            ),
            (
                &mut self.server_saved,
                before.server_saved,
                after.server_saved,
            ),
            (&mut self.sasl_saved, before.sasl_saved, after.sasl_saved),
            (
                &mut self.sasl_key_saved,
                before.sasl_key_saved,
                after.sasl_key_saved,
            ),
        ] {
            *note = changed(from, to).or(*note);
        }
        self.scanned |= before.channel_key_scan_pending() && !after.channel_key_scan_pending();
        let (before, after) = (marked(before), marked(after));
        for (id, name) in &before {
            if !after.contains_key(id) {
                self.channels.insert(id.clone(), ((*name).clone(), false));
            }
        }
        for (id, name) in &after {
            if !before.contains_key(id) {
                self.channels.insert(id.clone(), ((*name).clone(), true));
            }
        }
    }

    /// Replaces everything recorded before: see
    /// [`ServerProfile::forget_host_bound_secrets`]. `profile` still names
    /// the old host.
    pub fn forget_host_bound(&mut self, profile: &ServerProfile) {
        *self = Self {
            host: profile.host.clone(),
            forgot_host_bound: true,
            ..Self::default()
        };
    }

    /// Drops the changes made for another host than `profile` names.
    fn keep_for_host(&mut self, profile: &ServerProfile) {
        if profile.host_differs(&self.host) {
            *self = Self {
                host: profile.host.clone(),
                ..Self::default()
            };
        }
    }

    /// Makes the recorded changes to `profile`, leaving its other notes.
    /// Does nothing when it names another host.
    pub fn apply(&self, profile: &mut ServerProfile) {
        if profile.host_differs(&self.host) {
            return;
        }
        if self.forgot_host_bound {
            profile.forget_host_bound_secrets();
        }
        // Another client's keys saved during its scan are kept as noted.
        if self.scanned && profile.channel_key_scan_pending() {
            let early = std::mem::take(&mut profile.early_keyed_channels);
            profile.keyed_channels = Some(Vec::new());
            for channel in early {
                profile.note_channel_key(&channel, true);
            }
        }
        // Removals first: they make room under the limit for the new marks.
        let removed = self.channels.values().filter(|(_, saved)| !saved);
        for (name, saved) in removed.chain(self.channels.values().filter(|(_, saved)| *saved)) {
            profile.note_channel_key(name, *saved);
        }
        for (note, value) in [
            (&mut profile.remember_passwords, self.remember_passwords),
            (&mut profile.server_saved, self.server_saved),
            (&mut profile.sasl_saved, self.sasl_saved),
            (&mut profile.sasl_key_saved, self.sasl_key_saved),
        ] {
            if let Some(value) = value {
                *note = value;
            }
        }
    }
}

/// The channels `profile` notes a key for, before or after its first scan.
fn marked(profile: &ServerProfile) -> BTreeMap<String, &String> {
    profile
        .keyed_channels
        .iter()
        .flatten()
        .chain(&profile.early_keyed_channels)
        .map(|name| (name.to_ascii_lowercase(), name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_storage::MAX_KEYED_CHANNELS;

    fn profile(noted: Option<&[&str]>) -> ServerProfile {
        ServerProfile {
            keyed_channels: noted.map(|names| names.iter().map(|n| (*n).to_owned()).collect()),
            ..Default::default()
        }
    }

    fn recorded(before: &ServerProfile, after: &ServerProfile) -> PendingNotes {
        let mut notes = PendingNotes::default();
        notes.record(before, after);
        notes
    }

    #[test]
    fn only_the_changes_are_made_to_newer_notes() {
        let mut after = profile(Some(&["#kept", "#new"]));
        after.sasl_saved = true;
        let notes = recorded(&profile(Some(&["#kept", "#gone"])), &after);
        let mut theirs = profile(Some(&["#kept", "#Gone", "#theirs"]));
        theirs.server_saved = true;
        notes.apply(&mut theirs);
        assert_eq!(
            theirs.keyed_channels,
            profile(Some(&["#kept", "#theirs", "#new"])).keyed_channels
        );
        assert!(theirs.server_saved && theirs.sasl_saved);
    }

    #[test]
    fn a_new_mark_takes_the_place_of_a_removed_one_at_the_limit() {
        let names: Vec<String> = (0..MAX_KEYED_CHANNELS).map(|i| format!("#z{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let before = profile(Some(&names));
        let mut after = before.clone();
        assert!(after.note_channel_key("#z0", false));
        assert!(after.note_channel_key("#demo", true));
        let mut theirs = before.clone();
        // "#demo" sorts before "#z0".
        recorded(&before, &after).apply(&mut theirs);
        assert_eq!(theirs.keyed_channels, after.keyed_channels);
    }

    #[test]
    fn a_first_scan_that_found_nothing_keeps_newer_marks() {
        let notes = recorded(&profile(None), &profile(Some(&[])));
        let mut theirs = profile(Some(&["#demo"]));
        notes.apply(&mut theirs);
        assert_eq!(
            theirs.keyed_channels,
            profile(Some(&["#demo"])).keyed_channels
        );
        let mut unscanned = profile(None);
        unscanned.early_keyed_channels = vec!["#early".into()];
        notes.apply(&mut unscanned);
        assert_eq!(
            unscanned.keyed_channels,
            profile(Some(&["#early"])).keyed_channels
        );
        assert!(unscanned.early_keyed_channels.is_empty());
    }

    #[test]
    fn forgetting_the_old_host_clears_marks_it_did_not_see() {
        let mut notes = recorded(&profile(Some(&[])), &profile(Some(&["#a"])));
        notes.forget_host_bound(&profile(None));
        let mut theirs = profile(Some(&["#theirs"]));
        theirs.server_saved = true;
        notes.apply(&mut theirs);
        assert_eq!(theirs.keyed_channels, Some(Vec::new()));
        assert!(!theirs.server_saved);
    }

    #[test]
    fn changes_stay_with_the_host_they_were_made_for() {
        let mut notes = recorded(&profile(Some(&[])), &profile(Some(&["#old"])));
        let mut moved = profile(Some(&["#theirs"]));
        moved.host = "b.example.org".into();
        let unchanged = moved.clone();
        notes.apply(&mut moved);
        assert_eq!(moved, unchanged);

        let mut after = moved.clone();
        assert!(after.note_channel_key("#new", true));
        notes.record(&moved, &after);
        notes.apply(&mut moved);
        assert_eq!(moved.keyed_channels, after.keyed_channels);
    }
}
