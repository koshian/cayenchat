// SPDX-License-Identifier: GPL-3.0-only
use super::{ChatWindow, Worker};
use crate::channel_keys::KeyJoin;
use crate::localization::Key;
use crate::support::TestSecrets as _;
use cayenchat_irc_core::{ChannelActivityKind, ConnectionConfig, Event};
use cayenchat_model::NetworkId;
use cayenchat_storage::credentials::CredentialBackend as _;
use cayenchat_storage::{CredentialStore, Secret, SecretKey};
use gpui::TestAppContext;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::sync::mpsc;

const NET: NetworkId = NetworkId(1);

/// Stores a secret saved for the server of [`local_connection`].
fn seed_local(store: &CredentialStore, key: &SecretKey, value: &str) {
    let destination = cayenchat_storage::Destination::new("127.0.0.1", false, false);
    store
        .set_for(key, &Secret::new(value), &destination)
        .unwrap();
}

/// Writes a settings file naming the server `NET` connected to: a key is
/// stored only while the file does (#1878).
fn file_names_the_connection(chat: &mut ChatWindow) {
    let config = chat.sessions[&NET].active_config.as_ref().unwrap();
    let server = &mut chat.saved.servers[0];
    server.host.clone_from(&config.host);
    server.port = config.port;
    server.use_tls = config.use_tls;
    // It lasts as long as the test's thread.
    std::mem::forget(crate::settings_file::TestFile::with(&chat.saved));
}

fn open_chat<'a>(
    saved_key: Option<&str>,
    cx: &'a mut TestAppContext,
) -> (
    gpui::Entity<ChatWindow>,
    CredentialStore,
    &'a mut gpui::VisualTestContext,
) {
    let store = cx.update(|cx| {
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
        crate::secrets::install_memory(cx)
    });
    let settings = crate::settings_with_channels("#Secret");
    let profile = settings.servers[0].id.clone();
    if let Some(key) = saved_key {
        // For the connection set up below.
        store
            .set_for(
                &SecretKey::channel_key(&profile, "#secret"),
                &Secret::new(key),
                &cayenchat_storage::Destination::new("irc.example.org", true, true),
            )
            .unwrap();
    }
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, _| {
        let mut config = ConnectionConfig::tls(
            "irc.example.org".into(),
            "me".into(),
            vec!["#Secret".into()],
        );
        if let Some(key) = saved_key {
            config.channel_keys.insert("#Secret".into(), key.into());
        }
        chat.sessions.get_mut(&NET).unwrap().active_config = Some(config);
        file_names_the_connection(chat);
    });
    (chat, store, cx)
}

fn event(chat: &mut ChatWindow, event: Event, cx: &mut gpui::Context<ChatWindow>) {
    chat.handle_events(NET, vec![event], Worker::Running, cx);
}

fn registered() -> Event {
    Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
        nickname: "me".into(),
    })
}

fn refused(channel: &str, bad_key: bool) -> Event {
    Event::Roster(cayenchat_irc_core::RosterEvent::ChannelActivity {
        channel: channel.into(),
        actor: "server".into(),
        kind: ChannelActivityKind::JoinFailed {
            banned: false,
            bad_key,
            reason: "Cannot join channel".into(),
        },
        server_time: None,
        replayed: false,
        members: Vec::new(),
    })
}

fn joined(channel: &str) -> Event {
    Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
        channel: channel.into(),
    })
}

fn key_of(store: &CredentialStore, chat: &ChatWindow) -> Option<String> {
    let profile = chat.sessions[&NET].profile_id.clone();
    store.value_of(&SecretKey::channel_key(&profile, "#secret"))
}

fn local_connection() -> (
    cayenchat_irc_core::Connection,
    ConnectionConfig,
    mpsc::Receiver<Option<String>>,
) {
    local_connection_with_timeout(std::time::Duration::from_millis(500))
}

fn local_connection_with_timeout(
    read_timeout: std::time::Duration,
) -> (
    cayenchat_irc_core::Connection,
    ConnectionConfig,
    mpsc::Receiver<Option<String>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (join_tx, join_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(read_timeout)).unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    let _ = join_tx.send(None);
                    return;
                }
                Ok(_) if line.starts_with("JOIN ") => {
                    let _ = join_tx.send(Some(line.trim_end().to_owned()));
                    return;
                }
                Ok(_) => {}
            }
        }
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    let connection = cayenchat_irc_core::Connection::connect(config.clone()).unwrap();
    (connection, config, join_rx)
}

#[gpui::test]
fn typed_join_selects_only_after_the_server_confirms(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    let (connection, config, join_rx) = local_connection();
    chat.update_in(cx, |chat, window, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.active_config = Some(config);
        session.irc = Some(connection);
        event(chat, registered(), cx);
        event(chat, joined("#Secret"), cx);
        chat.send_text("/join #new", false, window, cx).unwrap();
    });
    cx.run_until_parked();
    assert_eq!(
        join_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
        Some("JOIN #new".into())
    );
    chat.update(cx, |chat, cx| {
        assert_eq!(
            chat.state.read(cx).selected_channel().unwrap().name,
            "#Secret"
        );
        event(chat, joined("#new"), cx);
        assert_eq!(chat.state.read(cx).selected_channel().unwrap().name, "#new");
    });
}

#[gpui::test]
fn only_475_for_our_own_join_opens_the_dialog(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        event(chat, registered(), cx);
        // Other refusals cannot be cured by a key.
        event(chat, refused("#secret", false), cx);
        assert!(chat.key_prompts.is_empty());
        event(chat, registered(), cx);
        // A channel we never asked for.
        event(chat, refused("#other", true), cx);
        assert!(chat.key_prompts.is_empty());
        // The auto-join of a differently cased name, answered once.
        event(chat, refused("#SECRET", true), cx);
        assert_eq!(chat.key_prompts.len(), 1);
        event(chat, refused("#SECRET", true), cx);
        assert_eq!(chat.key_prompts.len(), 1, "no second dialog from a replay");
    });
    // The dialog draws (masked field, checkbox, buttons).
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

#[gpui::test]
fn delayed_join_key_read_uses_the_registered_connection_and_drops_replaced_connection(
    cx: &mut TestAppContext,
) {
    let (chat, store, cx) = open_chat(None, cx);
    let profile = chat.read_with(cx, |chat, _| chat.sessions[&NET].profile_id.clone());
    seed_local(
        &store,
        &SecretKey::channel_key(&profile, "#Secret"),
        "saved-key",
    );

    let (old_connection, old_config, _old_join) = local_connection();
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].keyed_channels = Some(vec!["#Secret".into()]);
        let session = chat.sessions.get_mut(&NET).unwrap();
        let mut old_config = old_config;
        old_config.channels.clear();
        session.active_config = Some(old_config);
        session.irc = Some(old_connection);
        event(chat, registered(), cx);
        chat.join_channels(NET, &["#Secret".into()], cx).unwrap();
    });
    let (new_connection, new_config, new_join) = local_connection();
    chat.update(cx, |chat, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.lifecycle.connecting();
        let mut new_config = new_config;
        new_config.host = "localhost".into();
        session.active_config = Some(new_config);
        session.irc = Some(new_connection);
        event(chat, registered(), cx);
    });
    cx.run_until_parked();

    assert_eq!(
        new_join
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
        None,
        "a JOIN with the old connection's key must not reach the replacement"
    );
    chat.update(cx, |chat, cx| {
        assert!(
            crate::session::app_session(chat.state.read(cx), NET)
                .pending_joins
                .is_empty()
        );
        assert!(chat.sessions[&NET].key_joins.is_empty());
    });
}

