// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use cayenchat_storage::{TranslationBackend, TranslationDevice, TranslationModel};
use cayenchat_translate::daemon::{DeviceChoice, Update};
use cayenchat_translate::ipc::{ClientError, Command, Handler, Peer, Reason, Server};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

const DEFAULTS: Defaults = Defaults {
    from: Language::Japanese,
    to: Language::English,
};

struct Fake {
    seen: Mutex<Vec<Command>>,
    answer: Result<String, Reason>,
}

impl Handler for Fake {
    fn handle(&self, command: Command, _: &Peer) -> Result<String, Reason> {
        self.seen.lock().unwrap().push(command);
        self.answer.clone()
    }
}

struct Socket {
    /// Dropped first: the server closes its socket in the directory.
    _server: Option<Server>,
    _directory: tempfile::TempDir,
    path: PathBuf,
    fake: Arc<Fake>,
}

fn socket(answer: Result<String, Reason>, listening: bool) -> Socket {
    let directory = crate::support::tempdir().unwrap();
    #[cfg(unix)]
    let path = directory.path().join("ipc").join("translate.sock");
    #[cfg(windows)]
    let path = PathBuf::from(format!(
        r"\\.\pipe\cayenchat-cli-test-{}",
        directory.path().file_name().unwrap().to_string_lossy()
    ));
    let fake = Arc::new(Fake {
        seen: Mutex::default(),
        answer,
    });
    let server = listening.then(|| Server::start(&path, fake.clone()).unwrap());
    Socket {
        _directory: directory,
        path,
        _server: server,
        fake,
    }
}

