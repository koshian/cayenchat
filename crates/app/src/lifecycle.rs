// SPDX-License-Identifier: MPL-2.0
//! When one server's connection is retried, watched and given up.
//!
//! A [`Lifecycle`] is kept by the host next to the connection it owns, one
//! per server. It reads no clock and opens nothing: it answers what the host
//! reports with what to do next, and the host runs the timers and the
//! network. A result that arrives late is recognised by the number it was
//! started with: the connection generation ([`Lifecycle::generation`]) for
//! what belongs to one connection, the attempt ([`Lifecycle::new_attempt`])
//! for what leads to the next one.

use std::time::Duration;

/// The waits before the first, second… automatic retry; the last repeats.
const RETRY_DELAYS: [Duration; 5] = [
    Duration::from_secs(3),
    Duration::from_secs(6),
    Duration::from_secs(12),
    Duration::from_secs(24),
    Duration::from_secs(30),
];
/// When a connection that is still opening is reported as stalled, from its
/// start.
const STALL_DEADLINES: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(15)];

/// Something to report back to [`Lifecycle::timer_due`] when its time comes.
/// Timers are never cancelled: one that is stale is ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timer {
    /// The automatic retry scheduled with this attempt.
    Retry { attempt: u64 },
    /// The `report`th check (from 0) that the connection of `generation`
    /// has got through.
    Stall { generation: u64, report: usize },
}

/// What the host does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Call [`Lifecycle::timer_due`] with `timer` once `after` has passed.
    StartTimer { timer: Timer, after: Duration },
    /// Call [`Lifecycle::timer_due`] with `timer` once `since_start` has
    /// passed since the current connection was started, or at once when it
    /// already has: a late report does not put off the next one.
    StartStallTimer { timer: Timer, since_start: Duration },
    /// Connect again with the last configuration.
    Reconnect,
    /// Say that the transport has not answered yet.
    ReportStall,
}

/// What stopping at the user's request takes ([`Lifecycle::disconnect`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// End the connection.
    Disconnect,
    /// There is none; the scheduled retry will not run.
    RetryCancelled,
    Nothing,
}

/// What the machine going to sleep takes ([`Lifecycle::sleep`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sleep {
    /// The user ended it, or it is already held for a wake-up.
    LeftAlone { by_user: bool },
    /// The scheduled retry, or the one reading its passwords, is held until
    /// the wake-up.
    RetryHeld,
    /// No connection and none scheduled.
    NoConnection,
    /// Quit and end the connection; the wake-up brings it back.
    Quit,
}

/// What waking from sleep takes ([`Lifecycle::wake`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// The user ended it.
    LeftAlone,
    /// It was ended for the sleep: connect again.
    Reconnect,
    /// Nothing ended it: ask the server to show it is still there.
    Check,
}

/// The connection state of one server that outlives each connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lifecycle {
    generation: u64,
    attempt: u64,
    /// Automatic retries since the last registration.
    retries: usize,
    retry_pending: bool,
    /// The latest attempt is reading what it connects with.
    reading: bool,
    manual_disconnect: bool,
    asleep: bool,
    /// The transport of the current connection has not answered yet.
    opening: bool,
    stall_reports: usize,
}

