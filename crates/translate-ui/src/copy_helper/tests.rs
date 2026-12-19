// SPDX-License-Identifier: GPL-3.0-only
use super::ctrl_c::{DoubleCtrlC, Keys, next_double};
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

/// Feeds the macOS looks `(millis, change count, Cmd down)`, starting from a
/// count of 0. The times of the double copies.
fn command_c(looks: &[(u64, isize, bool)]) -> Vec<u64> {
    let start = Instant::now();
    let mut seen = 0;
    let mut detector = DoubleCopy::new();
    let mut fired = Vec::new();
    for &(millis, count, command) in looks {
        if command_copy(&mut seen, count, || command) && detector.changed(at(start, millis)) {
            fired.push(millis);
        }
    }
    fired
}

#[test]
fn cmd_c_twice_within_the_interval_fires() {
    // Cmd may stay down between the two, or be let go.
    assert_eq!(command_c(&[(0, 1, true), (200, 2, true)]), [200]);
    let looks = [(0, 1, true), (100, 1, false), (300, 2, true)];
    assert_eq!(command_c(&looks), [300]);
}

#[test]
fn a_change_without_cmd_is_not_counted() {
    // From a menu, a sync or another program.
    assert!(command_c(&[(0, 1, false), (200, 2, false)]).is_empty());
    // Neither as the first nor as the second of a pair.
    assert!(command_c(&[(0, 1, false), (200, 2, true)]).is_empty());
    assert!(command_c(&[(0, 1, true), (200, 2, false)]).is_empty());
}

#[test]
fn changes_found_by_one_look_are_one_copy() {
    assert!(command_c(&[(0, 2, true)]).is_empty());
    assert!(command_c(&[(0, 5, true), (50, 5, true)]).is_empty());
    assert_eq!(command_c(&[(0, 2, true), (200, 4, true)]), [200]);
}

#[test]
fn cmd_is_not_looked_at_without_a_change() {
    let mut seen = 3;
    assert!(!command_copy(&mut seen, 3, || panic!("looked at Cmd")));
}

/// Ctrl and C as given.
fn keys(control: bool, c: bool) -> Keys {
    Keys { control, c }
}

/// Feeds the Windows detector `(millis, control, c, change)`: a change of the
/// clipboard, or a look at the keys. The times of the double copies.
fn ctrl_c(steps: &[(u64, bool, bool, bool)]) -> Vec<u64> {
    let start = Instant::now();
    let mut detector = DoubleCtrlC::default();
    let mut fired = Vec::new();
    for &(millis, control, c, change) in steps {
        if !change {
            detector.looked(at(start, millis), keys(control, c));
        } else if detector.changed(at(start, millis), keys(control, c)) {
            fired.push(millis);
        }
    }
    fired
}

const CHANGE: bool = true;
const LOOK: bool = false;

#[test]
fn ctrl_c_twice_within_the_interval_fires() {
    // Ctrl stays down; C is let go between the two.
    let steps = [
        (0, true, true, CHANGE),
        (60, true, false, LOOK),
        (500, true, true, CHANGE),
    ];
    assert_eq!(ctrl_c(&steps), [500]);
    // Both let go between the two.
    let steps = [
        (0, true, true, CHANGE),
        (60, false, false, LOOK),
        (300, true, true, CHANGE),
    ];
    assert_eq!(ctrl_c(&steps), [300]);
}

#[test]
fn the_changes_of_one_press_never_fire() {
    let steps = [
        (0, true, true, CHANGE),
        (1, true, true, CHANGE),
        (10, true, true, LOOK),
        (20, true, true, CHANGE),
        (60, true, false, LOOK),
        // Late ones of the same copy, with C or both keys up.
        (70, true, false, CHANGE),
        (80, false, false, CHANGE),
    ];
    assert!(ctrl_c(&steps).is_empty());
}

