// SPDX-License-Identifier: MPL-2.0
//! What a running `cayenslated` says about itself (`status`, #2135): its
//! build, its settings and where the loaded model runs. Reading it starts no
//! daemon, loads no model and sends nothing outside this computer.
//!
//! The answer is `key=value` lines. The reader takes only the keys below, each
//! with a value it knows or a bounded, cleaned line, so that nothing else of a
//! daemon's answer can reach a bug report. The daemon may be of another
//! version: what is missing or unknown stays unknown and is never read as a
//! default or as "nothing loaded".

use cayenchat_model::display;

use super::DeviceChoice;
use crate::{Accelerator, Device, GpuUse, ModelId, Running};

/// The longest GPU name kept, in characters, and the most names.
const NAME_LIMIT: usize = 100;
const MAX_GPUS: usize = 15;
/// `model=` when no model is in memory.
const NO_MODEL: &str = "-";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub version: Option<String>,
    pub commit: Option<String>,
    /// The daemon's settings, which a request that names nothing gets.
    pub setting_model: Option<ModelId>,
    pub setting_device: Option<DeviceChoice>,
    pub memory: Memory,
}

/// What the daemon holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Memory {
    /// The answer does not say.
    #[default]
    Unknown,
    /// No model is loaded.
    Empty,
    Loaded {
        model: Option<ModelId>,
        runs_on: Option<RunsOn>,
        /// Empty unless the model is on a GPU.
        gpu: GpuUse,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunsOn {
    Cpu,
    /// On the CPU because the GPU failed.
    CpuFallback,
    /// With all of its layers on the GPUs.
    Gpu,
}

impl RunsOn {
    const ALL: [RunsOn; 3] = [Self::Cpu, Self::CpuFallback, Self::Gpu];

    const fn code(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::CpuFallback => "cpu-fallback",
            Self::Gpu => "gpu",
        }
    }
}

impl From<Option<Running>> for Memory {
    fn from(running: Option<Running>) -> Self {
        let Some(running) = running else {
            return Self::Empty;
        };
        let runs_on = match running.device {
            Device::Gpu => RunsOn::Gpu,
            Device::Cpu if running.fell_back => RunsOn::CpuFallback,
            Device::Cpu => RunsOn::Cpu,
        };
        Self::Loaded {
            model: Some(running.model),
            runs_on: Some(runs_on),
            gpu: running.gpu.unwrap_or_default(),
        }
    }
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
    if let Some(model) = status.setting_model {
        lines.push(format!("setting-model={}", model.code()));
    }
    if let Some(device) = status.setting_device {
        lines.push(format!("setting-device={}", device.code()));
    }
    match &status.memory {
        Memory::Unknown => {}
        Memory::Empty => lines.push(format!("model={NO_MODEL}")),
        Memory::Loaded {
            model,
            runs_on,
            gpu,
        } => {
            // An unknown model still says that one is loaded.
            let model = model.map_or("", ModelId::code);
            lines.push(format!("model={model}"));
            if let Some(runs_on) = runs_on {
                lines.push(format!("device={}", runs_on.code()));
            }
            for backend in &gpu.backends {
                lines.push(format!("backend={}", backend.code()));
            }
            for name in gpu.names.iter().take(MAX_GPUS) {
                let name = display::shown_line(name, Some(NAME_LIMIT));
                lines.push(format!("gpu={name}"));
            }
        }
    }
    lines.join("\n") + "\n"
}

