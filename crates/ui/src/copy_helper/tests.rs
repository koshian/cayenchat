// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn at(start: Instant, millis: u64) -> Instant {
    start + Duration::from_millis(millis)
}

#[test]
fn the_same_text_twice_within_the_interval_fires() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), 1, Some("hello")));
    assert!(detector.copied(at(start, 300), 2, Some("hello")));
}

#[test]
fn the_interval_itself_still_counts() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), 1, Some("hello")));
    assert!(detector.copied(at(start, 500), 2, Some("hello")));
}

#[test]
fn two_copies_further_apart_do_not_fire() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), 1, Some("hello")));
    assert!(!detector.copied(at(start, 501), 2, Some("hello")));
    // The late one is the first of a new pair.
    assert!(detector.copied(at(start, 700), 3, Some("hello")));
}

#[test]
fn different_text_does_not_fire() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), 1, Some("hello")));
    assert!(!detector.copied(at(start, 100), 2, Some("world")));
    // ... and the second one is what the next copy is compared with.
    assert!(detector.copied(at(start, 200), 3, Some("world")));
}

#[test]
fn a_third_copy_starts_over() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), 1, Some("a")));
    assert!(detector.copied(at(start, 100), 2, Some("a")));
    assert!(!detector.copied(at(start, 200), 3, Some("a")));
    assert!(detector.copied(at(start, 300), 4, Some("a")));
}

#[test]
fn a_copy_without_usable_text_breaks_the_pair() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), 1, Some("a")));
    assert!(!detector.copied(at(start, 100), 2, None));
    assert!(!detector.copied(at(start, 200), 3, Some("a")));
    assert!(!detector.copied(at(start, 250), 4, Some("   ")));
    assert!(!detector.copied(at(start, 300), 5, Some("a")));
    let long = "a".repeat(MAX_INPUT_BYTES + 1);
    assert!(!detector.copied(at(start, 350), 6, Some(&long)));
    assert!(!detector.copied(at(start, 400), 7, Some(&long)));
}

#[test]
fn the_same_generation_told_twice_is_one_copy() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), 1, Some("a")));
    assert!(!detector.copied(at(start, 10), 1, Some("a")));
    assert!(detector.copied(at(start, 100), 2, Some("a")));
}

#[test]
fn a_possibly_missed_copy_breaks_the_pair() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), 1, Some("a")));
    detector.lost();
    assert!(!detector.copied(at(start, 100), 3, Some("a")));
    assert!(detector.copied(at(start, 200), 4, Some("a")));
}

struct Fake(std::vec::IntoIter<Event>);

impl Source for Fake {
    fn next_copy(&mut self) -> Option<Event> {
        self.0.next()
    }
}

fn copied(start: Instant, generation: u64, millis: u64, text: &str) -> Event {
    Event::Copied {
        generation,
        at: at(start, millis),
        text: Some(text.to_owned()),
    }
}

fn watched(events: Vec<Event>) -> Vec<String> {
    let mut fired = Vec::new();
    watch(&mut Fake(events.into_iter()), |text| fired.push(text));
    fired
}

#[test]
fn the_watcher_passes_on_the_text_of_a_double_copy_only() {
    let start = Instant::now();
    let fired = watched(vec![
        copied(start, 1, 0, "x"),
        copied(start, 2, 100, "y"),
        copied(start, 3, 200, "y"),
        copied(start, 4, 300, "z"),
    ]);
    assert_eq!(fired, ["y"]);
}

#[test]
fn a_copy_between_two_reads_of_the_same_text_does_not_make_a_pair() {
    // The copies were A then B, but both were read as B (the first read came
    // late): the source says the first read was not its copy.
    let start = Instant::now();
    let fired = watched(vec![
        copied(start, 1, 0, "a"),
        Event::Lost,
        copied(start, 3, 100, "b"),
    ]);
    assert!(fired.is_empty());
}

#[test]
fn a_skipped_generation_does_not_make_a_pair() {
    // A, then B and A with no look in between: only the last is read.
    let start = Instant::now();
    let fired = watched(vec![
        copied(start, 1, 0, "a"),
        Event::Lost,
        copied(start, 4, 50, "a"),
    ]);
    assert!(fired.is_empty());
}

#[test]
fn run_by_hand_the_helper_refuses_to_watch() {
    assert_eq!(super::main(&[]), 2);
}
