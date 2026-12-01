// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn at(start: Instant, millis: u64) -> Instant {
    start + Duration::from_millis(millis)
}

#[test]
fn the_same_text_twice_within_the_interval_fires() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), Some("hello")));
    assert!(detector.copied(at(start, 300), Some("hello")));
}

#[test]
fn the_interval_itself_still_counts() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), Some("hello")));
    assert!(detector.copied(at(start, 500), Some("hello")));
}

#[test]
fn two_copies_further_apart_do_not_fire() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), Some("hello")));
    assert!(!detector.copied(at(start, 501), Some("hello")));
    // The late one is the first of a new pair.
    assert!(detector.copied(at(start, 700), Some("hello")));
}

#[test]
fn different_text_does_not_fire() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), Some("hello")));
    assert!(!detector.copied(at(start, 100), Some("world")));
    // ... and the second one is what the next copy is compared with.
    assert!(detector.copied(at(start, 200), Some("world")));
}

#[test]
fn a_third_copy_starts_over() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), Some("a")));
    assert!(detector.copied(at(start, 100), Some("a")));
    assert!(!detector.copied(at(start, 200), Some("a")));
    assert!(detector.copied(at(start, 300), Some("a")));
}

#[test]
fn a_copy_without_usable_text_breaks_the_pair() {
    let start = Instant::now();
    let mut detector = DoubleCopy::new();
    assert!(!detector.copied(at(start, 0), Some("a")));
    assert!(!detector.copied(at(start, 100), None));
    assert!(!detector.copied(at(start, 200), Some("a")));
    assert!(!detector.copied(at(start, 250), Some("   ")));
    assert!(!detector.copied(at(start, 300), Some("a")));
    let long = "a".repeat(MAX_INPUT_BYTES + 1);
    assert!(!detector.copied(at(start, 350), Some(&long)));
    assert!(!detector.copied(at(start, 400), Some(&long)));
}

struct Fake {
    changes: std::vec::IntoIter<Option<&'static str>>,
    current: Option<&'static str>,
    reads: usize,
}

impl Source for Fake {
    fn next_change(&mut self) -> bool {
        match self.changes.next() {
            Some(text) => {
                self.current = text;
                true
            }
            None => false,
        }
    }

    fn text(&mut self) -> Option<String> {
        self.reads += 1;
        self.current.map(str::to_owned)
    }
}

#[test]
fn the_watcher_passes_on_the_text_of_a_double_copy_only() {
    let mut source = Fake {
        changes: vec![Some("x"), Some("y"), Some("y"), Some("z")].into_iter(),
        current: None,
        reads: 0,
    };
    let start = Instant::now();
    let ticks = std::cell::Cell::new(0u64);
    let mut fired = Vec::new();
    watch(
        &mut source,
        || {
            ticks.set(ticks.get() + 1);
            at(start, ticks.get() * 100)
        },
        |text| fired.push(text),
    );
    assert_eq!(fired, ["y"]);
}
