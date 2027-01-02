// SPDX-License-Identifier: MPL-2.0
//! Where the loaded model runs, as the engine reports it (#2135).

use crate::{Device, ModelId};

/// The kind of a GPU backend that a model was loaded on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accelerator {
    Metal,
    Vulkan,
    Cuda,
    Rocm,
    Other,
}

impl Accelerator {
    const ALL: [Accelerator; 5] = [
        Self::Metal,
        Self::Vulkan,
        Self::Cuda,
        Self::Rocm,
        Self::Other,
    ];

    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::Metal => "metal",
            Self::Vulkan => "vulkan",
            Self::Cuda => "cuda",
            Self::Rocm => "rocm",
            Self::Other => "other",
        }
    }

    pub(crate) fn from_code(code: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|kind| kind.code() == code)
            .unwrap_or(Self::Other)
    }

    /// The kind of a ggml backend registry name.
    #[cfg_attr(not(feature = "llama"), allow(dead_code))]
    pub(crate) fn of_registry(name: &str) -> Self {
        match name {
            "Metal" | "MTL" => Self::Metal,
            "Vulkan" => Self::Vulkan,
            "CUDA" => Self::Cuda,
            "ROCm" | "HIP" => Self::Rocm,
            _ => Self::Other,
        }
    }
}

/// The GPUs a model was loaded on, with all of its layers offloaded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuUse {
    pub backends: Vec<Accelerator>,
    /// The drivers' names of the devices.
    pub names: Vec<String>,
    /// The model's layers; 0 when not known.
    pub layers: u32,
}

/// The model in memory and where it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Running {
    pub model: ModelId,
    pub device: Device,
    /// Whether it is on the CPU because the GPU failed.
    pub fell_back: bool,
    /// Only for a model on a GPU of this process.
    pub gpu: Option<GpuUse>,
}
