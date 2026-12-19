// SPDX-License-Identifier: MPL-2.0
use super::*;

#[test]
fn no_file_gives_the_defaults() {
    let directory = tempfile::tempdir().unwrap();
    let settings = load_from(&directory.path().join("settings.json")).unwrap();
    assert_eq!(settings, Settings::default());
    assert_eq!(settings.source_language(), Language::Japanese);
    assert_eq!(settings.target_language(), Language::English);
}

#[test]
fn settings_are_kept_and_unknown_fields_and_models_are_tolerated() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    let mut settings = Settings::default();
    settings.set_model(ModelId::Plamo8b);
    settings.backend = TranslationBackend::External;
    save_to(&path, &settings).unwrap();
    assert_eq!(load_from(&path).unwrap(), settings);

    std::fs::write(&path, r#"{"model":"nonsense","future":true}"#).unwrap();
    assert_eq!(load_from(&path).unwrap().model(), ModelId::default());
}

#[test]
fn the_copy_helper_is_off_with_the_double_copy_until_chosen() {
    let defaults = Settings::default();
    assert!(!defaults.copy_helper);
    assert_eq!(defaults.copy_helper_key, None);

    // A file from before the key was there reads as the double copy.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    std::fs::write(&path, r#"{"copy_helper":true}"#).unwrap();
    let loaded = load_from(&path).unwrap();
    assert!(loaded.copy_helper);
    assert_eq!(loaded.copy_helper_key, None);
    // An old switch never registers anything at login (#1695).
    assert!(!loaded.copy_helper_background);

    let mut settings = loaded;
    settings.copy_helper_key = Some("ctrl-shift-t".into());
    save_to(&path, &settings).unwrap();
    assert_eq!(load_from(&path).unwrap(), settings);
}

#[test]
fn a_broken_or_huge_file_is_an_error_not_the_defaults() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    std::fs::write(&path, "{").unwrap();
    assert!(load_from(&path).is_err());
    std::fs::write(&path, vec![b' '; MAX_FILE_BYTES as usize + 1]).unwrap();
    assert!(load_from(&path).unwrap_err().contains("too large"));
}

#[cfg(unix)]
#[test]
fn the_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    save_to(&path, &Settings::default()).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0);
}

/// CayenChat's settings file is never read or written by Cayenslate, and a
/// Cayenslate file is not touched by anything of CayenChat's (#1587): saving
/// and loading here leaves a neighbouring `settings.json` byte for byte.
#[test]
fn saving_leaves_a_cayenchat_settings_file_beside_it_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let chat = directory.path().join("settings.json");
    let chat_text = r#"{"translation":{"enabled":true},"future":1}"#;
    std::fs::write(&chat, chat_text).unwrap();
    let slate = directory.path().join("cayenslate-settings.json");
    let mut settings = Settings::default();
    settings.set_model(ModelId::Plamo8b);
    save_to(&slate, &settings).unwrap();
    assert_eq!(load_from(&slate).unwrap(), settings);
    assert_eq!(std::fs::read_to_string(&chat).unwrap(), chat_text);
    // A broken CayenChat file does not stop Cayenslate, nor the other way.
    std::fs::write(&chat, "{").unwrap();
    assert_eq!(load_from(&slate).unwrap(), settings);
}
