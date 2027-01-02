// SPDX-License-Identifier: MPL-2.0
//! Translation for CayenChat and Cayenslate: local with PLaMo 3 Translate
//! (#1162) or by an external server, and the daemon that does it (D125, D131).
//!
//! Nothing here depends on GPUI or on IRC. The pieces:
//!
//! - [`Language`]: the languages a request names (Japanese and English first;
//!   adding one is a new variant and its code).
//! - [`prompt`]: the PFML3 prompt as segments, so the engine can map special
//!   tokens to ids and tokenize the user's text *without* special-token
//!   parsing (a `<|plamo:msg|>` inside a chat line cannot reshape the prompt).
//! - [`model`] and [`download`]: the model files the app uses (four sizes, one
//!   chosen per use, #1189), where each is
//!   kept, and a resumable, SHA-256 checked download of it. The model is never
//!   bundled.
//! - [`Translator`]: a background worker that owns the model, loads the one a
//!   request names when it is first needed (a request for another model
//!   releases the loaded one first, so one model is in memory at a time),
//!   releases it after a while without use, and runs one request at a time.
//!   It loads on the CPU, or on a GPU when [`Device::Gpu`] is chosen and one
//!   can be used (else on the CPU, #1392). A request names its source and target language and can
//!   be cancelled at any moment. A client of the daemon uses the same worker,
//!   which then sends each request there instead of loading a model.
//! - [`daemon`]: what `cayenslated` serves, and its client.
//! - [`openai`]: the request to an OpenAI-compatible server (D116), which the
//!   daemon sends (D131).
//! - [`ipc`]: the owner-only socket or pipe the daemon and Cayenslate's window
//!   listen on.
//!
//! The llama.cpp engine is behind the `llama` cargo feature. Without it every
//! request fails with [`Error::Unavailable`] and the rest still builds.

pub mod daemon;
pub mod download;
pub mod ipc;
pub mod model;
pub mod openai;
pub mod prompt;

pub use backends::set_directory as set_backend_directory;

mod backends;
mod entities;
mod memory;
mod placement;
mod stall;
mod worker;

#[cfg(feature = "llama")]
mod engine;
#[cfg(all(cayenchat_dynamic_backends, not(all(windows, target_arch = "aarch64"))))]
mod modules;

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub use model::ModelId;
pub use placement::{Accelerator, GpuUse, Running};
pub use worker::Translator;

/// The devices the engine of this build sees, after loading its backends as a
/// translation on `device` would (no model is read). `cayenslated
/// --check-engine` prints them, so that a package can be checked without a
/// model.
///
/// This does not wait for the engine: while a [`Translator`] of this process
/// is loading a model or has one loaded (until it is released, also by being
/// idle), or another call is listing, it fails with [`Error::Engine`].
pub fn engine_devices(device: Device) -> Result<Vec<String>, Error> {
    worker::list_in(&worker::SLOT, || {
        #[cfg(feature = "llama")]
        return engine::devices(device);
        #[cfg(not(feature = "llama"))]
        {
            let _ = device;
            Err(Error::Unavailable)
        }
    })
}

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

macro_rules! languages {
    ($($variant:ident => $code:literal,)+) => {
        /// A language a request can name: the 53 languages of the model card
        /// of PLaMo 3 Translate, with the code its prompt uses (Simplified and
        /// Traditional Chinese count as two). Japanese and English come
        /// first.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Language {
            $($variant,)+
        }

        impl Language {
            pub const ALL: [Language; [$(Language::$variant),+].len()] =
                [$(Language::$variant),+];

            /// The code the model's prompt uses.
            pub const fn code(self) -> &'static str {
                match self {
                    $(Language::$variant => $code,)+
                }
            }
        }
    };
}

