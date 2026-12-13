// SPDX-License-Identifier: MPL-2.0
//! The daemon as a process of its own: started on demand, one per
//! destination, gone when idle and started again after it was killed. No
//! model is loaded: without one the daemon's answer is `NoModel`
//! (`Unavailable` without the engine), which says it was reached.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use cayenchat_translate::daemon::Client;
use cayenchat_translate::{CancelToken, Device, Error, Language, Request};

const PROGRAM: &str = env!("CARGO_BIN_EXE_cayenslated");

/// Short enough for a Unix socket even with a long `TMPDIR`.
fn tempdir() -> tempfile::TempDir {
    if cfg!(unix) && std::env::temp_dir().as_os_str().len() + 40 > 100 {
        return tempfile::Builder::new()
            .prefix("cy")
            .tempdir_in("/tmp")
            .unwrap();
    }
    tempfile::tempdir().unwrap()
}

fn endpoint(directory: &Path) -> PathBuf {
    if cfg!(windows) {
        let name = directory.file_name().unwrap().to_string_lossy();
        return format!(r"\\.\pipe\cayenslated-process-test-{name}").into();
    }
    directory.join("d").join("daemon-v1.sock")
}

fn ask(client: &Client) -> Error {
    let request = Request {
        text: "hello".into(),
        source: None,
        target: Some(Language::Japanese),
        model: None,
    };
    client
        .translate(&request, Device::Cpu, &CancelToken::new())
        .unwrap_err()
}

fn answered(error: &Error) -> bool {
    matches!(error, Error::NoModel | Error::Unavailable)
}

fn daemon(directory: &Path, idle: Duration) -> Child {
    Command::new(PROGRAM)
        .arg("--endpoint")
        .arg(endpoint(directory))
        .arg("--models")
        .arg(directory)
        .arg("--idle-ms")
        .arg(idle.as_millis().to_string())
        .stdin(Stdio::null())
        .spawn()
        .unwrap()
}

/// The exit status, within 20 seconds.
fn exit(child: &mut Child) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.success();
        }
        assert!(Instant::now() < deadline, "the daemon did not exit");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn clients_that_start_together_are_all_served_and_the_daemon_leaves_when_idle() {
    let directory = tempdir();
    let asked: Vec<_> = (0..4)
        .map(|_| {
            let client = Client::new(endpoint(directory.path()), PROGRAM, directory.path())
                .with_idle(Duration::from_secs(3));
            thread::spawn(move || ask(&client))
        })
        .collect();
    for client in asked {
        let error = client.join().unwrap();
        assert!(answered(&error), "{error}");
    }
    // A second daemon for the same destination leaves at once (serving, it
    // would stay past the wait here).
    let mut second = daemon(directory.path(), Duration::from_secs(120));
    assert!(exit(&mut second));
    // The one the clients started exits by itself and takes its socket along.
    #[cfg(unix)]
    {
        let deadline = Instant::now() + Duration::from_secs(30);
        while endpoint(directory.path()).exists() {
            assert!(Instant::now() < deadline, "the daemon stayed");
            thread::sleep(Duration::from_millis(50));
        }
    }
    let client = Client::new(endpoint(directory.path()), PROGRAM, directory.path())
        .with_idle(Duration::from_millis(500));
    let error = ask(&client);
    assert!(answered(&error), "{error}");
}

#[test]
fn a_killed_daemon_is_started_again_by_the_next_request() {
    let directory = tempdir();
    let client = Client::new(endpoint(directory.path()), PROGRAM, directory.path())
        .with_idle(Duration::from_millis(500));
    let mut first = daemon(directory.path(), Duration::from_secs(120));
    let error = ask(&client);
    assert!(answered(&error), "{error}");
    first.kill().unwrap();
    first.wait().unwrap();
    // What it left behind (the socket, the lock) is in nobody's way.
    let error = ask(&client);
    assert!(answered(&error), "{error}");
}

/// With the real engine and a downloaded model, which this only reads:
///
/// ```text
/// CAYENCHAT_TRANSLATE_DIR=<model directory> CAYENCHAT_TRANSLATE_MODEL=2b \
///   cargo test -p cayenslated --features llama --release -- --ignored --nocapture
/// ```
#[cfg(feature = "llama")]
#[test]
#[ignore = "needs a downloaded model in CAYENCHAT_TRANSLATE_DIR"]
fn two_clients_share_the_real_model() {
    use cayenchat_translate::ModelId;

    let models = std::env::var_os("CAYENCHAT_TRANSLATE_DIR").expect("CAYENCHAT_TRANSLATE_DIR");
    let model = std::env::var("CAYENCHAT_TRANSLATE_MODEL").map_or(ModelId::default(), |code| {
        ModelId::from_code(&code).expect("CAYENCHAT_TRANSLATE_MODEL")
    });
    let directory = tempdir();
    let client = || {
        Client::new(endpoint(directory.path()), PROGRAM, &models).with_idle(Duration::from_secs(2))
    };
    let request = |text: &str| Request {
        text: text.into(),
        source: Some(Language::English),
        target: Some(Language::Japanese),
        model: Some(model),
    };
    for (who, text) in [
        ("first client, loads the model", "Good morning."),
        ("second client", "See you tomorrow."),
    ] {
        let started = Instant::now();
        let translated = client()
            .translate(&request(text), Device::Cpu, &CancelToken::new())
            .unwrap();
        println!("{who}: {:?} {}", started.elapsed(), translated.text);
        assert_eq!(translated.device, Some((Device::Cpu, false)));
    }
    client().release(model).unwrap();
    let started = Instant::now();
    client()
        .translate(&request("Thank you."), Device::Cpu, &CancelToken::new())
        .unwrap();
    println!("after release, loads again: {:?}", started.elapsed());
}
