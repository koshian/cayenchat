// SPDX-License-Identifier: MPL-2.0
//! Merging the settings an editor holds with what others saved meanwhile.
//!
//! An editor keeps the copy its edits started from (`base`). What it changed
//! since then wins; everything else is taken from the file. The rule covers
//! every setting, so a new one needs nothing here unless it only makes sense
//! together with others.

use crate::{ServerProfile, Settings};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

/// `theirs`, the settings in the file, with the changes made from `base` to
/// `mine` on top.
///
/// - Structures and maps are merged entry by entry, anything else (a list
///   too) is one value. A value both changed is `mine`'s.
/// - Servers are matched by ID. One removed on either side is gone, as its
///   saved secrets are. The order is the file's unless `mine` moved a server.
/// - Where a server connects to, and with which account, is not mixed from
///   two hosts: when one side changed the host, all of it is that side's
///   (`mine`'s when both did), since a secret or a port meant for one host
///   must not go to the other (D090).
/// - What a server's entries in the credential store are noted to be is always
///   the file's: whoever writes the store writes the note there.
pub fn merge(base: &Settings, mine: &Settings, theirs: &Settings) -> Result<Settings, String> {
    let mut merged: Settings = merge_values(base, mine, theirs)?;
    merged.servers = merge_servers(&base.servers, &mine.servers, &theirs.servers)?;
    if merged.profile(&merged.selected_server).is_none() {
        merged.selected_server = merged
            .profile(&theirs.selected_server)
            .or(merged.servers.first())
            .map(|s| s.id.clone())
            .unwrap_or_default();
    }
    // The switch, icon and shared URL can come from different writers (D025).
    for server in &mut merged.servers {
        if !server.peer_avatar_url.is_empty() {
            server.stop_sharing_unless(&server.avatar_url.clone());
        }
    }
    Ok(merged)
}

fn merge_servers(
    base: &[ServerProfile],
    mine: &[ServerProfile],
    theirs: &[ServerProfile],
) -> Result<Vec<ServerProfile>, String> {
    fn find<'a>(servers: &'a [ServerProfile], id: &str) -> Option<&'a ServerProfile> {
        servers.iter().find(|server| server.id == id)
    }
    let known: Vec<&str> = ids_in(mine, base).collect();
    let moved = !known.iter().copied().eq(ids_in(base, mine));
    let (first, second) = if moved {
        (mine, theirs)
    } else {
        (theirs, mine)
    };
    let added = second.iter().filter(|s| find(first, &s.id).is_none());
    let mut merged = Vec::new();
    for ServerProfile { id, .. } in first.iter().chain(added) {
        match (find(base, id), find(mine, id), find(theirs, id)) {
            (Some(base), Some(mine), Some(theirs)) => {
                merged.push(merge_server(base, mine, theirs)?);
            }
            // Added on both sides (this one's own save, read back).
            (None, Some(mine), Some(_)) => merged.push(mine.clone()),
            // Added on one side.
            (None, Some(server), None) | (None, None, Some(server)) => merged.push(server.clone()),
            // Removed on either side.
            (Some(_), _, None) | (Some(_), None, _) | (None, None, None) => {}
        }
    }
    Ok(merged)
}

/// The IDs of `servers` that `others` has too, in order.
fn ids_in<'a>(
    servers: &'a [ServerProfile],
    others: &'a [ServerProfile],
) -> impl Iterator<Item = &'a str> {
    servers
        .iter()
        .map(|server| server.id.as_str())
        .filter(|id| others.iter().any(|other| other.id == *id))
}

fn merge_server(
    base: &ServerProfile,
    mine: &ServerProfile,
    theirs: &ServerProfile,
) -> Result<ServerProfile, String> {
    let mut merged: ServerProfile = merge_values(base, mine, theirs)?;
    if base.host_differs(&mine.host) {
        merged.take_destination(mine);
    } else if base.host_differs(&theirs.host) {
        merged.take_destination(theirs);
    }
    merged.take_secret_notes(theirs);
    Ok(merged)
}

