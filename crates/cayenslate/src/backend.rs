// SPDX-License-Identifier: MPL-2.0
//! The translator the settings choose, for the command and the window alike:
//! the user's translation daemon (D125) with the model files of this user, or
//! the external server of the settings (D116, D117).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use cayenchat_storage::{
    CredentialStore, Secret, SecretKey, TranslationBackend, TranslationDevice, translation_key_for,
};
use cayenchat_translate::daemon::{Client, DeviceChoice};
use cayenchat_translate::openai::{self, OpenAiBackend};
use cayenchat_translate::{CancelToken, Device, Error, Translator};

use crate::settings::Settings;

/// The daemon's client and the directory of the models it reads.
pub type Daemon = (Arc<Client>, PathBuf);

/// The daemon's executable: beside this one, links resolved.
pub fn daemon_program() -> Option<&'static PathBuf> {
    static PROGRAM: OnceLock<Option<PathBuf>> = OnceLock::new();
    PROGRAM
        .get_or_init(|| {
            let executable = std::env::current_exe().ok()?;
            // Not on Windows, where it would make a `\\?\` path.
            #[cfg(unix)]
            let executable = executable.canonicalize().unwrap_or(executable);
            let program = executable
                .parent()?
                .join(format!("cayenslated{}", std::env::consts::EXE_SUFFIX));
            program.is_file().then_some(program)
        })
        .as_ref()
}

/// This user's daemon, the one CayenChat uses too: its destination and the
/// model directory are the same, so a model is downloaded and loaded once.
/// `None` without its executable or the directories it needs.
pub fn daemon() -> Option<Daemon> {
    static DAEMON: OnceLock<Option<Daemon>> = OnceLock::new();
    DAEMON
        .get_or_init(|| {
            let program = daemon_program()?;
            let endpoint = cayenchat_storage::translation_daemon_path()
                .inspect_err(|error| log::warn!("translation daemon: {error}"))
                .ok()?;
            let models = cayenchat_storage::translation_model_directory().ok()?;
            let client = Client::new(endpoint, program, &models);
            Some((Arc::new(client), models))
        })
        .clone()
}

/// The engine's device for a choice of the settings: both GPU choices ask for
/// a GPU, which the daemon replaces by the CPU when none can be used (D120).
pub fn engine_device(choice: TranslationDevice) -> Device {
    match choice {
        TranslationDevice::Cpu => Device::Cpu,
        TranslationDevice::Auto | TranslationDevice::Gpu => Device::Gpu,
    }
}

/// The device of the daemon's settings as the settings file names it.
pub fn device_setting(choice: DeviceChoice) -> TranslationDevice {
    match choice {
        DeviceChoice::Cpu => TranslationDevice::Cpu,
        DeviceChoice::Auto => TranslationDevice::Auto,
        DeviceChoice::Gpu => TranslationDevice::Gpu,
    }
}

/// The external server the settings name. The API key is not here: it is read
/// from the credential store when a translator is made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub url: String,
    pub model: String,
    usable: bool,
    /// The address the saved API key was saved for, if one is saved.
    key_url: Option<String>,
}

impl Server {
    /// The server of the settings, `None` while the local model translates.
    pub fn of(settings: &Settings) -> Option<Self> {
        (settings.backend == TranslationBackend::External).then(|| {
            let url = settings.server_url.trim().to_owned();
            let model = settings.server_model.trim().to_owned();
            let usable = !model.is_empty() && openai::check_server_url(&url).is_ok();
            Self {
                url,
                model,
                usable,
                key_url: settings.key_url(),
            }
        })
    }

    /// Whether it can be asked: an address the backend accepts and a model.
    pub fn is_set_up(&self) -> bool {
        self.usable
    }

    /// Whether the saved key goes to it: only to the address it was saved
    /// for, never to one the address was changed to afterwards.
    fn sends_key(&self) -> bool {
        self.key_url.as_deref() == Some(self.url.as_str())
    }
}

/// A translator for `server`. Without a key saved for its address nothing is
/// read from the store. With one, the key is read each time the worker
/// connects, off the caller's thread, and sent only if it was saved for this
/// address.
fn server_translator(
    server: &Server,
    read_key: impl Fn(&CancelToken) -> Result<Option<Secret>, Error> + Send + 'static,
) -> Translator {
    let sends_key = server.sends_key();
    let Server { url, model, .. } = server.clone();
    if !sends_key {
        return Translator::external(move |_| Ok(OpenAiBackend::new(&url, model.clone(), None)));
    }
    Translator::external(move |cancel| {
        let secret = read_key(cancel)?;
        let key = secret
            .as_ref()
            .and_then(|secret| translation_key_for(secret, &url))
            .map(str::to_owned);
        Ok(OpenAiBackend::new(&url, model.clone(), key))
    })
}

/// The translator of the backend the settings choose. A local translation
/// leaves the device, and the model a request does not name, to the daemon's
/// settings, which both products change (D131). Errors name why there is
/// none: a server that is not set up, or no daemon.
pub fn translator(settings: &Settings) -> Result<Translator, Error> {
    let translator = match Server::of(settings) {
        Some(server) => {
            if !server.is_set_up() {
                return Err(Error::Server);
            }
            let backend = settings.credential_backend;
            server_translator(&server, move |_| {
                CredentialStore::open(backend)
                    .get(&SecretKey::CayenslateServerKey)
                    .map_err(|_| Error::Server)
            })
        }
        None => {
            let (client, models) = daemon().ok_or(Error::Unavailable)?;
            return Ok(Translator::daemon_defaults(client, models));
        }
    };
    translator.set_device(engine_device(settings.device));
    Ok(translator)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_model_has_no_server() {
        assert_eq!(Server::of(&Settings::default()), None);
    }

    #[test]
    fn a_server_needs_an_accepted_address_and_a_model() {
        let mut settings = Settings {
            backend: TranslationBackend::External,
            ..Settings::default()
        };
        assert!(!Server::of(&settings).unwrap().is_set_up());
        settings.server_url = "http://127.0.0.1:8080".into();
        assert!(!Server::of(&settings).unwrap().is_set_up());
        settings.server_model = "plamo".into();
        assert!(Server::of(&settings).unwrap().is_set_up());
        // http to another computer is never accepted.
        settings.server_url = "http://example.com".into();
        assert!(!Server::of(&settings).unwrap().is_set_up());
    }

    #[test]
    fn a_key_goes_only_to_the_address_it_was_saved_for() {
        let mut settings = Settings {
            backend: TranslationBackend::External,
            server_url: "https://a.example/v1".into(),
            server_model: "m".into(),
            server_key_saved: true,
            server_key_url: "https://a.example/v1".into(),
            ..Settings::default()
        };
        assert!(Server::of(&settings).unwrap().sends_key());
        settings.server_url = "https://b.example/v1".into();
        assert!(!Server::of(&settings).unwrap().sends_key());
        settings.server_key_saved = false;
        settings.server_url = "https://a.example/v1".into();
        assert!(!Server::of(&settings).unwrap().sends_key());
    }

    #[test]
    fn a_server_that_is_not_set_up_makes_no_translator() {
        let settings = Settings {
            backend: TranslationBackend::External,
            ..Settings::default()
        };
        assert!(matches!(translator(&settings), Err(Error::Server)));
    }
}
