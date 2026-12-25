// SPDX-License-Identifier: GPL-3.0-only
//! When the credential store is first read: not before the window is drawn,
//! and for a server that does not connect at startup, only when the user
//! connects it (#648).
use super::ChatWindow;
use super::support::silent_port;
use crate::localization::Key;
use crate::settings_file::TestFile;
use cayenchat_app::ConnectionStatus;
use cayenchat_model::NetworkId;
use cayenchat_storage::{Secret, Settings};
use gpui::TestAppContext;

const NET: NetworkId = NetworkId(1);

/// One server whose password and SASL password are saved and noted, aimed at
/// a port that never answers.
fn settings(connect_on_startup: bool) -> Settings {
    let mut settings = crate::settings_with_channels("#a");
    let profile = &mut settings.servers[0];
    profile.host = "127.0.0.1".into();
    profile.port = silent_port();
    profile.use_tls = true;
    profile.nickname = "me".into();
    profile.username = "me".into();
    profile.sasl_enabled = true;
    profile.sasl_username = "acct".into();
    profile.connect_on_startup = connect_on_startup;
    profile.set_server_password_saved(true);
    profile.set_sasl_password_saved(true);
    profile.note_channel_key("#a", true);
    settings
}

fn open_chat(
    cx: &mut TestAppContext,
    settings: Settings,
) -> (
    gpui::Entity<ChatWindow>,
    std::sync::Arc<crate::secrets::PasswordWatch>,
    &mut gpui::VisualTestContext,
) {
    let watch = cx.update(|cx| {
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
        let (watch, store) = crate::secrets::PasswordWatch::install(cx);
        let profile = &settings.servers[0];
        store
            .set(&profile.server_password_key(), &Secret::new("server"))
            .unwrap();
        store
            .set(&profile.sasl_password_key(), &Secret::new("sasl"))
            .unwrap();
        watch
    });
    // A connect by hand uses what it read only while the file vouches for
    // where it goes (#1961). The file is the test thread's own.
    std::mem::forget(crate::settings_file::TestFile::with(&settings));
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    (chat, watch, cx)
}

fn stop(chat: &mut ChatWindow) {
    if let Some(connection) = chat.sessions.get_mut(&NET).and_then(|s| s.irc.take()) {
        let _ = connection.disconnect();
        connection.wait_closed(std::time::Duration::from_secs(5));
    }
}

fn log_has(state: &cayenchat_app::AppState, text: &str) -> bool {
    state
        .server_messages(NET)
        .iter()
        .any(|message| message.text == text)
}

#[gpui::test]
fn without_a_startup_server_the_store_is_not_read(cx: &mut TestAppContext) {
    let (chat, watch, cx) = open_chat(cx, settings(false));
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| assert!(chat.startup_connections.is_empty()));
    assert_eq!(watch.touches() + watch.key_touches(), 0);

    // The first read is the Connect of the user.
    chat.update_in(cx, |chat, window, cx| chat.reconnect(NET, window, cx));
    cx.run_until_parked();
    cx.run_until_parked();
    assert_eq!(watch.touches(), 2, "the server and the SASL password");
    assert!(watch.key_touches() > 0);
    chat.update(cx, |chat, _| stop(chat));
}

#[gpui::test]
fn a_startup_server_is_read_after_the_window_is_drawn(cx: &mut TestAppContext) {
    let original = settings(true);
    let _file = TestFile::with(&original);
    let (chat, watch, cx) = open_chat(cx, original);
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.startup_connections, [NET], "waiting for the start");
    });
    assert_eq!(watch.touches() + watch.key_touches(), 0, "not in new");

    chat.update_in(cx, |chat, window, cx| {
        chat.connect_at_startup(window, cx);
        let connecting = chat.i18n.text(Key::EventConnecting);
        assert!(
            log_has(chat.state.read(cx), &connecting),
            "the log says it is starting"
        );
    });
    chat.read_with(cx, |chat, cx| {
        // Visible although a channel may be selected: status line and tree.
        assert_eq!(
            chat.state.read(cx).status(NET),
            Some(&ConnectionStatus::Connecting)
        );
        assert!(chat.sessions[&NET].starting);
    });
    // The test platform draws no frames, and nothing else reads: not even
    // after a long wait.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(10));
    cx.run_until_parked();
    assert_eq!(watch.touches() + watch.key_touches(), 0, "before a frame");

    // What the frame after the first one runs.
    chat.update_in(cx, |chat, window, cx| {
        chat.connect_startup_servers(window, cx)
    });
    cx.run_until_parked();
    assert_eq!(watch.touches(), 2, "the server and the SASL password");
    assert!(watch.key_touches() > 0);
    chat.update(cx, |chat, _| {
        assert!(chat.credential_prompts.is_empty(), "nothing was missing");
        stop(chat);
    });
}

