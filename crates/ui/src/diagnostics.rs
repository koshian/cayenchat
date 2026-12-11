// SPDX-License-Identifier: GPL-3.0-only
//! Minimal stderr logger so GPUI's own warnings and errors (renderer, display
//! server, fonts) are visible. Without one, the `log` records are dropped and
//! platform failures, especially on Linux, leave no trace.

use crate::file_dialog;
use cayenchat_storage::Experimental;
use log::{LevelFilter, Log, Metadata, Record};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

// Changing stderr is process-wide. Only configure() changes it; the stderr
// lock also serializes the change with Rust's ordinary stderr writers.
static OUTPUT: Mutex<Output> = Mutex::new(Output {
    redirect: None,
    path: None,
});

struct Output {
    redirect: Option<platform::Redirect>,
    path: Option<PathBuf>,
}

pub fn configuration() -> Experimental {
    let output = OUTPUT.lock().unwrap_or_else(|error| error.into_inner());
    Experimental {
        debug_logging: output.path.is_some(),
        stderr_file: output.path.clone(),
        ..Experimental::default()
    }
}

/// Redirect actual stderr, including eprintln! and the default panic hook.
/// Open the replacement before changing anything; a failed switch keeps the
/// current destination. Existing logs are appended, never truncated.
pub fn configure(settings: &Experimental) -> Result<(), String> {
    let mut output = OUTPUT.lock().unwrap_or_else(|error| error.into_inner());
    let path = if settings.debug_logging {
        let path = settings
            .stderr_file
            .as_ref()
            .ok_or("No log file selected")?;
        if !path.is_absolute() {
            return Err("The log file path must be absolute".into());
        }
        Some(path)
    } else {
        None
    };
    if output.path.as_ref() == path {
        return Ok(());
    }
    let result = (|| -> io::Result<()> {
        let file = path.map(|path| open_log(path)).transpose()?;
        let mut stderr = io::stderr().lock();
        stderr.flush()?;
        match (output.redirect.as_mut(), file) {
            (Some(redirect), Some(file)) => redirect.replace(file)?,
            (None, Some(file)) => output.redirect = Some(platform::Redirect::new(file)?),
            (Some(redirect), None) => {
                redirect.restore()?;
                output.redirect = None;
            }
            (None, None) => {}
        }
        output.path = path.cloned();
        log::set_max_level(if path.is_some() {
            LevelFilter::Debug
        } else {
            environment_level()
        });
        if path.is_some() {
            let _ = writeln!(
                stderr,
                "[CayenChat {}] Debug stderr logging enabled ({})",
                env!("CARGO_PKG_VERSION"),
                jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S%.9f%:z")
            );
        }
        Ok(())
    })();
    result.map_err(|error| match path {
        Some(path) => format!("{}: {error}", path.display()),
        None => error.to_string(),
    })
}

/// Opens a log file for appending. The path may be a saved setting whose file
/// has since been replaced: startup must not wait for a FIFO's reader, and
/// only a regular file may become stderr (`file_dialog::open_regular`).
fn open_log(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    file_dialog::open_regular(options, path)
}

