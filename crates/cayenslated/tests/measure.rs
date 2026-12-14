// SPDX-License-Identifier: MPL-2.0
//! Measures the translation daemon against each client loading the model
//! itself, as CayenChat did before the daemon (#1528): memory of all the
//! processes and the time of a translation, with one client and with two.
//! Every client is a process of its own (this test binary run again) with a
//! `Translator`, so both ways go through the same queue and engine. The
//! results and what they leave out are in `spec/performance.md`.
//!
//! ```text
//! CAYENCHAT_MEASURE=1 CAYENCHAT_TRANSLATE_DIR=<model directory> \
//!   cargo test -p cayenslated --features llama --release --test measure \
//!   -- --ignored --nocapture
//! ```
//!
//! `CAYENCHAT_TRANSLATE_MODEL` names another size, and
//! `CAYENCHAT_MEASURE_IDLE=1` also waits out the idle time (over five minutes
//! for each of the four cases) and measures again.
#![cfg(all(target_os = "linux", feature = "llama"))]

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use cayenchat_translate::daemon::{Client, IDLE_EXIT};
use cayenchat_translate::{CancelToken, IDLE_UNLOAD, Language, ModelId, Request, Translator};

const PROGRAM: &str = env!("CARGO_BIN_EXE_cayenslated");
/// Set for a client process: `in-process` or `daemon`.
const CLIENT: &str = "CAYENCHAT_MEASURE_CLIENT";
const ENDPOINT: &str = "CAYENCHAT_MEASURE_ENDPOINT";
const MODELS: &str = "CAYENCHAT_TRANSLATE_DIR";

const TEXTS: [&str; 6] = [
    "Good morning, how are you today?",
    "I will be a little late to the meeting.",
    "Has anyone tried the new release yet?",
    "The server was restarted a few minutes ago.",
    "Thanks, that fixed the problem for me.",
    "See you tomorrow.",
];

fn model() -> ModelId {
    std::env::var("CAYENCHAT_TRANSLATE_MODEL").map_or(ModelId::default(), |code| {
        ModelId::from_code(&code).expect("CAYENCHAT_TRANSLATE_MODEL")
    })
}

fn idle_time(wait: bool) -> Duration {
    if wait {
        IDLE_EXIT
    } else {
        Duration::from_secs(10)
    }
}

/// A client process: translates each line it reads and says how long it
/// took, in microseconds.
#[test]
#[ignore = "run by `measure`"]
fn measure_client() {
    let Ok(way) = std::env::var(CLIENT) else {
        return;
    };
    let models = PathBuf::from(std::env::var_os(MODELS).expect(MODELS));
    let translator = match way.as_str() {
        "in-process" => Translator::new(&models),
        _ => {
            let endpoint = std::env::var_os(ENDPOINT).expect(ENDPOINT);
            let wait = std::env::var_os("CAYENCHAT_MEASURE_IDLE").is_some();
            let client = Client::new(endpoint, PROGRAM, &models).with_idle(idle_time(wait));
            Translator::daemon(Arc::new(client), &models)
        }
    };
    println!("@ready");
    for line in std::io::stdin().lock().lines() {
        let request = Request {
            text: line.unwrap(),
            source: Some(Language::English),
            target: Some(Language::Japanese),
            model: Some(model()),
        };
        let (done, result) = mpsc::channel();
        let started = Instant::now();
        translator
            .submit(request, CancelToken::new(), move |translated| {
                let _ = done.send(translated);
            })
            .unwrap();
        result.recv().unwrap().unwrap();
        println!("@{}", started.elapsed().as_micros());
    }
}

struct Process {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Process {
    fn start(way: &str, endpoint: &Path) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["measure_client", "--exact", "--ignored", "--nocapture"])
            .env(CLIENT, way)
            .env(ENDPOINT, endpoint)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut process = Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        assert_eq!(process.answer(), "ready");
        process
    }

    /// What follows the `@` of the next line that has one.
    fn answer(&mut self) -> String {
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(
                self.output.read_line(&mut line).unwrap(),
                0,
                "a client ended"
            );
            if let Some((_, answer)) = line.split_once('@') {
                return answer.trim_end().to_owned();
            }
        }
    }

    fn translate(&mut self, text: &str) -> Duration {
        writeln!(self.input.as_mut().unwrap(), "{text}").unwrap();
        Duration::from_micros(self.answer().parse().unwrap())
    }

    fn end(mut self) {
        drop(self.input.take());
        assert!(self.child.wait().unwrap().success());
    }
}

