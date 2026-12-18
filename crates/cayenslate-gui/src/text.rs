// SPDX-License-Identifier: GPL-3.0-only
//! Cayenslate's texts: its own catalog (`locales/`), then the translation
//! texts CayenChat's catalog already has (the panel, the languages, the
//! models and the license), so that both say the same thing.

use std::path::PathBuf;

use cayenchat_translate_ui::{TextCatalog, TextKey};
use cayenchat_ui_common::localization::{Catalog, UiLanguage};

#[derive(Clone)]
pub struct Text {
    product: Catalog,
    shared: Catalog,
}

impl Text {
    pub fn new() -> Self {
        let directories = locale_directories();
        let product = Catalog::from_bundled(
            UiLanguage::System,
            include_str!("../locales/en.json"),
            include_str!("../locales/ja.json"),
            &directories,
        );
        let shared = Catalog::from_bundled(
            UiLanguage::System,
            include_str!("../../../locales/en.json"),
            include_str!("../../../locales/ja.json"),
            &directories,
        );
        Self { product, shared }
    }

    pub fn text(&self, key: &str) -> String {
        let text = self.product.text(key);
        // A catalog answers a key it lacks with the key itself.
        if text == key {
            self.shared.text(key)
        } else {
            text
        }
    }

    /// Fills the placeholders of a text.
    pub fn format(&self, key: &str, values: &[(&str, &str)]) -> String {
        if self.product.text(key) != key {
            self.product.format(key, values)
        } else {
            self.shared.format(key, values)
        }
    }
}

impl TextCatalog for Text {
    fn text(&self, key: TextKey) -> String {
        Text::text(self, key.0)
    }
}

/// Catalogs on disk that a package may ship beside the executable; the
/// bundled ones are used when none is found.
fn locale_directories() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(executable) = std::env::current_exe()
        && let Some(directory) = executable.parent()
    {
        paths.push(directory.join("locales"));
        paths.push(directory.join("../Resources/locales"));
    }
    paths
}
