// SPDX-License-Identifier: GPL-3.0-only
//! Locale catalog loading and placeholder formatting shared by desktop UIs.

use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{Arc, OnceLock},
};

const ENGLISH: &str = include_str!("../../../locales/en.json");
const JAPANESE: &str = include_str!("../../../locales/ja.json");

/// The catalog language, independent of either product's settings format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiLanguage {
    System,
    Japanese,
    English,
}

/// Bundled and optional on-disk catalogs for one UI.
#[derive(Clone)]
pub struct Catalog {
    strings: Arc<HashMap<String, String>>,
    bundled: Arc<HashMap<String, String>>,
    fallback: Arc<HashMap<String, String>>,
}

impl Catalog {
    /// Loads the requested language, looking for `<directory>/<lang>.json`
    /// in each supplied directory before falling back to bundled catalogs.
    pub fn new(language: UiLanguage, directories: &[impl AsRef<Path>]) -> Self {
        let language = match language {
            UiLanguage::System => language_for_tag(sys_locale::get_locale().as_deref()),
            explicit => explicit,
        };
        let fallback = Arc::new(parse(ENGLISH));
        let bundled = if language == UiLanguage::English {
            fallback.clone()
        } else {
            Arc::new(parse(JAPANESE))
        };
        let filename = if language == UiLanguage::Japanese {
            "ja.json"
        } else {
            "en.json"
        };
        let strings = Arc::new(
            directories
                .iter()
                .find_map(|directory| fs::read_to_string(directory.as_ref().join(filename)).ok())
                .and_then(|source| serde_json::from_str(&source).ok())
                .unwrap_or_else(|| (*bundled).clone()),
        );
        Self {
            strings,
            bundled,
            fallback,
        }
    }

    /// A bundled-only catalog, useful for deterministic tests.
    pub fn bundled_only(language: UiLanguage) -> Self {
        let fallback = Arc::new(parse(ENGLISH));
        let bundled = if language == UiLanguage::Japanese {
            Arc::new(parse(JAPANESE))
        } else {
            fallback.clone()
        };
        Self {
            strings: bundled.clone(),
            bundled,
            fallback,
        }
    }

    /// Looks up a catalog key, falling back to bundled Japanese and English.
    pub fn text(&self, key: &str) -> String {
        self.strings
            .get(key)
            .or_else(|| self.bundled.get(key))
            .or_else(|| self.fallback.get(key))
            .cloned()
            .unwrap_or_else(|| key.to_owned())
    }

    /// Fills named placeholders in one pass; inserted values are never parsed
    /// as templates themselves.
    pub fn format(&self, key: &str, values: &[(&str, &str)]) -> String {
        fill(&self.text(key), values)
    }
}

/// English bundled texts matching the supplied Japanese catalog text.
pub fn english_of(shown: &str) -> &'static [String] {
    static REVERSE: OnceLock<HashMap<String, Vec<String>>> = OnceLock::new();
    let reverse = REVERSE.get_or_init(|| {
        let (english, japanese) = (parse(ENGLISH), parse(JAPANESE));
        let mut reverse: HashMap<String, Vec<String>> = HashMap::new();
        for (key, text) in &japanese {
            let Some(en) = english.get(key).filter(|en| *en != text) else {
                continue;
            };
            let entry = reverse.entry(text.clone()).or_default();
            if !entry.contains(en) {
                entry.push(en.clone());
            }
        }
        reverse
    });
    reverse.get(shown).map_or(&[], Vec::as_slice)
}

fn language_for_tag(tag: Option<&str>) -> UiLanguage {
    if tag.is_some_and(|tag| tag.to_ascii_lowercase().starts_with("ja")) {
        UiLanguage::Japanese
    } else {
        UiLanguage::English
    }
}

fn parse(source: &str) -> HashMap<String, String> {
    serde_json::from_str(source).expect("bundled locale catalog must be valid JSON")
}

fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut text = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        text.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let value = after.find('}').and_then(|close| {
            let name = &after[..close];
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value, close))
        });
        match value {
            Some((value, close)) => {
                text.push_str(value);
                rest = &after[close + 1..];
            }
            None => {
                text.push('{');
                rest = after;
            }
        }
    }
    text.push_str(rest);
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_catalog_names_the_english_for_a_japanese_text() {
        let japanese = Catalog::bundled_only(UiLanguage::Japanese);
        let english = Catalog::bundled_only(UiLanguage::English);
        let shown = japanese.text("ircv3_avatar_url");
        assert_eq!(english_of(&shown), [english.text("ircv3_avatar_url")]);
        assert!(english_of(&english.text("ircv3_avatar_url")).is_empty());
        assert!(english_of("no such text").is_empty());
    }

    #[test]
    fn catalog_languages_match_and_locale_detection_is_specific() {
        let english = parse(ENGLISH);
        let japanese = parse(JAPANESE);
        assert_eq!(
            english.keys().collect::<std::collections::HashSet<_>>(),
            japanese.keys().collect()
        );
        assert_eq!(language_for_tag(Some("ja_JP.UTF-8")), UiLanguage::Japanese);
        assert_eq!(language_for_tag(Some("ja-JP")), UiLanguage::Japanese);
        assert_eq!(language_for_tag(Some("en-US")), UiLanguage::English);
        assert_eq!(language_for_tag(None), UiLanguage::English);
    }

    #[test]
    fn inserted_values_are_not_expanded_and_unknown_placeholders_stay() {
        let quit = "{nick} quit ({reason})";
        assert_eq!(
            fill(quit, &[("nick", "{reason}"), ("reason", "bye")]),
            "{reason} quit (bye)"
        );
        assert_eq!(
            fill(quit, &[("reason", "{nick}"), ("nick", "bob")]),
            "bob quit ({nick})"
        );
        assert_eq!(fill("{a} {b} { x}", &[("a", "1")]), "1 {b} { x}");
        assert_eq!(fill("{a", &[("a", "1")]), "{a");
        assert_eq!(fill("日本{a}語", &[("a", "🙂")]), "日本🙂語");
    }
}