languages! {
    Japanese => "ja",
    English => "en",
    ChineseSimplified => "zh-hans",
    ChineseTraditional => "zh-hant",
    Korean => "ko",
    Arabic => "ar",
    Azerbaijani => "az",
    Belarusian => "be",
    Bulgarian => "bg",
    Bengali => "bn",
    Catalan => "ca",
    Cebuano => "ceb",
    German => "de",
    Spanish => "es",
    Estonian => "et",
    Basque => "eu",
    Persian => "fa",
    French => "fr",
    Gujarati => "gu",
    Hebrew => "he",
    Hindi => "hi",
    Croatian => "hr",
    Hungarian => "hu",
    Armenian => "hy",
    Indonesian => "id",
    Italian => "it",
    Javanese => "jv",
    Georgian => "ka",
    Kazakh => "kk",
    Khmer => "km",
    Lithuanian => "lt",
    Latvian => "lv",
    Malayalam => "ml",
    Marathi => "mr",
    Malay => "ms",
    Burmese => "my",
    Nepali => "ne",
    Dutch => "nl",
    Punjabi => "pa",
    Polish => "pl",
    Russian => "ru",
    Sinhala => "si",
    Slovak => "sk",
    Slovenian => "sl",
    Serbian => "sr",
    Swahili => "sw",
    Tamil => "ta",
    Telugu => "te",
    Thai => "th",
    Tagalog => "tl",
    Urdu => "ur",
    Uzbek => "uz",
    Vietnamese => "vi",
}

impl Language {
    /// The language with this prompt code, if the model has it.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|language| language.code() == code)
    }

    /// The language of an OS locale tag (`ja_JP`, `en-US`, `zh-TW`), if the
    /// model has it. Chinese is Traditional for Taiwan, Hong Kong, Macau or
    /// an explicit `Hant`, and Simplified otherwise.
    pub fn from_locale(tag: &str) -> Option<Self> {
        let tag = tag.to_ascii_lowercase().replace('_', "-");
        let mut parts = tag.split(['-', '.', '@']);
        let language = parts.next()?;
        if language == "zh" {
            let traditional = parts.any(|part| matches!(part, "hant" | "tw" | "hk" | "mo"));
            return Some(if traditional {
                Self::ChineseTraditional
            } else {
                Self::ChineseSimplified
            });
        }
        Self::from_code(language)
    }
}

/// One translation request. A `source` of `None` lets the model detect the
/// language. A `target` of `None` is the template's Japanese/English
/// switching (Japanese into English and the reverse); that is meant for
/// Japanese and English only, so a text in another language needs a target,
/// and it cannot be combined with a `source` (the request is `BadInput`).
///
/// A `model` of `None` is the caller's to resolve (the settings of the use
/// it belongs to, #1189); the [`Translator`] reads it as the default model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub text: String,
    pub source: Option<Language>,
    pub target: Option<Language>,
    pub model: Option<ModelId>,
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
    /// A GPU context could not be initialized; the worker may retry on CPU.
    GpuContextInit(String),
    /// The model file does not match the SHA-256 of its [`ModelSpec`]: it is
    /// damaged or was replaced. It was not loaded and not deleted (#1205).
    ModelDamaged,
    /// The server answered for a different model than the one requested.
    ModelMismatch,
    /// The translation server is not usable: its address is refused, it
    /// could not be reached or did not answer in time, or it refused the
    /// request (an HTTP error status, such as a wrong API key).
    Server,
    /// The server's key, or where it is kept, changed since the client was
    /// shown it, so nothing was done (#2016).
    KeyChanged,
    /// The store of the server's API key failed; what the system said.
    KeyStore(String),
    /// The service's settings file could not be written; what the system
    /// said.
    SettingsNotSaved(String),
    /// The daemon took the connection but did not answer (#1736). Its
    /// settings and models are files: ending its process loses neither.
    NotResponding,
    /// The daemon speaks another version of the protocol: the two products
    /// are not of matching releases.
    Incompatible,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unavailable => {
                f.write_str("no translation engine was found: install Cayenslate and start it once")
            }
            Error::Incompatible => f.write_str(
                "the translation service (cayenslated) is of another version; update \
                 CayenChat and Cayenslate to their latest releases",
            ),
            Error::NoModel => f.write_str("the translation model is not downloaded"),
            Error::Busy => f.write_str("too many translations are waiting"),
            Error::BadInput => f.write_str("the text is empty or too long to translate"),
            Error::Cancelled => f.write_str("the translation was cancelled"),
            Error::Engine(message) => write!(f, "translation failed: {message}"),
            Error::GpuContextInit(message) => {
                write!(f, "translation GPU context failed: {message}")
            }
            Error::ModelDamaged => f.write_str(
                "the model file does not match its official SHA-256; delete it in the \
                 translation settings and download it again",
            ),
            Error::ModelMismatch => {
                f.write_str("the translation server answered for a different model")
            }
            Error::Server => {
                f.write_str("the translation server could not be reached or refused the request")
            }
            Error::KeyChanged => f.write_str("the server's key or where it is kept has changed"),
            Error::KeyStore(detail) => {
                write!(f, "the store of the server's API key failed: {detail}")
            }
            Error::SettingsNotSaved(detail) => {
                write!(f, "the translation settings could not be written: {detail}")
            }
            Error::NotResponding => f.write_str(
                "the translation service (cayenslated) is not responding; force quit the \
                 cayenslated process and try again (settings and models are kept)",
            ),
        }
    }
}

