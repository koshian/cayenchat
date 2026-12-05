// SPDX-License-Identifier: GPL-3.0-only
//! The measurement of Windows' clipboard update messages (#1269), in test
//! builds only: one line for each message, appended to [`FILE`] in the test
//! build's directory. It says when the message arrived, what the system says
//! about the clipboard (sequence number, owning program, format numbers and
//! names) and what the double-copy detection made of it. No content of the
//! clipboard is in it.
//!
//! What can change is sampled at the message, in one hold of the clipboard
//! ([`sample`]); names are looked up and the file is written later, on a
//! thread of their own ([`Recorder`]), so neither the messages nor the
//! detection's read wait for the file.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::Duration;

/// The file's name.
pub(super) const FILE: &str = "clipboard-updates.log";

/// No line is added to a file of this size or more: a test build left running
/// does not grow it without end.
const MAX_BYTES: u64 = 1 << 20;

/// The most formats listed in one line.
const MAX_FORMATS: usize = 128;

/// Messages waiting for the writer; what does not fit is counted as lost.
const PENDING: usize = 64;

/// The system calls a sample is made of.
pub(super) trait Probe {
    /// The clipboard's sequence number.
    fn sequence(&mut self) -> u32;
    /// Opens the clipboard, in one try; nothing else can write to it until
    /// [`Probe::close`].
    fn open(&mut self) -> bool;
    /// The process of the window that owns the clipboard; 0 when unknown.
    fn owner(&mut self) -> u32;
    /// The format listed after `previous` (0: the first); 0 at the end. The
    /// clipboard must be open.
    fn next_format(&mut self, previous: u32) -> u32;
    fn close(&mut self);
}

/// What was seen at one update message.
pub(super) struct Sample {
    /// Since the helper started.
    pub(super) elapsed: Duration,
    /// The sequence number as the message arrived.
    pub(super) sequence: u32,
    /// The owning process; 0 when unknown. Without `held` it was asked while
    /// others could write, and belongs to no sequence number.
    pub(super) owner: u32,
    /// `None` when the clipboard could not be opened.
    pub(super) held: Option<Held>,
}

/// What was seen with the clipboard held, so of one state of it, as the owner
/// then is.
pub(super) struct Held {
    /// The sequence number in the hold. Different from [`Sample::sequence`]:
    /// it was written again in between, and the owner and formats are of the
    /// later state.
    pub(super) sequence: u32,
    /// The format numbers.
    pub(super) numbers: Vec<u32>,
    /// There were more than [`MAX_FORMATS`].
    pub(super) truncated: bool,
}

/// Takes one sample: only numbers, and nothing that waits.
pub(super) fn sample(probe: &mut impl Probe, elapsed: Duration) -> Sample {
    let sequence = probe.sequence();
    let (owner, held) = if probe.open() {
        let (owner, held_sequence) = (probe.owner(), probe.sequence());
        let mut numbers = Vec::new();
        let mut format = probe.next_format(0);
        while format != 0 && numbers.len() < MAX_FORMATS {
            numbers.push(format);
            format = probe.next_format(format);
        }
        probe.close();
        let held = Held {
            sequence: held_sequence,
            numbers,
            truncated: format != 0,
        };
        (owner, Some(held))
    } else {
        (probe.owner(), None)
    };
    Sample {
        elapsed,
        sequence,
        owner,
        held,
    }
}

/// The line of `sample`. `double` is the detection's answer, `None` for a
/// message the full queue dropped before it got there. `owner` is the file
/// name of the owning program, empty when it is not known, and `name` that of
/// a registered format. The names are other programs' to choose: they are
/// written escaped, so none can break the line or reorder it.
pub(super) fn line(
    sample: &Sample,
    double: Option<bool>,
    owner: &str,
    name: impl Fn(u32) -> Option<String>,
) -> String {
    let double = match double {
        Some(true) => "true",
        Some(false) => "false",
        None => "dropped",
    };
    let (state, formats) = match &sample.held {
        Some(held) => {
            let listed: Vec<String> = held
                .numbers
                .iter()
                .map(|&number| match name(number) {
                    Some(name) => format!("{number} {name:?}"),
                    None => number.to_string(),
                })
                .collect();
            let more = if held.truncated { " (truncated)" } else { "" };
            (
                format!("sampled_seq={} owner={owner:?}", held.sequence),
                format!("[{}]{more}", listed.join(", ")),
            )
        }
        None => (
            format!("unheld_owner={owner:?}"),
            "[] (not opened)".to_owned(),
        ),
    };
    format!(
        "ms={} seq={} {state} double={double} formats={formats}\n",
        sample.elapsed.as_millis(),
        sample.sequence,
    )
}

