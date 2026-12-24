// SPDX-License-Identifier: GPL-3.0-only
//! Connections that need a password the store does not hold: the dialog, what
//! is saved, and what a session keeps (#635).
use super::support::silent_port;
use super::{ChatWindow, Worker};
use crate::localization::Key;
use cayenchat_irc_core::{ConnectionConfig, ConnectionRefusal, Event, SaslCredentials};
use cayenchat_model::NetworkId;
use cayenchat_storage::{CredentialStore, Secret};
use gpui::TestAppContext;

const NET: NetworkId = NetworkId(1);

/// A second [`silent_port`], for a server that moved.
fn other_silent_port() -> u16 {
    static LISTENER: std::sync::LazyLock<std::net::TcpListener> =
        std::sync::LazyLock::new(|| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    LISTENER.local_addr().unwrap().port()
}

fn open_chat(
    cx: &mut TestAppContext,
) -> (
    gpui::Entity<ChatWindow>,
    CredentialStore,
    &mut gpui::VisualTestContext,
) {
    let store = cx.update(|cx| {
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
        crate::secrets::install_memory(cx)
    });
    let mut settings = crate::settings_with_channels("#a");
    let profile = &mut settings.servers[0];
    profile.nickname = "me".into();
    profile.username = "me".into();
    profile.host = "127.0.0.1".into();
    profile.port = silent_port();
    profile.use_tls = true;
    profile.sasl_enabled = true;
    profile.sasl_username = "acct".into();
    // A read of the store is used only while the file vouches for where it
    // goes (#1961). The file is the test thread's own.
    std::mem::forget(crate::settings_file::TestFile::with(&settings));
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, _| {
        chat.sessions.get_mut(&NET).unwrap().active_config = Some(config(true));
    });
    (chat, store, cx)
}

/// What a session keeps: the account, no password.
fn config(sasl: bool) -> ConnectionConfig {
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), Vec::new());
    config.port = silent_port();
    if sasl {
        config.sasl = Some(SaslCredentials {
            mechanism: Default::default(),
            username: "acct".into(),
            password: String::new(),
        });
    }
    config
}

fn type_password(
    chat: &mut ChatWindow,
    sasl: bool,
    text: &str,
    cx: &mut gpui::Context<ChatWindow>,
) {
    let prompt = &chat.credential_prompts[0];
    let field = if sasl { &prompt.sasl } else { &prompt.server };
    field
        .as_ref()
        .unwrap()
        .input
        .update(cx, |input, cx| input.set_text(text, cx));
}

/// Ends the test's real connection. Its event pump runs on a real worker
/// thread that `run_until_parked` does not wait for: the `Closed` of this
/// disconnect would set `manual_disconnect` between a test's injected event
/// and its dialog. A new generation makes the pump drop whatever the worker
/// still sends.
fn stop(chat: &mut ChatWindow) {
    if let Some(session) = chat.sessions.get_mut(&NET) {
        session.lifecycle.connecting();
        if let Some(connection) = session.irc.take() {
            let _ = connection.disconnect();
            connection.wait_closed(std::time::Duration::from_secs(5));
        }
    }
}

/// The first dialog, or a failure that says there is none.
fn first_prompt(chat: &ChatWindow) -> &crate::connect_auth::CredentialPrompt {
    chat.credential_prompts.first().unwrap_or_else(|| {
        panic!(
            "no credential dialog was opened (manual_disconnect: {:?}, retry_pending: {:?})",
            chat.sessions
                .get(&NET)
                .map(|s| s.lifecycle.manual_disconnect()),
            chat.sessions.get(&NET).map(|s| s.lifecycle.retry_pending()),
        )
    })
}

#[gpui::test]
fn a_reconnect_without_a_saved_sasl_password_asks_and_cancel_stops_it(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(chat.credential_prompts.len(), 1);
        let prompt = &chat.credential_prompts[0];
        assert!(prompt.sasl.is_some() && prompt.server.is_none());
        assert!(!prompt.sasl.as_ref().unwrap().remember, "off by default");
        assert!(chat.sessions[&NET].irc.is_none(), "nothing connects yet");
    });
    chat.update_in(cx, |chat, window, cx| {
        chat.cancel_credential_prompt(NET, window, cx)
    });
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty());
        assert!(chat.sessions[&NET].lifecycle.manual_disconnect());
        // Neither the retry timer nor the wake-up starts it again.
        assert!(
            chat.sessions
                .get_mut(&NET)
                .unwrap()
                .schedule_retry()
                .is_none()
        );
        assert!(!chat.sessions[&NET].lifecycle.retry_pending());
        assert!(chat.sessions[&NET].irc.is_none());
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| assert!(chat.credential_prompts.is_empty()));
}

#[gpui::test]
fn a_reconnect_after_the_settings_changed_does_not_use_the_new_secrets(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        let profile = &mut chat.saved.servers[0];
        profile.sasl_mechanism = cayenchat_storage::SaslMechanism::EcdsaNist256pChallenge;
        profile.sasl_key_saved = true;
        chat.start_reconnect(NET, false, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty(), "no dialog either");
        let session = &chat.sessions[&NET];
        assert!(
            session.irc.is_none(),
            "nothing connects with mixed settings"
        );
        assert!(!session.lifecycle.retry_pending());
    });
    // The reconnect is over: a sleep holds nothing and the wake-up does not
    // try it again (#1524).
    chat.update(cx, |chat, cx| {
        let error = chat.i18n.text(Key::ReconnectSettingsChanged);
        chat.prepare_for_sleep(cx);
        assert!(!chat.sessions[&NET].lifecycle.asleep());
        chat.check_connections_after_wake(crate::wake::WakeSource::Os, cx);
        let messages = chat.state.read(cx).server_messages(NET);
        let errors = messages.iter().filter(|line| line.text == error).count();
        assert_eq!(errors, 1, "not tried again");
    });
}

/// The user's Reconnect after the server was moved goes to the new host. The
/// automatic one does not (above).
#[gpui::test]
fn the_users_reconnect_goes_to_an_edited_host(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let last = chat.sessions.get_mut(&NET).unwrap();
        last.active_config
            .as_mut()
            .unwrap()
            .channel_keys
            .insert("#a".into(), "old-key".into());
        let profile = &mut chat.saved.servers[0];
        profile.host = "localhost".into();
        profile.sasl_enabled = false;
        chat.reconnect(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        let error = chat.i18n.text(Key::ReconnectSettingsChanged);
        let messages = chat.state.read(cx).server_messages(NET);
        assert!(messages.iter().all(|line| line.text != error));
        let session = &chat.sessions[&NET];
        assert!(session.irc.is_some());
        let config = session.active_config.as_ref().unwrap();
        assert_eq!(config.host, "localhost");
        assert!(config.channel_keys.is_empty(), "a key of the old host");
    });
}

