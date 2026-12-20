// SPDX-License-Identifier: MPL-2.0
//! The application-wide record of previews: what is ready, loading, queued
//! or failed. It decides what to load next but runs nothing itself; the UI
//! runs the jobs it hands out on background threads and reports back.
//!
//! Everything is bounded: jobs in flight, queued requests, records (ready,
//! failed, queued and loading together), the bytes of ready images, and the
//! rows waiting on each record. Requests come from rendering, so only rows
//! on screen (plus the list's small overdraw) ask for images. The queue is
//! served newest first and drops its oldest request when full, which favors
//! what is visible now after fast scrolling.
//!
//! Turning previews off cancels running jobs, forgets every record, hands
//! all ready images back for release and bumps a generation, so a job that
//! finishes afterwards is ignored instead of repopulating the cache. The
//! in-flight count still includes such jobs until they return, so the
//! concurrency bound holds across off/on switches.

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use crate::{CancelFlag, LoadError, MediaRef};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheLimits {
    /// Jobs fetching or decoding at the same time, application-wide.
    pub max_in_flight: usize,
    /// Requests waiting for a job.
    pub max_queued: usize,
    /// Records of every state together, including failures.
    pub max_records: usize,
    /// Bytes charged for ready images (see [`PreviewCache::finish`]).
    pub budget_bytes: usize,
    /// Rows remembered per record, to update their layout when it finishes.
    pub max_waiters: usize,
    /// A transient failure may be retried once this long after it happened.
    pub retry_after: Duration,
    /// Loads per record, including the first; `None` retries a transient
    /// failure every `retry_after` without a limit.
    pub max_attempts: Option<u8>,
    /// Report a load as [`Lookup::Pending`] only once its fetcher has
    /// confirmed that the source is an image ([`PreviewCache::confirm`]);
    /// until then the lookup is [`Lookup::None`] while the load goes on.
    pub pending_after_confirmation: bool,
}

impl Default for CacheLimits {
    fn default() -> Self {
        Self {
            max_in_flight: 2,
            max_queued: 16,
            max_records: 256,
            budget_bytes: 32 * 1024 * 1024,
            max_waiters: 4,
            retry_after: Duration::from_secs(300),
            max_attempts: Some(2),
            pending_after_confirmation: false,
        }
    }
}

/// What a row should show for its link.
#[derive(Debug, PartialEq, Eq)]
pub enum Lookup<'a, T> {
    Ready(&'a T),
    /// Queued or loading (with `pending_after_confirmation`: loading an
    /// image that was confirmed). `slow` once the load has taken long
    /// enough to show that it goes on ([`PreviewCache::mark_slow`]).
    Pending {
        slow: bool,
    },
    /// Only with `pending_after_confirmation`: a slow load, or a retry, not
    /// (yet) confirmed to be an image. `slow` as in [`Lookup::Pending`]; a
    /// retry is reported before that, so its rows keep their status line.
    Waiting {
        slow: bool,
    },
    /// The last load failed and none is under way.
    Failed(LoadError),
    /// Nothing to show (yet), or previews are off.
    None,
}

/// Work handed out by [`PreviewCache::next_job`].
#[derive(Debug)]
pub struct Job<K = MediaRef> {
    pub source: K,
    pub cancel: CancelFlag,
    generation: u64,
    serial: u64,
}

impl<K: Clone> Job<K> {
    /// Names this load for [`PreviewCache::confirm`], from any thread.
    pub fn confirmation(&self) -> Confirmation<K> {
        Confirmation {
            source: self.source.clone(),
            generation: self.generation,
            serial: self.serial,
        }
    }
}

/// A fetcher's report that one load's source is an image.
#[derive(Clone, Debug)]
pub struct Confirmation<K = MediaRef> {
    source: K,
    generation: u64,
    serial: u64,
}

/// The outcome of [`PreviewCache::finish`].
#[derive(Debug, PartialEq, Eq)]
pub struct Finished<R, K = MediaRef> {
    /// Whether the record changed (false for stale or unknown jobs).
    pub applied: bool,
    /// Whether the waiting rows were drawn without the placeholder: the
    /// cache reserves room only after confirmation and none came.
    pub measured_as_text: bool,
    /// Rows that showed the record while it was pending.
    pub waiters: Vec<R>,
    /// Sources whose ready images were removed to enforce the cache limits.
    pub evicted: Vec<K>,
}

#[derive(Debug)]
enum State<T> {
    Queued,
    /// Cancel flag, job serial, whether the source was confirmed an image and
    /// whether the load was marked slow.
    Loading(CancelFlag, u64, bool, bool),
    Ready {
        value: T,
        bytes: usize,
    },
    Failed {
        at: Instant,
        error: LoadError,
    },
}

#[derive(Debug)]
struct Record<T, R> {
    state: State<T>,
    last_used: u64,
    attempts: u8,
    waiters: Vec<R>,
}

impl<T, R> Record<T, R> {
    /// Whether the load queued or running repeats one that failed.
    fn is_retry(&self) -> bool {
        // Only a failed record is queued again, and `attempts` counts the
        // running load.
        self.attempts > u8::from(matches!(self.state, State::Loading(..)))
    }
}