#[gpui::test]
fn a_key_outside_the_auto_join_list_is_still_sent_after_the_first_scan(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(None, cx);
    let profile = chat.read_with(cx, |chat, _| chat.sessions[&NET].profile_id.clone());
    seed_local(
        &store,
        &SecretKey::channel_key(&profile, "#other"),
        "saved-key",
    );
    let (connection, config, join_rx) = local_connection();
    chat.update(cx, |chat, cx| {
        // Saved before the first scan (#997), which does not look it up at
        // registration: only the auto-join list is matched there.
        chat.saved.servers[0].keyed_channels = None;
        chat.saved.servers[0].early_keyed_channels = vec!["#other".into()];
        let session = chat.sessions.get_mut(&NET).unwrap();
        let mut config = config;
        config.channels = vec!["#Secret".into()];
        config
            .channel_keys
            .insert("#other".into(), "saved-key".into());
        session.active_config = Some(config);
        session.irc = Some(connection);
        file_names_the_connection(chat);
        event(chat, registered(), cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        assert!(!chat.saved.servers[0].channel_key_scan_pending());
        chat.join_channels(NET, &["#other".into()], cx).unwrap();
    });
    cx.run_until_parked();
    assert_eq!(
        join_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
        Some("JOIN #other saved-key".into())
    );
}

#[gpui::test]
fn delayed_join_key_read_sends_the_key_when_its_connection_is_still_current(
    cx: &mut TestAppContext,
) {
    let (chat, store, cx) = open_chat(None, cx);
    let profile = chat.read_with(cx, |chat, _| chat.sessions[&NET].profile_id.clone());
    seed_local(
        &store,
        &SecretKey::channel_key(&profile, "#Secret"),
        "saved-key",
    );
    let (connection, config, join_rx) = local_connection();
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].keyed_channels = Some(vec!["#Secret".into()]);
        let session = chat.sessions.get_mut(&NET).unwrap();
        let mut config = config;
        config.channels.clear();
        session.active_config = Some(config);
        session.irc = Some(connection);
        file_names_the_connection(chat);
        event(chat, registered(), cx);
        chat.join_channels(NET, &["#Secret".into()], cx).unwrap();
    });
    cx.run_until_parked();
    assert_eq!(
        join_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
        Some("JOIN #Secret saved-key".into())
    );
}

#[gpui::test]
fn a_refresh_snapshot_captured_during_a_key_write_cannot_restore_a_forgotten_key(
    cx: &mut TestAppContext,
) {
    let (chat, store, cx) = open_chat(Some("old-key"), cx);
    chat.update(cx, |chat, _| {
        chat.saved.servers[0].keyed_channels = Some(vec!["#Secret".into()]);
    });
    chat.update(cx, |chat, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.key_joins.push(KeyJoin {
            channel: "#Secret".into(),
            typed: Some(Secret::new("old-key")),
            remember: false,
            stale: true,
        });
        chat.key_join_succeeded(NET, "#Secret", cx);
    });
    let (profile, read, generation, revision, old_snapshot) = chat.read_with(cx, |chat, _| {
        let profile = chat
            .saved
            .profile(&chat.sessions[&NET].profile_id)
            .unwrap()
            .clone();
        let generation = chat.sessions[&NET].lifecycle.generation();
        let session = &chat.sessions[&NET];
        let revision = session.channel_key_revision;
        assert_eq!(session.channel_key_writes_pending, 1);
        // What a refresh read before the write: the store has been written
        // already (the test store runs jobs at once), the snapshot is stale.
        let snapshot = Secret::new("old-key");
        (
            profile.clone(),
            profile.channels_to_read_keys_for(),
            generation,
            revision,
            crate::channel_keys::StoredKeys {
                keys: BTreeMap::from([("#Secret".to_owned(), snapshot.expose().to_owned())]),
                complete: true,
            },
        )
    });
    cx.run_until_parked();
    assert!(
        store
            .value_of(&SecretKey::channel_key(&profile.id, "#Secret"))
            .is_none(),
        "the forget completes before the old refresh snapshot is applied"
    );
    chat.update(cx, |chat, _| {
        assert_eq!(
            chat.sessions[&NET].channel_key_revision,
            revision.wrapping_add(1),
            "a successful forget invalidates earlier refresh snapshots"
        );
        assert!(
            !chat.sessions[&NET]
                .active_config
                .as_ref()
                .unwrap()
                .channel_keys
                .contains_key("#Secret")
        );
    });

    chat.update(cx, |chat, cx| {
        chat.finish_key_refresh(NET, &profile, &read, generation, revision, old_snapshot, cx);
        assert!(
            !chat.sessions[&NET]
                .active_config
                .as_ref()
                .unwrap()
                .channel_keys
                .contains_key("#Secret")
        );
        assert!(!chat.saved.servers[0].channel_key_noted("#Secret"));
    });
}

#[gpui::test]
fn successful_key_writes_for_different_channels_both_update_the_config(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(None, cx);
    let profile = chat.read_with(cx, |chat, _| chat.sessions[&NET].profile_id.clone());
    store
        .set_for(
            &SecretKey::channel_key(&profile, "#a"),
            &Secret::new("old-a"),
            &cayenchat_storage::Destination::new("irc.example.org", true, true),
        )
        .unwrap();
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].keyed_channels = Some(vec!["#a".into()]);
        let session = chat.sessions.get_mut(&NET).unwrap();
        let config = session.active_config.as_mut().unwrap();
        config.channels = vec!["#a".into(), "#b".into()];
        config.channel_keys.insert("#a".into(), "old-a".into());
        session.key_joins = vec![
            KeyJoin {
                channel: "#a".into(),
                typed: Some(Secret::new("rejected-a")),
                remember: false,
                stale: true,
            },
            KeyJoin {
                channel: "#b".into(),
                typed: Some(Secret::new("key-b")),
                remember: true,
                stale: false,
            },
        ];
        chat.key_join_succeeded(NET, "#a", cx);
        chat.key_join_succeeded(NET, "#b", cx);
    });
    cx.run_until_parked();

    chat.update(cx, |chat, _| {
        let session = &chat.sessions[&NET];
        let config = session.active_config.as_ref().unwrap();
        assert!(!config.channel_keys.contains_key("#a"));
        assert_eq!(
            config.channel_keys.get("#b").map(String::as_str),
            Some("key-b")
        );
        assert!(!chat.saved.servers[0].channel_key_noted("#a"));
        assert!(chat.saved.servers[0].channel_key_noted("#b"));
    });
    assert!(
        store
            .value_of(&SecretKey::channel_key(&profile, "#a"))
            .is_none()
    );
    assert_eq!(
        store
            .value_of(&SecretKey::channel_key(&profile, "#b"))
            .as_deref(),
        Some("key-b")
    );
}

