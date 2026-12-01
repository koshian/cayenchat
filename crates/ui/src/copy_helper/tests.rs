// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn at(start: Instant, millis: u64) -> Instant {
    start + Duration::from_millis(millis)
}

#[test]
fn two_changes_within_the_interval_fire() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0), at(start, 0)));
    assert!(detector.changed(at(start, 300), at(start, 300)));
}

#[test]
fn the_interval_itself_still_counts() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0), at(start, 0)));
    assert!(detector.changed(at(start, 500), at(start, 500)));
}

#[test]
fn a_single_change_does_not_fire() {
    let mut detector = DoubleCopy::new();
    assert!(!{
        let now = Instant::now();
        detector.changed(now, now)
    });
}

#[test]
fn two_changes_further_apart_do_not_fire() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0), at(start, 0)));
    assert!(!detector.changed(at(start, 501), at(start, 501)));
    // The late one is the first of a new pair.
    assert!(detector.changed(at(start, 700), at(start, 700)));
}

#[test]
fn a_third_change_starts_over() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0), at(start, 0)));
    assert!(detector.changed(at(start, 100), at(start, 100)));
    assert!(!detector.changed(at(start, 200), at(start, 200)));
    assert!(detector.changed(at(start, 300), at(start, 300)));
}

#[test]
fn an_untimed_gap_breaks_the_pair() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0), at(start, 0)));
    detector.unknown();
    assert!(!detector.changed(at(start, 100), at(start, 100)));
}

/// A clipboard that records every read.
struct Fake {
    events: std::vec::IntoIter<Event>,
    text: Option<String>,
    reads: usize,
}

impl Source for Fake {
    fn next_change(&mut self) -> Option<Event> {
        self.events.next()
    }

    fn read(&mut self) -> Option<String> {
        self.reads += 1;
        self.text.clone()
    }
}

fn change(start: Instant, millis: u64) -> Event {
    Event::Changed(at(start, millis), at(start, millis))
}

/// Runs the watcher; what was passed on and how often the text was read.
fn watched(events: Vec<Event>, text: Option<&str>) -> (Vec<String>, usize) {
    let mut source = Fake {
        events: events.into_iter(),
        text: text.map(str::to_owned),
        reads: 0,
    };
    let mut fired = Vec::new();
    watch(&mut source, |text| fired.push(text));
    (fired, source.reads)
}

#[test]
fn the_text_is_read_once_at_a_double_copy() {
    let start = Instant::now();
    let (fired, reads) = watched(vec![change(start, 0), change(start, 200)], Some("hello"));
    assert_eq!(fired, ["hello"]);
    assert_eq!(reads, 1);
}

#[test]
fn a_single_copy_is_never_read() {
    let (fired, reads) = watched(vec![change(Instant::now(), 0)], Some("hello"));
    assert!(fired.is_empty());
    assert_eq!(reads, 0);
}

#[test]
fn copies_further_apart_are_never_read() {
    let start = Instant::now();
    let (fired, reads) = watched(
        vec![change(start, 0), change(start, 501), change(start, 1200)],
        Some("hello"),
    );
    assert!(fired.is_empty());
    assert_eq!(reads, 0);
}

#[test]
fn text_that_is_not_usable_is_dropped() {
    let start = Instant::now();
    let long = "a".repeat(MAX_INPUT_BYTES + 1);
    for text in [None, Some("   "), Some(long.as_str())] {
        let (fired, reads) = watched(vec![change(start, 0), change(start, 100)], text);
        assert!(fired.is_empty());
        assert_eq!(reads, 1);
    }
}

#[test]
fn run_by_hand_the_helper_refuses_to_watch() {
    assert_eq!(super::main(&[]), 2);
}

#[test]
fn a_backlog_of_distant_changes_is_never_read() {
    // Notifications held up and handled together keep their own times: copies
    // 700 ms apart are not a double copy however late they are taken.
    let start = Instant::now();
    let (fired, reads) = watched(vec![change(start, 0), change(start, 700)], Some("hello"));
    assert!(fired.is_empty());
    assert_eq!(reads, 0);
}

#[test]
fn changes_across_an_untimed_gap_are_never_read() {
    let start = Instant::now();
    let (fired, reads) = watched(
        vec![change(start, 0), Event::Unknown, change(start, 100)],
        Some("hello"),
    );
    assert!(fired.is_empty());
    assert_eq!(reads, 0);
}

#[test]
fn a_third_change_after_a_double_copy_is_not_read() {
    let start = Instant::now();
    let (fired, reads) = watched(
        vec![change(start, 0), change(start, 100), change(start, 200)],
        Some("hello"),
    );
    assert_eq!(fired, ["hello"]);
    assert_eq!(reads, 1);
}

#[test]
fn the_widest_gap_the_looks_allow_decides() {
    // Changes found by polls: the first somewhere in 0..100, the second in
    // 500..600 could be 599 ms apart, so no double copy, even though the
    // looks that found them are 500 ms apart.
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0), at(start, 100)));
    assert!(!detector.changed(at(start, 500), at(start, 600)));
    // Both somewhere in 0..100 and 100..200: at most 200 ms apart.
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0), at(start, 100)));
    assert!(detector.changed(at(start, 100), at(start, 200)));
}
