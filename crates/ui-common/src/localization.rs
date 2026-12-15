// SPDX-License-Identifier: GPL-3.0-only
//! Locale catalog loading and placeholder formatting shared by desktop UIs.

use std::{collections::HashMap, fs, path::Path, sync::Arc};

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
    reverse: Arc<HashMap<String, Vec<String>>>,
}

impl Catalog {
    /// Loads the requested language, looking for `<directory>/<lang>.json`
    /// in each supplied directory before falling back to bundled catalogs.
    pub fn new(language: UiLanguage, directories: &[impl AsRef<Path>]) -> Self {
        Self::from_bundled(
            language,
            include_str!("../../../locales/en.json"),
            include_str!("../../../locales/ja.json"),
            directories,
        )
    }

    /// Loads a product's bundled catalogs with optional on-disk overrides.
    pub fn from_bundled(
        language: UiLanguage,
        english: &str,
        japanese: &str,
        directories: &[impl AsRef<Path>],
    ) -> Self {
        let language = match language {
            UiLanguage::System => language_for_tag(sys_locale::get_locale().as_deref()),
            explicit => explicit,
        };
        let fallback = Arc::new(parse(english));
        let bundled = if language == UiLanguage::English {
            fallback.clone()
        } else {
            Arc::new(parse(japanese))
        };
        let filename = if language == UiLanguage::Japanese {
            "ja.json"
        } else {
            "en.json"
        };
        let strings = Arc::new(
            directories
                .iter()
                .find_map(|directory| {
                    let source = fs::read_to_string(directory.as_ref().join(filename)).ok()?;
                    serde_json::from_str(&source).ok()
                })
                .unwrap_or_else(|| (*bundled).clone()),
        );
        let reverse = Arc::new(reverse_catalog(english, japanese));
        Self {
            strings,
            bundled,
            fallback,
            reverse,
        }
    }

    /// A bundled-only catalog, useful for deterministic tests.
    pub fn bundled_only(language: UiLanguage) -> Self {
        Self::bundled(
            language,
            include_str!("../../../locales/en.json"),
            include_str!("../../../locales/ja.json"),
        )
    }

    /// A bundled-only catalog built from product-provided locale data.
    pub fn bundled(language: UiLanguage, english: &str, japanese: &str) -> Self {
        let fallback = Arc::new(parse(english));
        let bundled = if language == UiLanguage::Japanese {
            Arc::new(parse(japanese))
        } else {
            fallback.clone()
        };
        Self {
            strings: bundled.clone(),
            bundled,
            fallback,
            reverse: Arc::new(reverse_catalog(english, japanese)),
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

    /// English bundled texts matching a displayed catalog string.
    pub fn english_of(&self, shown: &str) -> &[String] {
        self.reverse.get(shown).map_or(&[], Vec::as_slice)
    }
}

fn reverse_catalog(english: &str, japanese: &str) -> HashMap<String, Vec<String>> {
    let (english, japanese) = (parse(english), parse(japanese));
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

    const ENGLISH: &str = include_str!("../../../locales/en.json");
    const JAPANESE: &str = include_str!("../../../locales/ja.json");

    #[test]
    fn english_catalog_names_the_english_for_a_japanese_text() {
        let japanese = Catalog::bundled_only(UiLanguage::Japanese);
        let english = Catalog::bundled_only(UiLanguage::English);
        let shown = japanese.text("ircv3_avatar_url");
        assert_eq!(
            japanese.english_of(&shown),
            [english.text("ircv3_avatar_url")]
        );
        assert!(
            english
                .english_of(&english.text("ircv3_avatar_url"))
                .is_empty()
        );
        assert!(english.english_of("no such text").is_empty());
    }

    #[test]
    fn product_catalogs_control_fallback_and_reverse_lookup() {
        const PRODUCT_EN: &str = r#"{"settings_title":"CayenChat Settings","only_en":"English fallback","shared":"Shared"}"#;
        const PRODUCT_JA: &str =
            r#"{"settings_title":"CayenChat 設定","only_ja":"Japanese fallback","shared":"共通"}"#;
        let japanese = Catalog::bundled(UiLanguage::Japanese, PRODUCT_EN, PRODUCT_JA);
        assert_eq!(japanese.text("settings_title"), "CayenChat 設定");
        assert_eq!(japanese.text("only_en"), "English fallback");
        assert_eq!(japanese.text("missing"), "missing");
        assert_eq!(japanese.english_of("共通"), ["Shared"]);
        assert!(
            Catalog::bundled(
                UiLanguage::Japanese,
                r#"{"settings_title":"Cayenslate Settings","shared":"Shared"}"#,
                r#"{"settings_title":"Cayenslate 設定","shared":"共通"}"#,
            )
            .english_of("CayenChat 設定")
            .is_empty()
        );
        assert_eq!(japanese.english_of("共通"), ["Shared"]);
        assert!(
            Catalog::bundled(
                UiLanguage::Japanese,
                r#"{"shared":"Shared"}"#,
                r#"{"shared":"別の共通"}"#
            )
            .english_of("共通")
            .is_empty()
        );
    }

    #[test]
    fn invalid_locale_candidate_does_not_hide_a_later_valid_catalog() {
        let root =
            std::env::temp_dir().join(format!("cayenchat-locale-fallback-{}", std::process::id()));
        let first = root.join("first");
        let second = root.join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(first.join("en.json"), "not json").unwrap();
        fs::write(second.join("en.json"), r#"{"from_disk":"later"}"#).unwrap();
        let catalog =
            Catalog::from_bundled(UiLanguage::English, ENGLISH, JAPANESE, &[first, second]);
        assert_eq!(catalog.text("from_disk"), "later");
        fs::remove_dir_all(root).unwrap();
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
