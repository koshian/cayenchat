// SPDX-License-Identifier: GPL-3.0-only
//! CayenChat's About window: the shared one (`ui_common::about`) with this
//! app's words, frame and shortcuts.

use std::rc::Rc;

use crate::{
    FocusNextField, FocusPreviousField,
    localization::{Key, Localizer},
    os_text::WindowOsText,
    settings_theme,
    tooltip::TextTooltip,
};
use cayenchat_ui_common::about::{self, AboutContent, AboutHost, BuildInfo, BuildKind, Labels};
use gpui::{prelude::*, *};

pub(crate) use cayenchat_ui_common::about::frame_size;

fn build_info() -> BuildInfo {
    BuildInfo {
        version: env!("CARGO_PKG_VERSION"),
        commit: cayenchat_irc_core::build_info::COMMIT,
        kind: BuildKind::of(cfg!(feature = "test-build")),
    }
}

fn content(info: &BuildInfo, i18n: &Localizer) -> AboutContent {
    let labels = Labels {
        version: i18n.text(Key::AboutVersion),
        commit: i18n.text(Key::AboutCommit),
        build: i18n.text(Key::AboutBuild),
        build_release: i18n.text(Key::AboutBuildRelease),
        build_debug: i18n.text(Key::AboutBuildDebug),
        build_test: i18n.text(Key::AboutBuildTest),
        license: i18n.text(Key::AboutLicense),
        license_value: i18n.text(Key::AboutLicenseValue),
        os: i18n.text(Key::AboutOs),
        architecture: i18n.text(Key::AboutArchitecture),
        display: i18n.text(Key::AboutDisplay),
        copy_info: i18n.text(Key::AboutCopyInfo),
        copied: i18n.text(Key::AboutCopied),
        copy_info_tooltip: i18n.text(Key::AboutCopyInfoTooltip),
        copyright: i18n.text(Key::AboutCopyright),
        close: i18n.text(Key::AboutClose),
    };
    AboutContent {
        title: i18n.text(Key::AboutTitle),
        name: "CayenChat".into(),
        rows: info.rows(&labels),
        labels,
    }
}

struct Host;

impl AboutHost for Host {
    fn sync_kit(&self, cx: &mut App) {
        settings_theme::sync_kit(cx);
    }

    fn set_title(&self, window: &mut Window, title: &str) {
        window.os_set_title(title);
    }

    fn tooltip(&self, text: SharedString, cx: &mut App) -> AnyView {
        cx.new(|_| TextTooltip(text)).into()
    }

    fn decorate(
        &self,
        content: AnyElement,
        title: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        // Tab reaches "Copy Info", which Enter or Space then presses.
        let content = div()
            .size_full()
            .on_action(|_: &FocusNextField, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPreviousField, window, cx| window.focus_prev(cx))
            .child(content);
        crate::decorations::window_frame(window, cx, title.to_owned(), content).into_any_element()
    }
}

/// Opens the About window, or raises the one already open.
pub fn open(i18n: &Localizer, cx: &mut App) {
    let content = content(&build_info(), i18n);
    settings_theme::ensure_kit(cx);
    let options =
        about::window_options(&content.title, crate::APP_ID, size(px(420.), px(480.)), cx);
    about::open(
        options,
        move |window, cx| about::AboutWindow::new(content, Rc::new(Host), window, cx),
        cx,
    );
}

/// Re-reads the language of an open About window.
pub fn set_localizer(i18n: &Localizer, cx: &mut App) {
    let Some(handle) = about::current(cx) else {
        return;
    };
    let content = content(&build_info(), i18n);
    let _ = handle.update(cx, |view, window, cx| {
        view.set_content(content, window, cx);
    });
}

#[cfg(test)]
mod tests {
    // Named imports: `super::*` would bring in `gpui::test`, which shadows
    // the `#[test]` attribute.
    use super::{Host, build_info, content};
    use cayenchat_ui_common::about::{
        AboutWindow, BuildInfo, BuildKind, COPIED_FOR, SystemDetails, os_version,
    };
    use std::rc::Rc;

    use crate::localization::{Key, Localizer};
    use cayenchat_storage::Language;
    use gpui::{
        KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
        Pixels, Point, point, px,
    };
    use gpui_base::TextSelection;

    fn rows(info: &BuildInfo, i18n: &Localizer) -> Vec<(String, String)> {
        content(info, i18n).rows
    }

