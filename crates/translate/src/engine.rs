// SPDX-License-Identifier: MPL-2.0
//! The llama.cpp engine (`llama` feature): loads the GGUF on the CPU or the
//! GPUs of this build and generates the translation greedily, token by token.
//!
//! One context is made per request: chat lines are short, so its cost is
//! small next to the generation, and it spares a self-referential struct
//! (a context borrows its model).

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::OnceLock;

use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;
use llama_cpp_2::{LlamaBackendDeviceType, LogOptions, list_llama_ggml_backend_devices};

use crate::prompt::{self, Segment, Special};
use crate::worker::Backend;
use crate::{CONTEXT_TOKENS, CancelToken, Device, Error, MAX_OUTPUT_TOKENS, Request};

fn engine_error(error: impl std::fmt::Display) -> Error {
    Error::Engine(error.to_string())
}

/// Registers the backend modules before llama.cpp is initialised (#1467). When
/// no backend is registered, `llama_backend_init` would load whatever modules
/// it finds in its embedded build path, the executable's directory and the
/// current directory; so this loads the files of the trusted directory that
/// match its manifest (`backends.rs`), one by one, and the engine does not
/// start unless a CPU module is among them. GPU modules that fail to match or
/// to load are skipped: the CPU runs the model.
#[cfg(not(all(windows, target_arch = "aarch64")))]
fn load_modules() -> Result<(), Error> {
    use crate::backends;

    // SAFETY: plain query of ggml's registry.
    if unsafe { llama_cpp_sys_2::ggml_backend_reg_count() } > 0 {
        return Ok(());
    }
    let unavailable = |why: String| Error::Engine(format!("no backend modules: {why}"));
    let directory = backends::directory().map_err(unavailable)?;
    let modules = backends::verify(&directory, &backends::expected_key()).map_err(unavailable)?;
    let mut cpu = false;
    for module in backends::select(&modules, module_score) {
        let Some(path) = c_path(&module.path) else {
            log::warn!("backend module {:?} has no usable path", module.path);
            continue;
        };
        // SAFETY: `path` is a NUL-terminated file whose SHA-256 matched.
        let registered = unsafe { llama_cpp_sys_2::ggml_backend_load(path.as_ptr()) };
        if !registered.is_null() {
            cpu |= module.backend == backends::CPU;
        } else {
            log::warn!("backend module {:?} could not be loaded", module.path);
        }
    }
    if cpu {
        Ok(())
    } else {
        Err(unavailable("no CPU module could be loaded".into()))
    }
}

/// With llama.cpp linked statically (Windows ARM64) the backends are built in.
#[cfg(all(windows, target_arch = "aarch64"))]
fn load_modules() -> Result<(), Error> {
    Ok(())
}

/// The module's `ggml_backend_score`: what llama.cpp asks of every CPU variant
/// to find the best one for this processor (0: it cannot run here).
#[cfg(not(all(windows, target_arch = "aarch64")))]
fn module_score(module: &crate::backends::Module) -> Option<i32> {
    // SAFETY: the module matched its checksum; the symbol has this signature.
    unsafe {
        let library = libloading::Library::new(&module.path).ok()?;
        let score: libloading::Symbol<unsafe extern "C" fn() -> std::os::raw::c_int> =
            library.get(b"ggml_backend_score\0").ok()?;
        Some(score())
    }
}

/// The path as ggml takes it: bytes on Unix, UTF-8 on Windows (a path that is
/// not valid UTF-8 has no spelling there). `None` when it holds a NUL.
#[cfg(not(all(windows, target_arch = "aarch64")))]
fn c_path(path: &Path) -> Option<std::ffi::CString> {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let bytes = path.to_str()?.as_bytes().to_vec();
    std::ffi::CString::new(bytes).ok()
}

/// llama.cpp's backend is process-wide: `LlamaBackend::init` fails while
/// another one lives, and a worker dropped by `Translator::drop` may still be
/// running when the next `Translator` starts. So the backend is initialised
/// once and kept for the life of the process (a static is never dropped);
/// each worker only owns its model, which is what the idle release frees.
fn backend() -> Result<&'static LlamaBackend, Error> {
    static BACKEND: OnceLock<Result<LlamaBackend, String>> = OnceLock::new();
    BACKEND
        .get_or_init(|| {
            load_modules().map_err(|error| error.to_string())?;
            // llama.cpp prints a lot to stderr; the app has its own diagnostics.
            llama_cpp_2::send_logs_to_tracing(LogOptions::default().with_logs_enabled(false));
            LlamaBackend::init().map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|message| Error::Engine(message.clone()))
}

struct Engine {
    model: LlamaModel,
    backend: &'static LlamaBackend,
    specials: [LlamaToken; Special::ALL.len()],
    threads: i32,
    gpu: bool,
}

/// The GPUs (discrete or integrated) of the backends this build has. Empty in
/// a build without a GPU backend or on a machine without a usable GPU.
fn gpus() -> Vec<usize> {
    list_llama_ggml_backend_devices()
        .into_iter()
        .filter(|device| {
            matches!(
                device.device_type,
                LlamaBackendDeviceType::Gpu | LlamaBackendDeviceType::IntegratedGpu
            )
        })
        .map(|device| device.index)
        .collect()
}

/// The pinned binding writes a NULL terminator after its 16-entry device
/// array, so at most 15 devices can be supplied.
fn gpu_devices_for_binding(mut devices: Vec<usize>) -> Vec<usize> {
    devices.truncate(15);
    devices
}