/// Going to the edited host keeps what was typed, whether the connection
/// starts, fails, its password dialog is cancelled or the saved settings
/// cannot be used. What the old server sent goes with it, so that nothing is
/// asked of the new one by the old one's references.
#[gpui::test]
fn a_reconnect_to_an_edited_host_keeps_drafts_and_leaves_the_old_history(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{ChannelEvent, ConnectionEvent, HistoryEvent, MessageEvent};

    let (chat, _store, cx) = open_chat(cx);
    let drafts = chat.update(cx, |chat, cx| {
        let said = |text: &str| {
            Event::Message(MessageEvent::PrivateMessage {
                sender: "charlie".into(),
                text: text.into(),
                notice: false,
                server_time: Some(std::time::UNIX_EPOCH),
                msgid: Some("p1".into()),
                account: None,
                replayed: false,
            })
        };
        chat.handle_events(
            NET,
            vec![
                Event::Connection(ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::History(HistoryEvent::HistoryAvailable(true)),
                Event::Channel(ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Message(MessageEvent::ChannelMessage {
                    channel: "#a".into(),
                    sender: "bob".into(),
                    text: "before".into(),
                    notice: false,
                    server_time: Some(std::time::UNIX_EPOCH),
                    msgid: Some("m1".into()),
                    account: None,
                    replayed: false,
                }),
                said("hello"),
                Event::Connection(ConnectionEvent::Disconnected("gone".into())),
            ],
            Worker::Running,
            cx,
        );
        assert_eq!(chat.state.read(cx).history_resume(NET).len(), 1);
        chat.ensure_inputs(cx);
        let drafts: Vec<_> = chat
            .state
            .read(cx)
            .conversations()
            .iter()
            .map(|conversation| cayenchat_app::Selection::Channel(conversation.id))
            .collect();
        assert_eq!(drafts.len(), 2);
        for &draft in &drafts {
            chat.draft_for(draft, cx)
                .update(cx, |input, cx| input.set_text("unsent", cx));
        }
        drafts
    });
    let selected = chat.update(cx, |chat, cx| {
        let cayenchat_app::Selection::Channel(id) = drafts[0] else {
            unreachable!()
        };
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(id));
        drafts[0]
    });
    let typed = |chat: &mut ChatWindow, cx: &mut gpui::Context<ChatWindow>| {
        assert_eq!(chat.state.read(cx).selection(), selected, "still shown");
        for &draft in &drafts {
            assert_eq!(chat.draft_for(draft, cx).read(cx).text(), "unsent");
        }
    };
    let old_history_gone = |chat: &mut ChatWindow, cx: &mut gpui::Context<ChatWindow>| {
        let config = chat.reconnect_config(NET, cx).unwrap();
        assert!(config.resume_history.is_empty());
        assert_eq!(config.history_targets_since, None);
        let conversations = chat.state.read(cx).conversations();
        assert!(conversations.iter().all(|c| c.messages.is_empty()));
    };

    // Saved, but not usable: nothing starts, nothing is dropped.
    chat.update_in(cx, |chat, window, cx| {
        let profile = &mut chat.saved.servers[0];
        profile.host = "localhost".into();
        profile.part_message = "two\nlines".into();
        chat.reconnect(NET, window, cx);
        assert!(chat.sessions[&NET].irc.is_none());
        assert_eq!(chat.state.read(cx).history_resume(NET).len(), 1);
        typed(chat, cx);
        chat.saved.servers[0].part_message.clear();
        chat.reconnect(NET, window, cx);
    });
    cx.run_until_parked();
    // The new host's password is not saved: asked for, and cancelled.
    chat.update_in(cx, |chat, window, cx| {
        assert_eq!(chat.credential_prompts.len(), 1);
        chat.cancel_credential_prompt(NET, window, cx);
        typed(chat, cx);
        old_history_gone(chat, cx);
        chat.saved.servers[0].sasl_enabled = false;
        chat.reconnect(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        assert!(chat.sessions[&NET].irc.is_some());
        typed(chat, cx);
        old_history_gone(chat, cx);
        // The connection fails, and is tried again.
        chat.handle_events(
            NET,
            vec![Event::Connection(ConnectionEvent::Disconnected(
                "refused".into(),
            ))],
            Worker::Closed,
            cx,
        );
        chat.reconnect(NET, window, cx);
        assert!(chat.state.read(cx).history_resume(NET).is_empty());
    });
}

#[gpui::test]
fn a_reconnect_uses_the_settings_saved_since(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        let last = chat.sessions.get_mut(&NET).unwrap();
        last.active_config
            .as_mut()
            .unwrap()
            .channel_keys
            .insert("#a".into(), "key".into());
        let profile = &mut chat.saved.servers[0];
        profile.nickname = "newnick".into();
        profile.username = "newuser".into();
        profile.part_message = "new part".into();
        profile.encoding = cayenchat_storage::TextEncoding::Iso2022Jp;
        let config = chat.reconnect_config(NET, cx).unwrap();
        assert_eq!(config.nickname, "newnick");
        assert_eq!(config.username, "newuser");
        assert_eq!(config.part_message, "new part");
        assert_eq!(config.encoding, "ISO-2022-JP");
        assert_eq!(config.channel_keys["#a"], "key");

        // Saved, but it cannot be sent: the last usable settings stay.
        chat.saved.servers[0].part_message = "two\nlines".into();
        let config = chat.reconnect_config(NET, cx).unwrap();
        assert_eq!(config.part_message, "new part");
        assert_eq!(config.nickname, "newnick");
    });
}

/// The other direction (#976): a session made with ECDSA, a profile changed
/// to PLAIN with a saved password. The stored password is not put into the
/// ECDSA configuration, and the reconnect does not start.
#[gpui::test]
fn a_reconnect_of_an_ecdsa_session_after_a_change_to_plain_uses_no_stored_secret(
    cx: &mut TestAppContext,
) {
    let (chat, store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        let mut session_config = config(true);
        session_config.sasl.as_mut().unwrap().mechanism =
            cayenchat_irc_core::SaslMechanism::EcdsaNist256pChallenge;
        chat.sessions.get_mut(&NET).unwrap().active_config = Some(session_config);
        let profile = &mut chat.saved.servers[0];
        profile.sasl_mechanism = cayenchat_storage::SaslMechanism::Plain;
        profile.set_sasl_password_saved(true);
        store
            .set(&profile.sasl_password_key(), &Secret::new("plain-secret"))
            .unwrap();
        chat.start_reconnect(NET, false, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty(), "no dialog either");
        let session = &chat.sessions[&NET];
        assert!(
            session.irc.is_none(),
            "nothing connects with mixed settings"
        );
        assert!(!session.lifecycle.retry_pending());
    });
}

// #723: the typed password goes only to the server saved when it is sent, and
// nothing is written to the store unless the box was checked.
#[gpui::test]
fn a_dialog_open_while_the_host_changes_connects_to_the_new_host_with_the_typed_password(
    cx: &mut TestAppContext,
) {
    for fresh in [false, true] {
        let (chat, store, cx) = open_chat(cx);
        let key = chat.read_with(cx, |chat, _| chat.saved.servers[0].sasl_password_key());
        chat.update_in(cx, |chat, window, cx| {
            if fresh {
                let missing = crate::connect_auth::Missing {
                    sasl: true,
                    ..Default::default()
                };
                chat.connect_fresh(NET, config(true), missing, window, cx)
                    .unwrap();
            } else {
                chat.start_reconnect(NET, false, cx);
            }
        });
        cx.run_until_parked();
        chat.update_in(cx, |chat, window, cx| {
            assert_eq!(chat.credential_prompts.len(), 1);
            type_password(chat, true, "typed", cx);
            chat.credential_prompts[0].sasl.as_mut().unwrap().remember = true;
            // Another name for the same silent server.
            chat.saved.servers[0].host = "localhost".into();
            chat.submit_credential_prompt(NET, window, cx);
        });
        cx.run_until_parked();
        chat.update(cx, |chat, _| {
            assert!(chat.credential_prompts.is_empty(), "fresh: {fresh}");
            assert!(chat.sessions[&NET].irc.is_some(), "fresh: {fresh}");
            assert_eq!(
                sent(chat).1.as_deref(),
                Some("typed"),
                "the password is for the saved server, fresh: {fresh}"
            );
            let used = chat.sessions[&NET].active_config.as_ref().unwrap();
            assert_eq!(used.host, "localhost", "fresh: {fresh}");
            stop(chat);
        });
        assert!(!store.contains(&key).unwrap(), "fresh: {fresh}");
    }
}

#[gpui::test]
fn a_dialog_does_not_carry_passwords_to_a_host_changed_while_it_was_open(cx: &mut TestAppContext) {
    // The server password the refused connection sent is not asked for again;
    // it goes on only while the server it was sent to is the one saved.
    let (chat, _store, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let mut old = config(true);
        old.server_password = Some("old-server-password".into());
        let missing = crate::connect_auth::Missing {
            sasl: true,
            ..Default::default()
        };
        chat.connect_fresh(NET, old, missing, window, cx).unwrap();
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        type_password(chat, true, "typed", cx);
        chat.saved.servers[0].host = "localhost".into();
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(sent(chat).0, None);
        stop(chat);
    });
}

#[gpui::test]
fn a_dialog_keeps_the_account_saved_while_it_was_open(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let missing = crate::connect_auth::Missing {
            sasl: true,
            ..Default::default()
        };
        chat.connect_fresh(NET, config(true), missing, window, cx)
            .unwrap();
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        type_password(chat, true, "typed", cx);
        chat.saved.servers[0].sasl_username = "newacct".into();
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        let used = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(used.sasl.as_ref().unwrap().username, "newacct");
        assert_eq!(chat.saved.servers[0].sasl_username, "newacct");
        stop(chat);
    });
}

