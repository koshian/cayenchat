// SPDX-License-Identifier: MPL-2.0
//! `cayenslate`, Cayenslate's command line (#1586): translates the text read
//! from standard input with Cayenslate's own settings. It is an executable of
//! its own, not a link to an app, and needs neither CayenChat nor the window,
//! except for `--panel`, which starts the window.

use std::ffi::OsString;
use std::process::ExitCode;

use cayenchat_translate::{CancelToken, Error, Request};
use cayenchat_translate_cli::{self as command, Defaults, Host};
use cayenslate::{Settings, backend, panel, settings};

const HELP: &str = "\
Usage: cayenslate [--from LANG] [--to LANG] [--model MODEL] [--panel]

Translates the text read from standard input and writes the translation to
standard output. The model must be downloaded in Cayenslate's window, or an
external server set up there. The window need not be running, except for
--panel.

Options:
  -f, --from LANG   language of the text: a code such as ja, en, zh-hans, or
                    auto to let the model detect it
  -t, --to LANG     language to translate into
  -m, --model MODEL model to translate with: 0.8b, 2b, 8b or 31b (PLaMo 3
                    Translate, Q4_K_M); it must be downloaded in Cayenslate,
                    or the command fails instead of using another one
  -p, --panel       open the text in Cayenslate's translation window instead
                    of printing the translation
  -h, --help        show this help

A language left out is the one of Cayenslate's settings (Japanese into
English by default). Use --from auto to have the language of the text
detected.

Without --model the translation uses the default model of the translation
service, which CayenChat's settings share, and runs on its device. With
--panel it uses the model selected in the open translation window; a new
window starts with the model of the settings.
";

/// The language defaults of the settings, or the built-in ones when they
/// cannot be read (the translation then reports that).
fn defaults(settings: Option<&Settings>) -> Defaults {
    let fallback = Settings::default();
    let settings = settings.unwrap_or(&fallback);
    Defaults {
        from: settings.source_language(),
        to: settings.target_language(),
    }
}

/// Translates `request` with Cayenslate's configured backend.
fn translate_by(settings: &Settings, request: Request) -> Result<String, String> {
    let translator = backend::translator(settings).map_err(|error| match error {
        Error::Server => "the translation server is not set up in Cayenslate's settings".into(),
        error => error.to_string(),
    })?;
    let (done, result) = std::sync::mpsc::channel();
    translator
        .submit(request, CancelToken::new(), move |translated| {
            let _ = done.send(translated);
        })
        .map_err(|error| error.to_string())?;
    result
        .recv()
        .map_err(|_| "the translation stopped unexpectedly".to_owned())?
        .map_err(|error| error.to_string())
}

fn main() -> ExitCode {
    // So that CayenChat finds this install's daemon (#2066).
    // A failure is logged; the settings window shows it.
    let _ = backend::record_daemon();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // Read once, so language defaults and the backend use the same settings.
    let settings = std::cell::LazyCell::new(settings::load);
    let status = command::run(
        &args,
        || defaults(settings.as_ref().ok()),
        |request| translate_by(settings.as_ref()?, request),
        Host {
            name: "cayenslate",
            help: HELP,
            panel_migration: None,
            open_panel: |request: Request| {
                let path = cayenchat_storage::cayenslate_ipc_path()?;
                panel::open_panel(&path, &request, panel::start_window, panel::start_wait())
            },
        },
        &mut std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    );
    ExitCode::from(u8::try_from(status).unwrap_or(1))
}
