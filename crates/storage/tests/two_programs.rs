// SPDX-License-Identifier: MPL-2.0
//! CayenChat and Cayenslate are two programs over one credential file
//! (#1587). Each step here runs in a process of its own, as the two products
//! do, and the file must keep what the other one saved.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use cayenchat_storage::credentials::LocalFileBackend;
use cayenchat_storage::{CredentialStore, Secret, SecretKey};

const STEP: &str = "CAYENCHAT_TWO_PROGRAMS_STEP";
const FILE: &str = "CAYENCHAT_TWO_PROGRAMS_FILE";

fn store(path: &Path) -> CredentialStore {
    CredentialStore::with_backend(Arc::new(LocalFileBackend::new(path.to_owned())))
}

fn run(step: &str, path: &Path) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture"])
        .env(STEP, step)
        .env(FILE, path)
        .status()
        .unwrap();
    assert!(status.success(), "step {step} failed");
}

/// Not a test of its own: the entry point of the child processes.
#[test]
fn child() {
    let (Ok(step), Some(path)) = (std::env::var(STEP), std::env::var_os(FILE)) else {
        return;
    };
    let store = store(Path::new(&path));
    match step.as_str() {
        "slate-saves" => store
            .set(&SecretKey::CayenslateServerKey, &Secret::new("slate"))
            .unwrap(),
        "slate-deletes" => store.delete(&SecretKey::CayenslateServerKey).unwrap(),
        other => panic!("unknown step {other}"),
    }
}

#[test]
fn each_programs_secrets_survive_the_other_one_saving_and_deleting() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("credentials.json");
    let chat = store(&path);
    chat.set(&SecretKey::TranslationServerKey, &Secret::new("chat"))
        .unwrap();
    run("slate-saves", &path);
    chat.set(&SecretKey::sasl_password("ircnet"), &Secret::new("pass"))
        .unwrap();
    let read = |key: &SecretKey| {
        store(&path)
            .get(key)
            .unwrap()
            .map(|secret| secret.expose().to_owned())
    };
    assert_eq!(
        read(&SecretKey::CayenslateServerKey).as_deref(),
        Some("slate")
    );
    assert_eq!(
        read(&SecretKey::TranslationServerKey).as_deref(),
        Some("chat")
    );
    run("slate-deletes", &path);
    assert_eq!(read(&SecretKey::CayenslateServerKey), None);
    assert_eq!(
        read(&SecretKey::TranslationServerKey).as_deref(),
        Some("chat")
    );
    assert_eq!(
        read(&SecretKey::sasl_password("ircnet")).as_deref(),
        Some("pass")
    );
}