// #1880: another client writes the file; this window's copy stays as it was.
#[gpui::test]
fn a_corrected_account_keeps_what_another_client_saved(cx: &mut TestAppContext) {
    type Change = fn(&mut cayenchat_storage::ServerProfile);
    let cases: [(Change, &str); 3] = [
        (|profile| profile.channels = "#theirs".into(), "other"),
        (|profile| profile.host = "b.example".into(), "acct"),
        (|profile| profile.sasl_username = "theirs".into(), "theirs"),
    ];
    let (chat, _store, cx) = open_chat(cx);
    let opened = chat.read_with(cx, |chat, _| chat.saved.clone());
    for (change, account) in cases {
        let mut theirs = opened.clone();
        change(&mut theirs.servers[0]);
        let _file = crate::settings_file::TestFile::with(&theirs);
        chat.update_in(cx, |chat, window, cx| {
            chat.saved = opened.clone();
            let missing = crate::connect_auth::Missing {
                sasl: true,
                ..Default::default()
            };
            chat.connect_fresh(NET, config(true), missing, window, cx)
                .unwrap();
        });
        cx.run_until_parked();
        chat.update_in(cx, |chat, window, cx| {
            type_account(chat, "other", cx);
            type_password(chat, true, "typed", cx);
            chat.submit_credential_prompt(NET, window, cx);
        });
        cx.run_until_parked();
        theirs.servers[0].sasl_username = account.into();
        assert_eq!(crate::settings_file::load().unwrap().unwrap(), theirs);
        chat.update(cx, |chat, _| stop(chat));
    }
}

// #1894: the file was moved away while the dialog was open.
#[gpui::test]
fn a_corrected_account_does_not_recreate_a_settings_file_that_is_gone(cx: &mut TestAppContext) {
    // With the password box checked too: its refused save writes no file.
    for remember in [false, true] {
        let (chat, store, cx) = open_chat(cx);
        let key = chat.read_with(cx, |chat, _| chat.saved.servers[0].sasl_password_key());
        chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
        cx.run_until_parked();
        // Accepts writes, but holds no file.
        let file = crate::settings_file::TestFile::gone();
        chat.update_in(cx, |chat, window, cx| {
            chat.credential_prompts[0].sasl.as_mut().unwrap().remember = remember;
            type_account(chat, "other", cx);
            type_password(chat, true, "typed", cx);
            chat.submit_credential_prompt(NET, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(crate::settings_file::load().unwrap(), None);
        assert!(!store.contains(&key).unwrap());
        chat.update(cx, |chat, cx| {
            assert!(chat.credential_prompts.is_empty());
            let session = &chat.sessions[&NET];
            assert!(session.irc.is_some(), "the attempt went ahead");
            let used = session.active_config.as_ref().unwrap();
            assert_eq!(used.sasl.as_ref().unwrap().username, "other");
            let told = chat.i18n.text(Key::SaslAccountNotSaved);
            let log = chat.state.read(cx).server_messages(NET);
            assert!(log.iter().any(|line| line.text == told), "told");
            assert!(format!("{:?}", chat.notices.all()).contains(&told));
            stop(chat);
            // A later reconnect of this run still goes on.
            chat.start_reconnect(NET, false, cx);
        });
        cx.run_until_parked();
        chat.update(cx, |chat, _| {
            let error = chat.i18n.text(Key::ReconnectSettingsChanged);
            assert!(!format!("{:?}", chat.notices.all()).contains(&error));
            stop(chat);
        });
        drop(file);
    }
}

#[gpui::test]
fn a_dialog_uses_the_nickname_saved_while_it_was_open(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let missing = crate::connect_auth::Missing {
            sasl: true,
            ..Default::default()
        };
        chat.connect_fresh(NET, config(true), missing, window, cx)
            .unwrap();
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        type_password(chat, true, "typed", cx);
        chat.saved.servers[0].nickname = "renamed".into();
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        let used = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(used.nickname, "renamed");
        stop(chat);
    });
}

#[gpui::test]
fn a_connection_started_from_the_dialog_reads_the_noted_channel_keys(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let profile = &mut chat.saved.servers[0];
        profile.keyed_channels = Some(vec!["#a".into()]);
        store
            .set(
                &cayenchat_storage::SecretKey::channel_key(&profile.id, "#a"),
                &Secret::new("key"),
            )
            .unwrap();
        let missing = crate::connect_auth::Missing {
            sasl: true,
            ..Default::default()
        };
        // The configuration the dialog opened with holds no key.
        chat.connect_fresh(NET, config(true), missing, window, cx)
            .unwrap();
    });
    cx.run_until_parked();
    // The keys are used only while the file vouches for where they go.
    let saved = chat.read_with(cx, |chat, _| chat.saved.clone());
    let _file = crate::settings_file::TestFile::with(&saved);
    chat.update_in(cx, |chat, window, cx| {
        type_password(chat, true, "typed", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        let used = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(used.channel_keys.get("#a").map(String::as_str), Some("key"));
        stop(chat);
    });
}

/// #1963: another client moved the server and saved the new one's channel key
/// while the dialog was open. The connection to the old one does not get it.
#[gpui::test]
fn a_dialog_does_not_use_the_channel_key_of_a_server_moved_while_it_was_open(
    cx: &mut TestAppContext,
) {
    let (chat, store, cx) = open_chat(cx);
    let (saved, key) = chat.update_in(cx, |chat, window, cx| {
        let profile = &mut chat.saved.servers[0];
        profile.keyed_channels = Some(vec!["#a".into()]);
        let key = cayenchat_storage::SecretKey::channel_key(&profile.id, "#a");
        store.set(&key, &Secret::new("old")).unwrap();
        let missing = crate::connect_auth::Missing {
            sasl: true,
            ..Default::default()
        };
        chat.connect_fresh(NET, config(true), missing, window, cx)
            .unwrap();
        (chat.saved.clone(), key)
    });
    cx.run_until_parked();
    let mut theirs = saved;
    theirs.servers[0].port = theirs.servers[0].port.wrapping_add(1);
    let _file = crate::settings_file::TestFile::with(&theirs);
    store.set(&key, &Secret::new("theirs")).unwrap();
    chat.update_in(cx, |chat, window, cx| {
        type_password(chat, true, "typed", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        let used = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(used.port, silent_port());
        assert!(used.channel_keys.is_empty());
        stop(chat);
    });
}

#[gpui::test]
fn a_password_typed_in_the_dialog_is_used_but_not_saved_or_kept(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    let key = chat.read_with(cx, |chat, _| chat.saved.servers[0].sasl_password_key());
    chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        // Empty is refused and the dialog stays.
        chat.submit_credential_prompt(NET, window, cx);
        assert_eq!(chat.credential_prompts.len(), 1);
        assert!(chat.credential_prompts[0].error.is_some());
        type_password(chat, true, "typed", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty());
        let session = &chat.sessions[&NET];
        assert!(session.irc.is_some(), "the attempt went ahead");
        let sasl = session
            .active_config
            .as_ref()
            .unwrap()
            .sasl
            .as_ref()
            .unwrap();
        assert_eq!(sasl.password, "", "the session keeps no password");
        stop(chat);
    });
    assert!(!store.contains(&key).unwrap(), "unchecked: not saved");
}

#[gpui::test]
fn a_checked_password_is_saved_and_then_not_asked_for_again(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    // A password is stored only for what the settings file names (#1874).
    let saved = chat.read_with(cx, |chat, _| chat.saved.clone());
    let _file = crate::settings_file::TestFile::with(&saved);
    let key = chat.read_with(cx, |chat, _| chat.saved.servers[0].sasl_password_key());
    chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        chat.credential_prompts[0].sasl.as_mut().unwrap().remember = true;
        type_password(chat, true, "typed", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(store.get(&key).unwrap().unwrap().expose(), "typed");
    chat.update(cx, |chat, cx| {
        stop(chat);
        chat.start_reconnect(NET, false, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty());
        assert!(chat.sessions[&NET].irc.is_some());
        stop(chat);
    });
}

#[gpui::test]
fn a_connection_that_needs_nothing_shows_no_dialog(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    let (sasl_key, server_key) = chat.read_with(cx, |chat, _| {
        (
            chat.saved.servers[0].sasl_password_key(),
            chat.saved.servers[0].server_password_key(),
        )
    });
    store.set(&sasl_key, &Secret::new("saved")).unwrap();
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].set_sasl_password_saved(true);
        // The server password was never used, so it is not asked for.
        assert!(!chat.sessions[&NET].server_password_used);
        chat.start_reconnect(NET, false, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty());
        assert!(chat.sessions[&NET].irc.is_some());
        stop(chat);
    });
    assert!(!store.contains(&server_key).unwrap());
}

#[gpui::test]
fn a_server_password_used_before_is_asked_for_when_it_is_not_saved(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    let sasl_key = chat.read_with(cx, |chat, _| chat.saved.servers[0].sasl_password_key());
    store.set(&sasl_key, &Secret::new("saved")).unwrap();
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].set_sasl_password_saved(true);
        chat.sessions.get_mut(&NET).unwrap().server_password_used = true;
        chat.start_reconnect(NET, false, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        let prompt = &chat.credential_prompts[0];
        assert!(prompt.server.is_some(), "the server password is missing");
        assert!(prompt.sasl.is_none(), "the saved SASL password is used");
    });
}

