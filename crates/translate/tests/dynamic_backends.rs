// SPDX-License-Identifier: MPL-2.0
//! Loads the engine's backend modules the way an installation does (#1467).
//! The backend is process-wide, so one scenario runs per process:
//!
//! ```text
//! MODULES=$(ls -d target/debug/build/llama-cpp-sys-2-*/out/backends)
//! export CAYENCHAT_BACKEND_KEY=test-key   # the key of the build under test
//! for s in ok no-manifest bad-checksum no-cpu gpu-garbage; do
//!   CAYENCHAT_TEST_SCENARIO=$s CAYENCHAT_TEST_MODULES=$PWD/$MODULES \
//!   CAYENCHAT_TRANSLATE_DIR=<model directory> CAYENCHAT_TRANSLATE_MODEL=2b \
//!   RUSTFLAGS="--cfg cayenchat_dynamic_backends" cargo test -p cayenchat-translate --features llama --test dynamic_backends \
//!   -- --ignored --nocapture; done
//! ```
//!
//! `CAYENCHAT_TEST_MODULES` is a directory of the CPU modules a cargo build
//! made (`<OUT_DIR>/backends` of `llama-cpp-sys-2`). The test copies them to a
//! directory of its own, with a manifest or without, and points the engine
//! there. The model needs no network when it is installed already.

#![cfg(all(cayenchat_dynamic_backends, not(all(windows, target_arch = "aarch64"))))]

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use cayenchat_translate::model::ModelStore;
use cayenchat_translate::{CancelToken, Device, Error, Language, ModelId, Request, Translator};
use sha2::{Digest, Sha256};

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The key the crate was built with (`CAYENCHAT_BACKEND_KEY`, set at build
/// time like the packaging step does).
fn key() -> &'static str {
    let Some(key) = option_env!("CAYENCHAT_BACKEND_KEY") else {
        panic!("build with CAYENCHAT_BACKEND_KEY set");
    };
    key
}

fn install(source: &Path, target: &Path, scenario: &str) {
    let mut modules = Vec::new();
    for entry in std::fs::read_dir(source).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        if !name.ends_with(".so") && !name.ends_with(".dll") && !name.ends_with(".dylib") {
            continue;
        }
        if scenario == "no-cpu" && name.contains("-cpu") {
            continue;
        }
        let mut bytes = std::fs::read(&path).unwrap();
        let backend = if name.contains("-cpu") {
            "cpu"
        } else {
            "other"
        };
        let hash = sha(&bytes);
        if scenario == "bad-checksum" && name.contains("-cpu") {
            bytes.push(0);
        }
        std::fs::write(target.join(&name), &bytes).unwrap();
        modules.push(serde_json::json!({"backend": backend, "path": name, "sha256": hash}));
    }
    if scenario == "gpu-garbage" {
        // A module that matches its checksum but is no library: skipped.
        let garbage = b"not a library";
        std::fs::write(target.join("libggml-vulkan.so"), garbage).unwrap();
        modules.push(serde_json::json!(
            {"backend": "vulkan", "path": "libggml-vulkan.so", "sha256": sha(garbage)}));
    }
    if scenario != "no-manifest" {
        let manifest = serde_json::json!({"schema": 1, "key": key(), "modules": modules});
        std::fs::write(target.join("manifest.json"), manifest.to_string()).unwrap();
    }
}

#[test]
#[ignore = "needs modules, a model and CAYENCHAT_TEST_SCENARIO"]
fn engine_with_installed_modules() {
    let scenario = std::env::var("CAYENCHAT_TEST_SCENARIO").expect("CAYENCHAT_TEST_SCENARIO");
    let source = std::env::var("CAYENCHAT_TEST_MODULES").expect("CAYENCHAT_TEST_MODULES");
    let target = tempfile::tempdir().unwrap();
    install(Path::new(&source), target.path(), &scenario);
    cayenchat_translate::set_backend_directory(target.path().to_owned());

    let model = ModelId::from_code(&std::env::var("CAYENCHAT_TRANSLATE_MODEL").unwrap()).unwrap();
    let directory = std::env::var_os("CAYENCHAT_TRANSLATE_DIR").unwrap();
    let store = ModelStore::for_model(directory, model);
    let translator = Translator::new(store.directory());
    translator.set_device(Device::Gpu);
    let (tx, rx) = mpsc::channel();
    translator
        .submit(
            Request {
                text: "it's out, check the changelog".into(),
                source: None,
                target: Some(Language::Japanese),
                model: Some(model),
            },
            CancelToken::new(),
            move |result| {
                let _ = tx.send(result);
            },
        )
        .unwrap();
    let result = rx.recv_timeout(Duration::from_secs(300)).unwrap();
    println!(
        "{scenario}: {result:?}; runs on {:?}",
        translator.active_device()
    );
    match scenario.as_str() {
        "ok" | "gpu-garbage" => {
            assert!(result.is_ok());
            assert_eq!(translator.active_device().map(|d| d.1), Some(Device::Cpu));
        }
        // No module is loaded, and the engine says so (not, say, a missing model).
        _ => match result {
            Err(Error::Engine(message)) => {
                assert!(message.contains("no backend modules:"), "{message}")
            }
            other => panic!("{other:?}"),
        },
    }
}
