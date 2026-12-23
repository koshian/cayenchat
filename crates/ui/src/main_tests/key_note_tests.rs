// SPDX-License-Identifier: GPL-3.0-only
//! The credential store is read for the channels noted as keyed and no
//! others (#643).
use super::{ChatWindow, Worker, saved_connection_config, settings_file};
use crate::channel_keys::KeyJoin;
use crate::support::TestSecrets as _;
use cayenchat_irc_core::{ConnectionConfig, Event};
use cayenchat_model::NetworkId;
use cayenchat_storage::{
    CredentialBackendKind, CredentialError, CredentialStore, Language, Secret, SecretKey, Settings,
    credentials::{CredentialBackend, MemoryBackend},
};
use gpui::TestAppContext;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const NET: NetworkId = NetworkId(1);

/// A memory store that counts how often it is read.
struct Counting {
    inner: MemoryBackend,
    reads: Arc<AtomicUsize>,
}

impl CredentialBackend for Counting {
    fn kind(&self) -> CredentialBackendKind {
        self.inner.kind()
    }
    fn is_memory(&self) -> bool {
        true
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.get(key)
    }
    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
        self.inner.set(key, value)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
        self.inner.delete(key)
    }
}

fn counting_store() -> (CredentialStore, Arc<AtomicUsize>) {
    let reads = Arc::new(AtomicUsize::new(0));
    let store = CredentialStore::with_backend(Arc::new(Counting {
        inner: MemoryBackend::new(CredentialBackendKind::System),
        reads: reads.clone(),
    }));
    (store, reads)
}

fn settings(channels: &str, noted: Option<&[&str]>) -> Settings {
    let mut settings = super::support::settings_with_channels(channels);
    let profile = settings.selected_profile_mut().unwrap();
    profile.nickname = "alice".into();
    profile.username = "ident".into();
    profile.keyed_channels =
        noted.map(|names| names.iter().map(|name| (*name).to_owned()).collect());
    settings
}

fn save_key(store: &CredentialStore, settings: &Settings, channel: &str, key: &str) {
    let profile = settings.selected_profile().unwrap();
    store.seed(profile, &SecretKey::channel_key(&profile.id, channel), key);
}

fn connect(settings: &Settings, store: &CredentialStore) -> ConnectionConfig {
    saved_connection_config(
        settings.selected_profile().unwrap(),
        Language::English,
        store,
    )
    .unwrap()
    .0
}

#[test]
fn connecting_without_a_saved_key_does_not_read_the_store() {
    let (store, reads) = counting_store();
    let settings = settings("#a,#b", Some(&[]));
    // A key the note does not know of is not looked for.
    save_key(&store, &settings, "#a", "secret");
    let config = connect(&settings, &store);
    assert!(config.channel_keys.is_empty());
    assert_eq!(reads.load(Ordering::SeqCst), 0);
}