#[gpui::test]
fn a_464_asks_for_the_server_password_and_does_not_retry(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused(ConnectionRefusal::ServerPassword),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        assert!(!chat.sessions[&NET].lifecycle.retry_pending());
        let prompt = &chat.credential_prompts[0];
        assert!(prompt.server.is_some());
        assert!(!prompt.rejected, "none had been sent");
        assert!(prompt.sasl.is_some(), "the SASL password is missing too");
        assert_eq!(prompt.title_key(), Key::CredentialPromptServer);
        assert!(chat.notices.all().is_empty(), "the dialog is the notice");
        let log = chat.state.read(cx).server_messages(NET);
        assert!(log.iter().any(|m| m.text.contains("464")), "still logged");
    });
}

#[gpui::test]
fn clicking_remembering_keeps_the_password_field_focused(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused(ConnectionRefusal::ServerPassword),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();

    let save = cx
        .debug_bounds("credential-prompt-save-0-0")
        .expect("server password save row is drawn");
    cx.simulate_click(save.center(), gpui::Modifiers::none());
    cx.simulate_keystrokes("dummy");

    chat.update(cx, |chat, cx| {
        let prompt = &chat.credential_prompts[0];
        assert!(prompt.server.as_ref().unwrap().remember);
        assert_eq!(
            prompt.server.as_ref().unwrap().input.read(cx).text(),
            "dummy"
        );
        assert!(
            prompt
                .sasl
                .as_ref()
                .unwrap()
                .input
                .read(cx)
                .text()
                .is_empty()
        );
        assert!(
            chat.draft_for(chat.state.read(cx).selection(), cx)
                .read(cx)
                .text()
                .is_empty(),
            "password text must not enter the chat draft"
        );
    });
}

#[gpui::test]
fn a_464_after_sending_a_password_says_it_seems_wrong(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        chat.sessions.get_mut(&NET).unwrap().server_password_used = true;
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused(ConnectionRefusal::ServerPassword),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts[0].rejected);
        assert_eq!(
            chat.credential_prompts[0].title_key(),
            Key::CredentialPromptRejected
        );
        assert!(chat.credential_prompts[0].server.is_some());
        assert!(chat.notices.all().is_empty());
    });
}

#[gpui::test]
fn a_sasl_failure_asks_for_the_sasl_password_without_reading_the_store(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    let sasl_key = chat.read_with(cx, |chat, _| chat.saved.servers[0].sasl_password_key());
    store.set(&sasl_key, &Secret::new("saved")).unwrap();
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].set_sasl_password_saved(true);
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused(ConnectionRefusal::SaslFailed),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(
            !chat.sessions[&NET].lifecycle.retry_pending(),
            "no automatic retry"
        );
        let prompt = &chat.credential_prompts[0];
        assert!(prompt.sasl.is_some(), "the saved password is not reused");
        assert!(prompt.server.is_none());
        assert!(prompt.rejected);
        assert!(chat.notices.all().is_empty(), "the dialog is the notice");
    });
}

#[gpui::test]
fn another_refusal_still_raises_the_error_dialog(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused("Server requires UTF-8.".into()),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty());
        assert!(!chat.notices.all().is_empty());
    });
}

#[gpui::test]
fn a_refused_sasl_key_raises_an_error_and_no_password_dialog(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused(ConnectionRefusal::SaslKey),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty(), "no password to ask for");
        assert!(
            !chat.sessions[&NET].lifecycle.retry_pending(),
            "no automatic retry"
        );
        let notices = chat.notices.all();
        assert!(!notices.is_empty());
        let text = format!("{notices:?}");
        assert!(
            text.contains(&chat.i18n.text(Key::SaslKeyRefused)),
            "{text}"
        );
    });
}

#[test]
fn only_a_password_failure_is_answered_by_the_dialog() {
    use crate::connect_auth::Refusal;
    assert_eq!(
        Refusal::of(&ConnectionRefusal::SaslFailed, false),
        Some(Refusal::Sasl)
    );
    assert_eq!(Refusal::of(&ConnectionRefusal::SaslKey, false), None);
}

#[gpui::test]
fn a_connection_keeps_no_password_in_the_session(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let mut config = config(true);
        config.server_password = Some("server".into());
        config.sasl.as_mut().unwrap().password = "sasl".into();
        chat.apply_connection(NET, config, window, cx).unwrap();
        let session = &chat.sessions[&NET];
        let kept = session.active_config.as_ref().unwrap();
        assert!(kept.server_password.is_none());
        assert_eq!(kept.sasl.as_ref().unwrap().password, "");
        assert_eq!(kept.sasl.as_ref().unwrap().username, "acct");
        assert!(session.server_password_used, "only the fact is kept");
        stop(chat);
    });
}

#[gpui::test]
fn a_reconnect_reads_only_the_passwords_noted_as_saved(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    let (watch, store) = cx.update(|_, cx| crate::secrets::PasswordWatch::install(cx));
    let key = chat.read_with(cx, |chat, _| chat.saved.servers[0].sasl_password_key());
    store.set(&key, &Secret::new("stored")).unwrap();

    // Not noted: the store is left alone and the dialog asks.
    chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(chat.credential_prompts.len(), 1);
        chat.credential_prompts.clear();
    });
    assert_eq!(watch.touches(), 0);

    // Noted, but SASL is off: still not read.
    chat.update(cx, |chat, cx| {
        let profile = &mut chat.saved.servers[0];
        profile.set_sasl_password_saved(true);
        profile.sasl_enabled = false;
        chat.sessions.get_mut(&NET).unwrap().active_config = Some(config(false));
        chat.start_reconnect(NET, false, cx);
    });
    cx.run_until_parked();
    assert_eq!(watch.touches(), 0);
    chat.update(cx, |chat, _| stop(chat));

    // Noted and SASL on: read and used, with no dialog.
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].sasl_enabled = true;
        chat.sessions.get_mut(&NET).unwrap().active_config = Some(config(true));
        chat.start_reconnect(NET, false, cx);
    });
    cx.run_until_parked();
    assert_eq!(watch.touches(), 1);
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty());
        stop(chat);
    });
}

/// Types into the SASL account field of the first dialog.
fn type_account(chat: &mut ChatWindow, text: &str, cx: &mut gpui::Context<ChatWindow>) {
    chat.credential_prompts[0]
        .account
        .as_ref()
        .unwrap()
        .update(cx, |input, cx| input.set_text(text, cx));
}

fn sent(chat: &ChatWindow) -> (Option<String>, Option<String>) {
    let (server, sasl) = &chat.sessions[&NET].sent_secrets;
    let text = |secret: &Option<Secret>| secret.as_ref().map(|s| s.expose().to_owned());
    (text(server), text(sasl))
}

#[gpui::test]
fn a_464_asks_only_for_the_server_password_and_sends_the_typed_sasl_password_again(
    cx: &mut TestAppContext,
) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        type_password(chat, true, "typed", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(
            sent(chat),
            (None, Some("typed".into())),
            "kept while it runs"
        );
        stop(chat);
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused(ConnectionRefusal::ServerPassword),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        let prompt = first_prompt(chat);
        assert!(prompt.server.is_some(), "the refused password is asked for");
        assert!(prompt.sasl.is_none() && prompt.account.is_none());
        assert_eq!(sent(chat), (None, None), "handed to the dialog");
        type_password(chat, false, "server", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty());
        assert_eq!(
            sent(chat),
            (Some("server".into()), Some("typed".into())),
            "the SASL password went along"
        );
        stop(chat);
    });
}

