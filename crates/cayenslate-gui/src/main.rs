// SPDX-License-Identifier: GPL-3.0-only
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! `cayenslate-gui`, Cayenslate's translation window and settings (#1586).
//! It needs neither CayenChat nor an IRC server. The local model runs in the
//! translation daemon `cayenslated`, which this program starts from beside
//! itself when a translation needs it (D125).

mod app;
mod background;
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

actions!(cayenslate, [OpenSettings, Quit]);

const HELP: &str = "\
Usage: cayenslate-gui [--settings]

Opens Cayenslate's translation window. With --settings the settings window
opens as well. The cayenslate command (--panel) opens the window with a text.
";

fn main() {
    // So that CayenChat finds this install's daemon (#2066).
    cayenslate::backend::record_daemon();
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
    let quit = if cfg!(target_os = "macos") {
        "cmd-q"
    } else {
        "ctrl-q"
    };
    cx.bind_keys([
        KeyBinding::new(settings, OpenSettings, None),
        KeyBinding::new(quit, Quit, None),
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
