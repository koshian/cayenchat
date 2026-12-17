// SPDX-License-Identifier: MPL-2.0
use super::*;

const DEFAULTS: Defaults = Defaults {
    from: Language::Japanese,
    to: Language::English,
};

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
        &Err("unused".into()),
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
        &Err("unused".into()),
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
fn terminal_output_is_sanitized() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = run(
        &[],
        || DEFAULTS,
        |_| Ok("\u{1b}[31mred\u{202e}x".into()),
        &Err("unused".into()),
        &mut &b"text"[..],
        &mut out,
        &mut err,
    );

    assert_eq!(status, 0);
    assert_eq!(String::from_utf8(out).unwrap(), "[31mred\u{200b}x\n");
    assert!(err.is_empty());
}
