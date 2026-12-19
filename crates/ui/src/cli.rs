// SPDX-License-Identifier: GPL-3.0-only
//! CayenChat's host adapter for the shared translation command.
//!
//! Settings and the external server's API key remain in CayenChat's host
//! storage. The command parser and standard I/O behavior live in
//! `cayenchat-translate-cli` so another host can provide its own adapter.

use std::ffi::OsString;

use cayenchat_storage::{CredentialStore, Experimental, SecretKey, Settings, TranslationTarget};
use cayenchat_translate::{CancelToken, Error, Language, Request};

use crate::translate_daemon;
use crate::translation::{self, Server};

#[cfg(unix)]
pub use cayenchat_translate_cli::COMMAND_NAME;
pub use cayenchat_translate_cli::translate_arguments;
use cayenchat_translate_cli::{self as command, Defaults, Host};

const HELP: &str = "\
Usage: cayenchat translate [--from LANG] [--to LANG] [--model MODEL] [--panel]

Translates the text read from standard input and writes the translation to
standard output. CayenChat's experimental translation must be switched on in
its settings, with the model downloaded or an external server set up.
CayenChat itself need not be running.

Options:
  -f, --from LANG   language of the text: a code such as ja, en, zh-hans, or
                    auto to let the model detect it
  -t, --to LANG     language to translate into
  -m, --model MODEL model to translate with: 0.8b, 2b, 8b or 31b (PLaMo 3
                    Translate, Q4_K_M); it must be downloaded in CayenChat,
                    or the command fails instead of using another one
  -p, --panel       deprecated; use `cayenslate --panel` (CayenChat does not
                    forward the input)
  -h, --help        show this help

A language left out is the one of the experimental \"translate and send\"
setting (Japanese into English by default). Use --from auto to have the
language of the text detected.

Without --model the translation uses the default model of the translation
service, which Cayenslate's settings share, and runs on its device. To open the
translation panel, use the standalone Cayenslate command `cayenslate --panel`.
Do not use a `cayenslate` compatibility link made by CayenChat; it still runs
CayenChat and cannot open the panel. If that old link shadows the standalone
command, run Cayenslate by its full path or remove the link after checking its
target.
翻訳パネルを開くには、独立版 Cayenslate の `cayenslate --panel` を
使ってください。CayenChat の互換リンク `cayenslate` は CayenChat を起動するため、
パネルを開けません。古いリンクが独立版より先に見つかる場合は、リンク先を
確認して削除するか、Cayenslate をフルパスで起動してください。
";

const PANEL_MIGRATION: &str = "CayenChat no longer supports --panel; use `cayenslate --panel` from standalone Cayenslate. Do not use a CayenChat compatibility link named `cayenslate`; it cannot open the panel. If that old link shadows the standalone command, run Cayenslate by its full path or remove the link after checking its target. CayenChat does not forward the input. / CayenChat の --panel は廃止されました。独立版 Cayenslate の `cayenslate --panel` を使ってください。`cayenslate` という CayenChat の互換リンクではパネルを開けません。古いリンクが独立版より先に見つかる場合は、リンク先を確認して削除するか、Cayenslate をフルパスで起動してください。入力は転送しません。";

/// The saved settings, or why they cannot be read.
fn saved_settings() -> Result<Settings, String> {
    Ok(cayenchat_storage::load()
        .map_err(|error| format!("could not read CayenChat's settings: {error}"))?
        .unwrap_or_default())
}

/// The language defaults of "translate and send" in CayenChat's settings.
fn defaults(settings: Option<&Settings>) -> Defaults {
    let fallback = Experimental::default();
    let experimental = settings.map_or(&fallback, |settings| &settings.experimental);
    let language = |target| match target {
        TranslationTarget::Japanese => Language::Japanese,
        TranslationTarget::English => Language::English,
    };
    Defaults {
        from: language(experimental.translate_send_source),
        to: language(experimental.translate_send_target),
    }
}

/// Translates `request` with CayenChat's configured backend and credential.
fn translate_by(settings: &Settings, request: Request) -> Result<String, String> {
    let experimental = &settings.experimental;
    // The daemon cannot see the switch, so each of its clients honors it
    // (D102, D125).
    if !experimental.translation {
        return Err("the translation is switched off in CayenChat's settings".into());
    }
    let server = Server::of(experimental);
    if server.as_ref().is_some_and(|server| !server.is_set_up()) {
        return Err("the translation server is not set up in CayenChat's settings".into());
    }
    if server.is_none() && !translate_daemon::available() {
        return Err(Error::Unavailable.to_string());
    }
    let backend = settings.credential_backend;
    let read_key = move |_: &CancelToken| {
        CredentialStore::open(backend)
            .get(&SecretKey::TranslationServerKey)
            .map_err(|_| Error::Server)
    };
    let translator = translation::backend_translator(server.as_ref(), read_key)
        .ok_or("could not find the translation daemon's directories")?;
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

/// Runs the shared command with CayenChat's settings, translator and panel migration.
pub fn main(args: &[OsString]) -> i32 {
    #[cfg(windows)]
    attach_console();
    // Read once, so language defaults and the backend use the same settings.
    let settings = std::cell::LazyCell::new(saved_settings);
    command::run(
        args,
        || defaults(settings.as_ref().ok()),
        |request| translate_by(settings.as_ref()?, request),
        Host {
            help: HELP,
            panel_migration: Some(PANEL_MIGRATION),
            open_panel: |_| unreachable!("CayenChat has no translation panel"),
        },
        &mut std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    )
}

/// The Windows release build is a GUI program with no console of its own.
/// Attach to the caller when invoked from a console.
#[cfg(windows)]
fn attach_console() {
    use std::fs::OpenOptions;
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        SetStdHandle,
    };
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        for std_handle in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            if GetStdHandle(std_handle).is_null()
                && let Ok(console) = OpenOptions::new().write(true).open("CONOUT$")
            {
                // Kept open for the life of this short process.
                SetStdHandle(std_handle, console.into_raw_handle().cast());
            }
        }
    }
}

#[cfg(test)]
use cayenchat_translate_cli::{EXIT_FAILURE, EXIT_USAGE, MAX_INPUT_BYTES, ModelId, run};

#[cfg(test)]
#[path = "cli/tests.rs"]
mod tests;
