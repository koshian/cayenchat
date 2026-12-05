// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn at(start: Instant, millis: u64) -> Instant {
    start + Duration::from_millis(millis)
}

#[test]
fn two_changes_within_the_interval_fire() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0)));
    assert!(detector.changed(at(start, 300)));
}

#[test]
fn the_interval_itself_still_counts() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0)));
    assert!(detector.changed(at(start, 500)));
}

#[test]
fn a_single_change_does_not_fire() {
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(Instant::now()));
}

#[test]
fn two_changes_further_apart_do_not_fire() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0)));
    assert!(!detector.changed(at(start, 501)));
    // The late one is the first of a new pair.
    assert!(detector.changed(at(start, 700)));
}

#[test]
fn a_third_change_starts_over() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(at(start, 0)));
    assert!(detector.changed(at(start, 100)));
    assert!(!detector.changed(at(start, 200)));
    assert!(detector.changed(at(start, 300)));
}

/// A clipboard that records every read.
struct Fake {
    changes: std::vec::IntoIter<Instant>,
    text: Option<String>,
    reads: usize,
    judged: Vec<bool>,
}

impl Source for Fake {
    fn next_change(&mut self) -> Option<Instant> {
        self.changes.next()
    }

    fn judged(&mut self, double: bool) {
        self.judged.push(double);
    }

    fn read(&mut self) -> Option<String> {
        self.reads += 1;
        self.text.clone()
    }
}

/// Runs the watcher over changes at these milliseconds; what was passed on
/// and how often the text was read.
fn watched(millis: &[u64], text: Option<&str>) -> (Vec<String>, usize) {
    let start = Instant::now();
    let mut source = Fake {
        changes: millis
            .iter()
            .map(|&millis| at(start, millis))
            .collect::<Vec<_>>()
            .into_iter(),
        text: text.map(str::to_owned),
        reads: 0,
        judged: Vec::new(),
    };
    let mut fired = Vec::new();
    watch(&mut source, |text| fired.push(text));
    // Each change is judged, in order.
    assert_eq!(source.judged.len(), millis.len());
    assert_eq!(
        source.judged.iter().filter(|&&double| double).count(),
        source.reads
    );
    (fired, source.reads)
}

#[test]
fn the_text_is_read_once_at_a_double_copy() {
    let (fired, reads) = watched(&[0, 200], Some("hello"));
    assert_eq!(fired, ["hello"]);
    assert_eq!(reads, 1);
}

#[test]
fn a_single_copy_is_never_read() {
    let (fired, reads) = watched(&[0], Some("hello"));
    assert!(fired.is_empty());
    assert_eq!(reads, 0);
}

#[test]
fn copies_further_apart_are_never_read() {
    let (fired, reads) = watched(&[0, 501, 1200, 2000], Some("hello"));
    assert!(fired.is_empty());
    assert_eq!(reads, 0);
}

#[test]
fn text_that_is_not_usable_is_dropped() {
    let long = "a".repeat(MAX_INPUT_BYTES + 1);
    for text in [None, Some("   "), Some(long.as_str())] {
        let (fired, reads) = watched(&[0, 100], text);
        assert!(fired.is_empty());
        assert_eq!(reads, 1);
    }
}

#[test]
fn run_by_hand_the_helper_refuses_to_watch() {
    assert_eq!(super::main(&[]), 2);
}

#[test]
fn stamps_are_measured_as_gaps_across_the_counter_wrapping() {
    // The stamp counter wraps between the two changes: 700 ms apart, so no
    // double copy, whichever side of the wrap they are on.
    let start = Instant::now();
    let first = u32::MAX - 100;
    let second = first.wrapping_add(700);
    assert!(second < first);
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(start));
    assert!(!detector.changed(stamped_time((first, start), second)));
    // 300 ms apart across the wrap is a double copy.
    let mut detector = DoubleCopy::new();
    assert!(!detector.changed(start));
    assert!(detector.changed(stamped_time((first, start), first.wrapping_add(300))));
}

/// A hotkey that is pressed this many times.
fn pressed(times: usize, text: Option<&str>) -> (Vec<String>, usize) {
    let start = Instant::now();
    let mut source = Fake {
        changes: vec![start; times].into_iter(),
        text: text.map(str::to_owned),
        reads: 0,
        judged: Vec::new(),
    };
    let mut fired = Vec::new();
    watch_key(&mut source, |text| fired.push(text));
    (fired, source.reads)
}

#[test]
fn the_text_is_read_at_each_press_of_the_key_and_only_then() {
    let (fired, reads) = pressed(0, Some("hello"));
    assert!(fired.is_empty());
    assert_eq!(reads, 0);
    // One press is enough, and each press reads once.
    let (fired, reads) = pressed(1, Some("hello"));
    assert_eq!(fired, ["hello"]);
    assert_eq!(reads, 1);
    let (fired, reads) = pressed(2, Some("hello"));
    assert_eq!(fired, ["hello", "hello"]);
    assert_eq!(reads, 2);
}

#[test]
fn text_that_is_not_usable_is_dropped_at_the_key_too() {
    let long = "a".repeat(MAX_INPUT_BYTES + 1);
    for text in [None, Some("   "), Some(long.as_str())] {
        let (fired, reads) = pressed(1, text);
        assert!(fired.is_empty());
        assert_eq!(reads, 1);
    }
}

#[test]
fn a_key_that_cannot_be_registered_is_the_double_copy() {
    assert_eq!(effective_key(None), None);
    assert_eq!(effective_key(Some("ctrl-shift-t")), Some("ctrl-shift-t"));
    assert_eq!(effective_key(Some("ctrl-escape")), None);
    assert_eq!(effective_key(Some("")), None);
}

#[test]
fn the_helper_refuses_a_key_it_cannot_use() {
    let args = |key: &str| {
        [EXIT_WITH_STDIN, KEY, key]
            .map(std::ffi::OsString::from)
            .to_vec()
    };
    assert_eq!(super::main(&args("ctrl-escape")), 2);
    assert_eq!(
        super::main(&[EXIT_WITH_STDIN, KEY].map(std::ffi::OsString::from)),
        2
    );
}
