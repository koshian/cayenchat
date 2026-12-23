// SPDX-License-Identifier: GPL-3.0-only
use crate::Settings;
use cayenchat_model::Member;

/// Default settings whose selected server auto-joins `channels`.
pub(crate) fn settings_with_channels(channels: &str) -> Settings {
    let mut settings = Settings::default();
    settings
        .add_server(cayenchat_storage::PRESETS[0].host)
        .channels = channels.into();
    settings
}

/// Secrets as tests put and look at them.
pub(crate) trait TestSecrets {
    /// Stores `value` as one saved for `profile`'s server.
    fn seed(
        &self,
        profile: &cayenchat_storage::ServerProfile,
        key: &cayenchat_storage::SecretKey,
        value: &str,
    );
    /// What is stored for `key`, for whatever server.
    fn value_of(&self, key: &cayenchat_storage::SecretKey) -> Option<String>;
}

impl TestSecrets for cayenchat_storage::CredentialStore {
    fn seed(
        &self,
        profile: &cayenchat_storage::ServerProfile,
        key: &cayenchat_storage::SecretKey,
        value: &str,
    ) {
        let value = cayenchat_storage::Secret::new(value);
        self.set_for(key, &value, &profile.destination()).unwrap();
    }

    fn value_of(&self, key: &cayenchat_storage::SecretKey) -> Option<String> {
        let bound = key.is_host_bound().then(|| self.binding(key).unwrap());
        bound
            .flatten()
            .map(|bound| bound.value)
            .or_else(|| self.get(key).unwrap())
            .map(|value| value.expose().to_owned())
    }
}

/// A scratch directory short enough to hold a Unix socket when `TMPDIR` is
/// unusually long.
pub(crate) fn tempdir() -> std::io::Result<tempfile::TempDir> {
    let base = std::env::temp_dir();
    // Leave room for the directory's own name and `/ipc/translate.sock`.
    if cfg!(unix) && base.as_os_str().len() + 40 > 100 {
        return tempfile::Builder::new().prefix("cy").tempdir_in("/tmp");
    }
    tempfile::tempdir()
}

/// A translation daemon served in this process with a fake translator, which
/// the running test's translations reach.
pub(crate) struct FakeDaemon {
    directory: tempfile::TempDir,
}

impl FakeDaemon {
    pub(crate) fn install(&self, model: cayenchat_translate::ModelId) {
        put_model(self.directory.path(), model);
    }
}

/// Puts a file of `model`'s size (sparse) in `directory`, which passes for
/// the downloaded one until it is read.
pub(crate) fn put_model(directory: &std::path::Path, model: cayenchat_translate::ModelId) {
    let store = cayenchat_translate::model::ModelStore::for_model(directory, model);
    std::fs::File::create(store.path())
        .unwrap()
        .set_len(model.spec().bytes)
        .unwrap();
    assert!(store.is_installed());
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        crate::translate_daemon::set_daemon(None);
    }
}

pub(crate) fn daemon(
    translate: impl Fn(
        &cayenchat_translate::Request,
        &cayenchat_translate::CancelToken,
    ) -> Result<String, cayenchat_translate::Error>
    + Send
    + Sync
    + 'static,
) -> FakeDaemon {
    // No key is saved, so no store is opened.
    daemon_with_credentials(
        translate,
        std::sync::Arc::new(cayenchat_storage::CredentialStore::open),
    )
}