    fn report(rows: &[(String, String)], system: &SystemDetails, i18n: &Localizer) -> String {
        cayenchat_ui_common::about::report(rows, system, &content(&build_info(), i18n).labels)
    }

    fn info(commit: Option<&'static str>, kind: BuildKind) -> BuildInfo {
        BuildInfo {
            version: "1.2.3",
            commit,
            kind,
        }
    }

    #[test]
    fn rows_show_the_version_and_commit_in_both_languages() {
        for language in [Language::English, Language::Japanese] {
            let i18n = Localizer::new(language);
            let rows = rows(&info(Some("abc123def456"), BuildKind::Release), &i18n);
            assert_eq!(rows[0], (i18n.text(Key::AboutVersion), "1.2.3".to_owned()));
            assert_eq!(
                rows[1],
                (i18n.text(Key::AboutCommit), "abc123def456".to_owned())
            );
            assert_eq!(rows[2].1, i18n.text(Key::AboutBuildRelease));
            assert!(rows.iter().all(|(label, value)| {
                !label.starts_with("about_") && !value.starts_with("about_")
            }));
        }
    }

    #[gpui::test]
    fn the_os_version_is_shown_in_the_details(cx: &mut gpui::TestAppContext) {
        let (_, cx) = open_window(info(None, BuildKind::Release), cx);
        assert!(cx.debug_bounds("about-os-version").is_some());
        assert!(!os_version().is_empty());
    }

