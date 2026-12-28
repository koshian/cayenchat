// SPDX-License-Identifier: MPL-2.0
//! Temporary diagnostic for #2016, run by CI on macOS only and removed after:
//! what saving the translation key in the Keychain says, under the user's
//! home and under another `HOME`. Only a dummy value is stored.

#![cfg(target_os = "macos")]

use cayenchat_storage::{CredentialBackendKind, CredentialStore, Secret, SecretKey};

#[test]
#[ignore = "touches the real Keychain"]
fn diag_translation_key_in_keychain() {
    let key = SecretKey::TranslationServiceKey;
    let store = CredentialStore::open(CredentialBackendKind::System);
    println!("HOME={:?}", std::env::var_os("HOME"));
    let set = store.set(&key, &Secret::new("dummy-2016"));
    println!("set: {:?}", set.map_err(|error| error.to_string()));
    let read = store.read_back(&key).map(|secret| secret.is_some());
    println!("read back: {:?}", read.map_err(|error| error.to_string()));
    let deleted = store.delete(&key);
    println!("delete: {:?}", deleted.map_err(|error| error.to_string()));
}
