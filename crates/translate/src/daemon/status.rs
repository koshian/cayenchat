// SPDX-License-Identifier: MPL-2.0
//! What a running `cayenslated` says about itself (`status`, #2135): its
//! build, its settings and where the loaded model runs. Reading it starts no
//! daemon, loads no model and sends nothing outside this computer.
//!
//! The answer is `key=value` lines. The reader takes only the keys below, each
//! with a value it knows or a bounded, cleaned line, so that nothing else of a
//! daemon's answer can reach a bug report.

use cayenchat_model::display;

use super::{DeviceChoice, Settings};
use crate::{Accelerator, Device, GpuUse, ModelId, Running};

/// The longest GPU name kept, in characters, and the most names.
const NAME_LIMIT: usize = 100;
const MAX_GPUS: usize = 15;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub version: Option<String>,
    pub commit: Option<String>,
    /// The daemon's settings, which a request that names nothing gets.
    pub settings: Settings,
    /// The model in memory; `None` while none is loaded.
    pub running: Option<Running>,
}

/// What asking for the [`Status`] gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusReply {
    Answered(Box<Status>),
    /// No daemon runs.
    NotRunning,
    /// The daemon is of a version before this request.
    Unsupported,
    /// The daemon did not answer in time.
    NoResponse,
    /// It could not be asked or answered something else.
    Unavailable,
}

/// A version or commit: short, and nothing but what those are written with.
fn token(value: &str) -> Option<String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');
    (!value.is_empty() && value.len() <= 64 && value.chars().all(allowed)).then(|| value.to_owned())
}

pub(super) fn to_text(status: &Status) -> String {
    let mut lines = Vec::new();
    if let Some(version) = &status.version {
        lines.push(format!("version={version}"));
    }
    if let Some(commit) = &status.commit {
        lines.push(format!("commit={commit}"));
    }
    lines.push(format!("setting-model={}", status.settings.model.code()));
    lines.push(format!("setting-device={}", status.settings.device.code()));
    if let Some(running) = &status.running {
        lines.push(format!("model={}", running.model.code()));
        let device = match running.device {
            Device::Cpu => "cpu",
            Device::Gpu => "gpu",
        };
        lines.push(format!("device={device}"));
        if running.fell_back {
            lines.push("fallback=1".to_owned());
        }
        if let Some(gpu) = &running.gpu {
            for backend in &gpu.backends {
                lines.push(format!("backend={}", backend.code()));
            }
            for name in gpu.names.iter().take(MAX_GPUS) {
                let name = display::shown_line(name, Some(NAME_LIMIT));
                lines.push(format!("gpu={name}"));
            }
            lines.push(format!("layers={}", gpu.layers));
        }
    }
    lines.join("\n") + "\n"
}

pub(super) fn from_text(text: &str) -> Status {
    let mut status = Status::default();
    let mut model = None;
    let mut device = None;
    let mut fell_back = false;
    let mut gpu = GpuUse::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "version" => status.version = token(value),
            "commit" => status.commit = token(value),
            "setting-model" => {
                status.settings.model = ModelId::from_code(value).unwrap_or_default();
            }
            "setting-device" => {
                status.settings.device = DeviceChoice::from_code(value).unwrap_or_default();
            }
            "model" => model = ModelId::from_code(value),
            "device" => {
                device = match value {
                    "cpu" => Some(Device::Cpu),
                    "gpu" => Some(Device::Gpu),
                    _ => None,
                }
            }
            "fallback" => fell_back = value == "1",
            "backend" => {
                let backend = Accelerator::from_code(value);
                if !gpu.backends.contains(&backend) {
                    gpu.backends.push(backend);
                }
            }
            "gpu" if gpu.names.len() < MAX_GPUS => {
                gpu.names.push(display::shown_line(value, Some(NAME_LIMIT)));
            }
            "layers" => gpu.layers = value.parse().unwrap_or_default(),
            _ => {}
        }
    }
    status.running = model.zip(device).map(|(model, device)| Running {
        model,
        device,
        fell_back,
        gpu: (device == Device::Gpu && gpu != GpuUse::default()).then_some(gpu),
    });
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(device: Device, fell_back: bool, gpu: Option<GpuUse>) -> Status {
        Status {
            version: Some("1.3.0".into()),
            commit: Some("abc123def456".into()),
            settings: Settings {
                model: ModelId::Plamo2b,
                device: DeviceChoice::Gpu,
            },
            running: Some(Running {
                model: ModelId::Plamo2b,
                device,
                fell_back,
                gpu,
            }),
        }
    }

    #[test]
    fn a_status_reads_back_as_it_was_written() {
        let gpu = GpuUse {
            backends: vec![Accelerator::Cuda],
            names: vec!["NVIDIA GeForce RTX 3080".into()],
            layers: 32,
        };
        for status in [
            loaded(Device::Gpu, false, Some(gpu)),
            loaded(Device::Cpu, true, None),
            loaded(Device::Cpu, false, None),
            Status {
                running: None,
                commit: None,
                ..loaded(Device::Cpu, false, None)
            },
        ] {
            assert_eq!(from_text(&to_text(&status)), status);
        }
    }

    #[test]
    fn only_known_values_are_taken() {
        let status = from_text(
            "version=1.0\u{202E}\ncommit=/home/someone\napi-key=secret\n\
             url=http://example.com\nmodel=/tmp/x.gguf\ndevice=gpu\n\
             backend=/etc/passwd\n",
        );
        assert_eq!(status, Status::default());
        let text = format!(
            "model=2b\ndevice=gpu\nbackend=host.example\ngpu=A\u{202E}{}\n",
            "x".repeat(500)
        );
        let gpu = from_text(&text).running.unwrap().gpu.unwrap();
        assert_eq!(gpu.backends, [Accelerator::Other]);
        assert!(!gpu.names[0].contains('\u{202E}'));
        assert!(gpu.names[0].chars().count() <= NAME_LIMIT);
    }
}
