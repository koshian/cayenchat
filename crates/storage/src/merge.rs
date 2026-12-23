// SPDX-License-Identifier: MPL-2.0
//! What a writer holding a whole copy of the settings may write (#1951).

use crate::Settings;
use serde_json::{Map, Value};

impl Settings {
    /// `file` with the changes made from `base` to `ours`, so that a whole
    /// copy taken at `base` does not undo what another program saved since.
    /// Each setting is decided on its own: one that `ours` left as in `base`
    /// is the file's, one that it changed is ours. Servers are matched by ID:
    /// one added on either side is kept, one removed on either side stays
    /// removed, and they are in the file's order. Other lists are one value.
    /// Peer avatar sharing that either side ended stays ended.
    pub fn merge_changes(base: &Self, ours: &Self, file: &Self) -> Result<Self, String> {
        let value = |settings: &Self| {
            let mut value = serde_json::to_value(settings)
                .map_err(|error| format!("Could not serialize settings: {error}"))?;
            let servers = match value.get_mut("servers").map(Value::take) {
                Some(Value::Array(servers)) => servers,
                _ => Vec::new(),
            };
            Ok::<_, String>((value, servers))
        };
        let (base, base_servers) = value(base)?;
        let (ours, our_servers) = value(ours)?;
        let (file_value, file_servers) = value(file)?;
        let mut merged = merge(Some(&base), Some(ours), Some(&file_value)).unwrap_or(Value::Null);
        merged["servers"] = merge_servers(&base_servers, our_servers, &file_servers).into();
        let mut merged: Self = serde_json::from_value(merged)
            .map_err(|error| format!("Could not merge settings: {error}"))?;
        // The switch, the icon and the shared URL may each come from a
        // different side.
        for profile in &mut merged.servers {
            let avatar = profile.avatar_url.clone();
            profile.stop_sharing_unless(&avatar);
        }
        if merged.profile(&merged.selected_server).is_none() {
            merged.selected_server = file.selected_server.clone();
        }
        Ok(merged)
    }
}

/// One value of the three-way merge; `None` is an absent key.
fn merge(base: Option<&Value>, ours: Option<Value>, file: Option<&Value>) -> Option<Value> {
    if ours.as_ref() == base {
        return file.cloned();
    }
    match (base, ours, file) {
        (Some(Value::Object(base)), Some(Value::Object(mut ours)), Some(Value::Object(file))) => {
            let mut merged = Map::new();
            for (key, file) in file {
                if let Some(value) = merge(base.get(key), ours.remove(key), Some(file)) {
                    merged.insert(key.clone(), value);
                }
            }
            // Keys the file lacks.
            for (key, value) in ours {
                if let Some(value) = merge(base.get(&key), Some(value), None) {
                    merged.insert(key, value);
                }
            }
            Some(Value::Object(merged))
        }
        (_, ours, _) => ours,
    }
}

fn merge_servers(base: &[Value], ours: Vec<Value>, file: &[Value]) -> Vec<Value> {
    fn find<'a>(servers: &'a [Value], id: &Value) -> Option<&'a Value> {
        servers.iter().find(|server| server["id"] == *id)
    }
    let added_elsewhere: Vec<Value> = file
        .iter()
        .filter(|server| {
            find(base, &server["id"]).is_none() && find(&ours, &server["id"]).is_none()
        })
        .cloned()
        .collect();
    let mut merged: Vec<Value> = ours
        .into_iter()
        .filter_map(|server| {
            let base = find(base, &server["id"]);
            match find(file, &server["id"]) {
                Some(theirs) => merge(base, Some(server), Some(theirs)),
                // Removed by the other writer, or new here.
                None => base.is_none().then_some(server),
            }
        })
        .chain(added_elsewhere)
        .collect();
    // The order is changed only outside the writers that merge (D041).
    merged.sort_by_cached_key(|server| {
        file.iter()
            .position(|theirs| theirs["id"] == server["id"])
            .unwrap_or(usize::MAX)
    });
    merged
}

#[cfg(test)]
mod tests {
    use crate::{Language, Settings, ThemeMode};

    fn with_servers(hosts: &[&str]) -> Settings {
        let mut settings = Settings::default();
        for host in hosts {
            settings.add_server(host);
        }
        settings
    }

    fn merged(base: &Settings, ours: &Settings, file: &Settings) -> Settings {
        Settings::merge_changes(base, ours, file).unwrap()
    }

    /// #1951: each side's changes are kept; ours wins where both changed.
    #[test]
    fn a_stale_copy_keeps_what_was_saved_since() {
        let base = with_servers(&["a.example"]);
        let id = base.selected_server.clone();
        let mut ours = base.clone();
        let mut file = base.clone();
        file.theme = ThemeMode::Dark;
        file.language = Language::Japanese;
        file.appearance.reiwa_mode = true;
        file.appearance.dark.link_color = "#111111".into();
        file.keybindings.insert("theirs".into(), "cmd-1".into());
        file.profile_mut(&id).unwrap().nickname = "theirs".into();
        ours.language = Language::English;
        ours.appearance.link_color = "#222222".into();
        ours.keybindings.insert("ours".into(), "cmd-2".into());
        ours.profile_mut(&id).unwrap().realname = "ours".into();

        let result = merged(&base, &ours, &file);

        assert_eq!(result.theme, ThemeMode::Dark);
        assert_eq!(result.language, Language::English);
        assert!(result.appearance.reiwa_mode);
        assert_eq!(result.appearance.dark.link_color, "#111111");
        assert_eq!(result.appearance.link_color, "#222222");
        assert_eq!(result.keybindings.len(), 2);
        let profile = result.profile(&id).unwrap();
        assert_eq!(profile.nickname, "theirs");
        assert_eq!(profile.realname, "ours");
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
        let result = merged(&base, &off, &file);
        assert_eq!(result.servers[0].peer_avatar_url, "");
        let again = merged(&off, &base, &result);
        assert!(again.servers[0].ircv3.peer_avatars);
        assert_eq!(again.servers[0].peer_avatar_url, "");

        let mut changed = base.clone();
        changed.servers[0].avatar_url = "https://example.com/new.png".into();
        let result = merged(&base, &changed, &file);
        assert_eq!(result.servers[0].peer_avatar_url, "");

        // Sharing the same icon is kept.
        assert_eq!(merged(&base, &base, &file).servers[0].peer_avatar_url, URL);
    }

    #[test]
    fn a_change_back_to_the_default_is_a_change() {
        let mut base = Settings::default();
        base.appearance.split_wallpapers = Some(true);
        base.keybindings.insert("a".into(), "cmd-1".into());
        let mut ours = base.clone();
        ours.appearance.split_wallpapers = None;
        ours.keybindings.clear();

        let result = merged(&base, &ours, &base);

        assert_eq!(result.appearance.split_wallpapers, None);
        assert!(result.keybindings.is_empty());
    }

    #[test]
    fn servers_added_or_removed_on_either_side_stay_so() {
        let base = with_servers(&["kept.example", "ours.example", "theirs.example"]);
        let mut ours = base.clone();
        let mut file = base.clone();
        ours.servers.remove(1);
        let added_here = ours.add_server("new-here.example").id.clone();
        file.servers.remove(2);
        let added_there = file.add_server("new-there.example").id.clone();
        ours.selected_server = base.servers[2].id.clone();

        let result = merged(&base, &ours, &file);

        let ids: Vec<&str> = result.servers.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            [base.servers[0].id.as_str(), &added_there, &added_here]
        );
        // The selection named a server that is gone.
        assert_eq!(result.selected_server, file.selected_server);
    }
}