fn join_beside_a_key_write(cx: &mut TestAppContext, write_first: bool) {
    let (chat, _store, cx) = open_chat(None, cx);
    let (connection, config, join_rx) = local_connection();
    chat.update_in(cx, |chat, window, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        let mut config = config;
        config.channels.clear();
        session.active_config = Some(config);
        session.irc = Some(connection);
        event(chat, registered(), cx);
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .key_joins
            .push(KeyJoin {
                channel: "#keyed".into(),
                typed: Some(Secret::new("k")),
                remember: true,
                stale: false,
            });
        if write_first {
            chat.key_join_succeeded(NET, "#keyed", cx);
        }
        event(chat, joined("#first"), cx);
        event(chat, joined("#manual"), cx);
        chat.send_text("/ join #other", false, window, cx).unwrap();
        assert!(chat.state.read(cx).join_switch(NET).is_some());
        let manual = chat.state.read(cx).channel_id(NET, "#manual").unwrap();
        chat.dispatch(cayenchat_app::Command::SelectChannel(manual), window, cx);
        if !write_first {
            chat.key_join_succeeded(NET, "#keyed", cx);
        }
    });
    cx.run_until_parked();
    assert_eq!(
        join_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
        Some("JOIN #other".into())
    );
    chat.update(cx, |chat, cx| {
        event(chat, joined("#other"), cx);
        assert_eq!(
            chat.state.read(cx).selected_channel().unwrap().name,
            "#manual"
        );
    });
}

#[gpui::test]
fn a_join_typed_during_another_channels_key_write_is_sent(cx: &mut TestAppContext) {
    join_beside_a_key_write(cx, true);
}

#[gpui::test]
fn a_join_whose_key_read_meets_another_key_write_is_sent(cx: &mut TestAppContext) {
    join_beside_a_key_write(cx, false);
}

#[gpui::test]
fn a_partial_join_failure_keeps_a_sent_duplicate_reserved(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    let (connection, config, join_rx) = local_connection();
    let too_long = format!("#{}", "x".repeat(520));
    let channels = vec!["#sent".to_owned(), too_long.clone(), "#SENT".to_owned()];
    chat.update(cx, |chat, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.active_config = Some(config);
        session.irc = Some(connection);
        event(chat, registered(), cx);
        chat.state.update(cx, |state, _| {
            state.dispatch(cayenchat_app::Command::ExpectJoins {
                network: NET,
                channels: &[("#sent", None), (&too_long, None), ("#SENT", None)],
            });
        });
        let request_id = chat.state.read(cx).join_switch(NET).unwrap().request_id;
        let session = &chat.sessions[&NET];
        chat.send_joins(
            NET,
            crate::channel_keys::JoinRead {
                profile: session.profile_id.clone(),
                generation: session.lifecycle.generation(),
                revision: session.channel_key_revision,
                channels: channels
                    .iter()
                    .cloned()
                    .map(|channel| (channel, false))
                    .collect(),
                request_id: Some(request_id),
            },
            channels
                .into_iter()
                .map(|channel| (channel, None))
                .collect(),
            cx,
        );
        let switch = chat.state.read(cx).join_switch(NET).unwrap();
        let rule = chat.state.read(cx).name_rule(NET);
        assert!(switch.channels.iter().any(|name| rule.same(name, "#sent")));
        assert!(
            !switch
                .channels
                .iter()
                .any(|name| rule.same(name, &too_long))
        );
    });
    assert_eq!(
        join_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
        Some("JOIN #sent".into())
    );
}

#[gpui::test]
fn an_ended_connection_drops_join_reads_waiting_for_key_writes(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    let (connection, config, _join_rx) = local_connection();
    chat.update(cx, |chat, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.active_config = Some(config);
        session.irc = Some(connection);
        event(chat, registered(), cx);
        chat.state.update(cx, |state, _| {
            state.dispatch(cayenchat_app::Command::ExpectJoins {
                network: NET,
                channels: &[("#other", None)],
            });
        });
        let request_id = chat.state.read(cx).join_switch(NET).unwrap().request_id;
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.channel_key_writes_pending = 1;
        let request = crate::channel_keys::JoinRead {
            profile: session.profile_id.clone(),
            generation: session.lifecycle.generation(),
            revision: session.channel_key_revision,
            channels: vec![("#other".into(), false)],
            request_id: Some(request_id),
        };
        chat.send_joins(NET, request, vec![("#other".into(), None)], cx);
        assert_eq!(chat.pending_join_reads[&NET].len(), 1);
        chat.end_key_tracking(NET, cx);
        assert!(!chat.pending_join_reads.contains_key(&NET));
        assert!(chat.state.read(cx).join_switch(NET).is_none());
    });
}

#[gpui::test]
fn a_join_rereads_its_key_when_that_channel_changes_during_the_read(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(None, cx);
    let (connection, config, join_rx) = local_connection();
    let (profile, generation, revision) = chat.read_with(cx, |chat, _| {
        let session = &chat.sessions[&NET];
        (
            session.profile_id.clone(),
            session.lifecycle.generation(),
            session.channel_key_revision,
        )
    });
    seed_local(
        &store,
        &SecretKey::channel_key(&profile, "#Secret"),
        "new-key",
    );
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].keyed_channels = Some(vec!["#Secret".into()]);
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.active_config = Some(config);
        session.irc = Some(connection);
        session.channel_key_revision = revision.wrapping_add(1);
        file_names_the_connection(chat);
        event(chat, registered(), cx);
        chat.send_joins(
            NET,
            crate::channel_keys::JoinRead {
                profile: profile.clone(),
                generation,
                revision,
                channels: vec![("#Secret".into(), true)],
                request_id: None,
            },
            vec![("#Secret".into(), Some(Secret::new("old-key")))],
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        join_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
        Some("JOIN #Secret new-key".into())
    );
}

#[test]
fn join_targets_match_only_the_same_generation() {
    let mut session = crate::session::ServerSession::new("profile".into());
    session.active_config = Some(ConnectionConfig::tls(
        "irc.example.org".into(),
        "me".into(),
        vec![],
    ));
    let captured = session.lifecycle.generation();
    assert_eq!(session.lifecycle.generation(), captured);

    // A new destination always comes with a new generation.
    session.lifecycle.connecting();
    session.active_config.as_mut().unwrap().host = "irc.other.example".into();
    assert_ne!(session.lifecycle.generation(), captured);
}