#[gpui::test]
fn a_server_connected_by_hand_before_the_start_is_left_alone(cx: &mut TestAppContext) {
    let (chat, watch, cx) = open_chat(cx, settings(true));
    chat.update_in(cx, |chat, window, cx| {
        chat.connect_at_startup(window, cx);
        chat.reconnect(NET, window, cx);
    });
    cx.run_until_parked();
    let by_hand = watch.touches();
    assert_eq!(by_hand, 2);
    chat.update_in(cx, |chat, window, cx| {
        chat.connect_startup_servers(window, cx)
    });
    cx.run_until_parked();
    assert_eq!(watch.touches(), by_hand, "not read a second time");
    chat.update(cx, |chat, _| stop(chat));
}

#[gpui::test]
fn an_unreadable_store_asks_and_cancelling_ends_the_start(cx: &mut TestAppContext) {
    let original = settings(true);
    let _file = TestFile::with(&original);
    let (chat, watch, cx) = open_chat(cx, original);
    watch.refuse_reads();
    chat.update_in(cx, |chat, window, cx| {
        chat.connect_at_startup(window, cx);
        chat.connect_startup_servers(window, cx);
    });
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.credential_prompts.len(), 1, "asked, not an error");
        assert!(chat.settings_window.is_none());
        assert!(chat.sessions[&NET].irc.is_none(), "not connected yet");
        let profile = &chat.saved.profile(&chat.sessions[&NET].profile_id).unwrap();
        assert!(profile.sasl_password_saved(), "the note is left alone");
    });
    chat.update_in(cx, |chat, window, cx| {
        chat.cancel_credential_prompt(NET, window, cx)
    });
    chat.read_with(cx, |chat, cx| {
        assert!(matches!(
            chat.state.read(cx).status(NET),
            Some(ConnectionStatus::Disconnected(_))
        ));
        assert!(chat.sessions[&NET].irc.is_none());
    });
}

/// A store that answers a read only when the test lets it, like a system
/// store waiting for the user to allow it (#640).
struct GatedBackend {
    inner: cayenchat_storage::credentials::MemoryBackend,
    gate: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    reads: std::sync::atomic::AtomicUsize,
    /// Writes and deletes wait for the test too, as a read does.
    gate_writes: std::sync::atomic::AtomicBool,
    /// Writes and deletes fail, as when the user refuses the system store.
    fail_writes: std::sync::atomic::AtomicBool,
}

impl GatedBackend {
    /// Installs a gated store with the store thread of a real run (not the
    /// immediate one of tests); `release` lets one read go.
    fn install(
        cx: &mut gpui::App,
    ) -> (
        std::sync::mpsc::Sender<()>,
        std::sync::Arc<Self>,
        cayenchat_storage::CredentialStore,
    ) {
        let (release, gate) = std::sync::mpsc::channel();
        let backend = std::sync::Arc::new(Self {
            inner: cayenchat_storage::credentials::MemoryBackend::new(
                cayenchat_storage::CredentialBackendKind::System,
            ),
            gate: std::sync::Mutex::new(gate),
            reads: Default::default(),
            gate_writes: Default::default(),
            fail_writes: Default::default(),
        });
        let store = cayenchat_storage::CredentialStore::with_backend(backend.clone());
        cx.set_global(crate::secrets::Credentials(store.clone()));
        cx.set_global(crate::secrets::Worker::start(store.clone()));
        (release, backend, store)
    }
}

