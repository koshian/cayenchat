// SPDX-License-Identifier: MPL-2.0
//! `cayenchatd`: CayenChat without a desktop. It connects the servers marked
//! to connect at startup, keeps their conversation logs and serves the
//! read-only WebUI, using the settings and credentials of the desktop app.

use cayenchat_headless::host;
#[cfg(test)]
mod host_tests;

use std::{path::PathBuf, process::ExitCode};

use cayenchat_storage::CredentialStore;

const USAGE: &str = "\
Usage: cayenchatd [--webui-assets DIR]

Connects the servers marked \"connect on startup\" in CayenChat's settings and
serves the WebUI when the settings enable it. Stop it with Ctrl+C or SIGTERM.

  --webui-assets DIR  the WebUI files (default: \"webui\" beside this program,
                      or ../share/cayenchat/webui)
  --help              show this and exit
  --version           show the version and exit
";

fn main() -> ExitCode {
    let mut assets = None;
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.to_str() {
            Some("--help") => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            Some("--version") => {
                println!("cayenchatd {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            Some("--webui-assets") => match arguments.next() {
                Some(directory) => assets = Some(PathBuf::from(directory)),
                None => return usage_error(),
            },
            _ => return usage_error(),
        }
    }
    match start(assets) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            host::report(&error);
            ExitCode::FAILURE
        }
    }
}

fn usage_error() -> ExitCode {
    eprint!("{USAGE}");
    ExitCode::from(2)
}

/// The assets directory installed with the program, if there is one.
fn installed_assets() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let directory = program.parent()?;
    [
        directory.join("webui"),
        directory.join("../share/cayenchat/webui"),
    ]
    .into_iter()
    .find(|candidate| candidate.join("index.html").is_file())
}

fn start(assets: Option<PathBuf>) -> Result<(), String> {
    let path = cayenchat_storage::settings_path()?;
    let settings = cayenchat_runtime::load_settings()?.ok_or_else(|| {
        format!(
            "There is no settings file at {}. See HEADLESS.md for how to make one.",
            path.display()
        )
    })?;
    host::report(&format!("settings: {}", path.display()));
    let store = CredentialStore::open(settings.credential_backend);
    let assets = assets.or_else(installed_assets);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        // Installed before anything connects, so that a stop always sends QUIT.
        let stop = stop_signal().map_err(|error| error.to_string())?;
        host::run(settings, &store, assets.as_deref(), stop).await
    })
}

/// Resolves when the process is asked to end.
#[cfg(unix)]
fn stop_signal() -> std::io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hangup = signal(SignalKind::hangup())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
            _ = hangup.recv() => {}
        }
    })
}

#[cfg(not(unix))]
fn stop_signal() -> std::io::Result<impl Future<Output = ()>> {
    Ok(async {
        let _ = tokio::signal::ctrl_c().await;
    })
}