#[gpui::test]
fn a_sasl_failure_asks_for_the_account_and_password_and_sends_the_server_password_again(
    cx: &mut TestAppContext,
) {
    let (chat, _store, cx) = open_chat(cx);
    let _file =
        crate::settings_file::TestFile::with(&chat.read_with(cx, |chat, _| chat.saved.clone()));
    chat.update(cx, |chat, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.server_password_used = true;
        session.sent_secrets = (Some(Secret::new("server")), Some(Secret::new("wrong")));
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused(ConnectionRefusal::SaslFailed),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        let prompt = first_prompt(chat);
        assert!(prompt.server.is_none(), "the server password is carried");
        assert!(prompt.sasl.is_some());
        assert_eq!(prompt.title_key(), Key::CredentialPromptSaslRejected);
        let account = prompt.account.as_ref().unwrap().read(cx).text();
        assert_eq!(account, "acct", "the configured account is filled in");
        // An empty account is refused.
        type_account(chat, " ", cx);
        type_password(chat, true, "right", cx);
        chat.submit_credential_prompt(NET, window, cx);
        assert_eq!(chat.credential_prompts.len(), 1);
        type_account(chat, "other", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty());
        assert_eq!(sent(chat), (Some("server".into()), Some("right".into())));
        assert_eq!(chat.saved.servers[0].sasl_username, "other");
        let kept = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(kept.sasl.as_ref().unwrap().username, "other");
        stop(chat);
    });
    let file = crate::settings_file::load().unwrap().unwrap();
    assert_eq!(
        file.servers[0].sasl_username, "other",
        "written to the profile"
    );
}

/// Both saved passwords are wrong and each is corrected without saving: the
/// next refusal of the other one must not bring the stored value back
/// (#1868).
#[gpui::test]
fn corrections_of_two_wrong_saved_passwords_survive_each_others_refusal(cx: &mut TestAppContext) {
    for sasl_first in [true, false] {
        let (chat, store, cx) = open_chat(cx);
        chat.update(cx, |chat, cx| {
            let profile = &mut chat.saved.servers[0];
            profile.set_server_password_saved(true);
            profile.set_sasl_password_saved(true);
            store
                .set(&profile.server_password_key(), &Secret::new("old-server"))
                .unwrap();
            store
                .set(&profile.sasl_password_key(), &Secret::new("old-sasl"))
                .unwrap();
            chat.start_reconnect(NET, false, cx);
        });
        cx.run_until_parked();
        chat.update(cx, |chat, _| stop(chat));

        let refuse = |sasl: bool, cx: &mut gpui::VisualTestContext| {
            let refusal = if sasl {
                ConnectionRefusal::SaslFailed
            } else {
                ConnectionRefusal::ServerPassword
            };
            chat.update(cx, |chat, cx| {
                chat.handle_events(
                    NET,
                    vec![Event::Connection(
                        cayenchat_irc_core::ConnectionEvent::Refused(refusal),
                    )],
                    Worker::Running,
                    cx,
                );
            });
            cx.run_until_parked();
        };
        let answer = |sasl: bool, text: &str, cx: &mut gpui::VisualTestContext| {
            chat.update_in(cx, |chat, window, cx| {
                type_password(chat, sasl, text, cx);
                chat.submit_credential_prompt(NET, window, cx);
            });
            cx.run_until_parked();
        };

        refuse(sasl_first, cx);
        answer(sasl_first, "first", cx);
        chat.update(cx, |chat, _| stop(chat));
        refuse(!sasl_first, cx);
        answer(!sasl_first, "second", cx);
        let (server, sasl) = if sasl_first {
            ("second", "first")
        } else {
            ("first", "second")
        };
        chat.update(cx, |chat, _| {
            assert_eq!(sent(chat), (Some(server.into()), Some(sasl.into())));
            stop(chat);
        });
    }
}

#[gpui::test]
fn sent_passwords_are_dropped_unless_a_refusal_uses_them(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    let hold = |chat: &mut ChatWindow| {
        chat.sessions.get_mut(&NET).unwrap().sent_secrets =
            (Some(Secret::new("a")), Some(Secret::new("b")));
    };
    for events in [
        vec![Event::Connection(
            cayenchat_irc_core::ConnectionEvent::Registered {
                nickname: "me".into(),
            },
        )],
        vec![Event::Connection(
            cayenchat_irc_core::ConnectionEvent::Disconnected("lost".into()),
        )],
        vec![Event::Connection(
            cayenchat_irc_core::ConnectionEvent::Refused("Server requires UTF-8.".into()),
        )],
        vec![Event::Connection(
            cayenchat_irc_core::ConnectionEvent::Closed("bye".into()),
        )],
    ] {
        chat.update(cx, |chat, cx| {
            hold(chat);
            chat.handle_events(NET, events, Worker::Running, cx);
            assert_eq!(sent(chat), (None, None));
            chat.credential_prompts.clear();
            stop(chat);
        });
        cx.run_until_parked();
    }
    chat.update(cx, |chat, _| {
        hold(chat);
        chat.sessions.get_mut(&NET).unwrap().close();
        assert_eq!(sent(chat), (None, None), "a manual disconnect");
    });
}

#[gpui::test]
fn cancelling_the_dialog_drops_the_carried_password(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.sent_secrets = (None, Some(Secret::new("typed")));
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused(ConnectionRefusal::ServerPassword),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        assert!(chat.credential_prompts[0].sasl.is_none());
        chat.cancel_credential_prompt(NET, window, cx);
        assert!(chat.credential_prompts.is_empty());
        assert_eq!(sent(chat), (None, None));
        assert!(chat.sessions[&NET].lifecycle.manual_disconnect());
    });
}

#[gpui::test]
fn a_connection_that_cannot_start_does_not_keep_the_sent_passwords(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        // An empty nickname fails the synchronous check of the connection.
        let mut bad = config(true);
        bad.nickname = String::new();
        bad.server_password = Some("server".into());
        bad.sasl.as_mut().unwrap().password = "typed".into();
        chat.start_reconnect_with(NET, bad, false, cx);
        let session = &chat.sessions[&NET];
        assert!(session.irc.is_none());
        assert!(
            session.lifecycle.retry_pending(),
            "the failure waits for a retry"
        );
        assert_eq!(sent(chat), (None, None));
    });
}

#[gpui::test]
fn stopping_a_pending_retry_drops_the_sent_passwords(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        let session = chat.sessions.get_mut(&NET).unwrap();
        session.sent_secrets = (Some(Secret::new("a")), Some(Secret::new("b")));
        session.lifecycle.schedule_retry(true);
        chat.disconnect(NET, cx);
        assert_eq!(sent(chat), (None, None));
    });
}

#[test]
fn the_profile_mechanism_reaches_the_connection_config() {
    use cayenchat_irc_core::SaslMechanism as Wire;
    use cayenchat_storage::SaslMechanism as Saved;
    let mut profile = cayenchat_storage::ServerProfile {
        sasl_enabled: true,
        sasl_username: "account".into(),
        username: "ident".into(),
        ..Default::default()
    };
    for (saved, wire) in [
        (Saved::Plain, Wire::Plain),
        (Saved::ScramSha1, Wire::ScramSha1),
        (Saved::ScramSha256, Wire::ScramSha256),
        (Saved::ScramSha512, Wire::ScramSha512),
        (Saved::EcdsaNist256pChallenge, Wire::EcdsaNist256pChallenge),
    ] {
        profile.sasl_mechanism = saved;
        let config = crate::connection_config_without_secrets(
            &profile,
            cayenchat_storage::Language::English,
        )
        .unwrap();
        assert_eq!(config.sasl.unwrap().mechanism, wire);
    }
}

/// A dialog is open for a refused connection, then another reconnect finds
/// the password in the store and registers (#722). Returns the store key of
/// the SASL password.
fn dialog_left_open_by_a_reconnect_that_registers(
    chat: &gpui::Entity<ChatWindow>,
    store: &CredentialStore,
    cx: &mut gpui::VisualTestContext,
) -> cayenchat_storage::SecretKey {
    chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
    cx.run_until_parked();
    let key = chat.update(cx, |chat, cx| {
        assert_eq!(chat.credential_prompts.len(), 1);
        // The password is saved by another path, then Reconnect uses it.
        let key = chat.saved.servers[0].sasl_password_key();
        store.set(&key, &Secret::new("stored")).unwrap();
        chat.saved.servers[0].set_sasl_password_saved(true);
        chat.start_reconnect(NET, false, cx);
        key
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        assert!(chat.sessions[&NET].irc.is_some(), "the reconnect ran");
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
    });
    key
}

#[gpui::test]
fn a_dialog_does_not_outlive_a_reconnect_that_registers(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    dialog_left_open_by_a_reconnect_that_registers(&chat, &store, cx);
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty(), "#722");
        stop(chat);
    });
}

#[gpui::test]
fn cancelling_a_leftover_dialog_does_not_stop_the_running_session(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    dialog_left_open_by_a_reconnect_that_registers(&chat, &store, cx);
    chat.update_in(cx, |chat, window, cx| {
        chat.cancel_credential_prompt(NET, window, cx)
    });
    chat.update(cx, |chat, _| {
        assert!(!chat.sessions[&NET].lifecycle.manual_disconnect(), "#722");
        stop(chat);
    });
}