impl GatedBackend {
    /// A call on the UI thread would wait here and fail the test.
    fn wait_for_test(&self) {
        self.gate
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the test lets the call go");
    }

    fn before_write(&self) -> Result<(), cayenchat_storage::CredentialError> {
        use std::sync::atomic::Ordering::SeqCst;
        if self.gate_writes.load(SeqCst) {
            self.wait_for_test();
        }
        if self.fail_writes.load(SeqCst) {
            return Err(cayenchat_storage::CredentialError::Access("refused".into()));
        }
        Ok(())
    }
}

impl cayenchat_storage::credentials::CredentialBackend for GatedBackend {
    fn kind(&self) -> cayenchat_storage::CredentialBackendKind {
        self.inner.kind()
    }

    fn is_memory(&self) -> bool {
        true
    }

    fn get(
        &self,
        key: &cayenchat_storage::SecretKey,
    ) -> Result<Option<Secret>, cayenchat_storage::CredentialError> {
        self.wait_for_test();
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.get(key)
    }

    fn set(
        &self,
        key: &cayenchat_storage::SecretKey,
        value: &Secret,
    ) -> Result<(), cayenchat_storage::CredentialError> {
        self.before_write()?;
        self.inner.set(key, value)
    }

    fn delete(
        &self,
        key: &cayenchat_storage::SecretKey,
    ) -> Result<(), cayenchat_storage::CredentialError> {
        self.before_write()?;
        self.inner.delete(key)
    }
}

fn set_theme(cx: &mut gpui::App) {
    cx.set_global(crate::theme::Theme::new(
        cayenchat_storage::ThemeMode::Light,
        gpui::WindowAppearance::Light,
        &cayenchat_storage::Appearance::default(),
    ));
}

#[gpui::test]
fn a_slow_store_does_not_stop_the_window(cx: &mut TestAppContext) {
    let release = cx.update(|cx| {
        set_theme(cx);
        GatedBackend::install(cx).0
    });
    // One value for both: the settings window opened below applies what the
    // file holds, and another server id would replace the session.
    let opened = settings(false);
    let _file = crate::settings_file::TestFile::with(&opened);
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(opened, None, window, cx));
    cx.executor().allow_parking();

    // Connect reads two passwords and a channel key, and the store waits
    // for the user. The
    // call returns, and the window goes on: menus, tabs and windows work.
    chat.update_in(cx, |chat, window, cx| chat.reconnect(NET, window, cx));
    chat.update_in(cx, |chat, window, cx| {
        assert!(chat.sessions[&NET].reading_saved);
        assert!(chat.credential_prompts.is_empty(), "nothing decided yet");
        chat.open_settings_for(None, window, cx);
    });
    chat.read_with(cx, |chat, _| {
        assert!(chat.settings_window.is_some(), "a window opens meanwhile");
        assert!(chat.sessions[&NET].irc.is_none(), "not connected yet");
    });

    // The user allows it: the connection goes on by itself.
    for _ in 0..3 {
        release.send(()).unwrap();
    }
    let started = std::time::Instant::now();
    while chat.read_with(cx, |chat, _| chat.sessions[&NET].reading_saved) {
        assert!(started.elapsed().as_secs() < 20, "the read finished");
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
    chat.update(cx, |chat, _| stop(chat));
}