/// Counters for tests and measurements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub jobs_started: u64,
    pub ready: u64,
    pub failed: u64,
    pub stale: u64,
    pub evicted: u64,
    pub dropped_from_queue: u64,
}

#[derive(Debug)]
pub struct PreviewCache<T, R, K = MediaRef> {
    limits: CacheLimits,
    enabled: bool,
    generation: u64,
    /// Numbers the jobs, so a result is only applied to the load it belongs to.
    jobs: u64,
    records: HashMap<K, Record<T, R>>,
    /// Queued requests, oldest first.
    queue: VecDeque<K>,
    in_flight: usize,
    ready_bytes: usize,
    clock: u64,
    /// Evicted or discarded ready images the UI must release.
    released: Vec<(K, T)>,
    stats: Stats,
}

impl<T, R: PartialEq, K: Clone + Eq + std::hash::Hash> PreviewCache<T, R, K> {
    /// A cache that starts disabled.
    pub fn new(limits: CacheLimits) -> Self {
        Self {
            limits,
            enabled: false,
            generation: 0,
            jobs: 0,
            records: HashMap::new(),
            queue: VecDeque::new(),
            in_flight: 0,
            ready_bytes: 0,
            clock: 0,
            released: Vec::new(),
            stats: Stats::default(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled == self.enabled {
            return;
        }
        self.enabled = enabled;
        if enabled {
            return;
        }
        self.generation += 1;
        self.queue = VecDeque::new();
        for (source, record) in std::mem::take(&mut self.records) {
            match record.state {
                State::Loading(cancel, ..) => cancel.cancel(),
                State::Ready { value, .. } => self.released.push((source, value)),
                State::Queued | State::Failed { .. } => {}
            }
        }
        self.ready_bytes = 0;
    }

    /// Looks up `source` for a row being drawn and queues it if needed.
    /// `waiter` identifies the row; it is told when a pending load finishes.
    pub fn request(&mut self, source: &K, waiter: R, now: Instant) -> Lookup<'_, T> {
        if !self.enabled {
            return Lookup::None;
        }
        self.clock += 1;
        let clock = self.clock;
        let (limits, queue) = (self.limits, &mut self.queue);
        let mut queued = false;
        let pending = match self.records.get_mut(source) {
            Some(record) => {
                record.last_used = clock;
                match &record.state {
                    State::Ready { .. } => false,
                    State::Queued | State::Loading(..) => true,
                    State::Failed { at, error } => {
                        let retry = error.is_transient()
                            && limits.max_attempts.is_none_or(|max| record.attempts < max)
                            && now.saturating_duration_since(*at) >= limits.retry_after;
                        if retry {
                            record.state = State::Queued;
                            queued = true;
                        }
                        retry
                    }
                }
                .then(|| {
                    if let Some(position) = queue.iter().position(|queued| queued == source) {
                        // Seen again: serve it before older requests.
                        queue.remove(position);
                        queued = true;
                    }
                    add_waiter(&mut record.waiters, waiter, limits.max_waiters);
                })
                .is_some()
            }
            None => {
                self.records.insert(
                    source.clone(),
                    Record {
                        state: State::Queued,
                        last_used: clock,
                        attempts: 0,
                        waiters: vec![waiter],
                    },
                );
                queued = true;
                true
            }
        };
        if queued {
            self.enqueue(source);
        }
        let wait_for_confirmation = self.limits.pending_after_confirmation;
        match self.records.get(source) {
            Some(Record {
                state: State::Ready { value, .. },
                ..
            }) => Lookup::Ready(value),
            Some(Record {
                state: State::Failed { error, .. },
                ..
            }) => Lookup::Failed(error.clone()),
            Some(record) if pending => {
                let slow = matches!(record.state, State::Loading(_, _, _, true));
                let unconfirmed =
                    matches!(record.state, State::Queued | State::Loading(_, _, false, _));
                if !(wait_for_confirmation && unconfirmed) {
                    Lookup::Pending { slow }
                } else if slow || record.is_retry() {
                    Lookup::Waiting { slow }
                } else {
                    Lookup::None
                }
            }
            _ => Lookup::None,
        }
    }

    /// What [`PreviewCache::request`] would show for `source` as it stands,
    /// without looking it up: nothing is queued, retried or kept longer.
    pub fn peek(&self, source: &K) -> Lookup<'_, T> {
        match self.records.get(source).map(|record| &record.state) {
            Some(State::Ready { value, .. }) => Lookup::Ready(value),
            Some(State::Failed { error, .. }) => Lookup::Failed(error.clone()),
            Some(State::Queued | State::Loading(..)) => Lookup::Pending { slow: false },
            None => Lookup::None,
        }
    }

    /// When `source` last failed and why, while that is how it stands.
    pub fn failed_at(&self, source: &K) -> Option<(Instant, LoadError)> {
        match self.records.get(source).map(|record| &record.state) {
            Some(State::Failed { at, error }) => Some((*at, error.clone())),
            _ => None,
        }
    }

