// SPDX-License-Identifier: MPL-2.0
//! Cayenslate's own settings file (#1586): `Cayenslate/settings.json` in the
//! user's configuration directory. CayenChat's settings are neither read nor
//! written here, and this file is not read by CayenChat.
//!
//! Secrets are not in it: the external server's API key is in the credential
//! store, and the file only says for which address one is saved.

use std::path::Path;

use cayenchat_model::display;
use cayenchat_storage::{
    CredentialBackendKind, TranslationBackend, TranslationDevice, TranslationTarget,
};
use cayenchat_translate::{Language, ModelId};
use serde::{Deserialize, Serialize};

/// The longest settings file read. The real one is a few hundred bytes.
const MAX_FILE_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    /// The model of the window and of the command (its code: `0.8b`, `2b`,
    /// `8b` or `31b`). An unknown code is read as the default.
    pub model: String,
    pub backend: TranslationBackend,
    pub device: TranslationDevice,
    /// The language of the text and the one it is translated into when the
    /// command is not told: Japanese into English, as CayenChat's
    /// "translate and send".
    pub source: TranslationTarget,
    pub target: TranslationTarget,
    pub server_url: String,
    pub server_model: String,
    /// What an earlier version noted of its own API key (the translation
    /// service holds the key now, D131). Kept, not read.
    pub server_key_saved: bool,
    pub server_key_url: String,
    /// Where the API key is kept.
    pub credential_backend: CredentialBackendKind,
    /// Whether the copy-twice helper runs while Cayenslate does (#1587;
    /// macOS and Windows). Off by default, as in CayenChat: copying twice
    /// opens the window with the text only when the user has asked for it.
    pub copy_helper: bool,
    /// The key that replaces the double copy, in the form GPUI reports a
    /// key (`ctrl-shift-t`); `None` is the double copy. A value the system
    /// cannot register is read as the double copy where the helper starts
    /// (`copy_helper::effective_key`).
    pub copy_helper_key: Option<String>,
    /// Whether the helper also watches while Cayenslate is not running, and
    /// from login (#1695). Means nothing while `copy_helper` is off.
    pub copy_helper_background: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            model: ModelId::default().code().to_owned(),
            backend: TranslationBackend::Local,
            device: TranslationDevice::Cpu,
            source: TranslationTarget::Japanese,
            target: TranslationTarget::English,
            server_url: String::new(),
            server_model: String::new(),
            server_key_saved: false,
            server_key_url: String::new(),
            credential_backend: CredentialBackendKind::default(),
            copy_helper: false,
            copy_helper_key: None,
            copy_helper_background: false,
        }
    }
}

fn language(target: TranslationTarget) -> Language {
    match target {
        TranslationTarget::Japanese => Language::Japanese,
        TranslationTarget::English => Language::English,
    }
}

impl Settings {
    /// The model, whatever the file said.
    pub fn model(&self) -> ModelId {
        ModelId::from_code(&self.model).unwrap_or_default()
    }

    pub fn set_model(&mut self, model: ModelId) {
        self.model = model.code().to_owned();
    }

    pub fn source_language(&self) -> Language {
        language(self.source)
    }

    pub fn target_language(&self) -> Language {
        language(self.target)
    }
}

/// The settings file's path.
pub fn path() -> Result<std::path::PathBuf, String> {
    cayenchat_storage::cayenslate_settings_path()
}

/// The saved settings; the defaults when there is no file. A file that cannot
/// be read is an error, so that it is not replaced by the defaults unseen.
pub fn load() -> Result<Settings, String> {
    load_from(&path()?)
}

pub fn load_from(path: &Path) -> Result<Settings, String> {
    use std::io::Read;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Settings::default());
        }
        Err(error) => return Err(format!("could not read Cayenslate's settings: {error}")),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read Cayenslate's settings: {error}"))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(format!(
            "Cayenslate's settings at {} are too large",
            path.display()
        ));
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        // serde's message can quote the file's text.
        let error = display::terminal_text(&error.to_string());
        format!(
            "Cayenslate's settings at {} are not valid: {error}",
            path.display()
        )
    })
}

pub fn save(settings: &Settings) -> Result<(), String> {
    save_to(&path()?, settings)
}

pub fn save_to(path: &Path, settings: &Settings) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(settings)
        .map_err(|error| format!("could not serialize Cayenslate's settings: {error}"))?;
    cayenchat_storage::write_private_file(path, &bytes)
}

#[cfg(test)]
mod tests;