/// What was read waits in the queue while the profile is edited (another
/// authentication mechanism, say): it does not fit the profile any more, so
/// it is read again instead of being applied to it.
#[gpui::test]
fn a_read_for_a_changed_profile_is_read_again(cx: &mut TestAppContext) {
    let (release, backend) = cx.update(|cx| {
        set_theme(cx);
        let (release, backend, _) = GatedBackend::install(cx);
        (release, backend)
    });
    let (chat, cx) = cx
        .add_window_view(|window, cx| ChatWindow::with_settings(settings(false), None, window, cx));
    cx.executor().allow_parking();
    let reads = || backend.reads.load(std::sync::atomic::Ordering::SeqCst);

    chat.update_in(cx, |chat, window, cx| chat.reconnect(NET, window, cx));
    chat.update(cx, |chat, _| {
        let id = chat.sessions[&NET].profile_id.clone();
        chat.saved.profile_mut(&id).unwrap().nickname = "other".into();
    });
    for _ in 0..3 {
        release.send(()).unwrap();
    }
    let wait = |until: &dyn Fn() -> bool| {
        let started = std::time::Instant::now();
        while !until() {
            assert!(started.elapsed().as_secs() < 20, "the reads finished");
            std::thread::sleep(std::time::Duration::from_millis(10));
            cx.run_until_parked();
        }
    };
    wait(&|| reads() == 3);
    cx.run_until_parked();
    // The first result was dropped, and the next read waits for its gate.
    chat.read_with(cx, |chat, _| {
        assert!(chat.sessions[&NET].reading_saved, "read again");
        assert!(chat.sessions[&NET].irc.is_none());
    });
    for _ in 0..3 {
        release.send(()).unwrap();
    }
    wait(&|| !chat.read_with(cx, |chat, _| chat.sessions[&NET].reading_saved));
    assert_eq!(reads(), 6);
    chat.update(cx, |chat, _| stop(chat));
}

/// A change of the store is whole: what is queued while the secrets move
/// lands in the new store, not in the old one whose copies are deleted.
#[gpui::test]
fn a_write_queued_during_a_move_lands_in_the_new_store(cx: &mut TestAppContext) {
    use cayenchat_storage::CredentialStore;
    use cayenchat_storage::credentials::MemoryBackend;
    let key = settings(false).servers[0].server_password_key();
    let to = CredentialStore::with_backend(std::sync::Arc::new(MemoryBackend::new(
        cayenchat_storage::CredentialBackendKind::LocalFile,
    )));
    let (release, _from) = cx.update(|cx| {
        let (release, _, from) = GatedBackend::install(cx);
        from.set(&key, &Secret::new("old")).unwrap();
        let (to, moved) = (to.clone(), key.clone());
        // The move waits for its read; the write is queued behind it.
        drop(crate::secrets::run_switching(cx, move |from| {
            let copied = cayenchat_storage::credentials::copy_secrets(
                from,
                &to,
                std::slice::from_ref(&moved),
            );
            let _ = copied.unwrap().remove_originals(from);
            ((), Some(to))
        }));
        let key = key.clone();
        drop(crate::secrets::run(cx, move |store| {
            store.set(&key, &Secret::new("new"))
        }));
        (release, from)
    });
    // The read for the copy, and the one before the original is deleted.
    release.send(()).unwrap();
    release.send(()).unwrap();
    let started = std::time::Instant::now();
    while to.get(&key).unwrap().is_none_or(|v| v.expose() != "new") {
        assert!(started.elapsed().as_secs() < 20, "the write went through");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // The store the UI asks about is the worker's, not a second copy that a
    // closed window could have left behind.
    cx.update(|cx| {
        assert_eq!(
            crate::secrets::store(cx).kind(),
            cayenchat_storage::CredentialBackendKind::LocalFile
        );
    });
}

/// An ordinary quit does not end while a store job is out (#982): it says so,
/// goes on by itself once the job's result has been taken in, and offers a
/// forced quit only after the store has kept it waiting.
#[gpui::test]
fn a_quit_waits_for_the_store_and_shows_why(cx: &mut TestAppContext) {
    let app = cx.clone();
    let key = settings(false).servers[0].server_password_key();
    let release = cx.update(|cx| {
        set_theme(cx);
        GatedBackend::install(cx).0
    });
    let (chat, cx) = cx
        .add_window_view(|window, cx| ChatWindow::with_settings(settings(false), None, window, cx));
    cx.executor().allow_parking();
    let waiting =
        |cx: &mut gpui::VisualTestContext| chat.read_with(cx, |c, _| c.quit_dialog.is_waiting());
    let shown = |cx: &mut gpui::VisualTestContext, id: &'static str| {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds(id).is_some()
    };

    // The store is stuck on a read, as when the system asks for permission.
    let result = cx.update(|_, cx| Box::pin(crate::secrets::run(cx, move |store| store.get(&key))));
    app.update(|cx| assert!(crate::secrets::pending(cx)));
    app.update(crate::quit_app);
    assert!(
        shown(cx, "quit-wait-dialog"),
        "the quit is held back, with a reason"
    );
    assert!(waiting(cx));
    assert!(!shown(cx, "quit-wait-force"), "no forced quit at first");

    // Nobody can be told it is stuck before the wait has lasted.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(3));
    assert!(shown(cx, "quit-wait-force"), "then the choice is offered");
    // "Keep waiting" (Escape) takes the choice away until the next interval.
    cx.simulate_keystrokes("escape");
    assert!(waiting(cx));
    assert!(!chat.read_with(cx, |c, _| c.quit_dialog.offers_force()));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(3));
    assert!(shown(cx, "quit-wait-force"));

    // The worker finishes, but the result is not taken in yet: still held.
    release.send(()).unwrap();
    // `flush` returns once the worker has run everything queued so far.
    app.update(|cx| crate::secrets::flush(cx, std::time::Duration::from_secs(20)));
    cx.run_until_parked();
    assert!(app.update(|cx| crate::secrets::pending(cx)), "not taken in");
    assert!(waiting(cx));

    // Taking the result in lets the quit go on.
    cx.update(|_, cx| cx.spawn(async move |_| drop(result.await)).detach());
    cx.run_until_parked();
    app.update(|cx| assert!(!crate::secrets::pending(cx)));
    assert!(!waiting(cx), "the quit went on");

    // Cancel before the wait is long: the quit is given up, the window stays.
    let (release, key) = (release, settings(false).servers[0].server_password_key());
    let result = cx.update(|_, cx| Box::pin(crate::secrets::run(cx, move |store| store.get(&key))));
    app.update(crate::quit_app);
    assert!(shown(cx, "quit-wait-dialog"));
    cx.simulate_keystrokes("escape");
    assert!(!waiting(cx), "cancelled");
    release.send(()).unwrap();
    cx.update(|_, cx| cx.spawn(async move |_| drop(result.await)).detach());
    let started = std::time::Instant::now();
    while app.update(|cx| crate::secrets::pending(cx)) {
        assert!(started.elapsed().as_secs() < 20);
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
}