    /// When a request will next retry `source`'s transient failure.
    pub fn retry_due(&self, source: &K) -> Option<Instant> {
        match self.records.get(source) {
            Some(Record {
                state: State::Failed { at, error },
                attempts,
                ..
            }) if error.is_transient()
                && self.limits.max_attempts.is_none_or(|max| *attempts < max) =>
            {
                Some(*at + self.limits.retry_after)
            }
            _ => None,
        }
    }

    /// Queues a transient failure again because the user asked, whatever the
    /// automatic retries have used up. Returns whether it was queued.
    pub fn retry(&mut self, source: &K, waiter: R) -> bool {
        if !self.enabled {
            return false;
        }
        self.clock += 1;
        let Some(record) = self.records.get_mut(source) else {
            return false;
        };
        if !matches!(&record.state, State::Failed { error, .. } if error.is_transient()) {
            return false;
        }
        record.state = State::Queued;
        record.last_used = self.clock;
        add_waiter(&mut record.waiters, waiter, self.limits.max_waiters);
        self.enqueue(source);
        true
    }

    /// Puts `source` at the head of the queue, dropping the oldest request
    /// when the queue is full.
    fn enqueue(&mut self, source: &K) {
        self.queue.push_back(source.clone());
        if self.queue.len() > self.limits.max_queued
            && let Some(oldest) = self.queue.pop_front()
        {
            self.records.remove(&oldest);
            self.stats.dropped_from_queue += 1;
        }
        self.evict(Some(source));
    }

    /// Records that a load has taken long enough that rows should show it
    /// going on. The caller owns the clock. Returns the rows to update; empty
    /// when that load has ended.
    pub fn mark_slow(&mut self, load: &Confirmation<K>) -> Vec<R>
    where
        R: Clone,
    {
        if !self.enabled || load.generation != self.generation {
            return Vec::new();
        }
        match self.records.get_mut(&load.source) {
            Some(Record {
                state: State::Loading(_, serial, _, slow @ false),
                waiters,
                ..
            }) if *serial == load.serial => {
                *slow = true;
                waiters.clone()
            }
            _ => Vec::new(),
        }
    }

    /// Records that the fetcher found the load's source to be an image, so
    /// rows may reserve room for it. Returns the rows to update; empty when
    /// the load is stale or was confirmed already. Nothing else changes: a
    /// failure after this is recorded and retried as before.
    pub fn confirm(&mut self, confirmation: &Confirmation<K>) -> Vec<R>
    where
        R: Clone,
    {
        if !self.enabled || confirmation.generation != self.generation {
            return Vec::new();
        }
        match self.records.get_mut(&confirmation.source) {
            Some(Record {
                state: State::Loading(_, serial, confirmed @ false, _),
                waiters,
                ..
            }) if *serial == confirmation.serial => {
                *confirmed = true;
                waiters.clone()
            }
            _ => Vec::new(),
        }
    }

    /// The next load to run, if a slot is free. Newest requests go first.
    pub fn next_job(&mut self) -> Option<Job<K>> {
        if !self.enabled || self.in_flight >= self.limits.max_in_flight {
            return None;
        }
        let source = self.queue.pop_back()?;
        let record = self.records.get_mut(&source)?;
        let cancel = CancelFlag::default();
        self.jobs += 1;
        let serial = self.jobs;
        record.state = State::Loading(cancel.clone(), serial, false, false);
        record.attempts = record.attempts.saturating_add(1);
        self.in_flight += 1;
        self.stats.jobs_started += 1;
        Some(Job {
            source,
            cancel,
            generation: self.generation,
            serial,
        })
    }

    /// Records a finished job. `bytes` is what a ready image is charged
    /// against the budget; the UI charges its CPU copy and its GPU texture.
    /// Results of jobs started before previews were turned off are dropped.
    pub fn finish(
        &mut self,
        job: Job<K>,
        result: Result<(T, usize), LoadError>,
        now: Instant,
    ) -> Finished<R, K> {
        self.in_flight = self.in_flight.saturating_sub(1);
        let current = self.enabled && job.generation == self.generation;
        let record = self.records.get_mut(&job.source).filter(|record| {
            current && matches!(record.state, State::Loading(_, serial, ..) if serial == job.serial)
        });
        let Some(record) = record else {
            self.stats.stale += 1;
            return Finished {
                applied: false,
                measured_as_text: false,
                waiters: Vec::new(),
                evicted: Vec::new(),
            };
        };
        let measured_as_text = self.limits.pending_after_confirmation
            && matches!(record.state, State::Loading(_, _, false, _));
        let waiters = std::mem::take(&mut record.waiters);
        let evicted = match result {
            Ok((value, bytes)) => {
                record.state = State::Ready { value, bytes };
                self.ready_bytes += bytes;
                self.stats.ready += 1;
                self.evict(Some(&job.source))
            }
            Err(error) => {
                record.state = State::Failed { at: now, error };
                self.stats.failed += 1;
                Vec::new()
            }
        };
        Finished {
            applied: true,
            measured_as_text,
            waiters,
            evicted,
        }
    }