#[gpui::test]
fn submitting_a_leftover_dialog_does_not_overwrite_the_store(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    let key = dialog_left_open_by_a_reconnect_that_registers(&chat, &store, cx);
    chat.update_in(cx, |chat, window, cx| {
        if chat.credential_prompts.is_empty() {
            return;
        }
        chat.credential_prompts[0].sasl.as_mut().unwrap().remember = true;
        type_password(chat, true, "old-input", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(store.get(&key).unwrap().unwrap().expose(), "stored", "#722");
    chat.update(cx, |chat, _| stop(chat));
}

// #723: a change made while the dialog was open belongs to the connection it
// starts.
#[gpui::test]
fn a_dialog_connects_with_the_settings_saved_while_it_was_open(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let missing = crate::connect_auth::Missing {
            sasl: true,
            ..Default::default()
        };
        chat.connect_fresh(NET, config(true), missing, window, cx)
            .unwrap();
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        assert_eq!(chat.credential_prompts.len(), 1);
        type_password(chat, true, "typed", cx);
        let mut settings = chat.saved.clone();
        settings.servers[0].channels = "#b".into();
        chat.saved = settings.clone();
        chat.apply_servers(settings, cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        let used = &chat.sessions[&NET].active_config.as_ref().unwrap().channels;
        assert_eq!(used, &["#b".to_owned()], "#723");
        stop(chat);
    });
}

#[gpui::test]
fn a_dialog_sends_the_channels_and_avatar_saved_after_it_opened(cx: &mut TestAppContext) {
    // A fresh connection keeps its configuration as `active_config`, which
    // shows what the dialog sent (and what reconnects start from).
    let (chat, _store, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let missing = crate::connect_auth::Missing {
            sasl: true,
            ..Default::default()
        };
        let mut old = config(true);
        old.channels = vec!["#a".into()];
        old.shared_avatar = Some("https://example.invalid/old.png".into());
        chat.connect_fresh(NET, old, missing, window, cx).unwrap();
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        assert_eq!(chat.credential_prompts.len(), 1);
        type_password(chat, true, "typed", cx);
        chat.saved.servers[0].channels = "#b".into();
        chat.saved.servers[0].ircv3.peer_avatars = false;
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        let config = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(config.channels, vec!["#b".to_owned()]);
        assert_eq!(config.shared_avatar, None);
        stop(chat);
    });
}

#[gpui::test]
fn a_dialog_keeps_the_channel_key_when_the_spelling_changes_while_it_is_open(
    cx: &mut TestAppContext,
) {
    let (chat, store, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let profile = &mut chat.saved.servers[0];
        profile.keyed_channels = Some(vec!["#a".into()]);
        store
            .set(
                &cayenchat_storage::SecretKey::channel_key(&profile.id, "#a"),
                &Secret::new("key"),
            )
            .unwrap();
        let missing = crate::connect_auth::Missing {
            sasl: true,
            ..Default::default()
        };
        let mut old = config(true);
        old.channels = vec!["#a".into()];
        old.channel_keys.insert("#a".into(), "key".into());
        chat.connect_fresh(NET, old, missing, window, cx).unwrap();
    });
    cx.run_until_parked();
    let saved = chat.read_with(cx, |chat, _| chat.saved.clone());
    let _file = crate::settings_file::TestFile::with(&saved);
    chat.update_in(cx, |chat, window, cx| {
        assert_eq!(chat.credential_prompts.len(), 1);
        type_password(chat, true, "typed", cx);
        chat.saved.servers[0].channels = "#A".into();
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        let config = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(config.channels, vec!["#A".to_owned()]);
        assert_eq!(
            config.channel_keys.get("#A").map(String::as_str),
            Some("key")
        );
        assert_eq!(config.channel_keys.len(), 1);
        stop(chat);
    });
}

#[gpui::test]
fn a_dialog_left_open_does_not_outlive_a_reconnect_by_another_path(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    let key = chat.read_with(cx, |chat, _| chat.saved.servers[0].sasl_password_key());
    chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
    cx.run_until_parked();
    chat.update(cx, |chat, _| assert_eq!(chat.credential_prompts.len(), 1));
    // The password reaches the store while the dialog is open.
    store.set(&key, &Secret::new("saved")).unwrap();
    chat.update(cx, |chat, cx| {
        chat.saved.servers[0].set_sasl_password_saved(true);
        chat.start_reconnect(NET, false, cx);
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        assert!(chat.credential_prompts.is_empty(), "the dialog is gone");
        assert!(chat.sessions[&NET].irc.is_some());
        // What a stale dialog's buttons would have done is nothing.
        chat.cancel_credential_prompt(NET, window, cx);
        assert!(!chat.sessions[&NET].lifecycle.manual_disconnect());
        stop(chat);
    });
    assert_eq!(store.get(&key).unwrap().unwrap().expose(), "saved");
}

/// #1912: another client sharing the settings file and the store may save
/// the password again before this one quits, so finding it gone corrects
/// this window's copy only and leaves nothing to write later.
#[gpui::test]
fn a_password_found_gone_is_not_written_to_the_settings_file(cx: &mut TestAppContext) {
    for reconnect in [true, false] {
        let (chat, store, cx) = open_chat(cx);
        let mut noted = chat.read_with(cx, |chat, _| chat.saved.clone());
        noted.servers[0].set_sasl_password_saved(true);
        let _file = crate::settings_file::TestFile::with(&noted);
        let before = crate::settings_file::load().unwrap().unwrap();
        // Noted as saved, but the store holds nothing.
        let key = noted.servers[0].sasl_password_key();
        assert!(store.get(&key).unwrap().is_none());
        chat.update_in(cx, |chat, window, cx| {
            chat.saved = noted.clone();
            if reconnect {
                chat.start_reconnect(NET, false, cx);
            } else {
                // The first connection of the run.
                chat.sessions.get_mut(&NET).unwrap().active_config = None;
                chat.connect_saved(NET, window, cx);
            }
        });
        cx.run_until_parked();
        chat.update(cx, |chat, _| {
            assert!(!chat.saved.servers[0].sasl_secret_saved(), "corrected here");
            assert!(chat.pending_notes.is_empty());
            stop(chat);
        });
        assert_eq!(crate::settings_file::load().unwrap().unwrap(), before);
    }
}

