// SPDX-License-Identifier: MPL-2.0
//! The daemon's own settings (D131): the default model and the device. They
//! live in one file beside the models, which only daemons write. A daemon
//! reads the file when it needs a value and changes it under a lock of the
//! directory, so that a change of one item never carries the other items of
//! a client's older view along, even when two daemons (another endpoint, the
//! same models) share the file.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use cayenchat_storage::CredentialBackendKind;
use serde_json::{Value, json};

use crate::{Device, ModelId};

/// The file in the model directory. The protocol version is in its name: a
/// daemon of another version keeps its own settings.
pub(super) const FILE: &str = "translation-service-v2.json";

/// Longest file read; a larger one is not the daemon's.
const MAX_BYTES: u64 = 8192;

/// Longest server address and model name taken (bytes), so that the file
/// stays below [`MAX_BYTES`] whatever they hold.
pub(super) const MAX_URL_BYTES: usize = 512;
pub(super) const MAX_MODEL_BYTES: usize = 256;

/// The lock file beside it: writers hold it from reading to replacing.
const LOCK: &str = "translation-service-v2.lock";

/// What the user chose for the device (D118, D122). The CPU is the default;
/// `Auto` and `Gpu` both ask the GPU, and differ in what the client says when
/// it fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceChoice {
    #[default]
    Cpu,
    Auto,
    Gpu,
}

impl DeviceChoice {
    pub const fn code(self) -> &'static str {
        match self {
            DeviceChoice::Cpu => "cpu",
            DeviceChoice::Auto => "auto",
            DeviceChoice::Gpu => "gpu",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        [DeviceChoice::Cpu, DeviceChoice::Auto, DeviceChoice::Gpu]
            .into_iter()
            .find(|choice| choice.code() == code)
    }

    /// The device a translation is asked to run on.
    pub const fn device(self) -> Device {
        match self {
            DeviceChoice::Cpu => Device::Cpu,
            DeviceChoice::Auto | DeviceChoice::Gpu => Device::Gpu,
        }
    }
}

/// The settings as the daemon holds them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub model: ModelId,
    pub device: DeviceChoice,
}

/// A change of some of the settings: what is `None` is left as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Update {
    pub model: Option<ModelId>,
    pub device: Option<DeviceChoice>,
}

/// The external server (D131): where it is and which model it is asked for.
/// Saving them sends nothing; each product allows a destination of its own
/// before a request goes there. The API key is not here, it is in the
/// credential store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerSettings {
    /// The address as typed (trimmed); empty when none is set.
    pub url: String,
    pub model: String,
    /// The credential store the saved key is in; `None` without a key, when
    /// no store is opened. The daemon's own note.
    pub(super) key_store: Option<CredentialBackendKind>,
    /// The store the user chose, kept while there is no key; `None` before
    /// any choice. See [`ServerSettings::store`].
    pub(super) chosen_store: Option<CredentialBackendKind>,
    /// A store that may still hold a copy of a key that was moved out of it.
    pub(super) left_store: Option<CredentialBackendKind>,
    /// Counts the keys saved, moved and deleted, so that a client can name
    /// the one it was shown when it saves, deletes or moves one. It says
    /// nothing about the key itself.
    pub key_revision: u64,
}

impl ServerSettings {
    /// Where a key is kept: with the saved one, else where the user chose,
    /// else the operating system's store, never the plain file unasked.
    pub(super) fn store(&self) -> CredentialBackendKind {
        self.key_store.or(self.chosen_store).unwrap_or_default()
    }
}

/// The address and model of an apply, trimmed; `None` unless both are there
/// and can be taken (see [`usable_url`], [`usable_model`]). An incomplete
/// server would stop the other product's working one.
pub(super) fn checked_server(url: &str, model: &str) -> Option<(String, String)> {
    let (url, model) = (url.trim(), model.trim());
    let complete = !url.is_empty() && !model.is_empty();
    (complete && usable_url(url) && usable_model(model)).then(|| (url.to_owned(), model.to_owned()))
}

