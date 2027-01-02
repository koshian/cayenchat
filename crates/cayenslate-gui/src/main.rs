// SPDX-License-Identifier: GPL-3.0-only
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! `cayenslate-gui`, Cayenslate's translation window and settings (#1586).
//! It needs neither CayenChat nor an IRC server. The local model runs in the
//! translation daemon `cayenslated`, which this program starts from beside
//! itself when a translation needs it (D125).

mod about;
mod app;
mod background;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod cli_link;
mod ipc;
#[cfg(any(target_os = "macos", test))]
mod launch_agent;
mod settings_window;
mod text;
mod theme;

use std::ffi::OsString;

use cayenchat_translate::Request;
use cayenchat_ui_common::input;
use gpui::{prelude::*, *};

use app::Cayenslate;

actions!(cayenslate, [OpenSettings, OpenAbout, Quit]);

const HELP: &str = "\
Usage: cayenslate-gui [--settings]

Opens Cayenslate's translation window. With --settings the settings window
opens as well. The cayenslate command (--panel) opens the window with a text.
";

fn main() {
    // So that CayenChat finds this install's daemon (#2066).
    let note_failure = cayenslate::backend::record_daemon().err();
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    // The copy-twice helper is this program run again (shared with CayenChat).
    if arguments
        .first()
        .is_some_and(|argument| argument == "copy-helper")
    {
        // In the background (#1695), also as the login registration starts it.
        std::process::exit(if arguments[1..] == [background::RESIDENT_ARG] {
            background::run_resident(&background::Os)
        } else {
            cayenchat_translate_ui::copy_helper::main(&arguments[1..])
        });
    }
    let mut settings = false;
    for argument in &arguments {
        match argument.to_str() {
            Some("-h" | "--help") => {
                print!("{HELP}");
                return;
            }
            Some("--settings") => settings = true,
            _ => {
                eprintln!("cayenslate-gui: unknown argument\n\n{HELP}");
                std::process::exit(2);
            }
        }
    }
    // GPUI must not end the program by itself with the last window: the
    // application decides in `Cayenslate::quit`, which waits for a credential
    // write that is running.
    gpui_platform::application()
        .with_quit_mode(QuitMode::Explicit)
        // The Kit's icons: the settings' search field and dropdown carets.
        .with_assets(gpui_kit_assets::Assets)
        .run(move |cx: &mut App| {
            theme::apply(cx);
            bind_keys(cx);
            let app = cx.new(Cayenslate::new);
            app.update(cx, |app, _| app.note_failure = note_failure);
            // Every way out asks the application, which holds the quit back
            // while a credential write is under way.
            let quitter = app.downgrade();
            cx.on_action(move |_: &Quit, cx| {
                if quitter.update(cx, |app, cx| app.quit(cx)).is_err() {
                    cx.quit();
                }
            });
            // A quit asked for from outside (the macOS Dock) takes the same road;
            // `cx.quit` does not come back to this handler.
            let requester = app.downgrade();
            cx.on_quit_request(move |cx| {
                let _ = requester.update(cx, |app, cx| app.quit(cx));
                false
            });
            let opener = app.downgrade();
            let closer = app.downgrade();
            let abouter = app.downgrade();
            cx.on_action(move |_: &OpenAbout, cx| {
                let _ = abouter.update(cx, |app, cx| app.open_about(cx));
            });
            // macOS has the program's menu; the other systems have a menu bar in
            // the translation window.
            if cfg!(target_os = "macos") {
                app.update(cx, |app, cx| cx.set_menus(menus(&app.i18n)));
            }
            cx.on_action(move |_: &OpenSettings, cx| {
                let _ = opener.update(cx, |app, cx| app.open_settings(cx));
            });
            // The program ends with its last window.
            cx.on_window_closed(move |cx, _| {
                if cx.windows().is_empty() && closer.update(cx, |app, cx| app.quit(cx)).is_err() {
                    cx.quit();
                }
            })
            .detach();
            // Held for the life of the program: the windows only have weak
            // references to it.
            cx.set_global(AppHandle(app.clone()));
            app.update(cx, |app, cx| {
                let first_run = app.installed().is_empty() && app.server().is_none();
                app.open_panel(None::<Request>, cx);
                if settings || first_run {
                    app.open_settings(cx);
                }
            });
            cx.activate(true);
        });
}

fn menus(i18n: &text::Text) -> Vec<Menu> {
    vec![Menu {
        name: "Cayenslate".into(),
        items: vec![
            MenuItem::action(i18n.text("cayenslate_about"), OpenAbout),
            MenuItem::action(i18n.text("cayenslate_open_settings"), OpenSettings),
            MenuItem::separator(),
            MenuItem::action(i18n.text("cayenslate_quit"), Quit),
        ],
        disabled: false,
        menu_type: None,
    }]
}

/// Each window's own Cmd/Ctrl+W: it closes as by its title bar, and the
/// application ends with the last one through `Cayenslate::quit`. Not a key
/// binding: an action does not say whether its key repeats a held one, and a
/// held key must not go on to close the window that gets the focus next.
pub(crate) fn close_window_on_key(event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    if event.keystroke.key == "w"
        && event.keystroke.modifiers == Modifiers::secondary_key(cx)
        && !event.is_held
    {
        window.remove_window();
        cx.stop_propagation();
    }
}

