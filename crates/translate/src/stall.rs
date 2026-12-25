// SPDX-License-Identifier: MPL-2.0
//! Watching for work of the daemon that was to end and did not (D125): an
//! engine that does not return from a load or a computation cannot be stopped,
//! so only the end of the process frees the processor and the memory.

use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

/// How long to wait for what was to end, and what to do when it has not.
#[derive(Clone)]
pub(crate) struct Stall {
    pub(crate) after: Duration,
    pub(crate) stalled: Arc<dyn Fn() + Send + Sync>,
}

/// Held while the watched work runs; dropping it ends the watch.
pub(crate) type Watch = mpsc::Sender<()>;

impl Stall {
    /// Ends the process, saying why, when the work takes longer than `after`.
    pub(crate) fn exiting(after: Duration) -> Self {
        Self {
            after,
            stalled: Arc::new(|| {
                // Not `eprintln!`, which panics when there is no one to read.
                let _ = writeln!(
                    std::io::stderr(),
                    "cayenslated: the translation engine did not return; exiting"
                );
                exit_now();
            }),
        }
    }

    /// Starts the time on a thread of its own, which ends with the watch.
    pub(crate) fn watch(&self) -> Option<Watch> {
        let (watch, ended) = mpsc::channel::<()>();
        let stall = self.clone();
        let spawned = thread::Builder::new()
            .name("translate-stall".into())
            .spawn(move || {
                if ended.recv_timeout(stall.after) == Err(RecvTimeoutError::Timeout) {
                    (stall.stalled)();
                }
            });
        match spawned {
            Ok(_) => Some(watch),
            Err(error) => {
                log::warn!("translation is not watched: {error}");
                None
            }
        }
    }
}

/// Ends the process without exit handlers and static destructors (those of
/// llama.cpp and GPU drivers among them), which may wait for the stuck thread.
/// The system releases the locks; a socket left behind is replaced as after a
/// crash.
fn exit_now() -> ! {
    #[cfg(unix)]
    // SAFETY: ends the process; nothing is run or returned to.
    unsafe {
        libc::_exit(1)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: the pseudo handle of this process is always valid.
        unsafe { TerminateProcess(GetCurrentProcess(), 1) };
    }
    #[allow(unreachable_code)]
    {
        std::process::abort()
    }
}