type Written = std::pin::Pin<
    Box<dyn std::future::Future<Output = Option<Result<(), cayenchat_storage::CredentialError>>>>,
>;

/// Leaves a note about the first server waiting to be written, which the
/// file (when the test holds one) does not say yet.
fn leave_a_note(chat: &mut ChatWindow) {
    let _ = crate::settings_file::save(&chat.saved);
    let id = chat.saved.servers[0].id.clone();
    chat.update_profile_note(&id, |server| {
        server.sasl_key_saved = !server.sasl_key_saved;
        true
    });
}

/// Starts a quit held back by a store `set` that waits for the test, and
/// returns what the tests below need.
fn quit_during_a_write(
    cx: &mut TestAppContext,
    note_fails: bool,
    store_fails: bool,
) -> (
    std::sync::mpsc::Sender<()>,
    std::sync::Arc<GatedBackend>,
    gpui::Entity<ChatWindow>,
    &mut gpui::VisualTestContext,
    Written,
) {
    use std::sync::atomic::Ordering::SeqCst;
    let app = cx.clone();
    let key = settings(false).servers[0].server_password_key();
    let (release, backend) = cx.update(|cx| {
        set_theme(cx);
        let (release, backend, _) = GatedBackend::install(cx);
        (release, backend)
    });
    backend.gate_writes.store(true, SeqCst);
    backend.fail_writes.store(store_fails, SeqCst);
    let (chat, cx) = cx
        .add_window_view(|window, cx| ChatWindow::with_settings(settings(false), None, window, cx));
    cx.executor().allow_parking();
    let result = cx.update(|_, cx| {
        Box::pin(crate::secrets::run(cx, move |store| {
            store.set(&key, &Secret::new("secret"))
        })) as std::pin::Pin<Box<_>>
    });
    // The note of the save is waiting to be written.
    chat.update(cx, |c, _| leave_a_note(c));
    crate::settings_file::fail_saves(note_fails);
    app.update(crate::quit_app);
    cx.run_until_parked();
    assert!(chat.read_with(cx, |c, _| c.quit_dialog.is_waiting()));
    (release, backend, chat, cx, result)
}

