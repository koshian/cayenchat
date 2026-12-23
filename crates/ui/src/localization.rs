// SPDX-License-Identifier: GPL-3.0-only
//! CayenChat's typed locale keys and product-specific catalog paths.

use cayenchat_storage::{Language, SecretKey};
use cayenchat_ui_common::localization::{Catalog, UiLanguage};
use std::path::PathBuf;

// `Key` and placeholder-safe methods are generated from `locales/*.json` by
// this crate's build script. The catalog implementation itself is shared.
include!(concat!(env!("OUT_DIR"), "/locale_keys.rs"));

#[derive(Clone)]
pub struct Localizer {
    catalog: Catalog,
}

impl Localizer {
    pub fn new(preference: Language) -> Self {
        let language = match preference {
            Language::System => UiLanguage::System,
            Language::Japanese => UiLanguage::Japanese,
            Language::English => UiLanguage::English,
        };
        Self {
            catalog: Catalog::from_bundled(
                language,
                include_str!("../../../locales/en.json"),
                include_str!("../../../locales/ja.json"),
                &locale_directories(),
            ),
        }
    }

    /// The bundled catalog only, whatever catalog lies beside the executable.
    pub fn bundled_only(language: Language) -> Self {
        let language = match language {
            Language::System | Language::English => UiLanguage::English,
            Language::Japanese => UiLanguage::Japanese,
        };
        Self {
            catalog: Catalog::bundled(
                language,
                include_str!("../../../locales/en.json"),
                include_str!("../../../locales/ja.json"),
            ),
        }
    }

    pub fn text(&self, key: Key) -> String {
        self.catalog.text(key.as_str())
    }

    pub fn text_named(&self, key: &'static str) -> String {
        self.catalog.text(key)
    }

    /// Fills the placeholders of a text, checking that callers supply each
    /// field named by this typed key.
    pub fn format(&self, key: Key, values: &[(&str, &str)]) -> String {
        debug_assert!(
            key.placeholders()
                .iter()
                .all(|name| values.iter().any(|(given, _)| given == name)),
            "{key:?} takes {:?}",
            key.placeholders()
        );
        self.catalog.format(key.as_str(), values)
    }

    fn fill(&self, key: Key, values: &[(&str, &str)]) -> String {
        self.catalog.format(key.as_str(), values)
    }

    /// Fills `{nickname}` after neutralizing bidirectional controls from the
    /// untrusted server-provided nickname.
    pub fn format_nickname(&self, key: Key, nickname: &str) -> String {
        let nickname = cayenchat_model::display::neutralize_bidi(nickname);
        self.format(key, &[("nickname", &nickname)])
    }

    pub fn preference_label(&self, preference: Language) -> String {
        self.text(match preference {
            Language::System => Key::LanguageSystem,
            Language::Japanese => Key::LanguageJapanese,
            Language::English => Key::LanguageEnglish,
        })
    }

    /// The kinds of the host-bound secrets among `keys`, each once, for a
    /// dialog that asks about them.
    pub fn secret_kinds<'a>(&self, keys: impl IntoIterator<Item = &'a SecretKey>) -> String {
        let mut found = [false; 3];
        for key in keys {
            match key {
                SecretKey::ServerPassword { .. } => found[0] = true,
                SecretKey::SaslPassword { .. } => found[1] = true,
                SecretKey::ChannelKey { .. } => found[2] = true,
                _ => {}
            }
        }
        [
            Key::ServerPassword,
            Key::SaslPassword,
            Key::SecretKindChannelKeys,
        ]
        .into_iter()
        .zip(found)
        .filter(|(_, found)| *found)
        .map(|(key, _)| self.text(key))
        .collect::<Vec<_>>()
        .join(&self.text(Key::ListSeparator))
    }

    pub fn english_of(&self, shown: &str) -> &[String] {
        self.catalog.english_of(shown)
    }
}

impl cayenchat_translate_ui::TextCatalog for Localizer {
    fn text(&self, key: cayenchat_translate_ui::TextKey) -> String {
        self.text_named(key.0)
    }
}

fn locale_directories() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(executable) = std::env::current_exe()
        && let Some(directory) = executable.parent()
    {
        paths.push(directory.join("locales"));
        paths.push(directory.join("../Resources/locales"));
        #[cfg(debug_assertions)]
        paths.push(directory.join("../../locales"));
    }
    #[cfg(unix_desktop)]
    paths.push(PathBuf::from("/usr/share/cayenchat/locales"));
    #[cfg(target_os = "freebsd")]
    paths.push(PathBuf::from("/usr/local/share/cayenchat/locales"));
    paths
}