/// Another client deletes the password while this one asks for it: saving
/// it here notes it in the file again.
#[gpui::test]
fn a_password_saved_after_it_was_found_gone_is_noted_again(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    let mut noted = chat.read_with(cx, |chat, _| chat.saved.clone());
    noted.servers[0].set_sasl_password_saved(true);
    let _file = crate::settings_file::TestFile::with(&noted);
    chat.update(cx, |chat, cx| {
        chat.saved = noted.clone();
        chat.start_reconnect(NET, false, cx);
    });
    cx.run_until_parked();
    let mut deleted = noted;
    deleted.servers[0].set_sasl_password_saved(false);
    crate::settings_file::save(&deleted).unwrap();
    chat.update_in(cx, |chat, window, cx| {
        chat.credential_prompts[0].sasl.as_mut().unwrap().remember = true;
        type_password(chat, true, "typed", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    let on_file = crate::settings_file::load().unwrap().unwrap();
    assert!(on_file.servers[0].sasl_secret_saved());
    chat.update(cx, |chat, _| stop(chat));
}

#[gpui::test]
fn a_password_saved_in_the_dialog_is_noted_in_the_file_for_the_next_start(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    let _file =
        crate::settings_file::TestFile::with(&chat.read_with(cx, |chat, _| chat.saved.clone()));
    chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        chat.credential_prompts[0].sasl.as_mut().unwrap().remember = true;
        type_password(chat, true, "typed", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    let on_file = crate::settings_file::load().unwrap().unwrap();
    assert!(on_file.servers[0].sasl_secret_saved());
    chat.update(cx, |chat, _| {
        assert!(chat.pending_notes.is_empty());
        stop(chat);
    });
}

#[gpui::test]
fn a_dialog_that_cannot_carry_the_sasl_password_to_a_changed_host_stays_open(
    cx: &mut TestAppContext,
) {
    let (chat, _store, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        type_password(chat, true, "typed", cx);
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        stop(chat);
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused(ConnectionRefusal::ServerPassword),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        type_password(chat, false, "server", cx);
        chat.saved.servers[0].host = "127.0.0.2".into();
        chat.submit_credential_prompt(NET, window, cx);
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(chat.credential_prompts.len(), 1, "still open");
        assert!(chat.credential_prompts[0].error.is_some());
        assert!(chat.sessions[&NET].irc.is_none());
    });
}

/// A store whose read waits for the test and then panics, as a faulty
/// backend would; the store thread of a real run catches it.
struct PanickingRead {
    inner: cayenchat_storage::credentials::MemoryBackend,
    gate: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    holding: std::sync::atomic::AtomicBool,
}

impl cayenchat_storage::credentials::CredentialBackend for PanickingRead {
    fn kind(&self) -> cayenchat_storage::CredentialBackendKind {
        self.inner.kind()
    }

    fn is_memory(&self) -> bool {
        true
    }

    fn get(
        &self,
        _key: &cayenchat_storage::SecretKey,
    ) -> Result<Option<Secret>, cayenchat_storage::CredentialError> {
        use std::sync::atomic::Ordering::SeqCst;
        self.holding.store(true, SeqCst);
        let released = self
            .gate
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(20));
        self.holding.store(false, SeqCst);
        released.expect("the test lets the read go");
        panic!("the backend failed");
    }

    fn set(
        &self,
        key: &cayenchat_storage::SecretKey,
        value: &Secret,
    ) -> Result<(), cayenchat_storage::CredentialError> {
        self.inner.set(key, value)
    }

    fn delete(
        &self,
        key: &cayenchat_storage::SecretKey,
    ) -> Result<(), cayenchat_storage::CredentialError> {
        self.inner.delete(key)
    }
}

#[gpui::test]
fn a_reconnect_whose_credential_read_fails_tells_only_its_own_current_attempt(
    cx: &mut TestAppContext,
) {
    use std::sync::atomic::Ordering::SeqCst;
    let (chat, _store, cx) = open_chat(cx);
    let (release, gate) = std::sync::mpsc::channel();
    let backend = std::sync::Arc::new(PanickingRead {
        inner: cayenchat_storage::credentials::MemoryBackend::new(
            cayenchat_storage::CredentialBackendKind::System,
        ),
        gate: std::sync::Mutex::new(gate),
        holding: Default::default(),
    });
    cx.update(|_, cx| {
        cx.set_global(crate::secrets::Worker::start(
            CredentialStore::with_backend(backend.clone()),
        ));
    });
    cx.executor().allow_parking();
    chat.update(cx, |chat, _| {
        chat.saved.servers[0].set_sasl_password_saved(true);
    });
    let lines = |chat: &gpui::Entity<ChatWindow>, network, cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            chat.state.read(cx).server_messages(network).len()
        })
    };
    let other = NetworkId(2);
    let finish = |cx: &mut gpui::VisualTestContext| {
        // The read has panicked and the store thread has gone on.
        cx.update(|_, cx| crate::secrets::flush(cx, std::time::Duration::from_secs(10)));
        cx.run_until_parked();
    };
    let start = |chat: &gpui::Entity<ChatWindow>, cx: &mut gpui::VisualTestContext| {
        chat.update(cx, |chat, cx| chat.start_reconnect(NET, false, cx));
        let started = std::time::Instant::now();
        while !backend.holding.load(SeqCst) {
            assert!(started.elapsed().as_secs() < 20, "the read started");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };

    // A newer attempt (or Disconnect or Connect) made this one stale.
    let before = lines(&chat, NET, cx);
    start(&chat, cx);
    chat.update(cx, |chat, _| {
        chat.sessions.get_mut(&NET).unwrap().lifecycle.new_attempt();
    });
    release.send(()).unwrap();
    finish(cx);
    assert_eq!(
        lines(&chat, NET, cx),
        before,
        "a stale attempt hears nothing"
    );

    // The user ended the connection meanwhile.
    start(&chat, cx);
    chat.update(cx, |chat, _| {
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .lifecycle
            .closed_by_us();
    });
    release.send(()).unwrap();
    finish(cx);
    assert_eq!(
        lines(&chat, NET, cx),
        before,
        "a manual disconnect stays quiet"
    );
    chat.update(cx, |chat, _| {
        chat.sessions
            .get_mut(&NET)
            .unwrap()
            .lifecycle
            .reconnect_requested();
    });

    // The current attempt gets the error, on its own network, once, and
    // nothing waits for a retry.
    let other_before = lines(&chat, other, cx);
    start(&chat, cx);
    release.send(()).unwrap();
    finish(cx);
    chat.read_with(cx, |chat, cx| {
        let messages = chat.state.read(cx).server_messages(NET);
        assert_eq!(messages.len(), before + 1);
        assert!(!messages[before].text.is_empty());
        assert!(!chat.sessions[&NET].lifecycle.retry_pending());
        assert!(chat.sessions[&NET].irc.is_none());
    });
    assert_eq!(lines(&chat, other, cx), other_before);
}

/// The dialog is drawn over the log: a click on one of its fields must not
/// reach the line behind, which would take the focus and leave the password
/// to be typed unmasked elsewhere (#1944).
#[gpui::test]
fn clicking_a_password_field_does_not_reach_the_log_behind(cx: &mut TestAppContext) {
    let (chat, _store, cx) = open_chat(cx);
    let source = cayenchat_app::Selection::Server(NET);
    chat.update(cx, |chat, cx| {
        chat.state.update(cx, |state, _| {
            for _ in 0..100 {
                state.append_server_message(NET, "a long line ".repeat(30));
            }
            state.dispatch(cayenchat_app::Command::SelectServer(NET));
        });
        chat.handle_events(
            NET,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Refused(ConnectionRefusal::ServerPassword),
            )],
            Worker::Running,
            cx,
        );
    });
    cx.run_until_parked();

    // The SASL field is just above its save box.
    let save = cx
        .debug_bounds("credential-prompt-save-0-1")
        .expect("SASL save row is drawn");
    let field = gpui::point(save.center().x, save.top() - gpui::px(12.));
    cx.simulate_click(field, gpui::Modifiers::none());
    cx.simulate_keystrokes("d u m m y");

    chat.update(cx, |chat, cx| {
        let sasl = chat.credential_prompts[0].sasl.as_ref().unwrap();
        assert_eq!(sasl.input.read(cx).text(), "dummy");
        assert_eq!(chat.draft_for(source, cx).read(cx).text(), "");
        stop(chat);
    });
}

/// What a session shows its server as.
fn server_name(chat: &ChatWindow, cx: &gpui::App) -> String {
    let state = chat.state.read(cx);
    let network = state.networks().iter().find(|network| network.id == NET);
    network.unwrap().name.clone()
}

/// #1961: another client moved the server and saved the new one's password,
/// while this window still holds the old destination. The user's Connect,
/// for the first connection of the run or after one, sends it nowhere, however
/// often it is tried, until the file's settings are applied here.
#[gpui::test]
fn a_connect_does_not_send_a_secret_the_file_no_longer_sends_there(cx: &mut TestAppContext) {
    type Change = fn(&mut cayenchat_storage::Settings) -> bool;
    // Each returns whether the connection may start.
    let changes: [Change; 4] = [
        |file| {
            file.servers[0].channels = "#theirs".into();
            true
        },
        |file| {
            file.servers[0].port = other_silent_port();
            false
        },
        |file| {
            file.servers[0].sasl_username = "theirs".into();
            false
        },
        |file| {
            file.servers.clear();
            false
        },
    ];
    let (chat, store, cx) = open_chat(cx);
    let mut opened = chat.read_with(cx, |chat, _| chat.saved.clone());
    opened.servers[0].set_sasl_password_saved(true);
    store
        .set(
            &opened.servers[0].sasl_password_key(),
            &Secret::new("theirs"),
        )
        .unwrap();
    for (case, change) in changes.into_iter().enumerate() {
        for connected_before in [false, true] {
            let mut theirs = opened.clone();
            let allowed = change(&mut theirs);
            let _file = crate::settings_file::TestFile::with(&theirs);
            // From the chat window, as its button is, although the settings
            // window an earlier refusal opened is still there.
            cx.update(|window, cx| {
                chat.update(cx, |chat, cx| {
                    chat.saved = opened.clone();
                    chat.sessions.get_mut(&NET).unwrap().active_config =
                        connected_before.then(|| config(true));
                    chat.reconnect(NET, window, cx);
                })
            });
            cx.run_until_parked();
            chat.update(cx, |chat, cx| {
                let error = chat.i18n.text(Key::StoredSecretsUnconfirmed);
                let told = chat
                    .state
                    .read(cx)
                    .server_messages(NET)
                    .iter()
                    .any(|line| line.text == error);
                let started = chat.sessions[&NET].irc.is_some();
                assert_eq!(started, allowed, "case {case}, {connected_before}");
                assert!(chat.credential_prompts.is_empty());
                // The first connect reports through the notice alone.
                if connected_before {
                    assert_eq!(told, !allowed, "case {case}");
                }
                stop(chat);
                chat.state.update(cx, |state, _| {
                    state.clear_network_logs(NET);
                });
            });
            if allowed {
                continue;
            }
            // Trying again is refused again: nothing was taken from the file.
            cx.update(|window, cx| chat.update(cx, |chat, cx| chat.reconnect(NET, window, cx)));
            cx.run_until_parked();
            chat.update(cx, |chat, _| {
                assert!(chat.sessions[&NET].irc.is_none(), "case {case}");
                assert_eq!(chat.saved.servers, opened.servers, "case {case}");
            });
            // A removed server leaves with the settings, and cannot be tried.
            let Some(wanted) = theirs.servers.first().cloned() else {
                continue;
            };
            cx.update(|window, cx| {
                chat.update(cx, |chat, cx| {
                    chat.follow_written_settings(theirs.clone(), window, cx);
                    chat.reconnect(NET, window, cx);
                })
            });
            cx.run_until_parked();
            chat.update(cx, |chat, cx| {
                let session = &chat.sessions[&NET];
                assert!(session.irc.is_some(), "case {case}");
                let used = session.active_config.as_ref().unwrap();
                assert_eq!((&used.host, used.port), (&wanted.host, wanted.port));
                assert_eq!(used.sasl.as_ref().unwrap().username, wanted.sasl_username);
                assert_eq!(server_name(chat, cx), wanted.host);
                stop(chat);
            });
        }
    }
}