#[test]
fn connecting_reads_only_the_keys_that_are_noted() {
    let (store, reads) = counting_store();
    let settings = settings("#a,#b,#c", Some(&["#B"]));
    save_key(&store, &settings, "#a", "other");
    save_key(&store, &settings, "#b", "secret");
    let config = connect(&settings, &store);
    assert_eq!(config.channel_keys.len(), 1);
    assert_eq!(config.channel_keys["#b"], "secret");
    // "#b" is read with the connection preparation and its approval check.
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[test]
fn a_file_without_notes_is_scanned_once_so_saved_keys_survive() {
    let (store, reads) = counting_store();
    let settings = settings("#a,#b", None);
    save_key(&store, &settings, "#b", "secret");
    let config = connect(&settings, &store);
    assert_eq!(config.channel_keys["#b"], "secret");
    // Each channel is classified once; the unsaved note checks both names.
    assert_eq!(reads.load(Ordering::SeqCst), 3);
}

#[test]
fn a_key_saved_outside_the_auto_join_list_before_the_scan_is_read_by_it() {
    let (store, _) = counting_store();
    let mut settings = settings("#a", None);
    save_key(&store, &settings, "#other", "secret");
    // The note made while the first scan was pending (#997).
    let profile = settings.selected_profile_mut().unwrap();
    assert!(profile.note_channel_key("#other", true));
    let config = connect(&settings, &store);
    assert_eq!(config.channel_keys["#other"], "secret");
}

struct Opened {
    chat: gpui::Entity<ChatWindow>,
    store: CredentialStore,
    reads: Arc<AtomicUsize>,
    _file: settings_file::TestFile,
}

fn open_chat<'a>(
    mut settings: Settings,
    keys: &[(&str, &str)],
    cx: &'a mut TestAppContext,
) -> (Opened, &'a mut gpui::VisualTestContext) {
    // The file names the server connected to below, as keys are stored only
    // while it does (#1878).
    let server = settings.selected_profile_mut().unwrap();
    server.host = "irc.example.org".into();
    server.port = 6697;
    server.use_tls = true;
    let (store, reads) = counting_store();
    cx.update(|cx| {
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
        cx.set_global(crate::secrets::Credentials(store.clone()));
    });
    for (channel, key) in keys {
        save_key(&store, &settings, channel, key);
    }
    let file = settings_file::TestFile::with(&settings);
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let channels = settings.selected_profile().unwrap().channels();
    chat.update(cx, |chat, _| {
        let config = ConnectionConfig::tls("irc.example.org".into(), "me".into(), channels);
        chat.sessions.get_mut(&NET).unwrap().active_config = Some(config);
    });
    reads.store(0, Ordering::SeqCst);
    (
        Opened {
            chat,
            store,
            reads,
            _file: file,
        },
        cx,
    )
}

/// The notes this window holds.
fn noted(chat: &ChatWindow) -> Option<Vec<String>> {
    chat.saved
        .profile(&chat.sessions[&NET].profile_id)
        .unwrap()
        .keyed_channels
        .clone()
}

/// The notes in the settings file.
fn noted_on_file(chat: &ChatWindow) -> Option<Vec<String>> {
    settings_file::load()
        .unwrap()
        .unwrap()
        .profile(&chat.sessions[&NET].profile_id)
        .unwrap()
        .keyed_channels
        .clone()
}

fn registered(chat: &mut ChatWindow, cx: &mut gpui::Context<ChatWindow>) {
    chat.handle_events(
        NET,
        vec![Event::Connection(
            cayenchat_irc_core::ConnectionEvent::Registered {
                nickname: "me".into(),
            },
        )],
        Worker::Running,
        cx,
    );
}

