// SPDX-License-Identifier: MPL-2.0

use super::*;

const fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

/// A host with a clock the test moves and no network.
#[derive(Default)]
struct Host {
    lifecycle: Lifecycle,
    now: Duration,
    timers: Vec<(Duration, Timer)>,
    connected: bool,
    /// When the current connection was started.
    started: Duration,
    /// When each reconnect was asked for.
    reconnects: Vec<Duration>,
    stalls: Vec<Duration>,
}

impl Host {
    fn run(&mut self, effects: impl IntoIterator<Item = Effect>) {
        for effect in effects {
            match effect {
                Effect::StartTimer { timer, after } => {
                    self.timers.push((self.now + after, timer));
                }
                Effect::StartStallTimer { timer, since_start } => {
                    let at = (self.started + since_start).max(self.now);
                    self.timers.push((at, timer));
                }
                Effect::Reconnect => {
                    self.reconnects.push(self.now);
                    self.connect();
                }
                Effect::ReportStall => self.stalls.push(self.now),
            }
        }
    }

    /// Starts a connection with the last configuration.
    fn connect(&mut self) {
        self.lifecycle.connecting();
        self.connected = true;
        self.started = self.now;
        let watch = self.lifecycle.watch();
        self.run([watch]);
    }

    fn connect_anew(&mut self) {
        self.lifecycle.close();
        self.lifecycle.connect_anew();
        self.connected = true;
        self.started = self.now;
        let watch = self.lifecycle.watch();
        self.run([watch]);
    }

    /// The link is lost by itself.
    fn lose(&mut self) {
        self.connected = false;
        self.lifecycle.ended();
        let retry = self.lifecycle.schedule_retry(true);
        self.run(retry);
    }

    fn advance(&mut self, by: Duration) {
        let end = self.now + by;
        loop {
            let next = self
                .timers
                .iter()
                .enumerate()
                .filter(|(_, (at, _))| *at <= end)
                .min_by_key(|(_, (at, _))| *at)
                .map(|(index, _)| index);
            let Some(index) = next else { break };
            let (at, timer) = self.timers.remove(index);
            self.now = at;
            let effects = self.lifecycle.timer_due(timer, self.connected);
            self.run(effects);
        }
        self.now = end;
    }
}

#[test]
fn a_lost_connection_is_retried_after_growing_waits() {
    let mut host = Host::default();
    host.connect_anew();
    let mut waits = Vec::new();
    for _ in 0..7 {
        let lost = host.now;
        host.lose();
        assert!(host.lifecycle.retry_pending());
        host.advance(secs(60));
        waits.push((*host.reconnects.last().unwrap() - lost).as_secs());
    }
    assert_eq!(waits, [3, 6, 12, 24, 30, 30, 30]);

    host.lifecycle.registered();
    let lost = host.now;
    host.lose();
    host.advance(secs(2));
    assert_eq!(host.reconnects.len(), 7, "not due yet");
    host.advance(secs(1));
    assert_eq!(*host.reconnects.last().unwrap(), lost + secs(3));
}

#[test]
fn nothing_is_retried_without_a_configuration() {
    let mut host = Host::default();
    host.connect_anew();
    assert_eq!(host.lifecycle.schedule_retry(false), None);
    assert!(!host.lifecycle.retry_pending());
}

#[test]
fn a_stalled_opening_is_reported_at_five_and_fifteen_seconds() {
    let mut host = Host::default();
    host.connect_anew();
    host.advance(secs(120));
    assert_eq!(host.stalls, [secs(5), secs(15)]);
}

#[test]
fn a_late_first_stall_report_does_not_put_off_the_second() {
    let mut host = Host::default();
    host.connect_anew();
    // The host gets to the first timer only after 8 seconds.
    let (_, timer) = host.timers.remove(0);
    host.now = secs(8);
    let effects = host.lifecycle.timer_due(timer, true);
    host.run(effects);
    host.advance(secs(60));
    assert_eq!(host.stalls, [secs(8), secs(15)]);
}