/// The daemon serving `endpoint`, if it runs.
fn daemon_of(endpoint: &Path) -> Option<u32> {
    std::fs::read_dir("/proc").unwrap().find_map(|entry| {
        let pid: u32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
        let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let mut arguments = line
            .split(|byte| *byte == 0)
            .map(|argument| OsString::from_vec(argument.to_vec()));
        (arguments.next()? == PROGRAM && arguments.any(|argument| argument == endpoint.as_os_str()))
            .then_some(pid)
    })
}

/// Resident, proportional and private memory of a process, in MiB.
#[derive(Clone, Copy, Default)]
struct Memory {
    rss: f64,
    pss: f64,
    private: f64,
}

fn memory(pid: u32) -> Memory {
    let text = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap();
    let mut memory = Memory::default();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let (Some(name), Some(kib)) = (fields.next(), fields.next()) else {
            continue;
        };
        let Ok(mib) = kib.parse::<f64>().map(|kib| kib / 1024.0) else {
            continue;
        };
        match name {
            "Rss:" => memory.rss += mib,
            "Pss:" => memory.pss += mib,
            "Private_Clean:" | "Private_Dirty:" => memory.private += mib,
            _ => {}
        }
    }
    memory
}

fn report(state: &str, clients: &[Process], endpoint: &Path) {
    let daemon = daemon_of(endpoint);
    let mut total = Memory::default();
    for pid in clients.iter().map(|client| client.child.id()).chain(daemon) {
        let one = memory(pid);
        total.rss += one.rss;
        total.pss += one.pss;
        total.private += one.private;
    }
    println!(
        "  {state}: PSS {:.0} MiB, private {:.0} MiB, RSS {:.0} MiB; {} processes{}",
        total.pss,
        total.private,
        total.rss,
        clients.len() + usize::from(daemon.is_some()),
        daemon.map_or_else(String::new, |pid| format!(
            " (daemon PSS {:.0} MiB)",
            memory(pid).pss
        )),
    );
}

fn seconds(time: Duration) -> String {
    format!("{:.2} s", time.as_secs_f64())
}

#[test]
#[ignore = "needs a downloaded model and CAYENCHAT_MEASURE=1"]
fn measure() {
    if std::env::var_os("CAYENCHAT_MEASURE").is_none() {
        return;
    }
    let models = PathBuf::from(std::env::var_os(MODELS).expect(MODELS));
    let wait = std::env::var_os("CAYENCHAT_MEASURE_IDLE").is_some();
    // Read once, so that no case pays for the disk and the others do not.
    let bytes = std::fs::read(models.join(model().spec().file_name))
        .unwrap()
        .len();
    println!("model {} ({bytes} bytes)", model().code());
    // A socket's path has a limit: keep `TMPDIR` short.
    let directory = tempfile::tempdir().unwrap();
    for way in ["in-process", "daemon"] {
        for count in [1, 2] {
            println!("{way}, {count} client(s)");
            let endpoint = directory.path().join(format!("{way}-{count}.sock"));
            let mut clients: Vec<_> = (0..count).map(|_| Process::start(way, &endpoint)).collect();
            report("before the first translation", &clients, &endpoint);
            for (index, client) in clients.iter_mut().enumerate() {
                let first = client.translate(TEXTS[0]);
                let mut warm: Vec<_> = TEXTS[1..].iter().map(|t| client.translate(t)).collect();
                warm.sort();
                println!(
                    "  client {}: first {}, warm median {} ({} to {})",
                    index + 1,
                    seconds(first),
                    seconds(warm[warm.len() / 2]),
                    seconds(warm[0]),
                    seconds(warm[warm.len() - 1]),
                );
            }
            report("model loaded", &clients, &endpoint);
            if wait {
                thread::sleep(IDLE_UNLOAD.max(IDLE_EXIT) + Duration::from_secs(20));
                report("after the idle time", &clients, &endpoint);
            }
            clients.into_iter().for_each(Process::end);
            // A daemon still there leaves by itself; wait, so that it is not
            // counted against the next case.
            let deadline = Instant::now() + idle_time(wait) + Duration::from_secs(20);
            while daemon_of(&endpoint).is_some() {
                assert!(Instant::now() < deadline, "the daemon stayed");
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}