/// #1961: the store may still hold a password the file does not note for the
/// moved server (another program moved it by hand). Once the file's settings
/// are applied, Connect asks for one under the new host's name and sends the
/// held one nowhere.
#[gpui::test]
fn a_moved_server_is_not_sent_a_password_the_file_does_not_note(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    let mut opened = chat.read_with(cx, |chat, _| chat.saved.clone());
    opened.servers[0].set_server_password_saved(true);
    opened.servers[0].set_sasl_password_saved(true);
    for key in [
        opened.servers[0].server_password_key(),
        opened.servers[0].sasl_password_key(),
    ] {
        store.set(&key, &Secret::new("old")).unwrap();
    }
    for connected_before in [false, true] {
        let mut theirs = opened.clone();
        theirs.servers[0].host = "localhost".into();
        theirs.servers[0].set_server_password_saved(false);
        theirs.servers[0].set_sasl_password_saved(false);
        let _file = crate::settings_file::TestFile::with(&theirs);
        cx.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                chat.follow_written_settings(opened.clone(), window, cx);
                chat.sessions.get_mut(&NET).unwrap().active_config =
                    connected_before.then(|| config(true));
                chat.reconnect(NET, window, cx);
            })
        });
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            assert!(chat.sessions[&NET].irc.is_none(), "{connected_before}");
            assert!(chat.credential_prompts.is_empty());
            assert_eq!(server_name(chat, cx), "127.0.0.1");
        });
        cx.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                chat.follow_written_settings(theirs.clone(), window, cx);
                chat.reconnect(NET, window, cx);
            })
        });
        cx.run_until_parked();
        chat.update(cx, |chat, cx| {
            let session = &chat.sessions[&NET];
            assert!(session.irc.is_none(), "{connected_before}");
            assert!(session.sent_secrets.0.is_none() && session.sent_secrets.1.is_none());
            let prompt = &chat.credential_prompts[0];
            assert!(prompt.sasl.is_some(), "{connected_before}");
            assert_eq!(server_name(chat, cx), "localhost");
            chat.credential_prompts.clear();
            stop(chat);
        });
    }
}

/// #1961: nothing noted for the old destination follows to the moved one, in
/// particular not a key saved before the first scan or a note still pending.
#[gpui::test]
fn a_moved_server_is_not_sent_the_old_channel_key(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    let mut opened = chat.read_with(cx, |chat, _| chat.saved.clone());
    opened.servers[0].channels = "#demo".into();
    opened.servers[0].keyed_channels = None;
    opened.servers[0].early_keyed_channels = vec!["#demo".into()];
    // No password to ask for: the connection starts with what is read.
    opened.servers[0].sasl_enabled = false;
    let id = opened.servers[0].id.clone();
    store
        .set(
            &cayenchat_storage::SecretKey::channel_key(&id, "#demo"),
            &Secret::new("old"),
        )
        .unwrap();
    let mut theirs = opened.clone();
    theirs.servers[0].host = "localhost".into();
    theirs.servers[0].keyed_channels = Some(Vec::new());
    theirs.servers[0].early_keyed_channels.clear();
    let _file = crate::settings_file::TestFile::with(&theirs);
    cx.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            // A scan of the old destination found a key and is not written.
            chat.saved = opened.clone();
            chat.saved.servers[0].early_keyed_channels.clear();
            chat.update_profile_note(&id, |profile| {
                profile.finish_channel_key_scan(["#demo".to_owned()]);
                true
            });
            chat.saved = opened.clone();
            chat.reconnect(NET, window, cx);
        })
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| assert!(chat.sessions[&NET].irc.is_none()));
    cx.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.follow_written_settings(theirs.clone(), window, cx);
            chat.reconnect(NET, window, cx);
        })
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        let used = chat.sessions[&NET].active_config.as_ref().unwrap();
        assert_eq!(used.host, "localhost");
        assert!(used.channel_keys.is_empty());
        let mut written = theirs.clone();
        chat.overlay_pending_notes(&mut written);
        assert!(written.servers[0].channels_to_read_keys_for().is_empty());
        stop(chat);
    });
}

/// #1961: the file is asked about the profile the store was read for, not the
/// one in use when the read ends: the last channel with a saved key can leave
/// the list meanwhile, and the read may hold the moved server's key.
#[gpui::test]
fn a_reconnect_whose_channels_changed_during_the_read_does_not_join_with_a_moved_key(
    cx: &mut TestAppContext,
) {
    let (chat, store, cx) = open_chat(cx);
    let mut opened = chat.read_with(cx, |chat, _| chat.saved.clone());
    opened.servers[0].channels = "#demo".into();
    opened.servers[0].keyed_channels = Some(vec!["#demo".into()]);
    opened.servers[0].sasl_enabled = false;
    let id = opened.servers[0].id.clone();
    store
        .set(
            &cayenchat_storage::SecretKey::channel_key(&id, "#demo"),
            &Secret::new("theirs"),
        )
        .unwrap();
    let mut theirs = opened.clone();
    theirs.servers[0].port = other_silent_port();
    let _file = crate::settings_file::TestFile::with(&theirs);
    let mut dropped = opened.clone();
    dropped.servers[0].channels = String::new();
    cx.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.saved = opened;
            chat.sessions.get_mut(&NET).unwrap().active_config = Some(config(false));
            chat.reconnect(NET, window, cx);
            // Applied while the store is being read.
            chat.follow_written_settings(dropped, window, cx);
        })
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        let started = chat.sessions[&NET].irc.is_some();
        stop(chat);
        assert!(!started);
        let error = chat.i18n.text(Key::StoredSecretsUnconfirmed);
        let lines = chat.state.read(cx).server_messages(NET);
        assert!(lines.iter().any(|line| line.text == error));
        assert_eq!(chat.notices.all().len(), 1);
    });
}

/// A Reconnect the user asked for says why it did not start even right after
/// the same notice was closed; an automatic retry does not repeat it.
#[gpui::test]
fn a_refused_reconnect_by_hand_is_told_again(cx: &mut TestAppContext) {
    let (chat, store, cx) = open_chat(cx);
    chat.update(cx, |chat, _| {
        chat.saved.servers[0].set_sasl_password_saved(true);
        let key = chat.saved.servers[0].sasl_password_key();
        store.set(&key, &Secret::new("old")).unwrap();
    });
    let _file = crate::settings_file::TestFile::gone();
    let close = chat.read_with(cx, |chat, _| chat.i18n.text(Key::UploadFailedClose));
    for (by_hand, notices) in [(true, 1), (true, 1), (false, 0)] {
        cx.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                if by_hand {
                    chat.reconnect(NET, window, cx);
                } else {
                    chat.start_reconnect(NET, false, cx);
                }
            })
        });
        cx.run_until_parked();
        assert_eq!(
            chat.read_with(cx, |chat, _| chat.notices.all().len()),
            notices
        );
        if notices > 0 {
            cx.simulate_prompt_answer(&close);
            cx.run_until_parked();
            assert_eq!(chat.read_with(cx, |chat, _| chat.notices.all().len()), 0);
        }
    }
}