/// An address the service keeps: none, or one the external backend accepts
/// (D116, D117), of a length that keeps the file small.
fn usable_url(url: &str) -> bool {
    url.is_empty()
        || (url.len() <= MAX_URL_BYTES
            && !url.chars().any(char::is_control)
            && crate::openai::destination(url).is_ok())
}

/// A model name the service keeps: one line of a bounded length.
fn usable_model(model: &str) -> bool {
    model.len() <= MAX_MODEL_BYTES && !model.chars().any(char::is_control)
}

impl ServerSettings {
    /// The text of the answer to `server`, with the key's `status`: one
    /// `name=value` per line. The values hold no line break (checked on the
    /// way in).
    pub(super) fn to_text(&self, key: KeyStatus) -> String {
        format!(
            "url={}\nmodel={}\nkey={}\nrevision={}\n",
            self.url,
            self.model,
            key.code(),
            self.key_revision
        )
    }
}

/// Whether an API key is saved, as far as a client may learn it: never the
/// key itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyStatus {
    /// None is saved.
    #[default]
    None,
    /// One is saved for the address in the settings.
    ForCurrentUrl,
    /// One is saved, for another address: it is not sent to this one.
    ForOtherUrl,
    /// The credential store could not be read; saved state is unknown.
    Unavailable,
}

impl KeyStatus {
    pub(super) const fn code(self) -> &'static str {
        match self {
            KeyStatus::None => "none",
            KeyStatus::ForCurrentUrl => "saved",
            KeyStatus::ForOtherUrl => "other-url",
            KeyStatus::Unavailable => "unavailable",
        }
    }

    pub(super) fn from_code(code: &str) -> Option<Self> {
        [
            Self::None,
            Self::ForCurrentUrl,
            Self::ForOtherUrl,
            Self::Unavailable,
        ]
        .into_iter()
        .find(|status| status.code() == code)
    }
}

/// What `server-store` answers, and `server` without the two stores.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerState {
    /// The address and model the service holds.
    pub server: ServerSettings,
    pub key: KeyStatus,
    /// Where the service keeps the key; `None` from a daemon of an earlier
    /// version, which does not say.
    pub store: Option<CredentialBackendKind>,
    /// A store that may still hold a copy of a key moved out of it.
    pub left: Option<CredentialBackendKind>,
}

impl ServerState {
    /// The answer to `server-store`: the one to `server`, which clients of an
    /// earlier version read and take no other line in, and the stores.
    pub(super) fn to_text_with_stores(&self) -> String {
        format!(
            "{}store={}\nleft={}\n",
            self.server.to_text(self.key),
            super::store_code(self.server.store()),
            self.left.map_or("-", super::store_code),
        )
    }

    pub(super) fn from_text(text: &str) -> Option<Self> {
        let (mut url, mut model, mut key, mut revision) = (None, None, None, None);
        let (mut store, mut left) = (None, None);
        for line in text.lines() {
            match line.split_once('=')? {
                ("url", value) => url = Some(value.to_owned()),
                ("model", value) => model = Some(value.to_owned()),
                ("key", value) => key = Some(KeyStatus::from_code(value)?),
                ("revision", value) => revision = Some(value.parse().ok()?),
                ("store", value) => store = Some(super::store_from_code(value)?),
                ("left", "-") => {}
                ("left", value) => left = Some(super::store_from_code(value)?),
                _ => return None,
            }
        }
        Some(Self {
            server: ServerSettings {
                url: url?,
                model: model?,
                key_revision: revision?,
                ..ServerSettings::default()
            },
            key: key?,
            store,
            left,
        })
    }
}

impl Settings {
    /// These settings with `update` applied.
    pub fn with(self, update: Update) -> Self {
        Self {
            model: update.model.unwrap_or(self.model),
            device: update.device.unwrap_or(self.device),
        }
    }

    /// The text of the answer to `settings`: one `name=value` per line.
    pub(super) fn to_text(self) -> String {
        format!(
            "model={}\ndevice={}\n",
            self.model.code(),
            self.device.code()
        )
    }

    pub(super) fn from_text(text: &str) -> Option<Self> {
        let (mut model, mut device) = (None, None);
        for line in text.lines() {
            match line.split_once('=')? {
                ("model", value) => model = Some(ModelId::from_code(value)?),
                ("device", value) => device = Some(DeviceChoice::from_code(value)?),
                _ => return None,
            }
        }
        Some(Self {
            model: model?,
            device: device?,
        })
    }
}