#[gpui::test]
fn a_dialog_does_not_survive_the_connection(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        event(chat, registered(), cx);
        event(chat, refused("#secret", true), cx);
        assert_eq!(chat.key_prompts.len(), 1);
        event(
            chat,
            Event::Connection(cayenchat_irc_core::ConnectionEvent::Closed("bye".into())),
            cx,
        );
        assert!(chat.key_prompts.is_empty());
        assert!(chat.sessions[&NET].key_joins.is_empty());
        // The late answer of the old connection asks for nothing.
        event(chat, refused("#secret", true), cx);
        assert!(chat.key_prompts.is_empty());
    });
}

#[gpui::test]
fn a_typed_key_is_saved_only_after_our_join(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        event(chat, registered(), cx);
        let join = KeyJoin {
            channel: "#secret".into(),
            typed: Some(Secret::new("hunter2")),
            remember: true,
            stale: false,
        };
        chat.sessions.get_mut(&NET).unwrap().key_joins.push(join);
        assert_eq!(key_of(&store, chat), None, "sending saves nothing");
        // The key is wrong again: nothing is saved and the dialog returns.
        event(chat, refused("#secret", true), cx);
        assert_eq!(key_of(&store, chat), None);
        assert_eq!(chat.key_prompts.len(), 1);
        let join = KeyJoin {
            channel: "#secret".into(),
            typed: Some(Secret::new("hunter2")),
            remember: true,
            stale: false,
        };
        chat.sessions.get_mut(&NET).unwrap().key_joins.push(join);
        event(chat, joined("#SECRET"), cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(key_of(&store, chat).as_deref(), Some("hunter2"));
        let config = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(config.channel_keys["#Secret"], "hunter2");
    });
}

/// #1878: another client moved the profile and saved the new server's key
/// while this one was still connected to the old server.
#[gpui::test]
fn a_join_on_the_old_server_leaves_the_key_of_the_moved_one_alone(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(None, cx);
    let mut theirs = chat.read_with(cx, |chat, _| chat.saved.clone());
    theirs.servers[0].host = "b.example".into();
    let _file = crate::settings_file::TestFile::with(&theirs);
    let key = SecretKey::channel_key(&theirs.servers[0].id, "#Secret");
    store.seed(&theirs.servers[0], &key, "for-b");

    // A key to be saved, then a stale one to be forgotten.
    for (remember, stale) in [(true, false), (false, true)] {
        let failures = store.write_failures();
        chat.update(cx, |chat, cx| {
            chat.saved.servers[0].keyed_channels = Some(Vec::new());
            let session = chat.sessions.get_mut(&NET).unwrap();
            session.track_key_join(KeyJoin {
                channel: "#Secret".into(),
                typed: Some(Secret::new("for-a")),
                remember,
                stale,
            });
            chat.key_join_succeeded(NET, "#Secret", cx);
        });
        cx.run_until_parked();
        chat.read_with(cx, |chat, _| {
            assert_eq!(key_of(&store, chat).as_deref(), Some("for-b"));
            assert!(!chat.saved.servers[0].channel_key_noted("#Secret"));
            assert_eq!(chat.sessions[&NET].channel_key_writes_pending, 0);
        });
        assert_eq!(store.write_failures(), failures + 1);
    }
}

#[gpui::test]
fn without_remembering_nothing_is_saved_and_a_stale_key_is_removed(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(Some("old"), cx);
    chat.update(cx, |chat, cx| {
        event(chat, registered(), cx);
        // The saved key is refused: it stays until the user decides.
        event(chat, refused("#secret", true), cx);
        assert_eq!(chat.key_prompts.len(), 1);
        assert_eq!(key_of(&store, chat).as_deref(), Some("old"));
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .key_joins
            .push(KeyJoin {
                channel: "#secret".into(),
                typed: Some(Secret::new("new")),
                remember: false,
                stale: true,
            });
        event(chat, joined("#secret"), cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(key_of(&store, chat), None);
        let config = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert!(config.channel_keys.is_empty());
    });
}

#[gpui::test]
fn a_saved_key_that_works_is_left_alone(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(Some("good"), cx);
    chat.update(cx, |chat, cx| {
        event(chat, registered(), cx);
        event(chat, joined("#secret"), cx);
        assert_eq!(key_of(&store, chat).as_deref(), Some("good"));
        assert!(chat.key_prompts.is_empty());
    });
}

#[gpui::test]
fn an_unreadable_store_leaves_the_first_scan_pending_until_it_can_be_read(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, _| {
        chat.saved.servers[0].keyed_channels = None;
    });
    cx.update(|_, cx| {
        let broken = CredentialStore::with_backend(std::sync::Arc::new(
            cayenchat_storage::credentials::MemoryBackend::unavailable(
                cayenchat_storage::CredentialBackendKind::System,
            ),
        ));
        cx.set_global(crate::secrets::Credentials(broken));
    });
    chat.update(cx, |chat, cx| event(chat, registered(), cx));
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.saved.servers[0].channel_key_scan_pending());
        assert!(chat.sessions[&NET].key_read_failed.contains("#secret"));
    });
    // The store works again, but the failed read is not repeated in this
    // session: the scan stays pending.
    cx.update(|_, cx| {
        crate::secrets::install_memory(cx);
    });
    chat.update(cx, |chat, cx| chat.start_key_tracking(NET, cx));
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.saved.servers[0].channel_key_scan_pending());
        // A new session reads again and finds no key: the scan is done.
        chat.sessions.get_mut(&NET).unwrap().key_read_failed.clear();
    });
    chat.update(cx, |chat, cx| chat.start_key_tracking(NET, cx));
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(chat.saved.servers[0].keyed_channels, Some(Vec::new()));
    });
}

#[gpui::test]
fn a_failing_store_is_reported_and_the_join_stands(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    cx.update(|_, cx| {
        let broken = CredentialStore::with_backend(std::sync::Arc::new(
            cayenchat_storage::credentials::MemoryBackend::unavailable(
                cayenchat_storage::CredentialBackendKind::System,
            ),
        ));
        cx.set_global(crate::secrets::Credentials(broken));
    });
    chat.update(cx, |chat, cx| {
        event(chat, registered(), cx);
        chat.sessions.get_mut(&NET).unwrap().key_joins.clear();
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .key_joins
            .push(KeyJoin {
                channel: "#secret".into(),
                typed: Some(Secret::new("hunter2")),
                remember: true,
                stale: false,
            });
        event(chat, joined("#secret"), cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        let log: Vec<&str> = chat
            .state
            .read(cx)
            .server_messages(NET)
            .iter()
            .map(|message| message.text.as_str())
            .collect();
        assert!(
            log.iter()
                .any(|line| line.contains("#secret") && line.contains("test backend"))
        );
        assert!(log.iter().all(|line| !line.contains("hunter2")));
        let notices = chat.notices.all();
        assert!(!notices.is_empty());
        assert!(notices.iter().all(|n| !n.detail.contains("hunter2")));
    });
}

#[gpui::test]
fn an_empty_or_malformed_key_keeps_the_dialog_open(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        event(chat, registered(), cx);
        event(chat, refused("#secret", true), cx);
    });
    chat.update_in(cx, |chat, window, cx| {
        for text in ["", "two words", "a,b"] {
            chat.key_prompts[0]
                .input()
                .update(cx, |input, cx| input.set_text(text, cx));
            chat.submit_key_prompt(NET, "#secret", window, cx);
            assert_eq!(chat.key_prompts.len(), 1, "{text:?}");
        }
        chat.cancel_key_prompt(NET, "#secret", window, cx);
        assert!(chat.key_prompts.is_empty());
        assert!(chat.sessions[&NET].key_joins.is_empty());
    });
}