pub(super) fn from_text(text: &str) -> Status {
    let mut status = Status::default();
    let mut loaded = None;
    let mut runs_on = None;
    let mut gpu = GpuUse::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "version" => status.version = token(value),
            "commit" => status.commit = token(value),
            "setting-model" => status.setting_model = ModelId::from_code(value),
            "setting-device" => status.setting_device = DeviceChoice::from_code(value),
            "model" => loaded = Some(value),
            "device" => runs_on = RunsOn::ALL.into_iter().find(|on| on.code() == value),
            "backend" => {
                let backend = Accelerator::from_code(value);
                if !gpu.backends.contains(&backend) {
                    gpu.backends.push(backend);
                }
            }
            "gpu" if gpu.names.len() < MAX_GPUS => {
                let name = display::shown_line(value, Some(NAME_LIMIT));
                if !name.is_empty() {
                    gpu.names.push(name);
                }
            }
            _ => {}
        }
    }
    status.memory = match loaded {
        None => Memory::Unknown,
        Some(NO_MODEL) => Memory::Empty,
        Some(model) => Memory::Loaded {
            model: ModelId::from_code(model),
            runs_on,
            gpu: if runs_on == Some(RunsOn::Gpu) {
                gpu
            } else {
                GpuUse::default()
            },
        },
    };
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(runs_on: RunsOn, gpu: GpuUse) -> Status {
        Status {
            version: Some("1.3.0".into()),
            commit: Some("abc123def456".into()),
            setting_model: Some(ModelId::Plamo2b),
            setting_device: Some(DeviceChoice::Gpu),
            memory: Memory::Loaded {
                model: Some(ModelId::Plamo2b),
                runs_on: Some(runs_on),
                gpu,
            },
        }
    }

    #[test]
    fn a_status_reads_back_as_it_was_written() {
        let gpu = GpuUse {
            backends: vec![Accelerator::Cuda],
            names: vec!["NVIDIA GeForce RTX 3080".into()],
        };
        for status in [
            loaded(RunsOn::Gpu, gpu),
            loaded(RunsOn::CpuFallback, GpuUse::default()),
            loaded(RunsOn::Cpu, GpuUse::default()),
            Status {
                memory: Memory::Empty,
                commit: None,
                ..loaded(RunsOn::Cpu, GpuUse::default())
            },
        ] {
            assert_eq!(from_text(&to_text(&status)), status);
        }
    }

    #[test]
    fn only_known_values_are_taken() {
        let status = from_text(
            "version=1.0\u{202E}\ncommit=/home/someone\napi-key=secret\n\
             url=http://example.com\nsetting-model=/tmp/x.gguf\n\
             setting-device=tpu\ndevice=gpu\nbackend=/etc/passwd\n",
        );
        assert_eq!(status, Status::default());
        let text = format!(
            "model=2b\ndevice=gpu\nbackend=host.example\ngpu=A\u{202E}{}\n",
            "x".repeat(500)
        );
        let Memory::Loaded { gpu, .. } = from_text(&text).memory else {
            panic!("a model is loaded");
        };
        assert_eq!(gpu.backends, [Accelerator::Other]);
        assert!(!gpu.names[0].contains('\u{202E}'));
        assert!(gpu.names[0].chars().count() <= NAME_LIMIT);
    }

    /// A daemon of another version: an unknown or missing value is neither a
    /// default nor "nothing loaded", and the rest is still read.
    #[test]
    fn another_versions_values_stay_unknown() {
        let status = from_text(
            "version=1.4.0\nsetting-model=4b\nmodel=4b\ndevice=gpu\nbackend=vulkan\n\
             gpu=Test GPU\nlayers=33\n",
        );
        assert_eq!(status.version.as_deref(), Some("1.4.0"));
        assert_eq!(status.setting_model, None);
        assert_eq!(
            status.memory,
            Memory::Loaded {
                model: None,
                runs_on: Some(RunsOn::Gpu),
                gpu: GpuUse {
                    backends: vec![Accelerator::Vulkan],
                    names: vec!["Test GPU".into()],
                },
            }
        );
        assert_eq!(from_text("version=1.4.0\n").memory, Memory::Unknown);
        assert_eq!(
            from_text("model=2b\ndevice=npu\n").memory,
            Memory::Loaded {
                model: Some(ModelId::Plamo2b),
                runs_on: None,
                gpu: GpuUse::default(),
            }
        );
    }
}