    /// The earliest moment after `now` at which a transient failure may be
    /// retried by a request. Failures already retryable are not counted:
    /// they wait for a row that is drawn, so nothing polls for rows off
    /// screen.
    pub fn next_retry(&self, now: Instant) -> Option<Instant> {
        self.records
            .values()
            .filter_map(|record| match &record.state {
                State::Failed { at, error }
                    if error.is_transient()
                        && self
                            .limits
                            .max_attempts
                            .is_none_or(|max| record.attempts < max) =>
                {
                    Some(*at + self.limits.retry_after)
                }
                _ => None,
            })
            .filter(|&due| due > now)
            .min()
    }

    /// Sources whose transient failure is ready for another visible-row
    /// request. The cache does not poll them; callers use this only when its
    /// single retry wake fires to choose affected views.
    pub fn retryable_sources(&self, now: Instant) -> Vec<K> {
        self.records
            .iter()
            .filter_map(|(source, record)| match &record.state {
                State::Failed { at, error }
                    if error.is_transient()
                        && self
                            .limits
                            .max_attempts
                            .is_none_or(|max| record.attempts < max)
                        && now.saturating_duration_since(*at) >= self.limits.retry_after =>
                {
                    Some(source.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// Forgets rows that no longer exist (removed servers, dropped
    /// conversations). Queued requests left without rows are dropped.
    pub fn retain_waiters(&mut self, mut keep: impl FnMut(&R) -> bool) {
        let mut orphaned = Vec::new();
        for (source, record) in &mut self.records {
            record.waiters.retain(&mut keep);
            if record.waiters.is_empty() && matches!(record.state, State::Queued) {
                orphaned.push(source.clone());
            }
        }
        for source in orphaned {
            self.records.remove(&source);
            self.queue.retain(|queued| *queued != source);
        }
    }

    /// Drops the records whose source `matches`, so the next request loads
    /// them again. Loads under way are cancelled and their results ignored.
    pub fn forget(&mut self, mut matches: impl FnMut(&K) -> bool) {
        let gone: Vec<K> = self
            .records
            .keys()
            .filter(|source| matches(source))
            .cloned()
            .collect();
        for source in gone {
            match self.records.remove(&source).map(|record| record.state) {
                Some(State::Loading(cancel, ..)) => cancel.cancel(),
                Some(State::Ready { value, bytes }) => {
                    self.ready_bytes -= bytes;
                    self.released.push((source.clone(), value));
                }
                _ => {}
            }
            self.queue.retain(|queued| *queued != source);
        }
    }

    /// Ready images removed from the cache since the last call. The UI
    /// frees their GPU textures.
    pub fn take_released(&mut self) -> Vec<(K, T)> {
        std::mem::take(&mut self.released)
    }

    pub fn has_released(&self) -> bool {
        !self.released.is_empty()
    }

    pub fn ready_bytes(&self) -> usize {
        self.ready_bytes
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    pub fn records(&self) -> usize {
        self.records.len()
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Drops the least recently used ready or failed records until the
    /// budget and the record limit hold. `keep` is never dropped.
    fn evict(&mut self, keep: Option<&K>) -> Vec<K> {
        let mut evicted = Vec::new();
        while self.ready_bytes > self.limits.budget_bytes
            || self.records.len() > self.limits.max_records
        {
            let victim = self
                .records
                .iter()
                .filter(|(source, record)| {
                    Some(*source) != keep
                        && match record.state {
                            State::Ready { .. } => true,
                            // Failures only count against the record limit.
                            State::Failed { .. } => self.records.len() > self.limits.max_records,
                            State::Queued | State::Loading(..) => false,
                        }
                })
                .min_by_key(|(_, record)| record.last_used)
                .map(|(source, _)| source.clone());
            let Some(victim) = victim else { break };
            evicted.push(victim.clone());
            if let Some(Record {
                state: State::Ready { value, bytes },
                ..
            }) = self.records.remove(&victim)
            {
                self.ready_bytes -= bytes;
                self.released.push((victim.clone(), value));
            }
            self.stats.evicted += 1;
        }
        evicted
    }
}

fn add_waiter<R: PartialEq>(waiters: &mut Vec<R>, waiter: R, max: usize) {
    if waiters.contains(&waiter) || max == 0 {
        return;
    }
    if waiters.len() >= max {
        waiters.remove(0);
    }
    waiters.push(waiter);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(n: usize) -> MediaRef {
        MediaRef::Link(url::Url::parse(&format!("https://example.com/{n}.png")).unwrap())
    }

    fn cache(limits: CacheLimits) -> PreviewCache<String, u32> {
        let mut cache = PreviewCache::new(limits);
        cache.set_enabled(true);
        cache
    }

    fn confirming() -> CacheLimits {
        CacheLimits {
            pending_after_confirmation: true,
            ..CacheLimits::default()
        }
    }

    #[test]
    fn a_load_reserves_room_only_once_confirmed_to_be_an_image() {
        let mut cache = cache(confirming());
        let now = Instant::now();
        assert_eq!(cache.request(&link(1), 1, now), Lookup::None, "queued");
        let job = cache.next_job().unwrap();
        assert_eq!(cache.request(&link(1), 2, now), Lookup::None, "unconfirmed");
        assert_eq!(cache.in_flight(), 1, "the load goes on");

        assert_eq!(cache.confirm(&job.confirmation()), [1, 2]);
        assert_eq!(
            cache.request(&link(1), 2, now),
            Lookup::Pending { slow: false }
        );
        assert!(cache.confirm(&job.confirmation()).is_empty(), "only once");

        let finished = cache.finish(job, Ok(("image".into(), 10)), now);
        assert!(finished.applied);
        assert_eq!(
            cache.request(&link(1), 1, now),
            Lookup::Ready(&"image".to_string())
        );
    }

    #[test]
    fn a_load_without_confirmation_still_becomes_ready() {
        let mut cache = cache(confirming());
        let now = Instant::now();
        cache.request(&link(1), 1, now);
        let job = cache.next_job().unwrap();
        cache.finish(job, Ok(("image".into(), 10)), now);
        assert!(matches!(cache.request(&link(1), 1, now), Lookup::Ready(_)));
    }

    #[test]
    fn failures_keep_their_rules_whether_or_not_confirmed() {
        let limits = CacheLimits {
            max_attempts: None,
            ..confirming()
        };
        let mut cache = cache(limits);
        let start = Instant::now();
        // Failed before confirmation: never a box, recorded as failed.
        cache.request(&link(1), 1, start);
        let job = cache.next_job().unwrap();
        cache.finish(job, Err(LoadError::Status(401)), start);
        let refused = Lookup::Failed(LoadError::Status(401));
        assert_eq!(cache.request(&link(1), 1, start), refused);
        assert_eq!(cache.stats().failed, 1);
        let later = start + limits.retry_after;
        assert_eq!(cache.request(&link(1), 1, later), refused);
        assert!(cache.next_job().is_none(), "final failures are not retried");

        // Failed after confirmation: the box goes; only a transient failure
        // is retried, after `retry_after`.
        for (n, error, retried) in [
            (2, LoadError::TooLarge, false),
            (3, LoadError::Network, true),
        ] {
            cache.request(&link(n), 1, start);
            let job = cache.next_job().unwrap();
            assert_eq!(cache.confirm(&job.confirmation()), [1]);
            assert_eq!(
                cache.request(&link(n), 1, start),
                Lookup::Pending { slow: false }
            );
            cache.finish(job, Err(error.clone()), start);
            let failed = Lookup::Failed(error);
            assert_eq!(cache.request(&link(n), 1, start), failed);
            let after = if retried {
                Lookup::Waiting { slow: false }
            } else {
                failed
            };
            assert_eq!(cache.request(&link(n), 1, later), after);
            assert_eq!(cache.next_job().is_some(), retried, "link {n}");
        }
    }

    #[test]
    fn a_stale_confirmation_changes_nothing() {
        let mut cache = cache(confirming());
        let now = Instant::now();
        cache.request(&link(1), 1, now);
        let job = cache.next_job().unwrap();
        let confirmation = job.confirmation();
        cache.set_enabled(false);
        cache.set_enabled(true);
        assert!(cache.confirm(&confirmation).is_empty());
        // The same link loading again is a different load.
        cache.request(&link(1), 1, now);
        let second = cache.next_job().unwrap();
        assert!(cache.confirm(&confirmation).is_empty());
        assert_eq!(cache.request(&link(1), 1, now), Lookup::None);
        assert_eq!(cache.confirm(&second.confirmation()), [1]);
    }

    #[test]
    fn finishing_unconfirmed_reports_rows_measured_as_text() {
        let now = Instant::now();
        for (confirm, expected) in [(false, true), (true, false)] {
            let mut cache = cache(confirming());
            cache.request(&link(1), 1, now);
            let job = cache.next_job().unwrap();
            if confirm {
                cache.confirm(&job.confirmation());
            }
            let finished = cache.finish(job, Ok(("image".into(), 10)), now);
            assert!(finished.applied);
            assert_eq!(finished.measured_as_text, expected);
        }
        // Without the confirmation rule the placeholder was always there.
        let mut cache = cache(CacheLimits::default());
        cache.request(&link(1), 1, now);
        let job = cache.next_job().unwrap();
        assert!(
            !cache
                .finish(job, Ok(("image".into(), 10)), now)
                .measured_as_text
        );
    }

    #[test]
    fn a_slow_load_is_shown_before_and_after_confirmation() {
        let mut cache = cache(confirming());
        let now = Instant::now();
        cache.request(&link(1), 1, now);
        let job = cache.next_job().unwrap();
        assert_eq!(cache.mark_slow(&job.confirmation()), [1]);
        assert!(cache.mark_slow(&job.confirmation()).is_empty(), "only once");
        assert_eq!(
            cache.request(&link(1), 1, now),
            Lookup::Waiting { slow: true }
        );
        cache.confirm(&job.confirmation());
        assert_eq!(
            cache.request(&link(1), 1, now),
            Lookup::Pending { slow: true }
        );
        let ended = job.confirmation();
        cache.finish(job, Ok(("image".into(), 10)), now);
        assert!(cache.mark_slow(&ended).is_empty(), "the load has ended");
    }

    #[test]
    fn a_late_slow_mark_does_not_reach_another_load_of_the_link() {
        let mut cache = cache(confirming());
        let now = Instant::now();
        cache.request(&link(1), 1, now);
        let old = cache.next_job().unwrap();
        cache.forget(|source| *source == link(1));
        cache.request(&link(1), 1, now);
        let _new = cache.next_job().unwrap();
        assert!(cache.mark_slow(&old.confirmation()).is_empty());
        assert_eq!(cache.request(&link(1), 1, now), Lookup::None);
    }

    #[test]
    fn the_user_can_retry_transient_failures_only() {
        let mut cache = cache(CacheLimits {
            max_attempts: Some(1),
            ..confirming()
        });
        let now = Instant::now();
        for (n, error) in [(1, LoadError::Network), (2, LoadError::TooLarge)] {
            cache.request(&link(n), 1, now);
            let job = cache.next_job().unwrap();
            cache.finish(job, Err(error), now);
        }
        assert!(!cache.retry(&link(2), 1), "final");
        assert!(!cache.retry(&link(3), 1), "unknown");
        // At once, and after the automatic attempts are used up.
        for _ in 0..3 {
            assert!(cache.retry(&link(1), 7));
            assert!(!cache.retry(&link(1), 7), "queued already");
            assert_eq!(cache.queued(), 1);
            // The line stays, but the delay applies again: not while waiting
            // for a slot, and not before the load is marked.
            let line = Lookup::Waiting { slow: false };
            assert_eq!(cache.request(&link(1), 7, now), line);
            let job = cache.next_job().unwrap();
            assert_eq!(cache.request(&link(1), 7, now), line);
            assert_eq!(cache.mark_slow(&job.confirmation()), [7]);
            assert_eq!(
                cache.request(&link(1), 7, now),
                Lookup::Waiting { slow: true }
            );
            let finished = cache.finish(job, Err(LoadError::Network), now);
            assert_eq!(finished.waiters, [7]);
        }
    }

    #[test]
    fn disabled_cache_queues_and_loads_nothing() {
        let mut cache: PreviewCache<String, u32> = PreviewCache::new(CacheLimits::default());
        let now = Instant::now();
        assert_eq!(cache.request(&link(1), 1, now), Lookup::None);
        assert!(cache.next_job().is_none());
        assert_eq!((cache.records(), cache.queued()), (0, 0));
    }

    #[test]
    fn repeated_links_share_one_record_and_one_load() {
        let mut cache = cache(CacheLimits::default());
        let now = Instant::now();
        for row in 0..10 {
            assert_eq!(
                cache.request(&link(1), row, now),
                Lookup::Pending { slow: false }
            );
        }
        let job = cache.next_job().unwrap();
        assert!(cache.next_job().is_none(), "one load for one link");
        // Requests while loading do not start another.
        assert_eq!(
            cache.request(&link(1), 11, now),
            Lookup::Pending { slow: false }
        );
        assert!(cache.next_job().is_none());
        let finished = cache.finish(job, Ok(("image".into(), 100)), now);
        assert!(finished.applied);
        // Waiters are bounded: the newest four rows.
        assert_eq!(finished.waiters, [7, 8, 9, 11]);
        assert_eq!(
            cache.request(&link(1), 12, now),
            Lookup::Ready(&"image".to_string())
        );
        assert!(cache.next_job().is_none());
        assert_eq!(cache.stats().jobs_started, 1);
    }

    #[test]
    fn concurrency_and_queue_are_bounded_newest_first() {
        let mut cache = cache(CacheLimits::default());
        let now = Instant::now();
        for n in 0..100 {
            cache.request(&link(n), n as u32, now);
        }
        assert_eq!(cache.queued(), 16);
        assert_eq!(cache.records(), 16, "dropped requests leave no record");
        assert_eq!(cache.stats().dropped_from_queue, 84);
        let first = cache.next_job().unwrap();
        let second = cache.next_job().unwrap();
        assert!(cache.next_job().is_none());
        assert_eq!((first.source, second.source), (link(99), link(98)));
        assert_eq!(cache.in_flight(), 2);
    }

    #[test]
    fn ready_images_are_evicted_by_bytes_least_recently_used_first() {
        let limits = CacheLimits {
            budget_bytes: 250,
            ..CacheLimits::default()
        };
        let mut cache = cache(limits);
        let now = Instant::now();
        for n in 0..3 {
            cache.request(&link(n), 0, now);
            let job = cache.next_job().unwrap();
            let finished = cache.finish(job, Ok((format!("image {n}"), 100)), now);
            if n == 2 {
                assert_eq!(finished.evicted, [link(1)]);
            }
            // Keep the first one in use.
            cache.request(&link(0), 0, now);
        }
        assert_eq!(cache.ready_bytes(), 200);
        assert_eq!(cache.take_released(), [(link(1), "image 1".to_owned())]);
        assert!(matches!(cache.request(&link(0), 0, now), Lookup::Ready(_)));
        assert_eq!(
            cache.request(&link(1), 0, now),
            Lookup::Pending { slow: false },
            "loads again when shown"
        );
    }

    #[test]
    fn failures_are_remembered_and_retried_only_when_transient_and_late() {
        let mut cache = cache(CacheLimits::default());
        let start = Instant::now();
        cache.request(&link(1), 0, start);
        let job = cache.next_job().unwrap();
        cache.finish(job, Err(LoadError::Network), start);
        cache.request(&link(2), 0, start);
        let job = cache.next_job().unwrap();
        cache.finish(job, Err(LoadError::NotImage), start);
        // Redrawing does not retry.
        let not_image = Lookup::Failed(LoadError::NotImage);
        for _ in 0..100 {
            let network = Lookup::Failed(LoadError::Network);
            assert_eq!(cache.request(&link(1), 0, start), network);
            assert_eq!(cache.request(&link(2), 0, start), not_image);
        }
        assert!(cache.next_job().is_none());
        let later = start + Duration::from_secs(301);
        assert_eq!(
            cache.request(&link(1), 0, later),
            Lookup::Pending { slow: false }
        );
        assert_eq!(cache.request(&link(2), 0, later), not_image, "permanent");
        let job = cache.next_job().unwrap();
        cache.finish(job, Err(LoadError::Status(503)), later);
        let much_later = later + Duration::from_secs(3600);
        assert_eq!(
            cache.request(&link(1), 0, much_later),
            Lookup::Failed(LoadError::Status(503)),
            "attempts are bounded"
        );
        assert!(cache.next_job().is_none());
        assert_eq!(cache.stats().jobs_started, 3);
    }

    #[test]
    fn retryable_sources_are_only_transient_failures_due_for_another_attempt() {
        let mut cache = cache(CacheLimits::default());
        let start = Instant::now();
        for (source, error) in [
            (link(1), LoadError::Network),
            (link(2), LoadError::NotImage),
        ] {
            cache.request(&source, 0, start);
            let job = cache.next_job().unwrap();
            cache.finish(job, Err(error), start);
        }
        assert!(cache.retryable_sources(start).is_empty());
        let due = start + CacheLimits::default().retry_after;
        assert_eq!(cache.retryable_sources(due), [link(1)]);
    }

    #[test]
    fn unlimited_attempts_retry_transient_failures_every_interval() {
        let mut cache = cache(CacheLimits {
            max_attempts: None,
            ..CacheLimits::default()
        });
        let start = Instant::now();
        let mut now = start;
        cache.request(&link(1), 0, now);
        cache.request(&link(2), 0, now);
        for _ in 0..5 {
            for _ in 0..(if now == start { 2 } else { 1 }) {
                let job = cache.next_job().unwrap();
                let error = if job.source == link(1) {
                    LoadError::Network
                } else {
                    LoadError::Status(404)
                };
                cache.finish(job, Err(error), now);
            }
            assert_eq!(cache.next_retry(now), Some(now + Duration::from_secs(300)));
            assert_eq!(
                cache.request(&link(1), 0, now),
                Lookup::Failed(LoadError::Network)
            );
            now += Duration::from_secs(300);
            assert_eq!(
                cache.request(&link(2), 0, now),
                Lookup::Failed(LoadError::Status(404)),
                "permanent"
            );
            assert_eq!(
                cache.request(&link(1), 0, now),
                Lookup::Pending { slow: false }
            );
        }
        let job = cache.next_job().unwrap();
        assert_eq!(job.source, link(1));
        assert!(cache.next_job().is_none());
        cache.finish(job, Ok(("image".into(), 10)), now);
        assert_eq!(cache.next_retry(now), None);
        assert_eq!(
            cache.request(&link(1), 0, now),
            Lookup::Ready(&"image".to_string())
        );
    }

    #[test]
    fn next_retry_ignores_failures_already_due() {
        let mut cache = cache(CacheLimits::default());
        let start = Instant::now();
        cache.request(&link(1), 0, start);
        let job = cache.next_job().unwrap();
        cache.finish(job, Err(LoadError::Network), start);
        assert_eq!(
            cache.next_retry(start),
            Some(start + Duration::from_secs(300))
        );
        assert_eq!(cache.next_retry(start + Duration::from_secs(300)), None);
    }

    #[test]
    fn records_including_failures_are_bounded() {
        let limits = CacheLimits {
            max_records: 8,
            ..CacheLimits::default()
        };
        let mut cache = cache(limits);
        let now = Instant::now();
        for n in 0..50 {
            cache.request(&link(n), 0, now);
            let job = cache.next_job().unwrap();
            cache.finish(job, Err(LoadError::NotImage), now);
        }
        assert_eq!(cache.records(), 8);
    }

    #[test]
    fn request_time_eviction_keeps_the_released_source_key() {
        let mut cache = cache(CacheLimits {
            max_records: 1,
            ..CacheLimits::default()
        });
        let now = Instant::now();
        cache.request(&link(1), 0, now);
        let job = cache.next_job().unwrap();
        cache.finish(job, Ok(("image 1".into(), 100)), now);

        assert_eq!(
            cache.request(&link(2), 0, now),
            Lookup::Pending { slow: false }
        );
        assert_eq!(cache.take_released(), [(link(1), "image 1".to_owned())]);
    }

    #[test]
    fn disabling_cancels_loads_releases_images_and_ignores_late_results() {
        let mut cache = cache(CacheLimits::default());
        let now = Instant::now();
        cache.request(&link(1), 0, now);
        let ready = cache.next_job().unwrap();
        cache.finish(ready, Ok(("ready".into(), 10)), now);
        cache.request(&link(2), 0, now);
        cache.request(&link(3), 0, now);
        let loading = cache.next_job().unwrap();
        let cancel = loading.cancel.clone();

        cache.set_enabled(false);
        assert!(cancel.is_cancelled());
        assert_eq!(cache.take_released(), [(link(1), "ready".to_owned())]);
        assert_eq!(
            (cache.records(), cache.queued(), cache.ready_bytes()),
            (0, 0, 0)
        );
        assert_eq!(cache.request(&link(2), 0, now), Lookup::None);

        // Turned on again before the old job returned: the job still counts
        // against concurrency and its result is ignored.
        cache.set_enabled(true);
        cache.request(&link(2), 0, now);
        cache.request(&link(4), 0, now);
        let fresh = cache.next_job().unwrap();
        assert!(
            cache.next_job().is_none(),
            "the stale job still holds a slot"
        );
        let finished = cache.finish(loading, Ok(("late".into(), 10)), now);
        assert!(!finished.applied);
        assert_eq!(cache.ready_bytes(), 0);
        assert_eq!(cache.stats().stale, 1);
        assert_eq!(fresh.source, link(4));
        assert!(cache.next_job().is_some(), "slot freed");
    }

    #[test]
    fn removed_rows_drop_their_queued_requests() {
        let mut cache = cache(CacheLimits::default());
        let now = Instant::now();
        cache.request(&link(1), 1, now);
        cache.request(&link(2), 2, now);
        cache.request(&link(3), 1, now);
        cache.request(&link(3), 3, now);
        cache.retain_waiters(|row| *row != 1);
        assert_eq!(cache.queued(), 2);
        assert_eq!(cache.next_job().unwrap().source, link(3));
        assert_eq!(cache.next_job().unwrap().source, link(2));
    }

    /// Start, forget, start again; then the forgotten load and the new one
    /// finish in either order.
    fn forgotten_and_reloaded(cache: &mut PreviewCache<String, u32>) -> (Job, Job) {
        let now = Instant::now();
        cache.request(&link(1), 1, now);
        let old = cache.next_job().unwrap();
        cache.forget(|source| *source == link(1));
        assert!(old.cancel.is_cancelled());
        cache.request(&link(1), 2, now);
        let new = cache.next_job().unwrap();
        assert_eq!(cache.in_flight(), 2);
        (old, new)
    }

    #[test]
    fn a_forgotten_load_never_touches_the_load_that_replaced_it() {
        let now = Instant::now();
        // The cancelled result arrives first.
        let mut cache = cache(CacheLimits::default());
        let (old, new) = forgotten_and_reloaded(&mut cache);
        let stale = cache.finish(old, Err(LoadError::Cancelled), now);
        assert!(!stale.applied);
        let finished = cache.finish(new, Ok(("new".into(), 10)), now);
        assert!(finished.applied);
        assert_eq!(finished.waiters, [2]);
        assert_eq!(
            cache.request(&link(1), 3, now),
            Lookup::Ready(&"new".to_string())
        );
        assert_eq!((cache.in_flight(), cache.ready_bytes()), (0, 10));

        // A forgotten load that still succeeds must not leave its old image.
        let mut cache = self::cache(CacheLimits::default());
        let (old, new) = forgotten_and_reloaded(&mut cache);
        let stale = cache.finish(old, Ok(("old".into(), 99)), now);
        assert!(!stale.applied);
        assert_eq!((cache.in_flight(), cache.ready_bytes()), (1, 0));
        assert!(cache.finish(new, Ok(("new".into(), 10)), now).applied);
        assert_eq!(
            cache.request(&link(1), 3, now),
            Lookup::Ready(&"new".to_string())
        );
        assert_eq!((cache.in_flight(), cache.ready_bytes()), (0, 10));
        assert_eq!(cache.stats().stale, 1);

        // The new result arrives first, then the forgotten one (either way).
        for old_result in [Err(LoadError::Cancelled), Ok(("old".into(), 99))] {
            let mut cache = self::cache(CacheLimits::default());
            let (old, new) = forgotten_and_reloaded(&mut cache);
            assert!(cache.finish(new, Ok(("new".into(), 10)), now).applied);
            assert!(!cache.finish(old, old_result, now).applied);
            assert_eq!(
                cache.request(&link(1), 3, now),
                Lookup::Ready(&"new".to_string())
            );
            assert_eq!((cache.in_flight(), cache.ready_bytes()), (0, 10));
        }
    }
}
