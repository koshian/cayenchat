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

use cayenchat_translate_cli::{self as command, Defaults};
pub use cayenchat_translate_cli::{COMMAND_NAME, translate_arguments};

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
    translator.set_device(translation::engine_device(experimental.translation_device));
    let request = Request {
        model: request
            .model
            .or(Some(translation::model_id(experimental.translation_model))),
        ..request
    };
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

/// Runs the shared command with CayenChat's settings, translator and IPC path.
pub fn main(args: &[OsString]) -> i32 {
    #[cfg(windows)]
    attach_console();
    // Read once, so language defaults and the backend use the same settings.
    let settings = std::cell::LazyCell::new(saved_settings);
    command::run(
        args,
        || defaults(settings.as_ref().ok()),
        |request| translate_by(settings.as_ref()?, request),
        &cayenchat_storage::translation_ipc_path(),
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