#[gpui::test]
fn the_choice_not_to_remember_survives_a_refused_retry(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        event(chat, registered(), cx);
        event(chat, refused("#secret", true), cx);
        assert!(chat.key_prompts[0].remember, "a new dialog starts ON");
        chat.key_prompts[0].remember = false;
        // The dialog is submitted (and closed); the key is wrong.
        chat.key_prompts.clear();
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .key_joins
            .push(KeyJoin {
                channel: "#secret".into(),
                typed: Some(Secret::new("wrong")),
                remember: false,
                stale: false,
            });
        event(chat, refused("#secret", true), cx);
        assert!(!chat.key_prompts[0].remember);
        // The right key, with the choice carried over, saves nothing.
        chat.key_prompts.clear();
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .key_joins
            .push(KeyJoin {
                channel: "#secret".into(),
                typed: Some(Secret::new("right")),
                remember: false,
                stale: false,
            });
        event(chat, joined("#secret"), cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| assert_eq!(key_of(&store, chat), None));
}

#[gpui::test]
fn names_are_matched_under_the_casemapping_announced_later(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        // 001 arrives under the default mapping, the first 005 changes it.
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .active_config
            .as_mut()
            .unwrap()
            .channels = vec!["#x[".into(), "#x{".into(), "#needs[".into()];
        event(chat, registered(), cx);
        event(
            chat,
            Event::Connection(cayenchat_irc_core::ConnectionEvent::NameRule(
                cayenchat_irc_core::CaseMapping::Ascii.rule(),
            )),
            cx,
        );
        // `[` and `{` are different channels now; each has its own JOIN.
        assert_eq!(chat.sessions[&NET].key_joins.len(), 3);
        event(chat, refused("#x{", true), cx);
        assert_eq!(chat.key_prompts.len(), 1);
        assert_eq!(chat.sessions[&NET].key_joins.len(), 2);
        event(chat, refused("#x[", true), cx);
        assert_eq!(chat.key_prompts.len(), 2);
        // Same name under ascii: matched, with case ignored.
        event(chat, refused("#NEEDS[", true), cx);
        assert_eq!(chat.key_prompts.len(), 3);
        assert!(chat.sessions[&NET].key_joins.is_empty());
    });
}

#[gpui::test]
fn prompt_headings_use_the_display_name_without_bidi_controls(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        let name = chat.state.read(cx).networks()[0].name.clone();
        assert_eq!(chat.prompt_server_label(NET, cx), name, "no display name");
        let profile = chat.sessions[&NET].profile_id.clone();
        chat.saved
            .servers
            .iter_mut()
            .find(|server| server.id == profile)
            .unwrap()
            .display_name = "Home\u{202e}Net".into();
        assert_eq!(chat.prompt_server_label(NET, cx), "Home\u{200b}Net");
        // The tree and the combined log draw this one.
        assert_eq!(
            chat.network_label(&chat.state.read(cx).networks()[0]),
            "Home\u{200b}Net"
        );
    });
}

/// What a sent JOIN leaves behind: its refusal is expected.
fn note_join(chat: &mut ChatWindow, channel: &str, cx: &mut gpui::Context<ChatWindow>) {
    chat.state
        .update(cx, |state, _| state.expect_join(NET, channel));
    chat.sessions
        .get_mut(&NET)
        .unwrap()
        .track_key_join(KeyJoin::untyped(channel, false));
}

#[gpui::test]
fn the_join_dialog_tracks_a_refusal_of_a_keyed_join(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    let (connection, config, join_rx) = local_connection();
    chat.update_in(cx, |chat, window, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.active_config = Some(config);
        session.irc = Some(connection);
        event(chat, registered(), cx);
        chat.show_member_prompt(
            NET,
            "me".into(),
            crate::MemberPromptKind::Join,
            gpui::Point::default(),
            window,
            cx,
        );
        let input = chat.member_prompt.as_ref().unwrap().input.clone();
        input.update(cx, |input, cx| input.set_text("#other wrong", cx));
        chat.submit_member_prompt(window, cx);
        assert!(chat.member_prompt.is_none());
        assert!(chat.state.read(cx).join_switch(NET).is_none());
    });
    assert_eq!(
        join_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
        Some("JOIN #other wrong".into())
    );
    chat.update(cx, |chat, cx| {
        event(chat, refused("#other", true), cx);
        assert_eq!(chat.key_prompts.len(), 1);
    });
}

#[gpui::test]
fn a_475_that_opens_the_dialog_is_not_logged_in_the_channel(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        event(chat, registered(), cx);
        note_join(chat, "#Other", cx);
        event(chat, refused("#Other", true), cx);
        assert_eq!(chat.key_prompts.len(), 1);
        assert!(chat.state.read(cx).channel_id(NET, "#Other").is_none());
        assert!(
            crate::session::app_session(chat.state.read(cx), NET)
                .pending_joins
                .is_empty()
        );
    });
}

#[gpui::test]
fn a_refusal_that_a_key_cannot_cure_is_still_logged(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        event(chat, registered(), cx);
        note_join(chat, "#Other", cx);
        event(chat, refused("#Other", false), cx);
        assert!(chat.key_prompts.is_empty());
        assert!(chat.state.read(cx).channel_id(NET, "#Other").is_some());
    });
}

fn written(
    chat: &ChatWindow,
    order: u64,
    key: Option<&str>,
    generation_offset: u64,
) -> crate::channel_keys::KeyStoreWrite {
    crate::channel_keys::KeyStoreWrite {
        profile: chat.sessions[&NET].profile_id.clone(),
        generation: chat.sessions[&NET]
            .lifecycle
            .generation()
            .wrapping_add(generation_offset),
        revision: u64::MAX,
        order,
        channel: "#Secret".into(),
        key: key.map(str::to_owned),
    }
}

fn store_refused() -> Result<(), (Key, cayenchat_storage::CredentialError)> {
    Err((
        Key::ChannelKeyForgetFailed,
        cayenchat_storage::CredentialError::Io("refused".into()),
    ))
}