#[test]
fn a_copy_without_both_keys_is_not_counted() {
    // From a menu: no keys, or only one of them.
    for (control, c) in [(false, false), (true, false), (false, true)] {
        let steps = [(0, control, c, CHANGE), (200, control, c, CHANGE)];
        assert!(ctrl_c(&steps).is_empty());
        // Nor is it the second copy after a Ctrl+C.
        let steps = [
            (0, true, true, CHANGE),
            (60, false, false, LOOK),
            (200, control, c, CHANGE),
        ];
        assert!(ctrl_c(&steps).is_empty());
    }
}

#[test]
fn ctrl_c_further_apart_does_not_fire_and_counts_as_a_first() {
    let steps = [
        (0, true, true, CHANGE),
        (60, true, false, LOOK),
        (501, true, true, CHANGE),
        (560, true, false, LOOK),
        (700, true, true, CHANGE),
    ];
    assert_eq!(ctrl_c(&steps), [700]);
}

#[test]
fn c_held_past_the_interval_starts_over() {
    let steps = [
        (0, true, true, CHANGE),
        (500, true, true, LOOK),
        (510, true, true, LOOK),
        // C let go only now: the copy at 0 is forgotten.
        (520, true, false, LOOK),
        (530, true, true, CHANGE),
        (560, true, false, LOOK),
        (600, true, true, CHANGE),
    ];
    assert_eq!(ctrl_c(&steps), [600]);
}

#[test]
fn a_third_ctrl_c_starts_over() {
    let steps = [
        (0, true, true, CHANGE),
        (30, true, false, LOOK),
        (100, true, true, CHANGE),
        (130, true, false, LOOK),
        (200, true, true, CHANGE),
        (230, true, false, LOOK),
        (300, true, true, CHANGE),
    ];
    assert_eq!(ctrl_c(&steps), [100, 300]);
}

#[test]
fn a_change_from_before_c_was_seen_let_go_is_not_the_second() {
    let steps = [
        (0, true, true, CHANGE),
        (20, true, false, LOOK),
        // Taken after the look, but it came while C was still down.
        (12, true, true, CHANGE),
        (20, true, true, CHANGE),
        (100, true, true, CHANGE),
    ];
    assert_eq!(ctrl_c(&steps), [100]);
}

#[test]
fn the_keys_are_not_looked_at_without_a_first_copy_or_after_its_interval() {
    let start = Instant::now();
    // Copies from a menu never ask for the keys.
    let (sender, changes) = std::sync::mpsc::sync_channel(4);
    sender.send((start, keys(false, false))).unwrap();
    sender.send((start, keys(false, false))).unwrap();
    drop(sender);
    assert!(!next_double(
        &changes,
        || panic!("looked at the keys"),
        || start
    ));

    // Nor does a first copy that is taken up only after its interval.
    let (sender, changes) = std::sync::mpsc::sync_channel(4);
    sender.send((start, keys(true, true))).unwrap();
    drop(sender);
    assert!(!next_double(
        &changes,
        || panic!("looked at the keys"),
        || at(start, 600)
    ));
}

/// Runs the Windows wait on a clock of its own, which moves 2 ms each time it
/// is asked; each time a change comes in too, so that one is always there.
/// Ctrl is down throughout and C when `c` says so. Whether it fired, and when
/// the keys were looked at.
fn waited(c: impl Fn(u64) -> bool) -> (bool, Vec<u64>) {
    let start = Instant::now();
    let now = std::cell::Cell::new(0);
    // Room for all that come: none is dropped here.
    let (sender, changes) = std::sync::mpsc::sync_channel(1024);
    let mut sender = Some(sender);
    let mut looks = Vec::new();
    let fired = next_double(
        &changes,
        || {
            looks.push(now.get());
            keys(true, c(now.get()))
        },
        || {
            let time = now.get() + 2;
            now.set(time);
            if time > 1000 {
                // The changes are over.
                sender = None;
            }
            if let Some(sender) = &sender {
                sender
                    .try_send((at(start, time), keys(true, c(time))))
                    .unwrap();
            }
            at(start, time)
        },
    );
    (fired, looks)
}

#[test]
fn changes_that_keep_coming_do_not_put_off_the_looks() {
    // C let go from 30 ms to 60 ms, and then pressed again.
    let (fired, looks) = waited(|time| !(30..60).contains(&time));
    assert!(fired);
    assert!(looks.windows(2).all(|pair| pair[1] - pair[0] <= 16));
    assert!(looks.iter().any(|time| (30..60).contains(time)));
}