/// Whether the file at `path` takes no more lines.
pub(super) fn full(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|file| file.len() >= MAX_BYTES)
}

/// Appends `line` to the file at `path`, unless it is full. A failure is
/// silent: the helper has nowhere to say it.
pub(super) fn append(path: &Path, line: &str) {
    if full(path) {
        return;
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

/// A message's sample and the detection's answer to it.
type Entry = (Sample, Option<bool>);

/// Hands samples to the thread that writes them.
pub(super) struct Recorder {
    entries: SyncSender<Entry>,
    lost: Arc<AtomicU32>,
}

impl Recorder {
    /// Starts the thread: `describe` makes a sample's line and `write` keeps
    /// it. Messages that found the queue full are a line `lost=<count>`,
    /// near where they are missing.
    pub(super) fn start(
        describe: impl Fn(&Sample, Option<bool>) -> String + Send + 'static,
        mut write: impl FnMut(&str) + Send + 'static,
    ) -> Self {
        let (entries, waiting) = sync_channel::<Entry>(PENDING);
        let lost = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&lost);
        std::thread::spawn(move || {
            for (sample, double) in waiting {
                write(&describe(&sample, double));
                let lost = counted.swap(0, Ordering::Relaxed);
                if lost > 0 {
                    write(&format!("lost={lost}\n"));
                }
            }
        });
        Self { entries, lost }
    }

    /// Never waits.
    pub(super) fn record(&self, sample: Sample, double: Option<bool>) {
        if self.entries.try_send((sample, double)).is_err() {
            self.lost.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// What Windows says at an update message.
#[cfg(all(target_os = "windows", feature = "test-build"))]
pub(super) mod win32 {
    use std::ptr::null_mut;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EnumClipboardFormats, GetClipboardFormatNameW, GetClipboardOwner,
        GetClipboardSequenceNumber, OpenClipboard,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    use super::{FILE, Probe, Recorder, Sample, append, full, line};

    /// The first registered format's number; those below have no name to ask.
    const FIRST_REGISTERED: u32 = 0xC000;

    static STARTED: OnceLock<Instant> = OnceLock::new();
    static RECORDER: OnceLock<Recorder> = OnceLock::new();
    /// The file takes no more lines: the clipboard is no longer sampled.
    static FULL: AtomicBool = AtomicBool::new(false);

    /// Starts the clock the lines are timed by, and the writer.
    pub(in crate::copy_helper) fn start() {
        STARTED.get_or_init(Instant::now);
        let Ok(directory) = cayenchat_storage::test_build_directory() else {
            return;
        };
        let path = directory.join(FILE);
        FULL.store(full(&path), Ordering::Relaxed);
        RECORDER.get_or_init(|| {
            Recorder::start(
                |sample, double| line(sample, double, &program(sample.owner), name),
                move |line| {
                    append(&path, line);
                    FULL.store(full(&path), Ordering::Relaxed);
                },
            )
        });
    }

    /// The clipboard as it is at the message received `at`; `None` once the
    /// file is full. No content is asked for.
    pub(in crate::copy_helper) fn sample(at: Instant) -> Option<Sample> {
        if FULL.load(Ordering::Relaxed) {
            return None;
        }
        let started = *STARTED.get()?;
        Some(super::sample(
            &mut System,
            at.saturating_duration_since(started),
        ))
    }

    /// Leaves the sample to the writer, without waiting.
    pub(in crate::copy_helper) fn record(sample: Sample, double: Option<bool>) {
        if let Some(recorder) = RECORDER.get() {
            recorder.record(sample, double);
        }
    }

    struct System;

    impl Probe for System {
        fn sequence(&mut self) -> u32 {
            // SAFETY: a plain call.
            unsafe { GetClipboardSequenceNumber() }
        }

        fn open(&mut self) -> bool {
            // One try: a retry would hold up the messages that follow.
            // SAFETY: a plain call; `close` follows a success.
            unsafe { OpenClipboard(null_mut()) != 0 }
        }

        fn owner(&mut self) -> u32 {
            let mut id = 0;
            // SAFETY: plain calls.
            unsafe {
                let window = GetClipboardOwner();
                if window.is_null() || GetWindowThreadProcessId(window, &mut id) == 0 {
                    return 0;
                }
            }
            id
        }

        fn next_format(&mut self, previous: u32) -> u32 {
            // SAFETY: a plain call, with the clipboard open.
            unsafe { EnumClipboardFormats(previous) }
        }

        fn close(&mut self) {
            // SAFETY: opened by `open`.
            unsafe { CloseClipboard() };
        }
    }

    /// The file name (not the path, which may name the user) of process `id`;
    /// empty when it is not known.
    fn program(id: u32) -> String {
        if id == 0 {
            return String::new();
        }
        let mut path = [0u16; 1024];
        let mut length = path.len() as u32;
        // SAFETY: plain calls; the process handle is closed here, and the
        // path is written within the length given.
        let found = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
            if process.is_null() {
                return String::new();
            }
            let found = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length);
            CloseHandle(process);
            found != 0
        };
        if !found {
            return String::new();
        }
        let path = String::from_utf16_lossy(&path[..path.len().min(length as usize)]);
        path.rsplit('\\').next().unwrap_or_default().to_owned()
    }

    fn name(format: u32) -> Option<String> {
        if format < FIRST_REGISTERED {
            return None;
        }
        let mut name = [0u16; 256];
        // SAFETY: written within the length given.
        let length =
            unsafe { GetClipboardFormatNameW(format, name.as_mut_ptr(), name.len() as i32) };
        let length = usize::try_from(length).ok().filter(|&length| length > 0)?;
        Some(String::from_utf16_lossy(&name[..length.min(name.len())]))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Instant;

    use super::super::{Source, watch};
    use super::*;

    /// A clipboard that is written again after a chosen call. It fails a test
    /// that asks it without the hold for what has to be of one state: all but
    /// the first sequence number, and the owner when it can be opened.
    struct Fake {
        sequence: u32,
        sequence_reads: u32,
        busy: bool,
        write_after_first_read: bool,
        write_after_owner: bool,
        formats: Vec<u32>,
        held: bool,
    }

    impl Fake {
        fn new(formats: Vec<u32>) -> Self {
            Self {
                sequence: 57,
                sequence_reads: 0,
                busy: false,
                write_after_first_read: false,
                write_after_owner: false,
                formats,
                held: false,
            }
        }
    }

    impl Probe for Fake {
        fn sequence(&mut self) -> u32 {
            self.sequence_reads += 1;
            assert!(
                self.sequence_reads == 1 || self.held,
                "numbered without holding the clipboard"
            );
            let now = self.sequence;
            if std::mem::take(&mut self.write_after_first_read) {
                self.sequence += 1;
            }
            now
        }

        fn open(&mut self) -> bool {
            self.held = !self.busy;
            self.held
        }

        fn owner(&mut self) -> u32 {
            assert!(
                self.held || self.busy,
                "owner asked without holding the clipboard"
            );
            let now = self.sequence;
            if std::mem::take(&mut self.write_after_owner) {
                self.sequence += 1;
            }
            now
        }

        fn next_format(&mut self, previous: u32) -> u32 {
            assert!(self.held, "listed without holding the clipboard");
            let next = match previous {
                0 => 0,
                _ => self.formats.iter().position(|&f| f == previous).unwrap() + 1,
            };
            self.formats.get(next).copied().unwrap_or(0)
        }

        fn close(&mut self) {
            assert!(std::mem::take(&mut self.held));
        }
    }

    fn described(sample: &Sample, double: Option<bool>) -> String {
        line(sample, double, "notepad.exe", |number| {
            (number == 49161).then(|| "DataObject".to_owned())
        })
    }

    fn taken(mut clipboard: Fake) -> Sample {
        let sample = sample(&mut clipboard, Duration::from_millis(1234));
        assert!(!clipboard.held);
        sample
    }

    #[test]
    fn a_line_has_every_item() {
        assert_eq!(
            described(&taken(Fake::new(vec![13, 49161])), Some(true)),
            "ms=1234 seq=57 sampled_seq=57 owner=\"notepad.exe\" double=true \
             formats=[13, 49161 \"DataObject\"]\n"
        );
    }

    #[test]
    fn a_write_during_the_sample_shows() {
        let mut clipboard = Fake::new(vec![13]);
        clipboard.write_after_first_read = true;
        let sample = taken(clipboard);
        assert_eq!(sample.sequence, 57);
        // The owner is of the state the second number names.
        assert_eq!(sample.held.unwrap().sequence, 58);
        assert_eq!(sample.owner, 58);
    }

    #[test]
    fn an_unopened_clipboards_owner_is_tied_to_no_number() {
        let mut clipboard = Fake::new(vec![13]);
        clipboard.busy = true;
        clipboard.write_after_owner = true;
        assert_eq!(
            described(&taken(clipboard), None),
            "ms=1234 seq=57 unheld_owner=\"notepad.exe\" double=dropped \
             formats=[] (not opened)\n"
        );
    }

    #[test]
    fn a_cut_list_of_formats_is_said() {
        let all = |count: usize| Fake::new((1..=count as u32).collect());
        let whole = described(&taken(all(MAX_FORMATS)), Some(false));
        assert!(!whole.contains("truncated"));
        let cut = described(&taken(all(MAX_FORMATS + 1)), Some(false));
        assert!(cut.ends_with("128] (truncated)\n"));
    }

    #[test]
    fn names_cannot_break_or_reorder_the_line() {
        let sample = taken(Fake::new(vec![49152]));
        let line = line(&sample, Some(false), "x\n\u{2066}.exe", |_| {
            Some("a\r\nb\u{202e}c".to_owned())
        });
        assert_eq!(line.matches('\n').count(), 1);
        assert!(!line.contains(['\r', '\u{202e}', '\u{2066}']));
    }

    #[test]
    fn lines_are_appended_until_the_file_is_full() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE);
        append(&path, "one\n");
        append(&path, "two\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        assert!(!full(&path));
        std::fs::write(&path, vec![b'x'; MAX_BYTES as usize]).unwrap();
        assert!(full(&path));
        append(&path, "three\n");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), MAX_BYTES);
    }

    /// A recorder whose writes wait until `release` is sent or dropped.
    fn stuck(release: Receiver<()>) -> (Recorder, Receiver<String>) {
        let (written, lines) = channel();
        let release = Mutex::new(Some(release));
        let recorder = Recorder::start(described, move |line| {
            if let Some(release) = release.lock().unwrap().take() {
                let _ = release.recv_timeout(Duration::from_secs(10));
            }
            let _ = written.send(line.to_owned());
        });
        (recorder, lines)
    }

    #[test]
    fn the_detections_read_does_not_wait_for_the_file() {
        struct Copied {
            changes: u32,
            recorder: Recorder,
            lines: Receiver<String>,
            reads: u32,
        }
        impl Source for Copied {
            fn next_change(&mut self) -> Option<Instant> {
                self.changes = self.changes.checked_sub(1)?;
                Some(Instant::now())
            }
            fn judged(&mut self, double: bool) {
                self.recorder
                    .record(taken(Fake::new(vec![13])), Some(double));
            }
            fn read(&mut self) -> Option<String> {
                assert!(self.lines.try_recv().is_err(), "a line was written first");
                self.reads += 1;
                None
            }
        }
        let (release, held) = channel();
        let (recorder, lines) = stuck(held);
        let mut source = Copied {
            changes: 2,
            recorder,
            lines,
            reads: 0,
        };
        watch(&mut source, |_| {});
        assert_eq!(source.reads, 1);
        drop(release);
        let wait = Duration::from_secs(10);
        assert!(source.lines.recv_timeout(wait).unwrap().contains("false"));
        assert!(source.lines.recv_timeout(wait).unwrap().contains("true"));
    }

    #[test]
    fn messages_lost_to_a_full_queue_are_counted() {
        let (release, held) = channel();
        let (recorder, lines) = stuck(held);
        let sent = PENDING + 10;
        for _ in 0..sent {
            recorder.record(taken(Fake::new(vec![13])), Some(false));
        }
        drop(release);
        drop(recorder);
        let (lost, kept): (Vec<String>, Vec<String>) =
            lines.iter().partition(|line| line.starts_with("lost="));
        let lost: usize = lost
            .iter()
            .map(|line| line[5..].trim().parse::<usize>().unwrap())
            .sum();
        assert!(lost > 0);
        assert_eq!(kept.len() + lost, sent);
    }
}