fn environment_level() -> LevelFilter {
    std::env::var("RUST_LOG")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(LevelFilter::Warn)
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::fd::{AsFd, AsRawFd, OwnedFd};

    pub(super) struct Redirect {
        original: OwnedFd,
    }

    impl Redirect {
        pub(super) fn new(file: File) -> io::Result<Self> {
            let original = io::stderr().as_fd().try_clone_to_owned()?;
            let mut redirect = Self { original };
            redirect.replace(file)?;
            Ok(redirect)
        }

        pub(super) fn replace(&mut self, file: File) -> io::Result<()> {
            duplicate_to_stderr(file.as_raw_fd())
        }

        pub(super) fn restore(&self) -> io::Result<()> {
            duplicate_to_stderr(self.original.as_raw_fd())
        }
    }

    fn duplicate_to_stderr(fd: std::os::fd::RawFd) -> io::Result<()> {
        // SAFETY: fd is borrowed from a live File/OwnedFd. dup2 atomically
        // replaces descriptor 2; the new descriptor outlives that borrow.
        if unsafe { libc::dup2(fd, libc::STDERR_FILENO) } == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::HANDLE,
        System::Console::{GetStdHandle, STD_ERROR_HANDLE, SetStdHandle},
    };

    pub(super) struct Redirect {
        // This is a borrowed process handle, possibly NULL in a GUI build.
        // Store its value without taking ownership or closing it.
        original: isize,
        file: File,
    }

    impl Redirect {
        pub(super) fn new(file: File) -> io::Result<Self> {
            // SAFETY: querying the process handle does not transfer ownership.
            let original = unsafe { GetStdHandle(STD_ERROR_HANDLE) } as isize;
            set(file.as_raw_handle())?;
            Ok(Self { original, file })
        }

        pub(super) fn replace(&mut self, file: File) -> io::Result<()> {
            set(file.as_raw_handle())?;
            self.file = file;
            Ok(())
        }

        pub(super) fn restore(&self) -> io::Result<()> {
            set(self.original as HANDLE)
        }
    }

    fn set(handle: HANDLE) -> io::Result<()> {
        // SAFETY: the replacement File stays alive until stderr is changed
        // again. The original borrowed process handle (including NULL) is
        // preserved. No console is allocated or attached.
        if unsafe { SetStdHandle(STD_ERROR_HANDLE, handle) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

struct StderrLogger;

/// Crates that handle credentials or authenticated requests. Their debug
/// output describes requests, raw IRC commands and credential entries, so it
/// stays off even with `RUST_LOG=trace`; warnings and errors still appear.
const QUIET_TARGETS: [&str; 10] = [
    "irc",
    "ureq",
    "ureq_proto",
    "keyring_core",
    "rustls",
    "keyring",
    "apple_native_keyring_store",
    "windows_native_keyring_store",
    "zbus_secret_service_keyring_store",
    "secret_service",
];

fn in_targets(targets: &[&str], target: &str) -> bool {
    targets
        .iter()
        .any(|name| target == *name || target.starts_with(&format!("{name}::")))
}

fn quiet(target: &str) -> bool {
    in_targets(&QUIET_TARGETS, target)
}

/// Crates whose trace output carries the text being shaped (cosmic-text logs
/// each line, typed text included). Only trace is dropped: their debug
/// output holds no text and helps with font fallback problems.
const QUIET_TRACE_TARGETS: [&str; 1] = ["cosmic_text"];

fn quiet_trace(level: log::Level, target: &str) -> bool {
    level == log::Level::Trace && in_targets(&QUIET_TRACE_TARGETS, target)
}

impl Log for StderrLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::max_level()
            && (metadata.level() <= log::Level::Warn || !quiet(metadata.target()))
            && !quiet_trace(metadata.level(), metadata.target())
    }

    fn log(&self, record: &Record) {
        // The Windows backend's IME measurement goes to its own file (#1430).
        #[cfg(feature = "test-build")]
        if record.target() == crate::ime_trace::TARGET {
            crate::ime_trace::record(record.args());
            return;
        }
        if self.enabled(record.metadata()) {
            // A full disk must not panic while reporting another error.
            let _ = writeln!(
                io::stderr().lock(),
                "[{} {}] {}",
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {}
}

/// Installs the logger. `RUST_LOG=error|warn|info|debug|trace|off` sets the
/// level; the default is `warn`.
pub fn init() {
    let level = environment_level();
    if log::set_logger(&StderrLogger).is_ok() {
        log::set_max_level(level);
    }
}

#[cfg(test)]
mod tests {
    use super::quiet;

    // Run redirection in a child so the parallel test harness keeps its stderr.
    #[test]
    fn redirects_stderr_and_restores_it_without_truncating_logs() {
        run_stderr_child(false);
    }

    #[cfg(windows)]
    #[test]
    fn redirects_stderr_without_a_console_handle() {
        run_stderr_child(true);
    }

    fn run_stderr_child(detached: bool) {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("日本語 debug.log");
        std::fs::write(&first, "existing log\n").unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "diagnostics::tests::stderr_child", "--nocapture"])
            .env("CAYENCHAT_STDERR_TEST_DIR", directory.path())
            .env(
                "CAYENCHAT_STDERR_TEST_DETACHED",
                if detached { "1" } else { "0" },
            )
            .env("RUST_LOG", "warn")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let first = std::fs::read_to_string(first).unwrap();
        let second = std::fs::read_to_string(directory.path().join("second.log")).unwrap();
        assert!(first.starts_with("existing log\n"));
        for marker in [
            "direct stderr 日本語",
            "debug marker",
            "panic marker",
            "failed switch preserved",
            "reenabled marker",
        ] {
            assert!(first.contains(marker), "missing {marker}: {first}");
        }
        assert!(!first.contains("secret marker"));
        assert!(!first.contains("second file marker"));
        assert!(!first.contains("restored stderr marker"));
        assert!(second.contains("second file marker"));
        assert!(!second.contains("restored stderr marker"));
        if !detached {
            assert!(String::from_utf8_lossy(&output.stderr).contains("restored stderr marker"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(directory.path().join("second.log"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0);
        }
    }

    #[test]
    fn stderr_child() {
        use super::*;
        let Some(directory) = std::env::var_os("CAYENCHAT_STDERR_TEST_DIR") else {
            return;
        };
        let directory = PathBuf::from(directory);
        #[cfg(windows)]
        if std::env::var("CAYENCHAT_STDERR_TEST_DETACHED").as_deref() == Ok("1") {
            use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};
            // SAFETY: this isolated child simulates a GUI launch with no stderr.
            assert_ne!(
                unsafe { SetStdHandle(STD_ERROR_HANDLE, std::ptr::null_mut()) },
                0
            );
        }
        init();
        configure(&Experimental::default()).unwrap();
        let first = Experimental {
            debug_logging: true,
            stderr_file: Some(directory.join("日本語 debug.log")),
            ..Experimental::default()
        };
        configure(&first).unwrap();
        assert_eq!(configuration(), first);
        eprintln!("direct stderr 日本語");
        log::debug!("debug marker");
        log::debug!(target: "irc::client", "secret marker");
        log::debug!(target: "ureq", "secret marker");
        let _ = std::panic::catch_unwind(|| panic!("panic marker"));
        let invalid = Experimental {
            debug_logging: true,
            stderr_file: Some(directory.join("missing").join("log")),
            ..Experimental::default()
        };
        assert!(configure(&invalid).is_err());
        assert_eq!(configuration(), first);
        eprintln!("failed switch preserved");
        #[cfg(unix)]
        {
            use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
            let path = directory.join("fifo");
            let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            // SAFETY: name is a NUL-terminated string that outlives the call.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            let fifo = Experimental {
                debug_logging: true,
                stderr_file: Some(path.clone()),
                ..Experimental::default()
            };
            // Without a reader the open fails instead of waiting for one;
            // with a reader it succeeds and the file type is refused.
            assert!(configure(&fifo).is_err());
            let _reader = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path)
                .unwrap();
            assert!(
                configure(&fifo)
                    .unwrap_err()
                    .ends_with("Not a regular file")
            );
            assert_eq!(configuration(), first);
        }
        configure(&Experimental {
            debug_logging: true,
            stderr_file: Some(directory.join("second.log")),
            ..Experimental::default()
        })
        .unwrap();
        eprintln!("second file marker");
        configure(&Experimental::default()).unwrap();
        assert_eq!(log::max_level(), LevelFilter::Warn);
        eprintln!("restored stderr marker");
        configure(&first).unwrap();
        eprintln!("reenabled marker");
        configure(&Experimental::default()).unwrap();
    }

    #[test]
    fn credential_and_http_crates_are_quiet() {
        assert!(quiet("ureq::run"));
        assert!(quiet("ureq_proto::util"));
        assert!(quiet("keyring_core"));
        assert!(quiet("keyring"));
        assert!(!quiet("gpui::window"));
        assert!(!quiet("ureqx"));
    }

    #[test]
    fn irc_wire_log_targets_are_quiet() {
        // irc logs unredacted PASS and AUTHENTICATE here, independently of
        // the application's redacted connection transcript.
        assert!(quiet("irc"));
        assert!(quiet("irc::client"));
        assert!(quiet("irc::client::transport"));
        assert!(!quiet("cayenchat_irc_core"));
        assert!(!quiet("irc_other"));
    }

    #[test]
    fn cosmic_text_trace_is_dropped_but_debug_is_kept() {
        use super::{Log, StderrLogger};
        use log::{Level, Metadata};
        let enabled = |level, target| {
            log::set_max_level(log::LevelFilter::Trace);
            StderrLogger.enabled(&Metadata::builder().level(level).target(target).build())
        };
        assert!(!enabled(Level::Trace, "cosmic_text"));
        assert!(!enabled(Level::Trace, "cosmic_text::shape"));
        assert!(enabled(Level::Debug, "cosmic_text"));
        assert!(enabled(Level::Debug, "cosmic_text::font::fallback"));
        assert!(enabled(Level::Warn, "cosmic_text::shape"));
        assert!(enabled(Level::Trace, "gpui::window"));
        assert!(enabled(Level::Trace, "cosmic_text_other"));
    }
}