#[test]
fn changes_waiting_from_before_c_was_let_go_do_not_fire() {
    let (fired, looks) = waited(|time| time < 30);
    assert!(!fired);
    assert!(!looks.is_empty());
}

/// A clipboard that records every read.
struct Fake {
    changes: std::vec::IntoIter<Instant>,
    text: Option<String>,
    reads: usize,
}

impl Source for Fake {
    fn next_change(&mut self) -> Option<Instant> {
        self.changes.next()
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
    };
    let mut fired = Vec::new();
    watch(&mut source, || true, |text| fired.push(text));
    (fired, source.reads)
}

#[test]
fn what_is_no_longer_allowed_is_never_read() {
    let start = Instant::now();
    for key in [false, true] {
        // Two events: allowed at the first, turned off before the second.
        let millis: &[u64] = if key { &[0, 0] } else { &[0, 100, 1000, 1100] };
        let mut source = Fake {
            changes: millis
                .iter()
                .map(|&millis| at(start, millis))
                .collect::<Vec<_>>()
                .into_iter(),
            text: Some("hello".to_owned()),
            reads: 0,
        };
        let mut answers = [true, false].into_iter();
        let allowed = || answers.next().unwrap();
        let mut fired = Vec::new();
        if key {
            watch_key(&mut source, allowed, |text| fired.push(text));
        } else {
            watch(&mut source, allowed, |text| fired.push(text));
        }
        assert_eq!(fired, ["hello"]);
        assert_eq!(source.reads, 1);
        assert_eq!(answers.next(), None);
    }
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

/// A hotkey that is pressed this many times.
fn pressed(times: usize, text: Option<&str>) -> (Vec<String>, usize) {
    let start = Instant::now();
    let mut source = Fake {
        changes: vec![start; times].into_iter(),
        text: text.map(str::to_owned),
        reads: 0,
    };
    let mut fired = Vec::new();
    watch_key(&mut source, || true, |text| fired.push(text));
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

#[test]
fn the_helper_needs_its_door_and_its_lock() {
    let args = |list: &[&str]| {
        list.iter()
            .map(std::ffi::OsString::from)
            .collect::<Vec<_>>()
    };
    assert_eq!(super::main(&args(&[EXIT_WITH_STDIN])), 2);
    assert_eq!(super::main(&args(&[EXIT_WITH_STDIN, DOOR, "a.sock"])), 2);
    assert_eq!(super::main(&args(&[EXIT_WITH_STDIN, LOCK])), 2);
}

/// One helper of the user watches at a time, so one double copy never opens
/// a window in each product; the next one takes over when the holder ends.
#[test]
fn only_one_helper_holds_the_watch_and_the_next_takes_over() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shared").join("copy-helper.lock");
    let poll = Duration::from_millis(10);
    let holder = take_the_watch(&path, poll).expect("the first helper watches");

    let waiting = {
        let path = path.clone();
        std::thread::spawn(move || take_the_watch(&path, poll).is_ok())
    };
    std::thread::sleep(Duration::from_millis(100));
    assert!(!waiting.is_finished(), "a second helper must wait");

    drop(holder);
    assert!(waiting.join().unwrap(), "the second helper takes over");
}

/// A lock that cannot be opened is no watch: the helper must not watch
/// beside another one that it cannot see.
#[test]
fn a_lock_that_cannot_be_opened_gives_no_watch() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("copy-helper.lock");
    std::fs::create_dir(&path).unwrap();
    assert!(take_the_watch(&path, Duration::from_millis(10)).is_err());
}

/// A background helper that ends is collected, not left a zombie.
#[cfg(target_os = "linux")]
#[test]
fn an_ended_background_helper_is_collected() {
    let mut command = Command::new("sh");
    command.args(["-c", "exit 0"]);
    let collected = spawn_detached(command).expect("sh starts");
    let started = Instant::now();
    while !collected.is_finished() {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
}
