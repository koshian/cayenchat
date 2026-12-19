// SPDX-License-Identifier: MPL-2.0
//! `cayenslated`, the translation daemon (D125): one per user and
//! destination, started by a client when it needs a translation and gone when
//! nobody has asked for a while. Everything it does is in
//! `cayenchat_translate::daemon`.

use std::process::ExitCode;

use cayenchat_translate::Translator;
use cayenchat_translate::daemon::{self, Arguments};

fn main() -> ExitCode {
    let Some(arguments) = Arguments::parse(std::env::args_os().skip(1)) else {
        eprintln!(
            "usage: cayenslated --endpoint <path> --models <absolute directory> [--idle-ms <n>] [--credentials <system|local-file>]"
        );
        return ExitCode::from(2);
    };
    // A panic's message can quote the text being translated: say only where.
    std::panic::set_hook(Box::new(|panic| {
        if let Some(location) = panic.location() {
            eprintln!("cayenslated: panic at {location}");
        }
    }));
    let credentials = arguments.credentials;
    let translator = Translator::new(arguments.models.clone());
    match daemon::serve(
        &arguments.endpoint,
        translator,
        &arguments.models,
        arguments.idle,
        daemon::credentials_in(credentials),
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