/// Runs the command: the status, what it printed and what it complained of.
fn invoke(list: &[&str], socket: &Socket, stdin: &[u8]) -> (i32, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = run(
        &args(list),
        || DEFAULTS,
        // What is asked of the daemon is noted like a command of the socket.
        |request| {
            let fake = &socket.fake;
            fake.seen.lock().unwrap().push(Command::Translate(request));
            fake.answer
                .clone()
                .map_err(|reason| ClientError::Refused(reason).to_string())
        },
        Host {
            help: HELP,
            open_panel: |request| {
                ipc::open_panel(&socket.path, &request).map_err(|error| error.to_string())
            },
        },
        &mut &stdin[..],
        &mut out,
        &mut err,
    );
    (
        status,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn stdin_to_stdout_with_the_settings_languages() {
    let socket = socket(Ok("Hello".into()), true);
    let (status, out, err) = invoke(&[], &socket, "こんにちは\n".as_bytes());
    assert_eq!((status, out.as_str(), err.as_str()), (0, "Hello\n", ""));
    assert_eq!(
        *socket.fake.seen.lock().unwrap(),
        [Command::Translate(Request {
            text: "こんにちは".into(),
            source: Some(Language::Japanese),
            target: Some(Language::English),
            model: None,
        })]
    );
}

#[test]
fn options_name_the_languages() {
    let socket = socket(Ok("x".into()), true);
    let cases: [(&[&str], Option<Language>, Language); 5] = [
        (
            &["--from", "en", "--to", "de"],
            Some(Language::English),
            Language::German,
        ),
        // A language left out follows the settings (Japanese here)...
        (&["--to=de"], Some(Language::Japanese), Language::German),
        // ...and only `--from auto` is detection.
        (&["--from", "auto", "--to=ja"], None, Language::Japanese),
        (&["-f", "auto", "-t", "ko"], None, Language::Korean),
        (&["--from", "FR"], Some(Language::French), Language::English),
    ];
    for (list, source, target) in cases {
        socket.fake.seen.lock().unwrap().clear();
        let (status, _, err) = invoke(list, &socket, b"text");
        assert_eq!(status, 0, "{list:?}: {err}");
        assert_eq!(
            *socket.fake.seen.lock().unwrap(),
            [Command::Translate(Request {
                text: "text".into(),
                source,
                target: Some(target),
                model: None,
            })],
            "{list:?}"
        );
    }
}

#[test]
fn the_model_option_names_the_model_for_both_operations() {
    let socket = socket(Ok("x".into()), true);
    for (list, model) in [
        (&["--model", "2b"][..], ModelId::Plamo2b),
        (&["-m", "31B"], ModelId::Plamo31b),
        (&["--model=8b", "--panel"], ModelId::Plamo8b),
        (&["--panel", "-m", "0.8b"], ModelId::Plamo0_8b),
    ] {
        socket.fake.seen.lock().unwrap().clear();
        let (status, _, err) = invoke(list, &socket, b"text");
        assert_eq!(status, 0, "{list:?}: {err}");
        let seen = socket.fake.seen.lock().unwrap().clone();
        let [Command::Translate(request) | Command::Panel(request)] = &seen[..] else {
            panic!("{list:?}: {seen:?}");
        };
        assert_eq!(request.model, Some(model), "{list:?}");
        assert_eq!(
            matches!(seen[0], Command::Panel(_)),
            list.contains(&"--panel")
        );
    }
}

#[test]
fn an_unknown_model_is_a_usage_error_and_sends_nothing() {
    let socket = socket(Ok("x".into()), true);
    for list in [&["--model", "4b"][..], &["--model"], &["-m", ""]] {
        let (status, out, err) = invoke(list, &socket, b"text");
        assert_eq!((status, out.as_str()), (2, ""), "{list:?}");
        assert!(err.contains("model"), "{err}");
    }
    assert!(socket.fake.seen.lock().unwrap().is_empty());
}

#[test]
fn an_argument_line_break_stays_inside_one_diagnostic_line() {
    let socket = socket(Ok("x".into()), true);
    let (status, out, err) = invoke(&["--to", "xx\n別の診断行"], &socket, b"text");
    assert_eq!((status, out.as_str()), (EXIT_USAGE, ""));
    assert!(
        err.lines()
            .next()
            .is_some_and(|line| line.contains("unknown language \"xx 別の診断行\"")),
        "{err}"
    );
    assert!(err.contains("\n\nUsage:"));
    assert!(!err.lines().any(|line| line == "別の診断行"));
}

#[test]
fn an_invalid_language_is_cleaned_for_the_terminal() {
    let socket = socket(Ok("x".into()), true);
    let (status, out, err) = invoke(&["--to", "x\u{202e}"], &socket, b"text");
    assert_eq!((status, out.as_str()), (EXIT_USAGE, ""));
    assert!(err.contains("unknown language \"x\u{200b}\""), "{err:?}");
    assert!(!err.contains('\u{202e}'), "{err:?}");
    assert!(socket.fake.seen.lock().unwrap().is_empty());
}

#[test]
fn a_model_that_is_not_downloaded_is_an_error_not_another_model() {
    let socket = socket(Err(Reason::NoModel), true);
    let (status, out, err) = invoke(&["--model", "8b"], &socket, b"text");
    assert_eq!((status, out.as_str()), (1, ""));
    assert!(err.contains("model is not downloaded"), "{err}");
}

#[test]
fn panel_prints_nothing_and_asks_for_the_window() {
    let socket = socket(Ok(String::new()), true);
    let (status, out, err) = invoke(&["--panel"], &socket, b"a\nb\r\n");
    assert_eq!((status, out.as_str(), err.as_str()), (0, "", ""));
    assert_eq!(
        *socket.fake.seen.lock().unwrap(),
        [Command::Panel(Request {
            text: "a\nb".into(),
            source: Some(Language::Japanese),
            target: Some(Language::English),
            model: None,
        })]
    );
}

#[test]
fn the_name_and_the_subcommand_run_the_same_command() {
    let rest = |list: &[&str]| translate_arguments(&args(list)).map(<[OsString]>::to_vec);
    let expected = Some(args(&["--panel"]));
    assert_eq!(rest(&["cayenslate", "--panel"]), expected);
    assert_eq!(rest(&["/usr/local/bin/cayenslate", "--panel"]), expected);
    assert_eq!(rest(&["bin/Cayenslate.exe", "--panel"]), expected);
    assert_eq!(rest(&["cayenchat", "translate", "--panel"]), expected);
    assert_eq!(
        rest(&["/opt/CayenChat/cayenchat.exe", "translate", "--panel"]),
        expected
    );
    assert_eq!(rest(&["cayenchat"]), None);
    assert_eq!(rest(&["cayenchat", "--autostart"]), None);
    // Only the first argument is the subcommand.
    assert_eq!(rest(&["cayenchat", "--autostart", "translate"]), None);

    // Whichever way it was called, the same input gives the same output.
    let socket = socket(Ok("Hello".into()), true);
    for list in [rest(&["cayenslate"]), rest(&["cayenchat", "translate"])] {
        let (status, out, _) = invoke_with(&list.unwrap(), &socket, "こんにちは".as_bytes());
        assert_eq!((status, out.as_str()), (0, "Hello\n"));
    }
}

fn invoke_with(list: &[OsString], socket: &Socket, stdin: &[u8]) -> (i32, String, String) {
    let strings: Vec<&str> = list.iter().map(|arg| arg.to_str().unwrap()).collect();
    invoke(&strings, socket, stdin)
}

#[test]
fn a_panel_without_the_app_says_why_and_fails() {
    let socket = socket(Ok("x".into()), false);
    let (status, out, err) = invoke(&["--panel"], &socket, b"text");
    assert_eq!((status, out.as_str()), (EXIT_FAILURE, ""));
    assert!(err.contains("not running"), "{err}");
    // A translation does not go to the app.
    let (status, out, _) = invoke(&[], &socket, b"text");
    assert_eq!((status, out.as_str()), (0, "x\n"));
}

/// Settings with the translation on and the local model.
fn switched_on() -> Settings {
    let mut settings = Settings::default();
    settings.experimental.translation = true;
    settings
}

fn request(text: &str) -> Request {
    Request {
        text: text.into(),
        source: Some(Language::Japanese),
        target: Some(Language::English),
        model: None,
    }
}

#[test]
fn a_translation_is_refused_as_the_settings_say() {
    let refused = |settings: &Settings, words: &str| {
        let error = translate_by(settings, request("x")).unwrap_err();
        assert!(error.contains(words), "{error}");
    };
    // The switch is off by default, and nothing is asked then.
    refused(&Settings::default(), "switched off");
    let mut server = switched_on();
    server.experimental.translation_backend = TranslationBackend::External;
    refused(&server, "not set up");
    translate_daemon::set_available(false);
    refused(&switched_on(), "no translation engine");
}

#[test]
fn a_translation_is_asked_of_the_daemon() {
    // The model and the device the daemon sees, to check what was asked.
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    let daemon = crate::support::daemon(move |request, _| {
        seen.lock().unwrap().push(request.model);
        Ok(format!("<{}>", request.text))
    });
    // What CayenChat's own settings say about the engine is not used (D131).
    let mut settings = switched_on();
    settings.experimental.translation_model = TranslationModel::Plamo31b;
    settings.experimental.translation_device = TranslationDevice::Gpu;
    let (client, _) = translate_daemon::daemon().unwrap();
    client
        .change_settings(Update {
            model: Some(ModelId::Plamo8b),
            device: Some(DeviceChoice::Cpu),
        })
        .unwrap();
    // The daemon's model is used, and it is the daemon that checks it.
    assert_eq!(translate_by(&settings, request("x")), Ok("<x>".into()));
    assert_eq!(*asked.lock().unwrap(), [Some(ModelId::Plamo8b)]);
    // A model the command names is used as named, and must be downloaded.
    let named = Request {
        model: Some(ModelId::Plamo2b),
        ..request("x")
    };
    let error = translate_by(&settings, named.clone()).unwrap_err();
    assert!(error.contains("not downloaded"), "{error}");
    daemon.install(ModelId::Plamo2b);
    assert_eq!(translate_by(&settings, named), Ok("<x>".into()));
    assert_eq!(asked.lock().unwrap()[1], Some(ModelId::Plamo2b));
}

#[test]
fn a_refusal_is_reported_not_swallowed() {
    for (reason, words) in [
        (Reason::Disabled, "switched off"),
        (Reason::NoModel, "model"),
        (Reason::Busy, "waiting"),
        (Reason::RateLimited, "try again"),
    ] {
        let socket = socket(Err(reason), true);
        let (status, out, err) = invoke(&[], &socket, b"text");
        assert_eq!((status, out.as_str()), (EXIT_FAILURE, ""), "{reason:?}");
        assert!(err.contains(words), "{reason:?}: {err}");
    }
}

#[test]
fn bad_input_is_refused_before_the_app_is_asked() {
    let socket = socket(Ok("x".into()), true);
    for stdin in [&b""[..], b"  \n", &[0xff, 0xfe][..]] {
        let (status, out, err) = invoke(&[], &socket, stdin);
        assert_eq!((status, out.as_str()), (EXIT_FAILURE, ""));
        assert!(!err.is_empty());
    }
    let long = vec![b'a'; MAX_INPUT_BYTES + 1];
    let (status, _, err) = invoke(&[], &socket, &long);
    assert_eq!(status, EXIT_FAILURE);
    assert!(err.contains("longer than"), "{err}");
    // Exactly the limit is fine.
    let (status, ..) = invoke(&[], &socket, &long[..MAX_INPUT_BYTES]);
    assert_eq!(status, 0);
    let (status, _, err) = invoke(&["--from", "en", "--to", "en"], &socket, b"a");
    assert_eq!(status, EXIT_USAGE, "{err}");
    for list in [&["--to"][..], &["--to", "xx"], &["--nope"], &["extra"]] {
        let (status, out, err) = invoke(list, &socket, b"a");
        assert_eq!((status, out.as_str()), (EXIT_USAGE, ""), "{list:?}");
        assert!(err.contains("Usage"), "{list:?}: {err}");
    }
    assert_eq!(socket.fake.seen.lock().unwrap().len(), 1);
}

#[test]
fn help_goes_to_stdout() {
    let socket = socket(Ok("x".into()), false);
    let (status, out, err) = invoke(&["--help"], &socket, b"");
    assert_eq!((status, err.as_str()), (0, ""));
    assert!(out.starts_with("Usage: cayenslate"));
}

#[test]
fn the_answer_is_cleaned_for_the_terminal() {
    let socket = socket(Ok("a\u{1b}[31mred\u{202e}x\nb".into()), true);
    let (status, out, _) = invoke(&[], &socket, b"text");
    assert_eq!((status, out.as_str()), (0, "a[31mred\u{200b}x\nb\n"));
}