#[test]
fn an_answered_or_replaced_connection_reports_no_stall() {
    let mut host = Host::default();
    host.connect_anew();
    host.advance(secs(6));
    host.lifecycle.transport_up();
    host.advance(secs(60));
    assert_eq!(host.stalls, [secs(5)]);

    // Only the replacement's own timers count.
    let mut host = Host::default();
    host.connect_anew();
    host.advance(secs(3));
    host.connect();
    host.advance(secs(2));
    assert!(host.stalls.is_empty(), "the first connection's timer");
    host.advance(secs(3));
    assert_eq!(host.stalls, [secs(8)]);
}

#[test]
fn a_stall_timer_counts_once() {
    let mut lifecycle = Lifecycle::default();
    lifecycle.connect_anew();
    let Effect::StartStallTimer { timer, .. } = lifecycle.watch() else {
        panic!("no timer");
    };
    assert_eq!(lifecycle.timer_due(timer, true).len(), 2);
    assert!(lifecycle.timer_due(timer, true).is_empty());
}

#[test]
fn a_user_disconnect_cancels_the_retry_and_a_late_end_brings_nothing_back() {
    let mut host = Host::default();
    host.connect_anew();
    host.lose();
    assert_eq!(host.lifecycle.disconnect(false), Stop::RetryCancelled);
    host.advance(secs(60));
    assert!(host.reconnects.is_empty());
    assert_eq!(host.lifecycle.disconnect(false), Stop::Nothing);

    host.connect_anew();
    assert_eq!(host.lifecycle.disconnect(true), Stop::Disconnect);
    // The worker's end arrives afterwards.
    host.lose();
    assert!(!host.lifecycle.retry_pending());
}

#[test]
fn closing_from_this_side_is_the_users_unless_it_was_for_a_sleep() {
    let mut lifecycle = Lifecycle::default();
    lifecycle.connect_anew();
    lifecycle.closed_by_us();
    assert!(lifecycle.manual_disconnect());

    lifecycle.connect_anew();
    assert_eq!(lifecycle.sleep(true), Sleep::Quit);
    lifecycle.closed_by_us();
    assert!(!lifecycle.manual_disconnect());
}

#[test]
fn a_stale_retry_timer_is_ignored() {
    let mut host = Host::default();
    host.connect_anew();
    host.lose();
    // The user asks first; the connection that follows is lost too.
    host.advance(secs(1));
    host.lifecycle.reconnect_requested();
    host.connect();
    host.lose();
    host.advance(secs(2));
    assert!(host.reconnects.is_empty(), "the first retry's time");
    host.advance(secs(1));
    assert_eq!(host.reconnects, [secs(4)]);
}

#[test]
fn a_retry_due_while_connected_does_nothing() {
    let mut host = Host::default();
    host.connect_anew();
    host.lose();
    host.connected = true;
    host.advance(secs(60));
    assert!(host.reconnects.is_empty());
}

#[test]
fn a_later_attempt_or_a_disconnect_makes_an_earlier_one_stale() {
    let mut lifecycle = Lifecycle::default();
    let first = lifecycle.new_attempt();
    assert!(lifecycle.attempt_wanted(first));
    let second = lifecycle.new_attempt();
    assert!(!lifecycle.is_latest_attempt(first));
    assert!(lifecycle.attempt_wanted(second));
    lifecycle.disconnect(false);
    assert!(!lifecycle.is_latest_attempt(second));
}

#[test]
fn every_replacement_and_close_changes_the_generation() {
    let mut lifecycle = Lifecycle::default();
    let mut seen = vec![lifecycle.generation()];
    lifecycle.connecting();
    seen.push(lifecycle.generation());
    lifecycle.close();
    seen.push(lifecycle.generation());
    lifecycle.connect_anew();
    assert_eq!(lifecycle.generation(), seen[2], "close already changed it");
    lifecycle.connecting();
    assert!(!seen.contains(&lifecycle.generation()));
    assert!(seen.windows(2).all(|pair| pair[0] != pair[1]));

    // A user disconnect alone leaves the connection current: it still
    // reports its end.
    let generation = lifecycle.generation();
    lifecycle.disconnect(true);
    assert!(lifecycle.is_current(generation));
}

