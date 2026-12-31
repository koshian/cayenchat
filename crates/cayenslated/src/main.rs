// SPDX-License-Identifier: MPL-2.0
//! `cayenslated`, the translation daemon (D125): one per user and
//! destination, started by a client when it needs a translation and gone when
//! nobody has asked for a while. Everything it does is in
//! `cayenchat_translate::daemon`.

use std::io::Write;
use std::process::ExitCode;

use cayenchat_translate::daemon::{self, Arguments};
use cayenchat_translate::{Device, Translator};

/// Writes CayenChat's own warnings to standard error: read when the daemon is
/// started by hand, as its clients discard it.
struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        // Not other libraries': what they quote is not checked.
        metadata.level() <= log::Level::Warn && metadata.target().starts_with("cayenchat")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            // Not `eprintln!`, which panics when there is no one to read.
            let _ = writeln!(std::io::stderr(), "cayenslated: {}", record.args());
        }
    }

    fn flush(&self) {}
}

fn main() -> ExitCode {
    if log::set_logger(&StderrLogger).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    log_to_stderr();
    // For package checks and bug reports: starts the engine as a translation on
    // the CPU (or with `gpu`, on the GPU) does, names its devices and exits,
    // without listening or reading a model.
    let check = match arguments.as_slice() {
        [first] if first == "--check-engine" => Some(Device::Cpu),
        [first, second] if first == "--check-engine" && second == "gpu" => Some(Device::Gpu),
        _ => None,
    };
    if let Some(device) = check {
        return match cayenchat_translate::engine_devices(device) {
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
        eprintln!("       cayenslated --check-engine [gpu]");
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

/// The engine's own warnings and notes (which modules were left out and why,
/// which GPU is used) on stderr, for `--check-engine` and a daemon run by
/// hand. No other crate's: theirs are not written with the chat in mind.
fn log_to_stderr() {
    struct Stderr;
    impl log::Log for Stderr {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() <= log::Level::Info
                && metadata.target().starts_with("cayenchat_translate")
        }
        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata()) {
                // Not `eprintln!`, which panics when there is no one to read.
                use std::io::Write;
                let _ = writeln!(std::io::stderr(), "cayenslated: {}", record.args());
            }
        }
        fn flush(&self) {}
    }
    if log::set_logger(&Stderr).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}