fn merge_values<T: Serialize + DeserializeOwned>(
    base: &T,
    mine: &T,
    theirs: &T,
) -> Result<T, String> {
    let value = |settings: &T| serde_json::to_value(settings);
    let merge = || {
        let merged = merge_value(Some(value(base)?), Some(value(mine)?), Some(value(theirs)?));
        serde_json::from_value(merged.unwrap_or_default())
    };
    merge().map_err(|error| format!("Could not merge settings: {error}"))
}

/// `None` is an entry that is not there.
fn merge_value(base: Option<Value>, mine: Option<Value>, theirs: Option<Value>) -> Option<Value> {
    if mine == base || mine == theirs {
        return theirs;
    }
    if theirs == base {
        return mine;
    }
    match (base, mine, theirs) {
        (
            Some(Value::Object(mut base)),
            Some(Value::Object(mut mine)),
            Some(Value::Object(theirs)),
        ) => {
            let mut merged = Map::new();
            for (key, theirs) in theirs {
                let value = merge_value(base.remove(&key), mine.remove(&key), Some(theirs));
                merged.extend(value.map(|value| (key, value)));
            }
            for (key, mine) in mine {
                let value = merge_value(base.remove(&key), Some(mine), None);
                merged.extend(value.map(|value| (key, value)));
            }
            Some(Value::Object(merged))
        }
        (_, mine, _) => mine,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_servers(hosts: &[&str]) -> Settings {
        let mut settings = Settings::default();
        for host in hosts {
            let server = ServerProfile {
                id: (*host).into(),
                host: (*host).into(),
                port: 6697,
                ..ServerProfile::default()
            };
            settings.servers.push(server);
        }
        settings.selected_server = hosts.first().copied().unwrap_or_default().into();
        settings
    }

    fn ids(settings: &Settings) -> Vec<&str> {
        settings.servers.iter().map(|s| s.id.as_str()).collect()
    }

    #[test]
    fn each_side_keeps_what_only_it_changed() {
        let mut base = with_servers(&["a", "b"]);
        base.keybindings.insert("gone".into(), "x".into());
        base.keybindings.insert("both".into(), "x".into());
        let (mut mine, mut theirs) = (base.clone(), base.clone());
        mine.appearance.dark.link_color = "#111111".into();
        mine.servers[0].display_name = "Mine".into();
        mine.keybindings.insert("both".into(), "mine".into());
        mine.keybindings.insert("new".into(), "y".into());
        mine.confirm_quit = true;
        theirs.appearance.dark.notice_color = "#222222".into();
        theirs.appearance.split_fonts = true;
        theirs.servers[0].nickname = "theirs".into();
        theirs.servers[1].channels = "#b".into();
        theirs.keybindings.remove("gone");
        theirs.keybindings.insert("both".into(), "theirs".into());
        theirs.show_toolbar = false;

        let mut expected = theirs.clone();
        expected.appearance.dark.link_color = "#111111".into();
        expected.servers[0].display_name = "Mine".into();
        expected.keybindings.insert("both".into(), "mine".into());
        expected.keybindings.insert("new".into(), "y".into());
        expected.confirm_quit = true;
        assert_eq!(merge(&base, &mine, &theirs).unwrap(), expected);
        assert_eq!(merge(&base, &base, &theirs).unwrap(), theirs);
        assert_eq!(merge(&base, &mine, &base).unwrap(), mine);
    }

    #[test]
    fn a_destination_is_never_mixed_from_two_hosts() {
        let base = with_servers(&["a"]);
        let (mut mine, mut theirs) = (base.clone(), base.clone());
        mine.servers[0].port = 7000;
        theirs.servers[0].use_tls = !base.servers[0].use_tls;
        // The same host: each setting on its own.
        let merged = merge(&base, &mine, &theirs).unwrap();
        assert_eq!(merged.servers[0].port, 7000);
        assert_eq!(merged.servers[0].use_tls, theirs.servers[0].use_tls);

        // A port for the old host does not follow to the new one.
        theirs.servers[0].host = "new".into();
        theirs.servers[0].sasl_username = "new-account".into();
        let merged = merge(&base, &mine, &theirs).unwrap();
        assert!(merged.servers[0].same_destination(&theirs.servers[0]));

        // Both moved it: this side's, whole.
        mine.servers[0].host = "mine".into();
        let merged = merge(&base, &mine, &theirs).unwrap();
        assert!(merged.servers[0].same_destination(&mine.servers[0]));
    }

    #[test]
    fn the_notes_of_stored_secrets_are_the_files() {
        let base = with_servers(&["a"]);
        let (mut mine, mut theirs) = (base.clone(), base.clone());
        mine.servers[0].server_saved = true;
        mine.servers[0].quit_message = "bye".into();
        theirs.servers[0].sasl_saved = true;
        theirs.servers[0].keyed_channels = Some(vec!["#a".into()]);
        let merged = merge(&base, &mine, &theirs).unwrap();
        let mut expected = theirs;
        expected.servers[0].quit_message = "bye".into();
        assert_eq!(merged, expected);
    }

    #[test]
    fn servers_are_added_removed_and_ordered_by_who_did_it() {
        let base = with_servers(&["a", "b", "c", "d"]);
        let mut mine = with_servers(&["a", "c", "d", "mine"]);
        let theirs = with_servers(&["d", "b", "a", "theirs"]);
        let merged = merge(&base, &mine, &theirs).unwrap();
        assert_eq!(ids(&merged), ["d", "a", "theirs", "mine"]);

        // Moved here: this order, with the file's additions after it.
        mine.servers.swap(0, 2);
        let merged = merge(&base, &mine, &theirs).unwrap();
        assert_eq!(ids(&merged), ["d", "a", "mine", "theirs"]);
    }

    /// Turning peer avatars off, or changing the icon, ends a sharing that
    /// another program started meanwhile; turning them on again shares nothing.
    #[test]
    fn sharing_ended_here_is_not_restored_by_the_file() {
        const URL: &str = "https://example.com/me.png";
        let mut base = with_servers(&["a.example"]);
        base.servers[0].ircv3.peer_avatars = true;
        base.servers[0].avatar_url = URL.into();
        let mut file = base.clone();
        file.servers[0].peer_avatar_url = URL.into();

        let mut off = base.clone();
        off.servers[0].ircv3.peer_avatars = false;
        let result = merge(&base, &off, &file).unwrap();
        assert_eq!(result.servers[0].peer_avatar_url, "");
        let again = merge(&off, &base, &result).unwrap();
        assert!(again.servers[0].ircv3.peer_avatars);
        assert_eq!(again.servers[0].peer_avatar_url, "");

        let mut changed = base.clone();
        changed.servers[0].avatar_url = "https://example.com/new.png".into();
        let result = merge(&base, &changed, &file).unwrap();
        assert_eq!(result.servers[0].peer_avatar_url, "");

        // Sharing the same icon is kept.
        assert_eq!(
            merge(&base, &base, &file).unwrap().servers[0].peer_avatar_url,
            URL
        );
    }

    #[test]
    fn a_change_back_to_the_default_is_a_change() {
        let mut base = Settings::default();
        base.appearance.split_wallpapers = Some(true);
        base.keybindings.insert("a".into(), "cmd-1".into());
        let mut ours = base.clone();
        ours.appearance.split_wallpapers = None;
        ours.keybindings.clear();

        let result = merge(&base, &ours, &base).unwrap();

        assert_eq!(result.appearance.split_wallpapers, None);
        assert!(result.keybindings.is_empty());
    }

    #[test]
    fn the_selected_server_exists() {
        let base = with_servers(&["a", "b"]);
        let theirs = with_servers(&["b"]);
        let mut mine = base.clone();
        mine.language = crate::Language::English;
        let merged = merge(&base, &mine, &theirs).unwrap();
        assert_eq!(merged.selected_server, "b");
        let none = merge(&base, &base, &with_servers(&[])).unwrap();
        assert_eq!(none.selected_server, "");

        let mut file = with_servers(&["a", "c"]);
        file.selected_server = "c".into();
        mine.selected_server = "b".into();
        assert_eq!(merge(&base, &mine, &file).unwrap().selected_server, "c");
    }
}