#[test]
fn sleep_quits_the_live_connection_and_the_wake_reconnects_it() {
    let mut host = Host::default();
    host.connect_anew();
    host.lose();
    host.advance(secs(3));
    host.lifecycle.registered();
    assert_eq!(host.lifecycle.sleep(true), Sleep::Quit);
    assert_eq!(
        host.lifecycle.sleep(true),
        Sleep::LeftAlone { by_user: false }
    );
    host.lose();
    assert!(!host.lifecycle.retry_pending(), "the wake-up's to do");
    assert_eq!(host.lifecycle.wake(), Wake::Reconnect);
    assert!(!host.lifecycle.asleep());
    host.connect();
    assert_eq!(host.lifecycle.wake(), Wake::Check);
}

#[test]
fn a_failed_wake_reconnect_is_not_held_for_another_sleep() {
    let mut lifecycle = Lifecycle::default();
    lifecycle.connect_anew();
    assert_eq!(lifecycle.sleep(true), Sleep::Quit);

    assert_eq!(lifecycle.wake(), Wake::Reconnect);
    // The host may refuse the reconnect before starting a connection (for
    // example, if its settings changed). That does not make it asleep again.
    assert_eq!(lifecycle.sleep(false), Sleep::NoConnection);
    assert_eq!(lifecycle.wake(), Wake::Check);
}

#[test]
fn sleep_holds_a_scheduled_retry_and_restarts_the_waits() {
    let mut host = Host::default();
    host.connect_anew();
    for _ in 0..3 {
        host.lose();
        host.advance(secs(60));
    }
    host.lose();
    assert_eq!(host.lifecycle.sleep(false), Sleep::RetryHeld);
    let reconnects = host.reconnects.len();
    host.advance(secs(120));
    assert_eq!(host.reconnects.len(), reconnects, "held back");
    assert_eq!(host.lifecycle.wake(), Wake::Reconnect);
    host.connect();
    let lost = host.now;
    host.lose();
    host.advance(secs(60));
    assert_eq!(*host.reconnects.last().unwrap(), lost + secs(3));
}

#[test]
fn sleep_and_wake_leave_alone_what_the_user_ended() {
    let mut lifecycle = Lifecycle::default();
    lifecycle.connect_anew();
    lifecycle.disconnect(true);
    assert_eq!(lifecycle.sleep(true), Sleep::LeftAlone { by_user: true });
    assert_eq!(lifecycle.wake(), Wake::LeftAlone);

    // Disconnect while asleep wins over the wake-up.
    lifecycle.connect_anew();
    lifecycle.sleep(true);
    lifecycle.disconnect(false);
    assert_eq!(lifecycle.wake(), Wake::LeftAlone);
    assert!(!lifecycle.asleep());
}

#[test]
fn a_server_never_connected_has_nothing_to_do_on_sleep() {
    assert_eq!(Lifecycle::default().sleep(false), Sleep::NoConnection);
}

#[test]
fn sleep_holds_a_read_that_would_connect() {
    let mut lifecycle = Lifecycle::default();
    let attempt = lifecycle.new_attempt();
    lifecycle.connect_after_read();
    assert_eq!(lifecycle.sleep(false), Sleep::RetryHeld);
    assert!(
        !lifecycle.attempt_wanted(attempt),
        "what it reads is dropped"
    );

    // The read the wake-up starts is held by another sleep too.
    assert_eq!(lifecycle.wake(), Wake::Reconnect);
    let attempt = lifecycle.new_attempt();
    lifecycle.connect_after_read();
    assert_eq!(lifecycle.sleep(false), Sleep::RetryHeld);
    assert!(!lifecycle.attempt_wanted(attempt));

    // A read that is over, or that never connects, holds nothing.
    let mut lifecycle = Lifecycle::default();
    lifecycle.new_attempt();
    lifecycle.connect_after_read();
    lifecycle.read_done();
    assert_eq!(lifecycle.sleep(false), Sleep::NoConnection);
    lifecycle.new_attempt();
    assert_eq!(lifecycle.sleep(false), Sleep::NoConnection);
}