fn shown(cx: &mut gpui::VisualTestContext, id: &'static str) -> bool {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.debug_bounds(id).is_some()
}

/// A save that blocked the quit and then went in lets it go on, once its
/// note is in the settings file too.
#[gpui::test]
fn a_blocked_save_and_its_note_let_the_quit_go_on(cx: &mut TestAppContext) {
    let (release, _, chat, cx, result) = quit_during_a_write(cx, false, false);
    release.send(()).unwrap();
    cx.update(|_, cx| cx.spawn(async move |_| drop(result.await)).detach());
    let started = std::time::Instant::now();
    while chat.read_with(cx, |c, _| c.quit_dialog.is_waiting()) {
        assert!(started.elapsed().as_secs() < 20);
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
    assert!(chat.read_with(cx, |c, _| c.pending_notes.is_empty()));
}

/// A refused save is not a finished one: the quit stays held, the dialog
/// says it failed and offers a forced quit, and cancelling gives it up.
#[gpui::test]
fn a_failed_save_holds_the_quit_for_the_user(cx: &mut TestAppContext) {
    let (release, _, chat, cx, result) = quit_during_a_write(cx, false, true);
    release.send(()).unwrap();
    cx.update(|_, cx| cx.spawn(async move |_| drop(result.await)).detach());
    let started = std::time::Instant::now();
    while !chat.read_with(cx, |c, _| c.quit_dialog.shows_trouble()) {
        assert!(started.elapsed().as_secs() < 20);
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
    assert!(shown(cx, "quit-wait-force"), "the way out is offered");
    cx.simulate_keystrokes("escape");
    assert!(!chat.read_with(cx, |c, _| c.quit_dialog.is_waiting()));
}

/// The saved settings, as a store job reads them.
type LoadSaved = Box<dyn Fn() -> Result<Option<Settings>, String> + Send>;

/// The connect dialog's save, refused because the server moved while it
/// waited for the store (D090), holds the quit like any failed save.
#[gpui::test]
fn a_save_refused_for_a_moved_server_holds_the_quit(cx: &mut TestAppContext) {
    a_refused_write_holds_the_quit(cx, |profile, load| {
        cayenchat_runtime::connection::PasswordSave::job(
            &profile,
            None,
            Some(Secret::new("typed")),
            load,
        )
    });
}

/// So does forgetting a stale channel key after a JOIN (#1878).
#[gpui::test]
fn a_removal_refused_for_a_moved_server_holds_the_quit(cx: &mut TestAppContext) {
    a_refused_write_holds_the_quit(cx, |profile, load| {
        let joined = cayenchat_irc_core::ConnectionConfig::tls(
            profile.host.clone(),
            profile.nickname.clone(),
            Vec::new(),
        );
        move |store: &cayenchat_storage::CredentialStore| {
            cayenchat_runtime::channel_keys::StoreChange::Forget.apply(
                store,
                &profile.id,
                "#a",
                &joined,
                load,
            )
        }
    });
}

/// Quits while the job `write` makes is out, then lets it find the server
/// moved.
fn a_refused_write_holds_the_quit<R, J>(
    cx: &mut TestAppContext,
    write: impl FnOnce(cayenchat_storage::ServerProfile, LoadSaved) -> J,
) where
    R: Send + 'static,
    J: FnOnce(&cayenchat_storage::CredentialStore) -> R + Send + 'static,
{
    let app = cx.clone();
    cx.update(|cx| {
        set_theme(cx);
        GatedBackend::install(cx);
    });
    let (chat, cx) = cx
        .add_window_view(|window, cx| ChatWindow::with_settings(settings(false), None, window, cx));
    cx.executor().allow_parking();
    let profile = settings(false).servers[0].clone();
    let mut moved = settings(false);
    moved.servers[0].host = "moved.example".into();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    let load: LoadSaved = Box::new(move || {
        gate.lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the test lets the write go");
        Ok(Some(moved.clone()))
    });
    let job = write(profile, load);
    let result = cx.update(|_, cx| Box::pin(crate::secrets::run(cx, job)));
    app.update(crate::quit_app);
    cx.run_until_parked();
    assert!(chat.read_with(cx, |c, _| c.quit_dialog.is_waiting()));
    release.send(()).unwrap();
    cx.update(|_, cx| cx.spawn(async move |_| drop(result.await)).detach());
    let started = std::time::Instant::now();
    while !chat.read_with(cx, |c, _| c.quit_dialog.shows_trouble()) {
        assert!(started.elapsed().as_secs() < 20);
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
}

/// A note that cannot be written leaves the secret without its record; the
/// quit is held for the user instead of ending silently.
#[gpui::test]
fn a_note_that_cannot_be_written_holds_the_quit(cx: &mut TestAppContext) {
    let _file = crate::settings_file::TestFile::gone();
    let (release, _, chat, cx, result) = quit_during_a_write(cx, true, false);
    release.send(()).unwrap();
    cx.update(|_, cx| cx.spawn(async move |_| drop(result.await)).detach());
    let started = std::time::Instant::now();
    while !chat.read_with(cx, |c, _| c.quit_dialog.shows_trouble()) {
        assert!(started.elapsed().as_secs() < 20);
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
    assert!(!chat.read_with(cx, |c, _| c.pending_notes.is_empty()));
    crate::settings_file::fail_saves(false);
}

/// The wait's text and buttons stay inside the box, in both languages.
#[gpui::test]
fn the_wait_dialog_fits_its_text_and_buttons(cx: &mut TestAppContext) {
    let (_release, _, _chat, cx, _result) = quit_during_a_write(cx, false, false);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(3));
    assert!(shown(cx, "quit-wait-force"));
    let inside = |cx: &mut gpui::VisualTestContext, id: &'static str| {
        let outer = cx.debug_bounds("quit-wait-box").unwrap();
        let inner = cx.debug_bounds(id).unwrap();
        outer.contains(&inner.origin) && outer.contains(&inner.bottom_right())
    };
    assert!(inside(cx, "quit-wait-detail"), "the text is inside the box");
    assert!(
        inside(cx, "quit-wait-force"),
        "the button is inside the box"
    );
}

/// A note still unwritten when no store job is out holds the quit too, and
/// another quit request while the failure is shown does not end it.
#[gpui::test]
fn an_unwritten_note_holds_a_later_quit_until_the_user_answers(cx: &mut TestAppContext) {
    let app = cx.clone();
    cx.update(set_theme);
    let (chat, cx) = cx
        .add_window_view(|window, cx| ChatWindow::with_settings(settings(false), None, window, cx));
    let _file = crate::settings_file::TestFile::gone();
    chat.update(cx, |c, _| leave_a_note(c));
    crate::settings_file::fail_saves(true);
    app.update(crate::quit_app);
    assert!(shown(cx, "quit-wait-force"), "no job, still held");
    assert!(chat.read_with(cx, |c, _| c.quit_dialog.shows_trouble()));
    app.update(crate::quit_app);
    assert!(
        shown(cx, "quit-wait-force"),
        "a second request changes nothing"
    );

    // Cancelled and fixed, the next quit writes the note and goes on.
    cx.simulate_keystrokes("escape");
    assert!(!chat.read_with(cx, |c, _| c.quit_dialog.is_waiting()));
    crate::settings_file::fail_saves(false);
    app.update(crate::quit_app);
    cx.run_until_parked();
    assert!(chat.read_with(cx, |c, _| c.pending_notes.is_empty()));
    assert!(!chat.read_with(cx, |c, _| c.quit_dialog.is_waiting()));
}

/// Enter on a wait button acts on the key press only; the release must not
/// press the button that appears under the focus next.
#[gpui::test]
fn the_key_release_does_not_press_the_next_wait_button(cx: &mut TestAppContext) {
    let (_release, _, chat, cx, _result) = quit_during_a_write(cx, false, false);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(3));
    assert!(shown(cx, "quit-wait-force"));
    // "Keep waiting" has the focus; Enter, with its release.
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    cx.run_until_parked();
    assert!(
        chat.read_with(cx, |c, _| c.quit_dialog.is_waiting()),
        "waiting goes on"
    );
}

/// Another program writes the settings file while the passwords are read: the
/// server is connected only if the file still sends them where they were read
/// for (#1959).
#[gpui::test]
fn a_startup_read_is_confirmed_by_the_settings_file(cx: &mut TestAppContext) {
    let original = settings(true);
    let mut moved = original.clone();
    moved.servers[0].host = "moved.example".into();
    let mut removed = original.clone();
    removed.servers.clear();
    let mut unrelated = original.clone();
    unrelated.servers[0].display_name = "Renamed".into();
    let mut other = original.servers[0].clone();
    other.id = "other".into();
    other.connect_on_startup = false;
    unrelated.servers.push(other);

    // What the file is found to hold: settings, nothing, or an error.
    for (file, connects) in [
        (Ok(Some(&original)), true),
        (Ok(Some(&unrelated)), true),
        (Ok(Some(&moved)), false),
        (Ok(Some(&removed)), false),
        (Ok(None), false),
        (Err(()), false),
    ] {
        let _file = TestFile::with(&original);
        let (chat, watch, cx) = open_chat(cx, original.clone());
        // The read is made at once; its result is taken in when parked.
        chat.update_in(cx, |chat, window, cx| {
            chat.connect_at_startup(window, cx);
            chat.connect_startup_servers(window, cx);
        });
        let _gone = match file {
            Ok(Some(settings)) => {
                crate::settings_file::save(settings).unwrap();
                None
            }
            Ok(None) => Some(TestFile::gone()),
            Err(()) => {
                crate::settings_file::fail_loads(true);
                None
            }
        };
        cx.run_until_parked();
        assert_eq!(watch.touches(), 2, "not read again");
        chat.update(cx, |chat, cx| {
            assert!(!chat.sessions[&NET].starting);
            assert_eq!(chat.sessions[&NET].irc.is_some(), connects);
            assert_eq!(chat.sessions[&NET].active_config.is_some(), connects);
            let reason = chat.i18n.text(Key::StoredSecretsUnconfirmed);
            let status = chat.state.read(cx).status(NET);
            assert_eq!(
                status == Some(&ConnectionStatus::Disconnected(reason)),
                !connects
            );
            stop(chat);
        });
    }
}

/// A profile changed in this app while its passwords were read is read again
/// as a start: what that second read brings is confirmed as well.
#[gpui::test]
fn a_startup_read_made_again_is_confirmed_too(cx: &mut TestAppContext) {
    let original = settings(true);
    let _file = TestFile::with(&original);
    let (chat, watch, cx) = open_chat(cx, original.clone());
    chat.update_in(cx, |chat, window, cx| {
        chat.connect_at_startup(window, cx);
        chat.connect_startup_servers(window, cx);
        let id = chat.sessions[&NET].profile_id.clone();
        chat.saved.profile_mut(&id).unwrap().nickname = "other".into();
        // As the store thread answers; the second read goes out, and then
        // the server moves.
        let stored =
            super::StoredConnection::read(&original.servers[0], &crate::secrets::store(cx));
        chat.connect_startup_read(vec![(NET, Some(stored))], window, cx);
        assert!(chat.sessions[&NET].starting, "still starting");
        assert!(chat.sessions[&NET].irc.is_none());
    });
    let mut moved = original.clone();
    moved.servers[0].port = 2;
    crate::settings_file::save(&moved).unwrap();
    cx.run_until_parked();
    assert!(watch.touches() > 2, "read again");
    chat.update(cx, |chat, _| {
        assert!(!chat.sessions[&NET].starting);
        assert!(chat.sessions[&NET].irc.is_none());
    });
}