    #[gpui::test]
    fn the_default_window_keeps_the_wrapped_os_details_visible(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_window(info(None, BuildKind::Release), cx);
        view.update(cx, |view, cx| {
            view.set_system_os(
                "Debian GNU/Linux 13 (trixie), Linux 6.12.0-amd64".into(),
                cx,
            );
        });
        cx.simulate_resize(gpui::size(px(420.), px(480.)));
        cx.run_until_parked();

        let body = cx.debug_bounds("about-body").unwrap();
        let os = cx.debug_bounds("about-os-version").unwrap();
        assert!(os.size.height > px(20.), "OS row did not wrap: {os:?}");
        for id in [
            "about-os-version",
            "about-copy-info",
            "about-copyright",
            "about-repository",
        ] {
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("{id} is outside the initial viewport"));
            assert!(
                bounds.origin.y >= body.origin.y && bounds.bottom() <= body.bottom(),
                "{id} is outside the initial viewport: {bounds:?}, {body:?}"
            );
        }
    }

    #[gpui::test]
    fn the_minimum_window_keeps_close_fixed_and_can_scroll_to_the_repository(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = open_window(info(None, BuildKind::Release), cx);
        view.update(cx, |view, cx| {
            view.set_system_os(
                "Debian GNU/Linux 13 (trixie), Linux 6.12.0-amd64".into(),
                cx,
            );
        });
        cx.simulate_resize(gpui::size(px(360.), px(280.)));
        cx.run_until_parked();

        let close = cx.debug_bounds("about-close").unwrap();
        let body = cx.debug_bounds("about-body").unwrap();
        assert!(close.origin.y >= body.bottom(), "{close:?} {body:?}");
        let repository = cx.debug_bounds("about-repository").unwrap();
        assert!(
            repository.bottom() > body.bottom(),
            "{repository:?} {body:?}"
        );

        cx.simulate_event(gpui::ScrollEvent {
            position: body.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1000.))),
            modifiers: Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("about-repository").unwrap().bottom() <= body.bottom());
        assert_eq!(cx.debug_bounds("about-close").unwrap(), close);
    }

    #[test]
    fn a_build_without_a_commit_shows_no_commit_row() {
        let i18n = Localizer::new(Language::English);
        let rows = rows(&info(None, BuildKind::Debug), &i18n);
        assert!(
            rows.iter()
                .all(|(label, _)| *label != i18n.text(Key::AboutCommit))
        );
        assert_eq!(rows[1].1, i18n.text(Key::AboutBuildDebug));
    }

    /// The About window of `build` in Japanese, drawn once.
    fn open_window(
        build: BuildInfo,
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<AboutWindow>, &mut gpui::VisualTestContext) {
        cx.update(|cx| {
            crate::theme::apply(
                cayenchat_storage::ThemeMode::Light,
                &cayenchat_storage::Appearance::default(),
                cx,
            );
            crate::rebind_shortcuts(cx);
        });
        let i18n = Localizer::new(Language::Japanese);
        let (view, cx) = cx.add_window_view(|window, cx| {
            AboutWindow::new(content(&build, &i18n), Rc::new(Host), window, cx)
        });
        cx.run_until_parked();
        (view, cx)
    }

    fn copy_selection(cx: &mut gpui::VisualTestContext) -> Option<String> {
        cx.simulate_keystrokes(secondary!("c"));
        cx.read_from_clipboard().and_then(|item| item.text())
    }

    fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut gpui::VisualTestContext) {
        let none = Modifiers::default();
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        cx.run_until_parked();
        cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
        cx.run_until_parked();
        cx.simulate_mouse_up(to, MouseButton::Left, none);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn selecting_part_of_a_value_copies_only_that_part(cx: &mut gpui::TestAppContext) {
        let (_, cx) = open_window(info(Some("abc123def456"), BuildKind::Release), cx);
        let commit = cx.debug_bounds("about-value-1").unwrap();
        let license = cx.debug_bounds("about-value-3").unwrap();
        // Each value is as wide as its text, so a highlight cannot reach the
        // blank space after it.
        assert!(
            commit.size.width < license.size.width,
            "{commit:?} {license:?}"
        );
        let start = commit.origin + point(px(0.), commit.size.height / 2.);
        let middle = start + point(commit.size.width / 2., px(0.));
        drag(start, middle, cx);
        let held = cx.update(TextSelection::selected_text);
        assert!(
            !held.is_empty()
                && held.len() < "abc123def456".len()
                && "abc123def456".starts_with(&held),
            "{held:?}"
        );
        assert_eq!(copy_selection(cx), Some(held));
        // Dragging past the end of the value takes no blank space or line
        // break, and no label.
        let past_end = point(commit.right() + px(200.), start.y);
        drag(start, past_end, cx);
        assert_eq!(copy_selection(cx).as_deref(), Some("abc123def456"));
    }

    #[gpui::test]
    fn a_double_click_selects_the_commit(cx: &mut gpui::TestAppContext) {
        let (_, cx) = open_window(info(Some("abc123def456"), BuildKind::Release), cx);
        let commit = cx.debug_bounds("about-value-1").unwrap();
        let position = commit.center();
        let modifiers = Modifiers::default();
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count,
            });
        }
        cx.run_until_parked();
        assert_eq!(copy_selection(cx).as_deref(), Some("abc123def456"));
    }

    #[test]
    fn the_report_lists_the_rows_and_the_system() {
        let i18n = Localizer::new(Language::Japanese);
        let system = SystemDetails {
            os: "Debian GNU/Linux 13 (trixie), Linux 6.12.0-amd64".to_owned(),
            architecture: "x86_64",
            display: Some("Wayland"),
        };
        let build = info(Some("abc123def456"), BuildKind::Release);
        // Written out rather than built from the code under test, so a change
        // of row order, label, separator or line break fails here.
        assert_eq!(
            report(&rows(&build, &i18n), &system, &i18n),
            "バージョン: 1.2.3\n\
             コミット: abc123def456\n\
             ビルド: リリース\n\
             ライセンス: GPL-3.0-only（LICENSE を参照）\n\
             OS: Debian GNU/Linux 13 (trixie), Linux 6.12.0-amd64\n\
             CPU: x86_64\n\
             ディスプレイ: Wayland"
        );
        let i18n = Localizer::new(Language::English);
        let system = SystemDetails {
            os: "macOS 15.1".to_owned(),
            architecture: "aarch64",
            display: None,
        };
        let build = info(None, BuildKind::Debug);
        assert_eq!(
            report(&rows(&build, &i18n), &system, &i18n),
            "Version: 1.2.3\n\
             Build: Development (debug)\n\
             License: GPL-3.0-only (see LICENSE)\n\
             OS: macOS 15.1\n\
             CPU: aarch64"
        );
    }

    /// This machine's host name, which the report must not hold.
    #[cfg(unix)]
    fn host_name() -> String {
        let mut buffer = [0u8; 256];
        // SAFETY: the buffer and its length describe the same memory.
        let code = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        assert_eq!(code, 0);
        let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
        String::from_utf8_lossy(&buffer[..end]).into_owned()
    }

    #[cfg(not(unix))]
    fn host_name() -> String {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }

    #[gpui::test]
    fn copy_info_copies_the_report_and_says_so(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_window(info(Some("abc123def456"), BuildKind::Release), cx);
        let button = cx.debug_bounds("about-copy-info").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap();
        let lines: Vec<&str> = copied.lines().collect();
        assert_eq!(
            lines[..4],
            [
                "バージョン: 1.2.3",
                "コミット: abc123def456",
                "ビルド: リリース",
                "ライセンス: GPL-3.0-only（LICENSE を参照）",
            ]
        );
        let os = lines[4].strip_prefix("OS: ").unwrap();
        assert!(!os.trim().is_empty(), "{copied}");
        // The OS line is the public name `os_version` reads, which never asks
        // for the host name (see its tests).
        assert_eq!(os, os_version());
        assert_eq!(lines[5], format!("CPU: {}", std::env::consts::ARCH));
        // The test platform names no display server.
        assert_eq!(lines.len(), 6, "{copied}");
        // Nothing else names the user or the machine. The OS line is left
        // out: a user named after the OS (`USER=Linux`) would match its
        // public name. Short names could match a label by chance, so only
        // longer ones are looked for.
        let rest = copied.replace(os, "");
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();
        let home = std::env::home_dir().unwrap_or_default();
        for name in [user, host_name(), home.display().to_string()] {
            if name.len() >= 4 {
                assert!(!rest.contains(&name), "{name:?} in {copied:?}");
            }
        }
        assert!(view.read_with(cx, |view, _| view.is_copied()));
        cx.executor().advance_clock(COPIED_FOR);
        cx.run_until_parked();
        assert!(!view.read_with(cx, |view, _| view.is_copied()));
    }

    #[gpui::test]
    fn tab_and_enter_or_space_copy_the_report(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_window(info(Some("abc123def456"), BuildKind::Release), cx);
        let window_focus = view.read_with(cx, |view, _| view.focus_handle());
        for key in ["enter", "space"] {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("marker".into()));
            // From the window's own focus, Tab reaches the only stop: the
            // button. Shift+Tab comes back to it too.
            cx.simulate_keystrokes("tab");
            cx.update(|window, _| assert!(!window_focus.is_focused(window)));
            cx.simulate_keystrokes("shift-tab");
            cx.update(|window, _| assert!(!window_focus.is_focused(window)));
            // The Kit's button is pressed when the key comes up.
            let keystroke = Keystroke::parse(key).unwrap();
            cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(KeyUpEvent { keystroke });
            cx.run_until_parked();
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            let copied = copied.unwrap_or_default();
            assert!(
                copied.starts_with(
                    "バージョン: 1.2.3\n\
                     コミット: abc123def456\n\
                     ビルド: リリース\n\
                     ライセンス: GPL-3.0-only（LICENSE を参照）\n\
                     OS: "
                ),
                "{key}: {copied:?}"
            );
            assert!(view.read_with(cx, |view, _| view.is_copied()));
            // Back to the window's focus for the next key.
            cx.update(|window, cx| window_focus.focus(window, cx));
        }
    }

    #[gpui::test]
    fn the_narrowest_window_shows_and_selects_whole_values(cx: &mut gpui::TestAppContext) {
        let (_, cx) = open_window(info(Some("abc123def456"), BuildKind::Release), cx);
        cx.simulate_resize(gpui::size(px(360.), px(400.)));
        cx.run_until_parked();
        let box_right = cx.debug_bounds("about-details").unwrap().right();
        let license = cx.debug_bounds("about-value-3").unwrap();
        // The longest value wraps inside the box instead of running past it.
        assert!(license.right() <= box_right, "{license:?} {box_right:?}");
        let top = cx.debug_bounds("about-value-2").unwrap();
        assert!(license.size.height > top.size.height, "{license:?}");
        let start = license.origin + point(px(1.), px(2.));
        let end = license.bottom_right() - point(px(1.), px(2.));
        drag(start, end, cx);
        assert_eq!(
            copy_selection(cx).as_deref(),
            Some("GPL-3.0-only（LICENSE を参照）")
        );
    }

    #[test]
    fn the_running_build_reports_the_crate_version() {
        assert_eq!(build_info().version, env!("CARGO_PKG_VERSION"));
    }
}
