// SPDX-License-Identifier: MPL-2.0
//! Local translation with PLaMo 3 Translate (#1162).
//!
//! Nothing here depends on GPUI or on IRC. The pieces:
//!
//! - [`Language`]: the languages a request names (Japanese and English first;
//!   adding one is a new variant and its code).
//! - [`prompt`]: the PFML3 prompt as segments, so the engine can map special
//!   tokens to ids and tokenize the user's text *without* special-token
//!   parsing (a `<|plamo:msg|>` inside a chat line cannot reshape the prompt).
//! - [`model`] and [`download`]: the one model file the app uses, where it is
//!   kept, and a resumable, SHA-256 checked download of it. The model is never
//!   bundled.
//! - [`Translator`]: a background worker that owns the model, loads it when it
//!   is first needed, releases it after a while without use, and runs one
//!   request at a time. A request names its source and target language and can
//!   be cancelled at any moment (the second pull request, "translate and
//!   send", uses both).
//!
//! The llama.cpp engine is behind the `llama` cargo feature. Without it every
//! request fails with [`Error::Unavailable`] and the rest still builds.

pub mod download;
pub mod model;
pub mod prompt;

mod worker;

#[cfg(feature = "llama")]
mod engine;

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub use worker::Translator;

/// Longest text one request may translate, in bytes. An IRC line is at most a
/// few hundred bytes; this leaves room for a decoded character reference or a
/// pasted paragraph and keeps the prompt far below the context window.
pub const MAX_INPUT_BYTES: usize = 2000;

/// Most tokens one request may generate.
pub const MAX_OUTPUT_TOKENS: usize = 768;

/// Context window in tokens (prompt and output). Short chat lines need a
/// fraction of it; a small window keeps the KV cache and the load time down.
pub const CONTEXT_TOKENS: u32 = 2048;

/// Requests waiting behind the running one. A further request is refused with
/// [`Error::Busy`] rather than queued without bound.
pub const MAX_QUEUED: usize = 8;

/// How long the model stays loaded after the last request.
pub const IDLE_UNLOAD: Duration = Duration::from_secs(300);

/// A language a request can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Japanese,
    English,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::Japanese, Language::English];

    /// The code the model's prompt uses.
    pub const fn code(self) -> &'static str {
        match self {
            Language::Japanese => "ja",
            Language::English => "en",
        }
    }
}

/// One translation request. `source` `None` lets the model detect the
/// language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub text: String,
    pub source: Option<Language>,
    pub target: Language,
}

/// What can go wrong with a request. The messages are for logs; the UI shows
/// its own translated text for each kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// This build has no engine (the `llama` feature is off).
    Unavailable,
    /// The model file is not downloaded.
    NoModel,
    /// Too many requests are waiting.
    Busy,
    /// The text is empty or longer than [`MAX_INPUT_BYTES`].
    BadInput,
    /// The request was cancelled.
    Cancelled,
    /// The model could not be loaded or the generation failed.
    Engine(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unavailable => f.write_str("this build has no translation engine"),
            Error::NoModel => f.write_str("the translation model is not downloaded"),
            Error::Busy => f.write_str("too many translations are waiting"),
            Error::BadInput => f.write_str("the text is empty or too long to translate"),
            Error::Cancelled => f.write_str("the translation was cancelled"),
            Error::Engine(message) => write!(f, "translation failed: {message}"),
        }
    }
}

impl std::error::Error for Error {}

/// Whether this build can translate at all.
pub const fn engine_available() -> bool {
    cfg!(feature = "llama")
}

/// Cancels one request, from any thread. Cloning shares the flag.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Whether both are the same token (or a clone of it).
    pub fn same(&self, other: &CancelToken) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[cfg(feature = "llama")]
fn engine_loader(path: &std::path::Path) -> Result<Box<dyn worker::Backend>, Error> {
    engine::load(path)
}

#[cfg(not(feature = "llama"))]
fn engine_loader(_: &std::path::Path) -> Result<Box<dyn worker::Backend>, Error> {
    Err(Error::Unavailable)
}
