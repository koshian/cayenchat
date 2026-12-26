// SPDX-License-Identifier: MPL-2.0
//! `cayenslated`, the translation daemon (D125): one per user and
//! destination, started by a client when it needs a translation and gone when
//! nobody has asked for a while. Everything it does is in
//! `cayenchat_translate::daemon`.

use std::process::ExitCode;

use cayenchat_translate::Translator;
use cayenchat_translate::daemon::{self, Arguments};

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    // For package checks and bug reports: starts the engine, names its devices
    // and exits, without listening or reading a model.
    if arguments == ["--check-engine"] {
        return match cayenchat_translate::engine_devices() {
            Ok(devices) => {
                devices.iter().for_each(|device| println!("{device}"));
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("cayenslated: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let Some(arguments) = Arguments::parse(arguments) else {
        eprintln!(
            "usage: cayenslated --endpoint <path> --models <absolute directory> [--idle-ms <n>]"
        );
        eprintln!("       cayenslated --check-engine");
        return ExitCode::from(2);
    };
    // A panic's message can quote the text being translated: say only where.
    std::panic::set_hook(Box::new(|panic| {
        if let Some(location) = panic.location() {
            eprintln!("cayenslated: panic at {location}");
        }
    }));
    let translator = Translator::new(arguments.models.clone());
    match daemon::serve(
        &arguments.endpoint,
        translator,
        &arguments.models,
        arguments.idle,
        std::sync::Arc::new(cayenchat_storage::CredentialStore::open),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        // Another daemon has the endpoint, which is what the caller wants.
        Err(error) if daemon::is_taken(&error) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("cayenslated: could not listen: {error}");
            ExitCode::FAILURE
        }
    }
}