/// [`daemon`] keeping its API key in the store `credentials` opens.
pub(crate) fn daemon_with_credentials(
    translate: impl Fn(
        &cayenchat_translate::Request,
        &cayenchat_translate::CancelToken,
    ) -> Result<String, cayenchat_translate::Error>
    + Send
    + Sync
    + 'static,
    credentials: cayenchat_translate::daemon::OpenCredentials,
) -> FakeDaemon {
    use cayenchat_translate::daemon::{Client, serve};

    let directory = tempdir().unwrap();
    #[cfg(unix)]
    let endpoint = directory.path().join("d").join("daemon.sock");
    #[cfg(windows)]
    let endpoint = std::path::PathBuf::from(format!(
        r"\\.\pipe\cayenslated-ui-test-{}",
        directory.path().file_name().unwrap().to_string_lossy()
    ));
    let translator = cayenchat_translate::Translator::from_fn(translate);
    #[cfg(unix)]
    let at = endpoint.clone();
    #[cfg(windows)]
    let at = endpoint.clone();
    let models = directory.path().to_owned();
    std::thread::spawn(move || {
        // Left to the end of the test run: it exits only when idle.
        serve(
            &at,
            translator,
            &models,
            std::time::Duration::from_secs(60),
            credentials,
        )
        .unwrap();
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    // Until it listens: a client that finds nothing would start a program.
    // Asked through the transport's own connection, which knows the names
    // (Windows adds the user's SID to the pipe's); the daemon refuses the
    // request itself.
    let probe = cayenchat_translate::Request {
        text: "probe".into(),
        source: None,
        target: None,
        model: None,
    };
    loop {
        if !matches!(
            cayenchat_translate::ipc::translate(&endpoint, &probe),
            Err(cayenchat_translate::ipc::ClientError::NotRunning(_))
        ) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "no daemon");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Never started as a program: the thread above is the daemon.
    let client = Client::new(&endpoint, "/nonexistent/cayenslated", directory.path());
    crate::translate_daemon::set_daemon(Some((
        std::sync::Arc::new(client),
        directory.path().to_owned(),
    )));
    FakeDaemon { directory }
}

/// Installs the globals every UI test needs: the in-memory secret store and
/// the Light theme (in this order).
pub(crate) fn install_test_globals(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
}

/// A chat window over `settings` with the default shortcuts and the test
/// globals installed, run until idle.
pub(crate) fn window<'a>(
    settings: &Settings,
    cx: &'a mut gpui::TestAppContext,
) -> (
    gpui::Entity<crate::ChatWindow>,
    &'a mut gpui::VisualTestContext,
) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
    let (chat, cx) = cx.add_window_view(|window, cx| {
        crate::ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    (chat, cx)
}

/// Scrolls the Kit's settings page down until the element with the debug
/// selector `id` is drawn inside the window: a tall page draws only what is
/// near the viewport, and measured items off screen still report bounds.
pub(crate) fn scroll_settings_to(cx: &mut gpui::VisualTestContext, id: &'static str) {
    let size = cx.update(|window, _| window.viewport_size());
    for _ in 0..200 {
        if let Some(b) = cx.debug_bounds(id)
            && b.top() >= gpui::px(0.)
            && b.bottom() <= size.height
        {
            return;
        }
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(size.width * 0.7, size.height * 0.5),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-300.))),
            ..Default::default()
        });
        cx.run_until_parked();
    }
    panic!("{id} is not reached by scrolling");
}

/// A key press as the platform delivers it: key-down, then key-up (which is
/// what GPUI turns into a keyboard click).
pub(crate) fn press_and_release(cx: &mut gpui::VisualTestContext, key: &str) {
    // The key-up listener exists only on the element focused at paint time.
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.simulate_keystrokes(key);
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse_with_os(key, crate::shortcuts::HOST_OS).unwrap(),
    });
    cx.run_until_parked();
}

/// Clicks the box at the left of the checkbox row with the debug selector
/// `row`, not its label.
pub(crate) fn click_checkbox_box(cx: &mut gpui::VisualTestContext, row: &'static str) {
    cx.run_until_parked();
    let row = cx.debug_bounds(row).expect("the row is drawn");
    let at = gpui::point(row.left() + gpui::px(12.), row.center().y);
    if let Some(drawn) = cx.debug_bounds("native-checkbox-row") {
        assert!(drawn.contains(&at), "{drawn:?} {at:?}");
    }
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
}

/// Members from entries as the list shows them (`@alice`), with the usual
/// symbols.
pub(crate) fn members(entries: &[&str]) -> Vec<Member> {
    entries
        .iter()
        .map(|entry| {
            let nickname = entry.trim_start_matches(['~', '&', '@', '%', '+']);
            let symbol = entry
                .chars()
                .next()
                .filter(|_| nickname.len() < entry.len());
            Member {
                nickname: nickname.to_owned(),
                symbol,
                operator: symbol.is_some_and(|symbol| symbol != '+'),
            }
        })
        .collect()
}

/// The member list as it is shown.
pub(crate) fn labels(members: &[Member]) -> Vec<String> {
    members.iter().map(|m| m.label().into_owned()).collect()
}
