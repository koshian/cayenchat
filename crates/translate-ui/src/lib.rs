// SPDX-License-Identifier: GPL-3.0-only
//! Translation views, settings rows and their state for CayenChat and
//! Cayenslate, and the copy helper that Cayenslate starts.

pub mod copy_helper;
pub mod dialog;
pub mod effect;
pub mod kit;
pub mod models;
pub mod pair;
pub mod panel;
#[cfg(target_os = "windows")]
pub mod process_mta;
pub mod service;
pub mod settings;
pub mod state;

pub use pair::{
    AUTO_UPDATE_DELAY, Highlight, Host, Progress, Side, StatusKind, TextCatalog, TextKey,
    TranslatePair, again, bring_forward, choice_text, close_picker, language_button, language_key,
    load, one_plain_line, picker_key, press_picker, run, set_language, set_model, swap, swapped,
};
pub use panel::{PanelFocusNext, PanelFocusPrevious, PanelHost};
pub use state::{Key, Pressed, ReceivedTranslations, View};

/// A translation failure that can be presented by any host UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Busy,
    TooLong,
    NoModel,
    Unavailable,
    Engine,
    ModelDamaged,
    Server,
    NotResponding,
    Incompatible,
}

impl Failure {
    pub fn of(error: &cayenchat_translate::Error) -> Option<Self> {
        use cayenchat_translate::Error;
        match error {
            Error::Cancelled => None,
            Error::Busy => Some(Self::Busy),
            Error::BadInput => Some(Self::TooLong),
            Error::NoModel => Some(Self::NoModel),
            Error::Unavailable => Some(Self::Unavailable),
            Error::Engine(_) | Error::GpuContextInit(_) => Some(Self::Engine),
            // The last three are of the server's settings, not of a
            // translation ([`service::server_failure`]).
            Error::ModelMismatch
            | Error::Server
            | Error::KeyChanged
            | Error::KeyStore(_)
            | Error::SettingsNotSaved(_) => Some(Self::Server),
            Error::ModelDamaged => Some(Self::ModelDamaged),
            Error::NotResponding => Some(Self::NotResponding),
            Error::Incompatible => Some(Self::Incompatible),
        }
    }

    pub fn text_key(self) -> TextKey {
        TextKey(match self {
            Self::Busy => "translation_error_busy",
            Self::TooLong => "translation_error_too_long",
            Self::NoModel => "translation_error_no_model",
            Self::Unavailable => "translation_error_unavailable",
            Self::Engine => "translation_error_engine",
            Self::ModelDamaged => "translation_error_model_damaged",
            Self::Server => "translation_error_server",
            Self::NotResponding => "translation_error_not_responding",
            Self::Incompatible => "translation_error_incompatible",
        })
    }
}
