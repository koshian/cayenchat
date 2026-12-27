// SPDX-License-Identifier: MPL-2.0
use super::*;

const DEFAULTS: Defaults = Defaults {
    from: Language::Japanese,
    to: Language::English,
};
const HELP: &str = "Alternate host translation help.\n";

#[test]
fn translates_bounded_utf8_input_and_writes_one_line() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = run(
        &[],
        || DEFAULTS,
        |request| {
            assert_eq!(request.text, "こんにちは");
            assert_eq!(request.source, Some(Language::Japanese));
            assert_eq!(request.target, Some(Language::English));
            Ok("Hello".into())
        },
        Host {
            name: "althost",
            help: HELP,
            panel_migration: None,
            open_panel: |_| Err("Alternate host panel is unavailable".into()),
        },
        &mut &"こんにちは\r\n".as_bytes()[..],
        &mut out,
        &mut err,
    );

    assert_eq!(status, 0);
    assert_eq!(out, b"Hello\n");
    assert!(err.is_empty());
}

#[test]
fn same_language_is_a_usage_error_without_translation() {
    let mut called = false;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status = run(
        &["--from".into(), "en".into(), "--to".into(), "en".into()],
        || DEFAULTS,
        |_| {
            called = true;
            Ok(String::new())
        },
        Host {
            name: "althost",
            help: HELP,
            panel_migration: None,
            open_panel: |_| Err("Alternate host panel is unavailable".into()),
        },
        &mut &b"text"[..],
        &mut out,
        &mut err,
    );

    assert_eq!(status, EXIT_USAGE);
    assert!(!called);
    assert!(out.is_empty());
    assert!(String::from_utf8(err).unwrap().contains("same language"));
}

#[test]
fn an_argument_line_break_stays_inside_one_diagnostic_line() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status = run(
        &["--to".into(), "xx\n別の診断行".into()],
        || DEFAULTS,
        |_| Ok(String::new()),
        Host {
            name: "althost",
            help: HELP,
            panel_migration: None,
            open_panel: |_| Ok(()),
        },
        &mut &b"text"[..],
        &mut out,
        &mut err,
    );
    let err = String::from_utf8(err).unwrap();

    assert_eq!((status, out.as_slice()), (EXIT_USAGE, &b""[..]));
    assert!(
        err.lines()
            .next()
            .is_some_and(|line| line.contains("unknown language \"xx 別の診断行\"")),
        "{err}"
    );
    assert!(err.contains(&format!("\n\n{HELP}")));
    assert!(!err.lines().any(|line| line == "別の診断行"));
}

#[test]
fn terminal_output_is_sanitized() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = run(
        &[],
        || DEFAULTS,
        |_| Ok("\u{1b}[31mred\u{202e}x".into()),
        Host {
            name: "althost",
            help: HELP,
            panel_migration: None,
            open_panel: |_| Err("Alternate host panel is unavailable".into()),
        },
        &mut &b"text"[..],
        &mut out,
        &mut err,
    );

    assert_eq!(status, 0);
    assert_eq!(String::from_utf8(out).unwrap(), "[31mred\u{200b}x\n");
    assert!(err.is_empty());
}

#[test]
fn alternate_host_supplies_its_help_and_panel_error() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = run(
        &["--help".into()],
        || DEFAULTS,
        |_| unreachable!(),
        Host {
            name: "althost",
            help: HELP,
            panel_migration: None,
            open_panel: |_| unreachable!(),
        },
        &mut &b""[..],
        &mut out,
        &mut err,
    );
    assert_eq!(status, 0);
    assert_eq!(out, HELP.as_bytes());
    assert!(err.is_empty());

    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = run(
        &["--panel".into()],
        || DEFAULTS,
        |_| unreachable!(),
        Host {
            name: "althost",
            help: HELP,
            panel_migration: None,
            open_panel: |_| Err("AltHost panel socket is not available".into()),
        },
        &mut &b"text"[..],
        &mut out,
        &mut err,
    );
    assert_eq!(status, EXIT_FAILURE);
    assert!(out.is_empty());
    assert_eq!(
        String::from_utf8(err).unwrap(),
        "althost: AltHost panel socket is not available\n"
    );
}

#[test]
fn host_migration_replaces_panel_before_defaults_and_input_are_used() {
    struct NeverRead;
    impl std::io::Read for NeverRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("panel migration must not read standard input")
        }
    }

    for option in ["--panel", "-p"] {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = run(
            &[
                option.into(),
                "--from".into(),
                "en".into(),
                "--to".into(),
                "en".into(),
            ],
            || panic!("panel migration must not resolve language defaults"),
            |_| panic!("panel migration must not translate"),
            Host {
                name: "althost",
                help: HELP,
                panel_migration: Some("use the standalone panel"),
                open_panel: |_| panic!("a removed panel must not be opened"),
            },
            &mut NeverRead,
            &mut out,
            &mut err,
        );

        assert_eq!(status, EXIT_FAILURE);
        assert!(out.is_empty());
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "althost: use the standalone panel\n"
        );
    }
}