/// Loads the model at `path` on `device`. Called on the worker thread. On a
/// GPU, anything that keeps it from being used (no GPU in this build or
/// machine, the driver refuses, too little memory for the weights or the
/// context) is an `Error::Engine`, so the worker can fall back to the CPU.
pub(crate) fn load(path: &Path, device: Device) -> Result<Box<dyn Backend>, Error> {
    let backend = backend()?;
    let params = match device {
        // No devices at all, so no GPU is touched even where the build has a
        // GPU backend (Metal on Apple silicon).
        Device::Cpu => LlamaModelParams::default()
            .with_devices(&[])
            .map_err(engine_error)?
            .with_n_gpu_layers(0),
        // Every layer on the GPUs. Checked here: llama.cpp itself would load
        // on the CPU without a word when there is none.
        Device::Gpu => {
            let gpus = gpu_devices_for_binding(gpus());
            if gpus.is_empty() {
                return Err(Error::Engine("no GPU device".into()));
            }
            LlamaModelParams::default()
                .with_devices(&gpus)
                .map_err(engine_error)?
                .with_n_gpu_layers(u32::MAX)
        }
    };
    let model = LlamaModel::load_from_file(backend, path, &params).map_err(engine_error)?;
    let vocab = model.vocab();
    let mut specials = [LlamaToken(0); Special::ALL.len()];
    for special in Special::ALL {
        match vocab.tokenize(special.as_str().as_bytes(), false, true)[..] {
            [id] => specials[special as usize] = id,
            _ => return Err(Error::Engine(format!("no token {}", special.as_str()))),
        }
    }
    // Generation is bound by memory, prompt processing by cores: about half
    // the logical processors, at most eight.
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    let threads = (logical / 2).clamp(1, 8) as i32;
    let engine = Engine {
        model,
        backend,
        specials,
        threads,
        gpu: device == Device::Gpu,
    };
    Ok(Box::new(engine))
}

impl Engine {
    /// A fresh context for one request.
    fn context(&self) -> Result<LlamaContext<'_>, Error> {
        let params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(CONTEXT_TOKENS))
            .with_n_batch(CONTEXT_TOKENS)
            .with_n_threads(self.threads)
            .with_n_threads_batch(self.threads);
        self.model
            .new_context(self.backend, params)
            .map_err(|error| {
                if self.gpu {
                    Error::GpuContextInit(error.to_string())
                } else {
                    engine_error(error)
                }
            })
    }

    fn special(&self, special: Special) -> LlamaToken {
        self.specials[special as usize]
    }

    /// The prompt's tokens, BOS first. Control tokens map straight to their
    /// ids; the text is tokenized with special-token parsing off.
    fn tokenize(&self, request: &Request) -> Result<Vec<LlamaToken>, Error> {
        let vocab = self.model.vocab();
        let mut tokens = vec![self.special(Special::Bos)];
        for segment in prompt::segments(request)? {
            match segment {
                Segment::Special(special) => tokens.push(self.special(special)),
                Segment::Text(text) => {
                    vocab.tokenize_into(text.as_bytes(), &mut tokens, false, false)
                }
            }
        }
        Ok(tokens)
    }
}

impl Backend for Engine {
    fn translate(&mut self, request: &Request, cancel: &CancelToken) -> Result<String, Error> {
        let tokens = self.tokenize(request)?;
        let n_ctx = CONTEXT_TOKENS as usize;
        if tokens.len() >= n_ctx {
            return Err(Error::BadInput);
        }
        let mut context = self.context()?;
        let mut batch = LlamaBatch::new(n_ctx, 1);
        let last = tokens.len() - 1;
        for (position, &token) in tokens.iter().enumerate() {
            batch
                .add(token, position as i32, &[0], position == last)
                .map_err(engine_error)?;
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        context.decode(&mut batch).map_err(engine_error)?;

        // A translation is about as long as its source. Capping the output at
        // a multiple of the prompt stops a model that loops early.
        let limit = MAX_OUTPUT_TOKENS.min(tokens.len() * 4 + 64);
        let vocab = self.model.vocab();
        let tag = self.special(Special::Tag);
        let mut sampler = LlamaSampler::greedy();
        let mut output = Vec::new();
        let mut piece = Vec::new();
        for position in (tokens.len()..).take(limit) {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let token = sampler.sample(&context, batch.n_tokens() - 1);
            // The model ends a translation with an end-of-generation token or
            // the start of the next element.
            if token == tag || vocab.is_eog(token) {
                break;
            }
            piece.clear();
            vocab.token_to_piece_into(token, &mut piece, false, None);
            output.extend_from_slice(&piece);
            if position >= n_ctx {
                break;
            }
            batch.clear();
            batch
                .add(token, position as i32, &[0], true)
                .map_err(engine_error)?;
            context.decode(&mut batch).map_err(engine_error)?;
        }
        Ok(String::from_utf8_lossy(&output).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gpu_that_cannot_be_used_is_an_engine_error() {
        // The binding debug-asserts that the path exists before parsing it.
        // A real (empty) file makes this safe whether or not a GPU is present.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("invalid.gguf");
        std::fs::write(&path, []).unwrap();
        let result = load(&path, Device::Gpu);
        assert!(matches!(result, Err(Error::Engine(_))));
    }

    #[test]
    fn gpu_device_list_leaves_room_for_the_binding_terminator() {
        let devices = gpu_devices_for_binding((0..16).collect());
        assert_eq!(devices, (0..15).collect::<Vec<_>>());
    }
}
