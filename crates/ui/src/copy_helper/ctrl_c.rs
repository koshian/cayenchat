// SPDX-License-Identifier: GPL-3.0-only
//! The double copy of Windows (#1271): only a change of the clipboard that
//! comes while Ctrl and C are down is a copy, and two such copies, with C let
//! go between them, are a double copy. One copy can make several changes (the
//! clipboard history, other programs), so their number alone says nothing.
//!
//! No Windows call is made here: the keys and the times are handed in.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::INTERVAL;

/// How often the keys are looked at while C is awaited to be let go.
const POLL: Duration = Duration::from_millis(10);

/// The two keys that are looked at, and no other: whether each is down.
#[derive(Clone, Copy)]
pub(super) struct Keys {
    pub(super) control: bool,
    pub(super) c: bool,
}

#[derive(Default)]
enum Step {
    #[default]
    Idle,
    /// The first copy was at this time; C has not been let go since.
    Held(Instant),
    /// C was let go after the first copy, which was at this time.
    Released(Instant),
}

/// Tells a double Ctrl+C from single ones: a copy, C let go, and another copy
/// within [`INTERVAL`] of the first.
#[derive(Default)]
pub(super) struct DoubleCtrlC {
    step: Step,
}

impl DoubleCtrlC {
    /// The clipboard changed at `at` with the keys as given. True when this
    /// completes a double copy, which ends the sequence.
    pub(super) fn changed(&mut self, at: Instant, keys: Keys) -> bool {
        if !(keys.control && keys.c) {
            return false;
        }
        let recent = |first: Instant| at.saturating_duration_since(first) <= INTERVAL;
        match self.step {
            // Still the same press of C.
            Step::Held(first) if recent(first) => false,
            Step::Released(first) if recent(first) => {
                self.step = Step::Idle;
                true
            }
            _ => {
                self.step = Step::Held(at);
                false
            }
        }
    }

    /// The keys looked at `at`, while [`Self::awaits_release`]. C not let go
    /// within [`INTERVAL`] of the first copy starts over.
    pub(super) fn looked(&mut self, at: Instant, keys: Keys) {
        if let Step::Held(first) = self.step {
            if at.saturating_duration_since(first) > INTERVAL {
                self.step = Step::Idle;
            } else if !keys.c {
                self.step = Step::Released(first);
            }
        }
    }

    pub(super) fn awaits_release(&self) -> bool {
        matches!(self.step, Step::Held(_))
    }
}

/// Waits for the next double Ctrl+C among `changes` (each with its time and
/// the keys then). `keys` is asked only between a first copy and the letting
/// go of C, every [`POLL`]. False when the changes are over.
pub(super) fn next_double(
    changes: &Receiver<(Instant, Keys)>,
    mut keys: impl FnMut() -> Keys,
) -> bool {
    let mut detector = DoubleCtrlC::default();
    loop {
        let change = if detector.awaits_release() {
            changes.recv_timeout(POLL)
        } else {
            changes.recv().map_err(RecvTimeoutError::from)
        };
        match change {
            Ok((at, then)) => {
                if detector.changed(at, then) {
                    return true;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let now = keys();
                detector.looked(Instant::now(), now);
            }
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}