/// The settings as the settings window saves them after `change`.
fn apply(
    opened: &Opened,
    change: impl FnOnce(&mut cayenchat_storage::ServerProfile),
    cx: &mut gpui::VisualTestContext,
) {
    opened.chat.update(cx, |chat, cx| {
        let mut settings = chat.saved.clone();
        change(settings.selected_profile_mut().unwrap());
        chat.apply_servers(settings, cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn saving_settings_does_not_read_the_store_without_a_saved_key(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#a", Some(&[])), &[("#a", "unnoted")], cx);
    apply(&opened, |p| p.quit_message = "bye".into(), cx);
    apply(&opened, |p| p.display_name = "x".into(), cx);
    assert_eq!(opened.reads.load(Ordering::SeqCst), 0);
    // A channel added to the list that has no note is not looked for either.
    apply(&opened, |p| p.channels = "#a,#b".into(), cx);
    assert_eq!(opened.reads.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn saving_settings_with_a_saved_key_reads_only_when_a_keyed_channel_is_added(
    cx: &mut TestAppContext,
) {
    let (opened, cx) = open_chat(
        settings("#a", Some(&["#b"])),
        &[("#b", "secret"), ("#a", "unnoted")],
        cx,
    );
    apply(&opened, |p| p.quit_message = "bye".into(), cx);
    apply(&opened, |p| p.channels = "#a,#c".into(), cx);
    assert_eq!(opened.reads.load(Ordering::SeqCst), 0);
    apply(&opened, |p| p.channels = "#a,#c,#B".into(), cx);
    assert_eq!(opened.reads.load(Ordering::SeqCst), 1);
    opened.chat.update(cx, |chat, _| {
        let config = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(config.channel_keys["#B"], "secret");
        assert!(!config.channel_keys.contains_key("#a"));
    });
}

#[gpui::test]
fn the_first_connection_of_an_old_file_writes_the_notes_down(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#a,#b", None), &[], cx);
    opened.chat.update(cx, |chat, cx| {
        let config = chat.sessions.get_mut(&NET).unwrap().active_config.as_mut();
        config
            .unwrap()
            .channel_keys
            .insert("#b".into(), "secret".into());
        registered(chat, cx);
    });
    cx.run_until_parked();
    opened.chat.update(cx, |chat, cx| {
        assert_eq!(noted(chat), Some(vec!["#b".to_owned()]));
        // Later registrations (reconnects) change nothing.
        registered(chat, cx);
        assert_eq!(noted(chat), Some(vec!["#b".to_owned()]));
    });
    cx.run_until_parked();
    // Only "#a", which the connection found no key for, is checked (under
    // both names it may be stored under).
    assert_eq!(opened.reads.load(Ordering::SeqCst), 2);
}

#[gpui::test]
fn a_read_that_found_no_key_does_not_remove_the_note_saved_again(cx: &mut TestAppContext) {
    // #1905: the key vanished from the store this client connected with.
    let (opened, cx) = open_chat(settings("#demo", Some(&["#demo"])), &[], cx);
    opened.chat.update(cx, registered);
    cx.run_until_parked();
    // Another client sharing the settings and the store saves it again,
    // under the note the file still has.
    let saved = settings_file::load().unwrap().unwrap();
    save_key(&opened.store, &saved, "#demo", "secret");
    opened.chat.update(cx, |chat, _| {
        // Quitting writes what is pending: nothing.
        assert!(chat.pending_notes.is_empty());
        assert_eq!(noted(chat), Some(vec!["#demo".to_owned()]));
        assert_eq!(noted_on_file(chat), Some(vec!["#demo".to_owned()]));
    });
}

#[gpui::test]
fn notes_of_vanished_keys_do_not_keep_a_new_key_from_being_used(cx: &mut TestAppContext) {
    let old: Vec<String> = (0..256).map(|n| format!("#old{n}")).collect();
    let old: Vec<&str> = old.iter().map(String::as_str).collect();
    let (opened, cx) = open_chat(settings("#old0,#demo", Some(&old)), &[], cx);
    opened.chat.update(cx, |chat, cx| {
        registered(chat, cx);
        chat.sessions.get_mut(&NET).unwrap().key_joins = vec![KeyJoin {
            channel: "#demo".into(),
            typed: Some(Secret::new("secret")),
            remember: true,
            stale: false,
        }];
        let joined = cayenchat_irc_core::ChannelEvent::Joined {
            channel: "#demo".into(),
        };
        chat.handle_events(NET, vec![Event::Channel(joined)], Worker::Running, cx);
    });
    cx.run_until_parked();
    // The next start reads the file.
    let restarted = settings_file::load().unwrap().unwrap();
    assert_eq!(
        connect(&restarted, &opened.store).channel_keys["#demo"],
        "secret"
    );
}

#[gpui::test]
fn saving_a_key_notes_it_and_forgetting_it_removes_the_note(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#a", Some(&[])), &[], cx);
    let join = |remember, stale| KeyJoin {
        channel: "#a".into(),
        typed: Some(Secret::new("hunter2")),
        remember,
        stale,
    };
    let joined = || {
        Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
            channel: "#a".into(),
        })
    };
    opened.chat.update(cx, |chat, cx| {
        registered(chat, cx);
        let joins = &mut chat.sessions.get_mut(&NET).unwrap().key_joins;
        joins.clear();
        joins.push(join(true, false));
        chat.handle_events(NET, vec![joined()], Worker::Running, cx);
    });
    cx.run_until_parked();
    opened.chat.update(cx, |chat, _| {
        let id = chat.sessions[&NET].profile_id.clone();
        assert_eq!(noted(chat), Some(vec!["#a".to_owned()]));
        assert!(
            opened
                .store
                .value_of(&SecretKey::channel_key(&id, "#a"))
                .is_some()
        );
    });
    opened.chat.update(cx, |chat, cx| {
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .key_joins
            .push(join(false, true));
        chat.handle_events(NET, vec![joined()], Worker::Running, cx);
    });
    cx.run_until_parked();
    opened.chat.update(cx, |chat, _| {
        assert_eq!(noted(chat), Some(Vec::new()));
    });
}

#[gpui::test]
fn a_key_saved_on_join_is_noted_in_the_file_for_the_next_start(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#a", Some(&[])), &[], cx);
    opened.chat.update(cx, |chat, cx| {
        registered(chat, cx);
        let joins = &mut chat.sessions.get_mut(&NET).unwrap().key_joins;
        joins.clear();
        joins.push(KeyJoin {
            channel: "#a".into(),
            typed: Some(Secret::new("hunter2")),
            remember: true,
            stale: false,
        });
        chat.handle_events(
            NET,
            vec![Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                channel: "#a".into(),
            })],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();
    opened.chat.update(cx, |chat, _| {
        assert_eq!(noted_on_file(chat), Some(vec!["#a".to_owned()]));
        // A restart reads the key the store holds.
        let restarted = settings_file::load().unwrap().unwrap();
        let config = connect(&restarted, &opened.store);
        assert_eq!(config.channel_keys["#a"], "hunter2");
    });
}

#[gpui::test]
fn renaming_a_channel_only_in_case_keeps_its_key_without_reading(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#a", Some(&["#a"])), &[("#a", "secret")], cx);
    opened.chat.update(cx, |chat, _| {
        let config = chat.sessions.get_mut(&NET).unwrap().active_config.as_mut();
        config
            .unwrap()
            .channel_keys
            .insert("#a".into(), "secret".into());
    });
    apply(&opened, |p| p.channels = "#A".into(), cx);
    assert_eq!(opened.reads.load(Ordering::SeqCst), 0);
    opened.chat.update(cx, |chat, _| {
        let config = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(config.channel_keys.len(), 1);
        assert_eq!(config.channel_keys["#A"], "secret");
    });
}

#[test]
fn a_join_reads_the_store_only_for_a_noted_channel() {
    let (store, reads) = counting_store();
    let settings = settings("#a", Some(&["#a"]));
    save_key(&store, &settings, "#a", "secret");
    save_key(&store, &settings, "#b", "unnoted");
    reads.store(0, Ordering::SeqCst);
    let profile = settings.selected_profile().unwrap();
    let id = &profile.id;
    let connected = cayenchat_runtime::connection::connection_config(profile, None).unwrap();
    let join = |channels| crate::channel_keys::join_keys(&store, id, Some(&connected), channels);
    let found = join(vec![("#b".into(), false)]);
    assert!(found[0].1.is_none());
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let found = join(vec![("#a".into(), true)]);
    assert_eq!(found[0].1.as_ref().map(|k| k.expose()), Some("secret"));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn a_scanned_note_still_lets_the_connection_use_the_key(cx: &mut TestAppContext) {
    // The key is saved but the file has no note of it.
    let (opened, cx) = open_chat(settings("#a,#b", None), &[("#b", "secret")], cx);
    opened.chat.update(cx, |chat, cx| {
        let first = connect(&chat.saved, &opened.store);
        assert_eq!(first.channel_keys["#b"], "secret");
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .active_config
            .as_mut()
            .unwrap()
            .channel_keys
            .extend(first.channel_keys);
        registered(chat, cx);
    });
    cx.run_until_parked();
    opened.chat.update(cx, |chat, _| {
        assert_eq!(noted(chat), Some(vec!["#b".to_owned()]));
        // The reconnect, which reads the noted channel, finds the same key.
        let again = connect(&chat.saved, &opened.store);
        assert_eq!(again.channel_keys.len(), 1);
        assert_eq!(again.channel_keys["#b"], "secret");
    });
}

#[gpui::test]
fn reading_the_store_does_not_save_the_settings_file(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#a,#b", None), &[("#b", "secret")], cx);
    let before = settings_file::load().unwrap().unwrap();
    opened.chat.update(cx, |chat, cx| {
        let config = chat.sessions.get_mut(&NET).unwrap().active_config.as_mut();
        config
            .unwrap()
            .channel_keys
            .insert("#b".into(), "secret".into());
        registered(chat, cx);
    });
    cx.run_until_parked();
    opened.chat.update(cx, |chat, _| {
        // Noted here, not in the file.
        assert_eq!(noted(chat), Some(vec!["#b".to_owned()]));
        assert_eq!(noted_on_file(chat), None);
    });
    cx.run_until_parked();
    assert_eq!(settings_file::load().unwrap().unwrap(), before);
}

#[gpui::test]
fn scanned_notes_are_written_with_the_next_settings_save(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#a,#b", None), &[("#b", "secret")], cx);
    opened.chat.update(cx, |chat, cx| {
        let config = chat.sessions.get_mut(&NET).unwrap().active_config.as_mut();
        config
            .unwrap()
            .channel_keys
            .insert("#b".into(), "secret".into());
        registered(chat, cx);
    });
    cx.run_until_parked();
    opened.chat.update(cx, |chat, _| {
        // What the settings window does when it saves.
        let mut file = settings_file::load().unwrap().unwrap();
        chat.overlay_pending_notes(&mut file);
        settings_file::save(&file).unwrap();
        chat.notes_written();
        assert_eq!(noted_on_file(chat), Some(vec!["#b".to_owned()]));
        assert!(chat.pending_notes.is_empty());
    });
}

#[gpui::test]
fn a_reload_keeps_the_notes_not_written_yet(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#a,#b", None), &[("#b", "secret")], cx);
    opened.chat.update(cx, |chat, cx| {
        let config = chat.sessions.get_mut(&NET).unwrap().active_config.as_mut();
        config
            .unwrap()
            .channel_keys
            .insert("#b".into(), "secret".into());
        registered(chat, cx);
    });
    cx.run_until_parked();
    opened.chat.update(cx, |chat, cx| {
        assert_eq!(noted(chat), Some(vec!["#b".to_owned()]));
        // The settings window reloads the file, which lacks the notes.
        let file = settings_file::load().unwrap().unwrap();
        chat.apply_servers(file, cx);
        assert_eq!(noted(chat), Some(vec!["#b".to_owned()]));
        assert!(!chat.pending_notes.is_empty());
    });
}

/// #1886: another client sharing the settings moved the server and saved a
/// key for the new one, while this one's first scan of the old server is not
/// written yet.
#[gpui::test]
fn notes_of_an_old_server_are_not_written_onto_a_moved_one(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#a", None), &[], cx);
    opened.chat.update(cx, registered);
    cx.run_until_parked();
    opened.chat.update(cx, |chat, _| {
        assert_eq!(noted(chat), Some(Vec::new()));
        let mut moved = chat.saved.clone();
        let profile = moved.selected_profile_mut().unwrap();
        profile.host = "b.example.org".into();
        profile.keyed_channels = Some(vec!["#a".into()]);
        settings_file::save(&moved).unwrap();
        // Quitting writes what is pending.
        chat.write_pending_notes();
        assert_eq!(noted_on_file(chat), Some(vec!["#a".to_owned()]));

        // Nor after this window took the new server over, and the other
        // client wrote again.
        let old = chat.saved.selected_profile().unwrap().id.clone();
        chat.update_profile_note(&old, |profile| profile.note_channel_key("#old", true));
        chat.saved = moved.clone();
        moved.selected_profile_mut().unwrap().keyed_channels = Some(vec!["#a".into(), "#b".into()]);
        settings_file::save(&moved).unwrap();
        chat.write_pending_notes();
        assert_eq!(
            noted_on_file(chat),
            Some(vec!["#a".to_owned(), "#b".to_owned()])
        );
    });
}

#[gpui::test]
fn pending_notes_are_written_under_the_write_lock(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#a", None), &[], cx);
    opened.chat.update(cx, registered);
    cx.run_until_parked();
    opened.chat.update(cx, |chat, _| {
        let id = chat.saved.selected_profile().unwrap().id.clone();
        let host = chat.saved.selected_profile().unwrap().host.clone();
        chat.pending_notes.insert(id, host);

        // While another program writes, the notes wait.
        settings_file::lock_elsewhere(true);
        settings_file::take_events();
        chat.write_pending_notes();
        assert!(settings_file::take_events().is_empty());
        settings_file::lock_elsewhere(false);

        chat.write_pending_notes();
        assert_eq!(
            settings_file::take_events(),
            ["lock", "load", "save", "unlock"]
        );
        assert!(chat.pending_notes.is_empty());
    });
}

#[gpui::test]
fn notes_converge_on_the_first_scan_after_a_restart(cx: &mut TestAppContext) {
    // The notes of the last run never reached the file: it still has
    // no notes, and the key is saved.
    let (opened, cx) = open_chat(settings("#a,#b", None), &[("#b", "secret")], cx);
    let restarted = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings_file::load().unwrap().unwrap(), None, window, cx)
    });
    let (restarted, cx) = restarted;
    restarted.update(cx, |chat, _| {
        let profile = chat.saved.selected_profile().unwrap();
        assert!(profile.channel_key_scan_pending());
        let config = connect(&chat.saved, &opened.store);
        assert_eq!(config.channel_keys["#b"], "secret");
    });
    restarted.update(cx, |chat, cx| {
        let config = ConnectionConfig::tls(
            "irc.example.org".into(),
            "me".into(),
            "#a,#b".split(',').map(str::to_owned).collect(),
        );
        chat.sessions.get_mut(&NET).unwrap().active_config = Some(config);
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .active_config
            .as_mut()
            .unwrap()
            .channel_keys
            .insert("#b".into(), "secret".into());
        registered(chat, cx);
    });
    cx.run_until_parked();
    restarted.update(cx, |chat, _| {
        assert_eq!(noted(chat), Some(vec!["#b".to_owned()]));
    });
}

/// #1898: another client sharing the settings and the store saved a key while
/// this one's first scan, which found none, was not written yet.
#[gpui::test]
fn an_older_first_scan_keeps_the_note_another_client_saved(cx: &mut TestAppContext) {
    let (opened, cx) = open_chat(settings("#demo", None), &[], cx);
    opened.chat.update(cx, registered);
    cx.run_until_parked();
    opened.chat.update(cx, |chat, _| {
        assert_eq!(noted(chat), Some(Vec::new()));
        let mut other = settings_file::load().unwrap().unwrap();
        other.selected_profile_mut().unwrap().keyed_channels = Some(vec!["#demo".into()]);
        settings_file::save(&other).unwrap();
        // Quitting writes what is pending.
        chat.write_pending_notes();
        assert!(chat.pending_notes.is_empty());
        assert_eq!(noted_on_file(chat), Some(vec!["#demo".to_owned()]));
    });
}