impl std::error::Error for Error {}

/// Whether this build can translate at all.
pub const fn engine_available() -> bool {
    cfg!(feature = "llama")
}

/// Cancels one request, from any thread. Cloning shares the flag. A
/// [`child`](Self::child) is cancelled by its own flag or its parent's, so
/// the worker can stop one request (its model was removed) without closing
/// what the parent stands for (an IPC connection door, #1189).
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    parent: Option<Box<CancelToken>>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// A token of its own that is also cancelled when `self` is.
    pub fn child(&self) -> Self {
        Self {
            flag: Arc::default(),
            parent: Some(Box::new(self.clone())),
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed) || self.parent.as_ref().is_some_and(|p| p.is_cancelled())
    }

    /// Whether both are the same token (or a clone of it).
    pub fn same(&self, other: &CancelToken) -> bool {
        Arc::ptr_eq(&self.flag, &other.flag)
    }
}

/// Where the local engine runs a model (#1392). The CPU is the default and the
/// baseline (D117). `Gpu` is a preference: a GPU that cannot be used falls
/// back to the CPU, and [`Translator::active_device`] says which one runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Device {
    #[default]
    Cpu,
    Gpu,
}

#[cfg(feature = "llama")]
fn engine_loader(
    path: &std::path::Path,
    device: Device,
) -> Result<Box<dyn worker::Backend>, Error> {
    engine::load(path, device)
}

#[cfg(not(feature = "llama"))]
fn engine_loader(_: &std::path::Path, _: Device) -> Result<Box<dyn worker::Backend>, Error> {
    Err(Error::Unavailable)
}

#[cfg(test)]
mod locale_tests {
    use super::Language;

    #[test]
    fn locale_tags_name_a_language() {
        assert_eq!(
            Language::from_locale("ja_JP.UTF-8"),
            Some(Language::Japanese)
        );
        assert_eq!(Language::from_locale("en-US"), Some(Language::English));
        assert_eq!(
            Language::from_locale("zh-TW"),
            Some(Language::ChineseTraditional)
        );
        assert_eq!(
            Language::from_locale("zh-Hans-CN"),
            Some(Language::ChineseSimplified)
        );
        assert_eq!(Language::from_locale("ko-KR"), Some(Language::Korean));
        assert_eq!(Language::from_locale("xx-YY"), None);
        assert_eq!(Language::from_locale(""), None);
    }
}
