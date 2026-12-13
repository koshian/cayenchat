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
