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

use serde_json::{Value, json};

use crate::{Device, ModelId};

/// The file in the model directory. The protocol version is in its name: a
/// daemon of another version keeps its own settings.
pub(super) const FILE: &str = "translation-service-v2.json";

/// Longest file read; a larger one is not the daemon's.
const MAX_BYTES: u64 = 4096;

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
        let mut settings = Settings::default();
        let Ok(file) = fs::File::open(&self.path) else {
            return settings;
        };
        let mut bytes = Vec::new();
        if file.take(MAX_BYTES + 1).read_to_end(&mut bytes).is_err()
            || bytes.len() as u64 > MAX_BYTES
        {
            return settings;
        }
        let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) else {
            return settings;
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
        settings
    }

    /// Applies `update` to what the file says now and saves the result when
    /// it differs, under the lock that every daemon of this directory takes.
    /// The file is left as it was when it cannot be saved.
    pub(super) fn update(&self, update: Update) -> io::Result<Settings> {
        if update == Update::default() {
            return Ok(self.load());
        }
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
        let before = self.load();
        let after = before.with(update);
        if after != before {
            self.save(after)?;
        }
        Ok(after)
    }

    /// Writes `settings` whole, through a file of its own that replaces the
    /// old one, so that a crash leaves one or the other. The caller holds the
    /// lock, so the name can be fixed.
    fn save(&self, settings: Settings) -> io::Result<()> {
        let text = json!({
            "model": settings.model.code(),
            "device": settings.device.code(),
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