/// The settings file of a daemon.
pub(super) struct Store {
    path: PathBuf,
    lock: PathBuf,
}

impl Store {
    pub(super) fn in_directory(models: &Path) -> Self {
        Self {
            path: models.join(FILE),
            lock: models.join(LOCK),
        }
    }

    /// What the file says. A missing, unreadable or odd file is the defaults,
    /// item by item: a value that is not one of the known ones is ignored.
    pub(super) fn load(&self) -> Settings {
        self.load_all().0
    }

    /// The external server the file says: empty where it says none. An
    /// address that is not usable counts as none.
    pub(super) fn load_server(&self) -> ServerSettings {
        self.load_all().1
    }

    fn load_all(&self) -> (Settings, ServerSettings) {
        let mut settings = Settings::default();
        let mut server = ServerSettings::default();
        let Ok(file) = fs::File::open(&self.path) else {
            return (settings, server);
        };
        let mut bytes = Vec::new();
        if file.take(MAX_BYTES + 1).read_to_end(&mut bytes).is_err()
            || bytes.len() as u64 > MAX_BYTES
        {
            return (settings, server);
        }
        let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) else {
            return (settings, server);
        };
        if let Some(model) = map
            .get("model")
            .and_then(Value::as_str)
            .and_then(ModelId::from_code)
        {
            settings.model = model;
        }
        if let Some(device) = map
            .get("device")
            .and_then(Value::as_str)
            .and_then(DeviceChoice::from_code)
        {
            settings.device = device;
        }
        // Each item on its own: a model that is not usable leaves the address.
        let text = |name: &str| map.get(name).and_then(Value::as_str).map(str::trim);
        if let Some(url) = text("server_url").filter(|url| usable_url(url)) {
            server.url = url.to_owned();
        }
        if let Some(model) = text("server_model").filter(|model| usable_model(model)) {
            server.model = model.to_owned();
        }
        let store = |name: &str| text(name).and_then(super::store_from_code);
        server.key_store = store("server_key_store");
        server.chosen_store = store("server_store");
        // Where the key is in use now is no leftover.
        server.left_store = store("server_key_left").filter(|left| Some(*left) != server.key_store);
        server.key_revision = map
            .get("server_key_revision")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        (settings, server)
    }

    /// Applies `update` to what the file says now and saves the result when
    /// it differs, under the lock that every daemon of this directory takes.
    /// The file is left as it was when it cannot be saved.
    pub(super) fn update(&self, update: Update) -> io::Result<Settings> {
        if update == Update::default() {
            return Ok(self.load());
        }
        self.modify(|settings, server| (settings.with(update), server))
            .map(|(settings, _)| settings)
    }

    /// Makes `url` and `model` (see [`checked_server`]) the server's, in one
    /// write with the store a key was just saved in, which counts that key;
    /// `None` leaves the note of an earlier key as it is.
    pub(super) fn set_server(
        &self,
        url: String,
        model: String,
        key_store: Option<CredentialBackendKind>,
    ) -> io::Result<()> {
        self.modify(|settings, server| {
            let key_revision = server
                .key_revision
                .wrapping_add(u64::from(key_store.is_some()));
            let server = ServerSettings {
                url,
                model,
                key_store: key_store.or(server.key_store),
                chosen_store: key_store.or(server.chosen_store),
                key_revision,
                ..server
            };
            (settings, server)
        })
        .map(drop)
    }

    /// Notes that there is no saved key any more; its store stays chosen.
    pub(super) fn forget_key_store(&self) -> io::Result<()> {
        self.modify(|settings, mut server| {
            server.chosen_store = Some(server.store());
            server.key_store = None;
            // An apply from a screen that still shows the key is out of date.
            server.key_revision = server.key_revision.wrapping_add(1);
            (settings, server)
        })
        .map(drop)
    }

    /// Makes `store` the chosen one, holding the key when `has_key`, and
    /// notes `left` as a store that may still have a copy of it.
    pub(super) fn move_store(
        &self,
        store: CredentialBackendKind,
        has_key: bool,
        left: Option<CredentialBackendKind>,
    ) -> io::Result<()> {
        self.modify(|settings, mut server| {
            server.chosen_store = Some(store);
            server.key_store = has_key.then_some(store);
            server.left_store = left.or(server.left_store);
            server.key_revision = server.key_revision.wrapping_add(1);
            (settings, server)
        })
        .map(drop)
    }

    /// Notes that the leftover copy is gone.
    pub(super) fn forget_left_store(&self) -> io::Result<()> {
        self.modify(|settings, mut server| {
            server.left_store = None;
            (settings, server)
        })
        .map(drop)
    }

    /// Changes what the file says now by `change` and saves the result when
    /// it differs, under the lock; what `change` leaves alone is what the
    /// file has now, whatever the caller saw before.
    fn modify(
        &self,
        change: impl FnOnce(Settings, ServerSettings) -> (Settings, ServerSettings),
    ) -> io::Result<(Settings, ServerSettings)> {
        if let Some(directory) = self.path.parent() {
            fs::create_dir_all(directory)?;
        }
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.lock)?;
        // Given back when `lock` is closed, also if the process ends.
        lock.lock()?;
        let before = self.load_all();
        let after = change(before.0, before.1.clone());
        if after != before {
            self.save(&after.0, &after.1)?;
        }
        Ok(after)
    }

    /// Writes the settings whole, through a file of its own that replaces the
    /// old one, so that a crash leaves one or the other. The caller holds the
    /// lock, so the name can be fixed.
    fn save(&self, settings: &Settings, server: &ServerSettings) -> io::Result<()> {
        let text = json!({
            "model": settings.model.code(),
            "device": settings.device.code(),
            "server_url": server.url,
            "server_model": server.model,
            "server_key_store": server.key_store.map(super::store_code),
            "server_store": server.chosen_store.map(super::store_code),
            "server_key_left": server.left_store.map(super::store_code),
            "server_key_revision": server.key_revision,
        })
        .to_string();
        let partial = self.path.with_extension("json.part");
        fs::write(&partial, text)?;
        fs::rename(&partial, &self.path).inspect_err(|_| {
            let _ = fs::remove_file(&partial);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_of_settings_is_read_back() {
        let settings = Settings {
            model: ModelId::Plamo8b,
            device: DeviceChoice::Gpu,
        };
        assert_eq!(Settings::from_text(&settings.to_text()), Some(settings));
        assert_eq!(Settings::from_text("model=8b\n"), None);
        assert_eq!(Settings::from_text("model=9b\ndevice=cpu\n"), None);
    }

    #[test]
    fn an_update_changes_only_what_it_names() {
        let before = Settings::default();
        let after = before.with(Update {
            device: Some(DeviceChoice::Gpu),
            ..Update::default()
        });
        assert_eq!(after.model, before.model);
        assert_eq!(after.device, DeviceChoice::Gpu);
    }

    #[test]
    fn a_file_that_is_not_ours_is_the_defaults_item_by_item() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::in_directory(directory.path());
        assert_eq!(store.load(), Settings::default());
        fs::write(&store.path, r#"{"model":"2b","device":"warp"}"#).unwrap();
        assert_eq!(
            store.load(),
            Settings {
                model: ModelId::Plamo2b,
                ..Settings::default()
            }
        );
        fs::write(&store.path, vec![b' '; 5000]).unwrap();
        assert_eq!(store.load(), Settings::default());
        fs::write(&store.path, "[1]").unwrap();
        assert_eq!(store.load(), Settings::default());
    }

    #[test]
    fn saved_settings_are_loaded_and_leave_no_partial_file() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::in_directory(&directory.path().join("new"));
        let settings = Settings {
            model: ModelId::Plamo31b,
            device: DeviceChoice::Gpu,
        };
        store
            .update(Update {
                model: Some(settings.model),
                device: Some(settings.device),
            })
            .unwrap();
        assert_eq!(store.load(), settings);
        // The settings and the lock, no partial file.
        assert_eq!(
            fs::read_dir(directory.path().join("new")).unwrap().count(),
            2
        );
    }
}