/// CRED-4: a slow write that finishes after a reconnect was stored, so its
/// note is made, but the new connection is not given its key.
#[gpui::test]
fn a_key_write_finished_after_a_reconnect_is_noted_but_not_applied(cx: &mut TestAppContext) {
    let file = crate::settings_file::TestFile::with(&crate::settings_with_channels("#Secret"));
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].keyed_channels = Some(Vec::new());
        let write = written(chat, 1, Some("late"), 1);
        chat.key_store_written(NET, write, Ok(()), cx);
        assert!(chat.saved.servers[0].channel_key_noted("#Secret"));
        assert!(chat.pending_notes.is_empty(), "the note reached the file");
        assert!(
            !chat.sessions[&NET]
                .active_config
                .as_ref()
                .unwrap()
                .channel_keys
                .contains_key("#Secret"),
            "the new connection is not given the old connection's key"
        );
        // The next connection and a backend move enumerate it.
        let profile = chat.saved.profile(&chat.sessions[&NET].profile_id).unwrap();
        assert_eq!(profile.channel_key_secret_keys().len(), 1);
    });
    drop(file);
}

/// A note the settings file refused stays pending and is written later.
#[gpui::test]
fn a_note_the_file_refused_stays_pending(cx: &mut TestAppContext) {
    let file = crate::settings_file::TestFile::with(&crate::settings_with_channels("#Secret"));
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].keyed_channels = Some(Vec::new());
        crate::settings_file::fail_saves(true);
        let write = written(chat, 1, Some("k"), 1);
        chat.key_store_written(NET, write, Ok(()), cx);
        assert!(chat.saved.servers[0].channel_key_noted("#Secret"));
        assert_eq!(chat.pending_notes.len(), 1);
        crate::settings_file::fail_saves(false);
        chat.write_pending_notes();
        assert!(chat.pending_notes.is_empty());
    });
    drop(file);
}

/// Completions may arrive in any order; the note follows the write the
/// store thread ran last.
#[gpui::test]
fn an_older_success_arriving_late_does_not_undo_a_newer_note(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].keyed_channels = Some(Vec::new());
        // A save then a forget were queued; the forget is reported first.
        let save = queued(chat);
        let forget = queued(chat);
        let forget = written(chat, forget, None, 1);
        chat.key_store_written(NET, forget, Ok(()), cx);
        let save = written(chat, save, Some("k"), 1);
        chat.key_store_written(NET, save, Ok(()), cx);
        assert!(!chat.saved.servers[0].channel_key_noted("#Secret"));
        assert!(chat.key_note_orders.is_empty());
        // The other way round, the later one wins as well.
        let forget = queued(chat);
        let save = queued(chat);
        let save = written(chat, save, Some("k"), 1);
        chat.key_store_written(NET, save, Ok(()), cx);
        let forget = written(chat, forget, None, 1);
        chat.key_store_written(NET, forget, Ok(()), cx);
        assert!(chat.saved.servers[0].channel_key_noted("#Secret"));
        assert!(chat.key_note_orders.is_empty());
    });
}

/// #1813: the order of a channel's writes is kept only while one is in
/// flight, so saving and forgetting keys of many channels leaves nothing.
#[gpui::test]
fn finished_key_writes_leave_no_note_order(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        let profile = chat.sessions[&NET].profile_id.clone();
        for channel in ["#a", "#b", "#c"] {
            for (key, result) in [(Some("k"), Ok(())), (None, Ok(())), (None, store_refused())] {
                let order = chat.key_note_orders.queue(&profile, channel);
                let mut write = written(chat, order, key, 0);
                write.channel = channel.into();
                chat.key_store_written(NET, write, result, cx);
                assert!(chat.key_note_orders.is_empty());
            }
        }
    });
}

/// Queues a write of `#Secret` and gives its order.
fn queued(chat: &mut ChatWindow) -> u64 {
    let profile = chat.sessions[&NET].profile_id.clone();
    chat.key_note_orders.queue(&profile, "#Secret")
}

/// A forget that failed leaves the key in the store, so the note stays.
#[gpui::test]
fn a_failed_forget_after_a_save_keeps_the_note(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].keyed_channels = Some(Vec::new());
        let save = written(chat, 1, Some("k"), 1);
        chat.key_store_written(NET, save, Ok(()), cx);
        let forget = written(chat, 2, None, 0);
        chat.key_store_written(NET, forget, store_refused(), cx);
        assert!(chat.saved.servers[0].channel_key_noted("#Secret"));
    });
}

/// A store behind the real credential worker whose writes wait for the test
/// (one token each), and whose removals can be made to fail.
struct SlowWrites {
    inner: cayenchat_storage::credentials::MemoryBackend,
    gate: std::sync::Mutex<mpsc::Receiver<()>>,
    refuse_delete: std::sync::atomic::AtomicBool,
    reads: std::sync::atomic::AtomicUsize,
}

impl cayenchat_storage::credentials::CredentialBackend for SlowWrites {
    fn kind(&self) -> cayenchat_storage::CredentialBackendKind {
        self.inner.kind()
    }

    fn is_memory(&self) -> bool {
        true
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, cayenchat_storage::CredentialError> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.get(key)
    }

    fn set(
        &self,
        key: &SecretKey,
        value: &Secret,
    ) -> Result<(), cayenchat_storage::CredentialError> {
        if matches!(key, SecretKey::Bound(_)) {
            self.wait();
        }
        self.inner.set(key, value)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), cayenchat_storage::CredentialError> {
        // One write as the test sees it: the entry with its server. The
        // removal of the earlier version's entry that goes with it passes.
        if !matches!(key, SecretKey::Bound(_)) {
            return self.inner.delete(key);
        }
        self.wait();
        if self.refuse_delete.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(cayenchat_storage::CredentialError::Io("refused".into()));
        }
        self.inner.delete(key)
    }
}

impl SlowWrites {
    fn wait(&self) {
        self.gate
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the test lets the write go");
    }
}

/// Opens a chat whose key writes run on the real worker against `SlowWrites`.
fn open_chat_with_worker(
    cx: &mut TestAppContext,
) -> (
    gpui::Entity<ChatWindow>,
    mpsc::Sender<()>,
    std::sync::Arc<SlowWrites>,
    &mut gpui::VisualTestContext,
) {
    let (release, gate) = mpsc::channel();
    let backend = std::sync::Arc::new(SlowWrites {
        inner: cayenchat_storage::credentials::MemoryBackend::new(
            cayenchat_storage::CredentialBackendKind::System,
        ),
        gate: std::sync::Mutex::new(gate),
        refuse_delete: Default::default(),
        reads: Default::default(),
    });
    let (chat, _store, cx) = open_chat(None, cx);
    cx.update(|_, cx| {
        let store = CredentialStore::with_backend(backend.clone());
        cx.set_global(crate::secrets::Credentials(store.clone()));
        cx.set_global(crate::secrets::Worker::start(store));
    });
    cx.executor().allow_parking();
    chat.update(cx, |chat, _| {
        chat.saved.servers[0].keyed_channels = Some(Vec::new());
    });
    (chat, release, backend, cx)
}

