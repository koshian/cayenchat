// SPDX-License-Identifier: MPL-2.0
//! The daemon as a process of its own: started on demand, one per
//! destination, gone when idle and started again after it was killed. No
//! model is loaded: without one the daemon's answer is `NoModel`
//! (`Unavailable` without the engine), which says it was reached.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use cayenchat_translate::daemon::{self, Client, DeviceChoice, Settings, Update};
use cayenchat_translate::{CancelToken, Device, Error, Language, ModelId, Request, Translator};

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
    directory.join("d").join("daemon-v2.sock")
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
fn a_leave_starts_no_daemon_and_the_next_request_after_one_left_starts_another() {
    let directory = tempdir();
    let client = Client::new(endpoint(directory.path()), PROGRAM, directory.path())
        .with_idle(Duration::from_millis(500));
    client.leave();
    #[cfg(unix)]
    assert!(!endpoint(directory.path()).exists());
    let mut first = daemon(directory.path(), Duration::from_secs(120));
    let error = ask(&client);
    assert!(answered(&error), "{error}");
    client.leave();
    assert!(exit(&mut first));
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

/// A daemon of another protocol version is another destination beside this
/// one's (D125): asking, releasing and starting this one leave it running.
#[cfg(unix)]
#[test]
fn a_daemon_of_another_version_is_left_running() {
    use std::os::unix::fs::MetadataExt;

    use cayenchat_translate::ModelId;

    let directory = tempdir();
    let other = endpoint(directory.path()).with_file_name("daemon-v1.sock");
    let mut running = Command::new(PROGRAM)
        .arg("--endpoint")
        .arg(&other)
        .arg("--models")
        .arg(directory.path())
        .arg("--idle-ms")
        .arg("120000")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !other.exists() {
        assert!(Instant::now() < deadline, "the daemon did not listen");
        thread::sleep(Duration::from_millis(10));
    }
    let socket = std::fs::metadata(&other).unwrap().ino();

    let client = Client::new(endpoint(directory.path()), PROGRAM, directory.path())
        .with_idle(Duration::from_millis(500));
    client.release(ModelId::default()).unwrap();
    let error = ask(&client);
    assert!(answered(&error), "{error}");
    client.release(ModelId::default()).unwrap();

    assert!(running.try_wait().unwrap().is_none(), "it was stopped");
    assert_eq!(std::fs::metadata(&other).unwrap().ino(), socket);
    running.kill().unwrap();
    running.wait().unwrap();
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

fn changed(model: Option<ModelId>, device: Option<DeviceChoice>) -> Update {
    Update { model, device }
}

/// The settings are the daemon's, in a file of its model directory: a new
/// daemon, after the one that was changed has been killed, serves what was
/// set.
#[test]
fn settings_outlive_the_daemon() {
    let directory = tempdir();
    // Never starts a daemon: it only reaches the one started here.
    let reach = Client::new(
        endpoint(directory.path()),
        "/nonexistent/cayenslated",
        directory.path(),
    );
    let mut first = daemon(directory.path(), Duration::from_secs(120));
    let defaults = wait_until_listening(directory.path(), Instant::now() + Duration::from_secs(20));
    assert_eq!(defaults, Settings::default());
    let set = reach
        .change_settings(changed(Some(ModelId::Plamo8b), Some(DeviceChoice::Gpu)))
        .unwrap();
    first.kill().unwrap();
    first.wait().unwrap();
    assert!(reach.settings().is_err(), "the first daemon is gone");
    // Another client, which starts a daemon of its own.
    let other = Client::new(endpoint(directory.path()), PROGRAM, directory.path())
        .with_idle(Duration::from_millis(500));
    assert_eq!(other.settings().unwrap(), set);
}

/// The shared server, its key and where that is kept are still there for the
/// daemon started after the one that was told, over the same directory
/// (#2016). The key is in the plain file, which only Linux lets a test keep in
/// its own directory; the system's store is not touched.
#[cfg(target_os = "linux")]
#[test]
fn the_server_and_its_key_outlive_the_daemon() {
    use cayenchat_storage::CredentialBackendKind::LocalFile;
    use cayenchat_translate::daemon::KeyStatus;
    use std::os::unix::fs::PermissionsExt;

    let directory = tempdir();
    // A test build refuses a directory other users can read.
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    // Never starts a daemon, which would not have the directory's environment.
    let reach = Client::new(
        endpoint(directory.path()),
        "/nonexistent/cayenslated",
        directory.path(),
    );
    let start = || {
        let child = Command::new(PROGRAM)
            .arg("--endpoint")
            .arg(endpoint(directory.path()))
            .arg("--models")
            .arg(directory.path())
            // So that one a failed assertion leaves behind goes by itself.
            .arg("--idle-ms")
            .arg("60000")
            .env("XDG_CONFIG_HOME", directory.path())
            .env("CAYENCHAT_TEST_DIR", directory.path())
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        wait_until_listening(directory.path(), Instant::now() + Duration::from_secs(20));
        child
    };
    let restart = |mut child: Child| {
        child.kill().unwrap();
        child.wait().unwrap();
        start()
    };

    let daemon = start();
    let shown = reach.server().unwrap().server.key_revision;
    let shown = reach
        .move_server_key(LocalFile, shown, false)
        .unwrap()
        .server
        .key_revision;
    let url = "https://translate.example/v1";
    reach
        .apply_server(url, "m", Some(("dummy-2016", shown)))
        .unwrap();

    let daemon = restart(daemon);
    let state = reach.server().unwrap();
    assert_eq!(
        (state.server.url.as_str(), state.server.model.as_str()),
        (url, "m")
    );
    assert_eq!(
        (state.key, state.store),
        (KeyStatus::ForCurrentUrl, Some(LocalFile))
    );
    reach.delete_server_key(state.server.key_revision).unwrap();

    let mut daemon = restart(daemon);
    let state = reach.server().unwrap();
    assert_eq!(state.server.url, url);
    assert_eq!((state.key, state.store), (KeyStatus::None, Some(LocalFile)));
    daemon.kill().unwrap();
    daemon.wait().unwrap();
}

/// Daemons at two endpoints that read one model directory share its settings.
#[test]
fn daemons_that_share_a_model_directory_share_the_settings() {
    let (models, other) = (tempdir(), tempdir());
    let client = |endpoint_in: &tempfile::TempDir| {
        Client::new(endpoint(endpoint_in.path()), PROGRAM, models.path())
            .with_idle(Duration::from_secs(5))
    };
    let (a, b) = (client(&models), client(&other));
    a.change_settings(changed(Some(ModelId::Plamo8b), None))
        .unwrap();
    let both = b
        .change_settings(changed(None, Some(DeviceChoice::Gpu)))
        .unwrap();
    assert_eq!(
        both,
        Settings {
            model: ModelId::Plamo8b,
            device: DeviceChoice::Gpu
        }
    );
    assert_eq!(a.settings().unwrap(), both);
}

/// Clients that each change one item at the same time lose none of them.
#[test]
fn items_changed_at_the_same_time_are_all_kept() {
    let directory = tempdir();
    let models = [ModelId::Plamo2b, ModelId::Plamo31b, ModelId::Plamo8b];
    let devices = [DeviceChoice::Cpu, DeviceChoice::Gpu, DeviceChoice::Auto];
    let client = || {
        Client::new(endpoint(directory.path()), PROGRAM, directory.path())
            .with_idle(Duration::from_secs(5))
    };
    let (by_model, by_device) = (client(), client());
    let model_thread = thread::spawn(move || {
        for model in models {
            by_model
                .change_settings(changed(Some(model), None))
                .unwrap();
        }
    });
    let device_thread = thread::spawn(move || {
        for device in devices {
            by_device
                .change_settings(changed(None, Some(device)))
                .unwrap();
        }
    });
    model_thread.join().unwrap();
    device_thread.join().unwrap();
    assert_eq!(
        client().settings().unwrap(),
        Settings {
            model: models[2],
            device: devices[2],
        }
    );
}

/// Another model directory (an isolated Test Build's) is another set of
/// settings, and its own daemon.
#[test]
fn another_model_directory_has_its_own_settings() {
    let (normal, isolated) = (tempdir(), tempdir());
    let client = |directory: &tempfile::TempDir| {
        Client::new(endpoint(directory.path()), PROGRAM, directory.path())
            .with_idle(Duration::from_secs(5))
    };
    let (normal, isolated) = (client(&normal), client(&isolated));
    normal
        .change_settings(changed(Some(ModelId::Plamo31b), Some(DeviceChoice::Cpu)))
        .unwrap();
    assert_eq!(isolated.settings().unwrap(), Settings::default());
}

/// Set for this test program run as a daemon that gets stuck: its directory.
const STUCK: &str = "CAYENSLATED_TEST_STUCK";
/// The file it makes when its translation has begun.
const BEGUN: &str = "begun";

/// Not a test of its own: the daemon of
/// [`a_stuck_daemon_exits_and_the_next_request_starts_a_new_one`], with a
/// translation that never returns.
#[test]
fn stuck_daemon() {
    let Some(directory) = std::env::var_os(STUCK).map(PathBuf::from) else {
        return;
    };
    let begun = directory.join(BEGUN);
    let translator = Translator::from_fn(move |_, _| {
        std::fs::write(&begun, "").unwrap();
        loop {
            thread::park();
        }
    });
    daemon::serve_stalling_after(
        Duration::from_millis(500),
        &endpoint(&directory),
        translator,
        &directory,
        Duration::from_secs(120),
        Arc::new(cayenchat_storage::CredentialStore::open),
    )
    .unwrap();
}

#[test]
fn a_stuck_daemon_exits_and_the_next_request_starts_a_new_one() {
    let directory = tempdir();
    let mut stuck = Command::new(std::env::current_exe().unwrap())
        .args(["stuck_daemon", "--exact", "--nocapture"])
        .env(STUCK, directory.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let client = Client::new(endpoint(directory.path()), PROGRAM, directory.path())
        .with_idle(Duration::from_millis(500));
    // Listening: asked before, `client` would start the real daemon.
    let deadline = Instant::now() + Duration::from_secs(20);
    wait_until_listening(directory.path(), deadline);
    let cancel = CancelToken::new();
    let stop = cancel.clone();
    let begun = directory.path().join(BEGUN);
    let canceller = thread::spawn(move || {
        while !begun.exists() {
            assert!(Instant::now() < deadline, "the translation did not begin");
            thread::sleep(Duration::from_millis(10));
        }
        stop.cancel();
    });
    let request = Request {
        text: "hello".into(),
        source: None,
        target: Some(Language::Japanese),
        model: None,
    };
    assert_eq!(
        client.translate(&request, Device::Cpu, &cancel),
        Err(Error::Cancelled)
    );
    canceller.join().unwrap();
    assert!(!exit(&mut stuck));
    let mut said = String::new();
    std::io::Read::read_to_string(&mut stuck.stderr.take().unwrap(), &mut said).unwrap();
    assert!(said.contains("did not return; exiting"), "{said}");
    assert!(!said.contains("hello"), "{said}");
    // What it left behind is in nobody's way.
    let error = ask(&client);
    assert!(answered(&error), "{error}");
}

/// Waits for the daemon of `directory` to answer, without starting one, and
/// returns its settings.
fn wait_until_listening(directory: &Path, deadline: Instant) -> Settings {
    let reach = Client::new(endpoint(directory), "/nonexistent/cayenslated", directory);
    loop {
        match reach.settings() {
            Ok(settings) => return settings,
            Err(error) => assert!(
                Instant::now() < deadline,
                "the daemon did not listen: {error}"
            ),
        }
        thread::sleep(Duration::from_millis(20));
    }
}