struct AppHandle(#[allow(dead_code)] Entity<Cayenslate>);
impl Global for AppHandle {}

fn bind_keys(cx: &mut App) {
    input::bind_keys(false, cx);
    input::bind_multiline_keys(false, cx);
    let settings = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    let copy = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    let quit = if cfg!(target_os = "macos") {
        "cmd-q"
    } else {
        "ctrl-q"
    };
    cx.bind_keys([
        KeyBinding::new(settings, OpenSettings, None),
        KeyBinding::new(quit, Quit, None),
        KeyBinding::new("f1", OpenAbout, None),
        KeyBinding::new("tab", settings_window::FocusNext, Some("AboutWindow")),
        KeyBinding::new(
            "shift-tab",
            settings_window::FocusPrevious,
            Some("AboutWindow"),
        ),
        KeyBinding::new(copy, input::Copy, Some("AboutWindow")),
        KeyBinding::new(
            "tab",
            settings_window::FocusNext,
            Some("CayenslateSettings"),
        ),
        KeyBinding::new(
            "shift-tab",
            settings_window::FocusPrevious,
            Some("CayenslateSettings"),
        ),
        KeyBinding::new(
            "tab",
            settings_window::FocusNext,
            Some("CayenslateSettings > TextInput"),
        ),
        KeyBinding::new(
            "shift-tab",
            settings_window::FocusPrevious,
            Some("CayenslateSettings > TextInput"),
        ),
        KeyBinding::new(
            "tab",
            cayenchat_translate_ui::PanelFocusNext,
            Some("TranslatePanel"),
        ),
        KeyBinding::new(
            "shift-tab",
            cayenchat_translate_ui::PanelFocusPrevious,
            Some("TranslatePanel"),
        ),
        KeyBinding::new(
            "tab",
            cayenchat_translate_ui::PanelFocusNext,
            Some("TranslatePanel > TextInput"),
        ),
        KeyBinding::new(
            "shift-tab",
            cayenchat_translate_ui::PanelFocusPrevious,
            Some("TranslatePanel > TextInput"),
        ),
    ]);
}

#[cfg(test)]
mod tests {
    use cayenchat_translate_ui::panel::Panel;
    // Named imports: `super::*` would bring in `gpui::test`, which shadows
    // the standard `test` that `#[gpui::test]` expands to.
    use gpui::{
        AnyWindowHandle, AppContext as _, ClipboardItem, Entity, Focusable as _, Modifiers,
        MouseButton, TestAppContext, point, px,
    };

    use super::{app::Cayenslate, bind_keys};
    use crate::settings_window::SettingsView;

    const CLOSE: &str = if cfg!(target_os = "macos") {
        "cmd-w"
    } else {
        "ctrl-w"
    };

    fn open(cx: &mut TestAppContext) -> (Entity<Cayenslate>, AnyWindowHandle, AnyWindowHandle) {
        open_with(Default::default(), cx)
    }

    fn open_with(
        settings: cayenslate::Settings,
        cx: &mut TestAppContext,
    ) -> (Entity<Cayenslate>, AnyWindowHandle, AnyWindowHandle) {
        cx.update(|cx| {
            gpui_component::init(cx);
            bind_keys(cx);
        });
        let app = cx.new(|_| Cayenslate::for_test(settings));
        let panel = cx.add_window(|_, cx| Panel::new(app.downgrade(), cx));
        let settings = cx.add_window(|window, cx| SettingsView::new(app.downgrade(), window, cx));
        cx.run_until_parked();
        (app, panel.into(), settings.into())
    }

    fn press(window: AnyWindowHandle, key: &str, cx: &mut TestAppContext) {
        cx.update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window, key);
        cx.run_until_parked();
    }

    fn open_windows(cx: &mut TestAppContext) -> Vec<AnyWindowHandle> {
        cx.update(|cx| cx.windows())
    }

    /// The key closes the window in front and no other, with a text field
    /// focused (the translation window starts in its original) or not.
    #[gpui::test]
    fn the_close_key_closes_only_the_window_in_front(cx: &mut TestAppContext) {
        let (_app, panel, settings) = open(cx);
        cx.write_to_clipboard(ClipboardItem::new_string("kept".into()));
        press(panel, CLOSE, cx);
        assert_eq!(open_windows(cx), [settings]);
        press(settings, CLOSE, cx);
        assert!(open_windows(cx).is_empty());
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(clipboard.as_deref(), Some("kept"), "nothing is copied");
    }

    /// A held key repeats into the window that gets the focus: neither the
    /// close key nor Escape closes that one too.
    #[gpui::test]
    fn a_held_key_closes_no_window(cx: &mut TestAppContext) {
        let (_app, panel, settings) = open(cx);
        for window in [panel, settings] {
            for key in [CLOSE, "escape"] {
                let mut visual = gpui::VisualTestContext::from_window(window, cx);
                visual.update(|window, _| window.activate_window());
                visual.run_until_parked();
                visual.simulate_event(gpui::KeyDownEvent {
                    keystroke: gpui::Keystroke::parse(key).unwrap(),
                    is_held: true,
                    prefer_character_input: false,
                });
                visual.run_until_parked();
            }
        }
        assert_eq!(open_windows(cx).len(), 2);
    }

    /// Escape closes the settings window, never the translation window.
    #[gpui::test]
    fn escape_closes_the_settings_window_only(cx: &mut TestAppContext) {
        let (_app, panel, settings) = open(cx);
        press(panel, "escape", cx);
        assert_eq!(open_windows(cx).len(), 2);
        press(settings, "escape", cx);
        assert_eq!(open_windows(cx), [panel]);
        press(panel, "escape", cx);
        assert_eq!(open_windows(cx), [panel]);
    }

    /// The control that had the focus can leave the window (the license
    /// question's buttons do): the window's keys still reach it.
    #[gpui::test]
    fn the_keys_reach_a_window_that_lost_its_focus(cx: &mut TestAppContext) {
        let (_app, panel, settings) = open(cx);
        for (window, key) in [(panel, CLOSE), (settings, "escape")] {
            cx.update_window(window, |_, window, cx| window.blur(cx))
                .unwrap();
            press(window, key, cx);
        }
        assert!(open_windows(cx).is_empty());
    }

    /// The first Escape cancels the key recording, the second closes.
    #[gpui::test]
    fn escape_that_ends_a_key_recording_keeps_the_window(cx: &mut TestAppContext) {
        let (_app, _panel, settings) = open(cx);
        let view = settings.downcast::<SettingsView>().unwrap();
        view.update(cx, |view, window, cx| view.toggle_key_recording(window, cx))
            .unwrap();
        press(settings, "escape", cx);
        assert_eq!(open_windows(cx).len(), 2);
        assert!(
            view.read_with(cx, |view, _| view.recording.is_none())
                .unwrap()
        );
        press(settings, "escape", cx);
        assert_eq!(open_windows(cx).len(), 1);
    }

    /// The license question is answered with no before the window closes.
    #[gpui::test]
    fn escape_declines_the_license_question_first(cx: &mut TestAppContext) {
        let (_app, _panel, settings) = open(cx);
        let view = settings.downcast::<SettingsView>().unwrap();
        view.update(cx, |view, _, cx| {
            view.ask_license(cayenchat_translate::ModelId::ALL[0], cx)
        })
        .unwrap();
        press(settings, "escape", cx);
        assert_eq!(open_windows(cx).len(), 2);
        assert!(
            view.read_with(cx, |view, _| view.consent.is_none())
                .unwrap()
        );
        press(settings, "escape", cx);
        assert_eq!(open_windows(cx).len(), 1);
    }

    /// An input method's Escape ends the composition and nothing else.
    #[gpui::test]
    fn escape_while_composing_keeps_the_window(cx: &mut TestAppContext) {
        let (_app, _panel, settings) = open(cx);
        let view = settings.downcast::<SettingsView>().unwrap();
        let url = view.read_with(cx, |view, _| view.url.clone()).unwrap();
        cx.update_window(settings, |_, window, cx| {
            url.update(cx, |input, cx| {
                gpui::EntityInputHandler::replace_and_mark_text_in_range(
                    input, None, "に", None, window, cx,
                );
                window.focus(&input.focus_handle(cx), cx);
            });
        })
        .unwrap();
        press(settings, "escape", cx);
        assert_eq!(open_windows(cx).len(), 2);
    }

    /// An edit menu is closed first, also after Tab took the focus from its
    /// field.
    #[gpui::test]
    fn escape_closes_an_edit_menu_before_the_window(cx: &mut TestAppContext) {
        let (_app, _panel, settings) = open_with(
            cayenslate::Settings {
                // The server's page has the window's own text fields.
                backend: cayenchat_storage::TranslationBackend::External,
                ..Default::default()
            },
            cx,
        );
        let view = settings.downcast::<SettingsView>().unwrap();
        let url = view.read_with(cx, |view, _| view.url.clone()).unwrap();
        for tabbed in [false, true] {
            let mut visual = gpui::VisualTestContext::from_window(settings, cx);
            visual.update(|window, _| window.activate_window());
            visual.run_until_parked();
            // Down the page until the right click is in the address field.
            let height = visual.update(|window, _| window.viewport_size().height);
            let mut y = px(0.);
            while !url.read_with(cx, |input, _| input.has_menu()) {
                assert!(y < height, "the address field was not found");
                visual.simulate_mouse_down(
                    point(px(300.), y),
                    MouseButton::Right,
                    Modifiers::none(),
                );
                visual.run_until_parked();
                y += px(8.);
            }
            if tabbed {
                press(settings, "tab", cx);
            }
            press(settings, "escape", cx);
            assert!(!url.read_with(cx, |input, _| input.has_menu()));
            assert_eq!(open_windows(cx).len(), 2);
        }
    }
}
