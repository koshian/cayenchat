// SPDX-License-Identifier: MPL-2.0
//! The llama.cpp engine (`llama` feature): loads the GGUF on the CPU and
//! generates the translation greedily, token by token.
//!
//! One context is made per request: chat lines are short, so its cost is
//! small next to the generation, and it spares a self-referential struct
//! (a context borrows its model).

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::OnceLock;

use llama_cpp_2::LogOptions;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;

use crate::prompt::{self, Segment, Special};
use crate::worker::Backend;
use crate::{CONTEXT_TOKENS, CancelToken, Error, MAX_OUTPUT_TOKENS, Request};

fn engine_error(error: impl std::fmt::Display) -> Error {
    Error::Engine(error.to_string())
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
}

/// Loads the model at `path`. Called on the worker thread.
pub(crate) fn load(path: &Path) -> Result<Box<dyn Backend>, Error> {
    let backend = backend()?;
    // CPU only: no devices at all, so no GPU is touched even where the build
    // has a GPU backend (Metal on Apple silicon).
    let params = LlamaModelParams::default()
        .with_devices(&[])
        .map_err(engine_error)?
        .with_n_gpu_layers(0);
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
    Ok(Box::new(Engine {
        model,
        backend,
        specials,
        threads,
    }))
}

impl Engine {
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
        let params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(CONTEXT_TOKENS))
            .with_n_batch(CONTEXT_TOKENS)
            .with_n_threads(self.threads)
            .with_n_threads_batch(self.threads);
        let mut context = self
            .model
            .new_context(self.backend, params)
            .map_err(engine_error)?;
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