impl Lifecycle {
    /// Numbers the current connection. It changes when the connection is
    /// replaced or closed for good, so that what was started for an earlier
    /// one can be discarded.
    ///
    /// Every path that changes the destination of a connection must go
    /// through [`Lifecycle::close`] or [`Lifecycle::connecting`]: some
    /// results are matched by this number alone.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.generation == generation
    }

    pub fn retry_pending(&self) -> bool {
        self.retry_pending
    }

    /// The user ended the connection, so nothing brings it back.
    pub fn manual_disconnect(&self) -> bool {
        self.manual_disconnect
    }

    /// Ended or held for a sleep, until the wake-up.
    pub fn asleep(&self) -> bool {
        self.asleep
    }

    /// The transport of the current connection has not answered yet.
    pub fn opening(&self) -> bool {
        self.opening
    }

    /// The connection is over for good: replaced by the user's, removed, or
    /// the program is quitting. No retry runs afterwards.
    pub fn close(&mut self) {
        self.manual_disconnect = true;
        self.asleep = false;
        self.cancel_retry();
        self.generation += 1;
    }

    /// The user connects the server anew, after [`Lifecycle::close`] of what
    /// it had: retries start over. [`Lifecycle::connecting`] does not follow.
    pub fn connect_anew(&mut self) {
        self.manual_disconnect = false;
        self.retries = 0;
        self.open();
    }

    /// The user asks for the server again, to be connected with the last
    /// configuration: retries start over.
    pub fn reconnect_requested(&mut self) {
        self.manual_disconnect = false;
        self.retries = 0;
        self.cancel_retry();
    }

    /// A connection with the last configuration replaces the current one.
    pub fn connecting(&mut self) {
        self.retry_pending = false;
        self.asleep = false;
        self.generation += 1;
        self.open();
    }

    fn open(&mut self) {
        self.opening = true;
        self.stall_reports = 0;
    }

    /// The connection was started: watch that it gets through.
    pub fn watch(&self) -> Effect {
        self.stall_timer(0)
    }

    fn stall_timer(&self, report: usize) -> Effect {
        Effect::StartStallTimer {
            timer: Timer::Stall {
                generation: self.generation,
                report,
            },
            since_start: STALL_DEADLINES[report],
        }
    }

    pub fn transport_up(&mut self) {
        self.opening = false;
    }

    pub fn registered(&mut self) {
        self.opening = false;
        self.retries = 0;
    }

    /// The connection ended, or could not be started.
    pub fn ended(&mut self) {
        self.opening = false;
    }

    /// The connection was closed from this side (Disconnect, `/quit`). Unless
    /// it was for a sleep, that was the user's doing.
    pub fn closed_by_us(&mut self) {
        if !self.asleep {
            self.manual_disconnect = true;
        }
    }

    /// Schedules the automatic retry of a lost connection, unless the user
    /// ended it, the wake-up brings it back, or there is nothing to connect
    /// with (`configured`).
    pub fn schedule_retry(&mut self, configured: bool) -> Option<Effect> {
        if self.manual_disconnect || self.asleep || !configured {
            return None;
        }
        let after = RETRY_DELAYS[self.retries.min(RETRY_DELAYS.len() - 1)];
        self.retries = self.retries.saturating_add(1);
        let attempt = self.new_attempt();
        self.retry_pending = true;
        Some(Effect::StartTimer {
            timer: Timer::Retry { attempt },
            after,
        })
    }

    /// Starts an attempt to connect, which makes the earlier ones and a
    /// scheduled retry stale.
    pub fn new_attempt(&mut self) -> u64 {
        self.cancel_retry();
        self.attempt
    }

    /// Nothing newer (an attempt, Disconnect, Connect) has replaced
    /// `attempt`.
    pub fn is_latest_attempt(&self, attempt: u64) -> bool {
        self.attempt == attempt
    }

    /// `attempt` is the latest and the user has not ended the connection.
    pub fn attempt_wanted(&self, attempt: u64) -> bool {
        self.is_latest_attempt(attempt) && !self.manual_disconnect
    }

    /// The latest attempt connects once what it is reading (stored passwords)
    /// is in, so until [`Lifecycle::read_done`] a sleep holds it like a
    /// scheduled retry. An attempt that can only end in asking or in an error
    /// is not reported.
    pub fn connect_after_read(&mut self) {
        self.reading = true;
    }

    /// The read of the latest attempt is over.
    pub fn read_done(&mut self) {
        self.reading = false;
    }

    fn cancel_retry(&mut self) {
        self.retry_pending = false;
        self.reading = false;
        self.attempt += 1;
    }

    /// A timer's time came; `connected` is whether the server has a
    /// connection now. A stale timer asks for nothing.
    pub fn timer_due(&mut self, timer: Timer, connected: bool) -> Vec<Effect> {
        match timer {
            Timer::Retry { attempt } => {
                if self.attempt_wanted(attempt) && !self.asleep && !connected {
                    vec![Effect::Reconnect]
                } else {
                    Vec::new()
                }
            }
            Timer::Stall { generation, report } => {
                if !self.is_current(generation) || !self.opening || report != self.stall_reports {
                    return Vec::new();
                }
                self.stall_reports += 1;
                let mut effects = vec![Effect::ReportStall];
                if self.stall_reports < STALL_DEADLINES.len() {
                    effects.push(self.stall_timer(self.stall_reports));
                }
                effects
            }
        }
    }

    /// The user disconnects, or gives up an attempt.
    pub fn disconnect(&mut self, connected: bool) -> Stop {
        let cancelled = self.retry_pending;
        self.manual_disconnect = true;
        self.asleep = false;
        self.cancel_retry();
        if connected {
            Stop::Disconnect
        } else if cancelled {
            Stop::RetryCancelled
        } else {
            Stop::Nothing
        }
    }

    /// The machine is about to sleep.
    pub fn sleep(&mut self, connected: bool) -> Sleep {
        // A read can be under way while still asleep: the one the wake-up
        // started.
        if self.manual_disconnect || (self.asleep && !self.reading) {
            return Sleep::LeftAlone {
                by_user: self.manual_disconnect,
            };
        }
        // A retry or a read could connect right before the machine sleeps.
        let waiting = self.retry_pending || self.reading;
        if waiting {
            self.cancel_retry();
        }
        if connected {
            self.asleep = true;
            Sleep::Quit
        } else if waiting {
            self.asleep = true;
            Sleep::RetryHeld
        } else {
            Sleep::NoConnection
        }
    }

    /// The machine woke up.
    pub fn wake(&mut self) -> Wake {
        if self.manual_disconnect {
            self.asleep = false;
            Wake::LeftAlone
        } else if self.asleep {
            // Retries restart from the shortest wait if this fails.
            self.retries = 0;
            self.cancel_retry();
            self.asleep = false;
            Wake::Reconnect
        } else {
            Wake::Check
        }
    }
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
