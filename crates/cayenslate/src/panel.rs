// SPDX-License-Identifier: MPL-2.0
//! `cayenslate --panel`: have the Cayenslate window open with the text. The
//! window is started when it is not running; CayenChat is not asked.

use std::path::Path;
use std::time::{Duration, Instant};

use cayenchat_translate::Request;
use cayenchat_translate::ipc::{self, ClientError};

/// How long a window that was just started has to open its door.
const START_WAIT: Duration = Duration::from_secs(15);
const RETRY_EVERY: Duration = Duration::from_millis(100);

fn describe(error: &ClientError) -> String {
    match error {
        ClientError::NotRunning(_) => "the Cayenslate window did not open".to_owned(),
        ClientError::Refused(reason) | ClientError::Explained(reason, _) => {
            format!("the Cayenslate window refused the text ({})", reason.code())
        }
        ClientError::Io(error) => format!("could not talk to the Cayenslate window: {error}"),
        ClientError::TimedOut(_) => "the Cayenslate window did not answer".to_owned(),
    }
}

/// Sends `request` to the window listening at `path`. When nobody listens,
/// `start` starts the window and the request is sent again until `wait` has
/// passed. Any other failure is the window's answer and ends the call.
pub fn open_panel(
    path: &Path,
    request: &Request,
    start: impl FnOnce() -> Result<(), String>,
    wait: Duration,
) -> Result<(), String> {
    match ipc::open_panel(path, request) {
        Ok(()) => return Ok(()),
        Err(ClientError::NotRunning(_)) => {}
        Err(error) => return Err(describe(&error)),
    }
    start()?;
    let deadline = Instant::now() + wait;
    loop {
        std::thread::sleep(RETRY_EVERY);
        match ipc::open_panel(path, request) {
            Ok(()) => return Ok(()),
            Err(ClientError::NotRunning(_)) if Instant::now() < deadline => {}
            Err(error) => return Err(describe(&error)),
        }
    }
}

/// The wait for a window the command has started itself.
pub const fn start_wait() -> Duration {
    START_WAIT
}

/// Starts the window found beside this executable, detached from the
/// terminal.
pub fn start_window() -> Result<(), String> {
    let executable =
        std::env::current_exe().map_err(|error| format!("could not find this program: {error}"))?;
    #[cfg(unix)]
    let executable = executable.canonicalize().unwrap_or(executable);
    let program = executable
        .parent()
        .ok_or("could not find this program's folder")?
        .join(format!(
            "{}{}",
            crate::GUI_PROGRAM,
            std::env::consts::EXE_SUFFIX
        ));
    if !program.is_file() {
        return Err(format!(
            "the Cayenslate window ({}) was not found beside this program",
            crate::GUI_PROGRAM
        ));
    }
    let mut window = std::process::Command::new(&program)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("could not start the Cayenslate window: {error}"))?;
    // The background helper outlives its windows: an ended one is collected.
    std::thread::spawn(move || window.wait());
    Ok(())
}