fn queue_key_write(
    chat: &gpui::Entity<ChatWindow>,
    typed: &str,
    remember: bool,
    stale: bool,
    cx: &mut gpui::VisualTestContext,
) {
    chat.update(cx, |chat, cx| {
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .key_joins
            .push(KeyJoin {
                channel: "#Secret".into(),
                typed: Some(Secret::new(typed)),
                remember,
                stale,
            });
        chat.key_join_succeeded(NET, "#Secret", cx);
    });
}

fn wait_for_key_writes(chat: &gpui::Entity<ChatWindow>, cx: &mut gpui::VisualTestContext) {
    let started = std::time::Instant::now();
    while chat.read_with(cx, |chat, _| {
        chat.sessions[&NET].channel_key_writes_pending > 0
    }) {
        assert!(started.elapsed().as_secs() < 20, "the writes finished");
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn a_join_waits_for_an_in_flight_key_write_without_reloading_repeatedly(cx: &mut TestAppContext) {
    let (chat, release, backend, cx) = open_chat_with_worker(cx);
    let profile = chat.read_with(cx, |chat, _| chat.sessions[&NET].profile_id.clone());
    let target_key = SecretKey::channel_key(&profile, "#Secret");
    // Seeding is a write too.
    release.send(()).unwrap();
    seed_local(
        &CredentialStore::with_backend(backend.clone()),
        &target_key,
        "target-key",
    );
    let (connection, config, join_rx) =
        local_connection_with_timeout(std::time::Duration::from_secs(5));
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].keyed_channels = Some(Vec::new());
        let session = chat.sessions.get_mut(&NET).unwrap();
        let mut config = config;
        config.channels.clear();
        session.active_config = Some(config);
        session.irc = Some(connection);
        file_names_the_connection(chat);
        event(chat, registered(), cx);
        chat.saved.servers[0].keyed_channels = Some(vec!["#Secret".into()]);
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .key_joins
            .push(KeyJoin {
                channel: "#keyed".into(),
                typed: Some(Secret::new("other-key")),
                remember: true,
                stale: false,
            });
        chat.key_join_succeeded(NET, "#keyed", cx);
        chat.join_channels(NET, &["#Secret".into()], cx).unwrap();
    });
    release.send(()).unwrap();
    wait_for_key_writes(&chat, cx);
    let started = std::time::Instant::now();
    let received = loop {
        cx.run_until_parked();
        match join_rx.try_recv() {
            Ok(received) => break received,
            Err(mpsc::TryRecvError::Disconnected) => break None,
            Err(mpsc::TryRecvError::Empty) => {
                assert!(started.elapsed().as_secs() < 2, "the JOIN was sent");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    };
    let target_reads = backend.reads.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        received,
        Some("JOIN #Secret target-key".into()),
        "reads={target_reads}"
    );
    assert_eq!(target_reads, 2, "one initial read and one final-state read");
}

#[gpui::test]
fn a_stopped_store_reports_the_join_failure_and_cancels_its_selection(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    let (connection, config, join_rx) =
        local_connection_with_timeout(std::time::Duration::from_secs(5));
    chat.update(cx, |chat, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        let mut config = config;
        config.channels.clear();
        session.active_config = Some(config);
        session.irc = Some(connection);
        file_names_the_connection(chat);
        event(chat, registered(), cx);
    });
    cx.update(|_, cx| crate::secrets::install_stopped_worker(cx));
    chat.update_in(cx, |chat, window, cx| {
        chat.send_text("/join #other", false, window, cx).unwrap();
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        let error = chat.i18n.text(Key::ChannelKeyReadFailed);
        assert!(chat.notices.all().iter().any(|notice| {
            notice.detail.contains(&error) && !notice.detail.contains("target-key")
        }));
        assert!(chat.state.read(cx).join_switch(NET).is_none());
        let before = chat.state.read(cx).selection();
        event(chat, joined("#other"), cx);
        assert_eq!(chat.state.read(cx).selection(), before);
    });
    assert!(matches!(
        join_rx.recv_timeout(std::time::Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
}

fn secret_key(chat: &gpui::Entity<ChatWindow>, cx: &mut gpui::VisualTestContext) -> SecretKey {
    let profile = chat.read_with(cx, |chat, _| chat.sessions[&NET].profile_id.clone());
    SecretKey::channel_key(&profile, "#secret")
}

/// CRED-4 through the real queue: the write is held, the connection is
/// replaced, then the store takes the key. The note is made; the new
/// connection is not given the old one's key.
#[gpui::test]
fn a_queued_key_write_finished_after_a_reconnect_is_noted(cx: &mut TestAppContext) {
    let (chat, release, backend, cx) = open_chat_with_worker(cx);
    queue_key_write(&chat, "late", true, false, cx);
    chat.update(cx, |chat, _| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.lifecycle.connecting();
        assert!(!chat.saved.servers[0].channel_key_noted("#Secret"));
    });
    release.send(()).unwrap();
    wait_for_key_writes(&chat, cx);
    let key = secret_key(&chat, cx);
    assert!(backend.inner.get(&key.bound()).unwrap().is_some());
    chat.read_with(cx, |chat, _| {
        assert!(chat.saved.servers[0].channel_key_noted("#Secret"));
        let config = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert!(!config.channel_keys.contains_key("#Secret"));
        let profile = chat.saved.profile(&chat.sessions[&NET].profile_id).unwrap();
        assert_eq!(profile.channel_key_secret_keys().len(), 1);
    });
}

/// Save then forget on the one queue: whichever callback is handled, the
/// note is what the store holds at the end.
#[gpui::test]
fn a_queued_save_then_a_forget_that_succeeds_leaves_no_note(cx: &mut TestAppContext) {
    let (chat, release, backend, cx) = open_chat_with_worker(cx);
    queue_key_write(&chat, "k", true, false, cx);
    queue_key_write(&chat, "k", false, true, cx);
    release.send(()).unwrap();
    release.send(()).unwrap();
    wait_for_key_writes(&chat, cx);
    let key = secret_key(&chat, cx);
    assert!(backend.inner.get(&key.bound()).unwrap().is_none());
    chat.read_with(cx, |chat, _| {
        assert!(!chat.saved.servers[0].channel_key_noted("#Secret"));
    });
}

#[gpui::test]
fn a_queued_save_then_a_forget_that_fails_keeps_the_note(cx: &mut TestAppContext) {
    let (chat, release, backend, cx) = open_chat_with_worker(cx);
    backend
        .refuse_delete
        .store(true, std::sync::atomic::Ordering::SeqCst);
    queue_key_write(&chat, "k", true, false, cx);
    queue_key_write(&chat, "k", false, true, cx);
    release.send(()).unwrap();
    release.send(()).unwrap();
    wait_for_key_writes(&chat, cx);
    let key = secret_key(&chat, cx);
    assert!(
        backend.inner.get(&key.bound()).unwrap().is_some(),
        "still stored"
    );
    chat.read_with(cx, |chat, _| {
        assert!(chat.saved.servers[0].channel_key_noted("#Secret"));
    });
}

/// Another server's channel of the same name is ordered on its own.
#[gpui::test]
fn the_same_channel_on_another_server_is_ordered_on_its_own(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(None, cx);
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].keyed_channels = Some(Vec::new());
        let mut other = written(chat, 5, None, 1);
        other.profile = "another-profile".into();
        chat.key_store_written(NET, other, Ok(()), cx);
        let save = written(chat, 1, Some("k"), 1);
        chat.key_store_written(NET, save, Ok(()), cx);
        assert!(chat.saved.servers[0].channel_key_noted("#Secret"));
    });
}

/// #1001: a save that finishes after its profile was removed leaves a key
/// the removal could not list, so it is deleted when the save is taken in.
#[gpui::test]
fn a_key_saved_for_a_removed_profile_is_deleted(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(Some("k"), cx);
    let key = secret_key(&chat, cx);
    assert!(store.value_of(&key).is_some());
    chat.update(cx, |chat, cx| {
        let write = written(chat, 1, Some("k"), 0);
        chat.saved.servers.clear();
        chat.key_store_written(NET, write, Ok(()), cx);
    });
    cx.run_until_parked();
    assert!(store.value_of(&key).is_none());
}

/// #1001, saved before the removal could list it: the save is held while
/// the server is removed; the key it stores afterwards is deleted again.
#[gpui::test]
fn a_save_held_while_its_server_is_removed_leaves_no_key(cx: &mut TestAppContext) {
    let (chat, release, backend, cx) = open_chat_with_worker(cx);
    queue_key_write(&chat, "late", true, false, cx);
    chat.update(cx, |chat, _| chat.saved.servers.clear());
    release.send(()).unwrap();
    release.send(()).unwrap();
    wait_for_key_writes(&chat, cx);
    let key = secret_key(&chat, cx);
    let started = std::time::Instant::now();
    while backend.inner.get(&key.bound()).unwrap().is_some() {
        assert!(started.elapsed().as_secs() < 5, "the key was deleted");
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
}

/// #1001: a move asked for while a key is being saved waits until the save
/// is noted in the settings file, so the key moves with the others.
#[gpui::test]
fn a_move_asked_for_during_a_key_save_takes_the_key_along(cx: &mut TestAppContext) {
    let (release, gate) = mpsc::channel();
    let backend = std::sync::Arc::new(SlowWrites {
        inner: cayenchat_storage::credentials::MemoryBackend::new(
            cayenchat_storage::CredentialBackendKind::System,
        ),
        gate: std::sync::Mutex::new(gate),
        refuse_delete: Default::default(),
        reads: Default::default(),
    });
    let mut settings = crate::settings_with_channels("#Secret");
    settings.servers[0].keyed_channels = Some(Vec::new());
    // Where the connection below goes.
    settings.servers[0].host = "irc.example.org".into();
    settings.servers[0].port = 6697;
    settings.servers[0].use_tls = true;
    let profile = settings.servers[0].id.clone();
    let file = crate::settings_file::TestFile::with(&settings);
    cx.update(|cx| {
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
        let store = CredentialStore::with_backend(backend.clone());
        cx.set_global(crate::secrets::Credentials(store.clone()));
        cx.set_global(crate::secrets::Worker::start(store));
    });
    let owner =
        cx.add_window(|window, cx| ChatWindow::with_settings(settings.clone(), None, window, cx));
    let chat = owner.entity(cx).unwrap();
    let (form, cx) = cx.add_window_view(|window, cx| {
        crate::settings_window::SettingsWindow::new(owner, settings.clone(), window, cx)
    });
    cx.executor().allow_parking();
    chat.update(cx, |chat, _| {
        let config = ConnectionConfig::tls("irc.example.org".into(), "me".into(), Vec::new());
        chat.sessions.get_mut(&NET).unwrap().active_config = Some(config);
    });
    queue_key_write(&chat, "k", true, false, cx);

    form.update(cx, |form, cx| {
        form.switch_credential_backend(cayenchat_storage::CredentialBackendKind::LocalFile, cx);
        assert!(form.store_busy());
    });
    cx.run_until_parked();
    assert_eq!(
        crate::settings_file::load()
            .unwrap()
            .unwrap()
            .credential_backend,
        cayenchat_storage::CredentialBackendKind::System,
        "the move has not started"
    );
    // The save, then the deletion of the original.
    release.send(()).unwrap();
    release.send(()).unwrap();
    let started = std::time::Instant::now();
    while form.read_with(cx, |form, _| form.store_busy())
        || chat.read_with(cx, |chat, _| {
            chat.sessions[&NET].channel_key_writes_pending > 0
        })
    {
        assert!(started.elapsed().as_secs() < 20, "the move finished");
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
    let key = SecretKey::channel_key(&profile, "#secret");
    assert!(
        backend.inner.get(&key.bound()).unwrap().is_none(),
        "not left behind"
    );
    let moved_to = cx.update(|_, cx| crate::secrets::store(cx));
    assert_eq!(
        moved_to.kind(),
        cayenchat_storage::CredentialBackendKind::LocalFile
    );
    assert!(moved_to.value_of(&key).is_some(), "in the new store");
    drop(file);
}

/// Another client may move the profile and save the new server's key under
/// the same name while this one stays connected to the old server (#1873).
#[gpui::test]
fn a_manual_join_sends_no_key_saved_for_another_server(cx: &mut TestAppContext) {
    for (moved, expected) in [(false, "JOIN #Secret saved"), (true, "JOIN #Secret")] {
        let (chat, store, cx) = open_chat(None, cx);
        let (connection, config, join_rx) = local_connection();
        let profile = chat.read_with(cx, |chat, _| chat.sessions[&NET].profile_id.clone());
        let key = SecretKey::channel_key(&profile, "#Secret");
        if moved {
            let destination = cayenchat_storage::Destination::new("moved.example", false, false);
            store
                .set_for(&key, &Secret::new("saved"), &destination)
                .unwrap();
        } else {
            seed_local(&store, &key, "saved");
        }
        chat.update(cx, |chat, cx| {
            chat.saved.servers[0].keyed_channels = Some(vec!["#Secret".into()]);
            let session = chat.sessions.get_mut(&NET).unwrap();
            session.active_config = Some(config);
            session.irc = Some(connection);
            event(chat, registered(), cx);
            chat.join_channels(NET, &["#Secret".into()], cx).unwrap();
        });
        cx.run_until_parked();
        assert_eq!(
            join_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            Some(expected.into()),
            "moved: {moved}"
        );
    }
}
