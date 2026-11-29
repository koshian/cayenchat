// SPDX-License-Identifier: GPL-3.0-only
use std::process::Command;

fn main() {
    emit_unix_desktop();
    emit_commit();
    emit_locale_keys();
    #[cfg(windows)]
    windows_resources();
}

/// Sets `cfg(unix_desktop)` on the systems with GPUI's X11/Wayland backends and
/// the XDG desktop: Linux and FreeBSD (OpenBSD and NetBSD have no GPUI port).
/// This is the one place that names them, apart from the `[target.'cfg(...)']`
/// tables in `Cargo.toml`, which cannot use a custom cfg and repeat this list.
fn emit_unix_desktop() {
    println!("cargo::rustc-check-cfg=cfg(unix_desktop)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if matches!(os.as_str(), "linux" | "freebsd") {
        println!("cargo::rustc-cfg=unix_desktop");
    }
}

/// Hands the commit being built to the About window as `CAYENCHAT_COMMIT`.
/// `CAYENCHAT_COMMIT` in the environment wins (builds from a source archive
/// have no repository); with neither, nothing is set and the About window
/// shows no commit.
fn emit_commit() {
    println!("cargo:rerun-if-env-changed=CAYENCHAT_COMMIT");
    let git = |args: &[&str]| {
        let output = Command::new("git").args(args).output().ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        let text = text.trim();
        (output.status.success() && !text.is_empty()).then(|| text.to_owned())
    };
    // The checked-out ref moves without HEAD changing, so watch it as well.
    if let Some(head) = git(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head}");
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git(&["rev-parse", "--git-path", &reference])
    {
        println!("cargo:rerun-if-changed={path}");
    }
    if let Some(packed) = git(&["rev-parse", "--git-path", "packed-refs"]) {
        println!("cargo:rerun-if-changed={packed}");
    }
    let commit = std::env::var("CAYENCHAT_COMMIT")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .or_else(|| git(&["rev-parse", "--short=12", "HEAD"]));
    if let Some(commit) = commit.filter(|c| c.chars().all(|c| c.is_ascii_alphanumeric())) {
        println!("cargo:rustc-env=CAYENCHAT_COMMIT={commit}");
    }
}

/// Names the placeholders of a catalog text, in order of first appearance.
fn placeholders(text: &str) -> Vec<String> {
    let mut names = Vec::<String>::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close)
                if !after[..close].is_empty()
                    && after[..close]
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c == '_') =>
            {
                if !names.iter().any(|name| name == &after[..close]) {
                    names.push(after[..close].to_owned());
                }
                rest = &after[close + 1..];
            }
            _ => rest = after,
        }
    }
    names
}

/// Reads the bundled catalogs in `locales/` and writes `locale_keys.rs`: the
/// `Key` enum of their keys and, for each text with placeholders, a
/// `Localizer` method that takes one argument per placeholder. A key missing
/// from one catalog, or a placeholder that differs between catalogs, fails the
/// build (#263), so a typo in a key or a placeholder cannot reach a screen.
fn emit_locale_keys() {
    use std::{collections::BTreeMap, fmt::Write as _, fs, path::PathBuf};

    const LANGUAGES: [&str; 2] = ["en", "ja"];
    // Methods of `Localizer` that a key's own method must not shadow.
    const RESERVED: [&str; 7] = [
        "new",
        "text",
        "format",
        "reason",
        "format_nickname",
        "preference_label",
        "fill",
    ];
    // Texts that show `{size}` as it is: it names no value to fill in.
    const LITERAL_BRACES: [&str; 2] = [
        "ircv3_avatar_url_placeholder",
        "ircv3_peer_size_placeholder",
    ];
    let root = PathBuf::from("../../locales");
    let mut catalogs = Vec::new();
    for language in LANGUAGES {
        let path = root.join(format!("{language}.json"));
        println!("cargo:rerun-if-changed={}", path.display());
        let source = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let catalog: BTreeMap<String, String> =
            serde_json::from_str(&source).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        catalogs.push(catalog);
    }
    let (english, others) = catalogs.split_first().expect("catalogs");
    let mut problems = Vec::<String>::new();
    for (language, other) in LANGUAGES[1..].iter().zip(others) {
        for key in english.keys().filter(|key| !other.contains_key(*key)) {
            problems.push(format!("{key}: missing from {language}.json"));
        }
        for key in other.keys().filter(|key| !english.contains_key(*key)) {
            problems.push(format!("{key}: missing from en.json (in {language}.json)"));
        }
        for (key, text) in english {
            if let Some(translated) = other.get(key) {
                let (mut a, mut b) = (placeholders(text), placeholders(translated));
                a.sort();
                b.sort();
                if a != b {
                    problems.push(format!(
                        "{key}: placeholders {a:?} in en.json, {b:?} in {language}.json"
                    ));
                }
            }
        }
    }
    let mut variants = BTreeMap::<String, &str>::new();
    let mut enum_body = String::new();
    let mut as_str = String::new();
    let mut names = String::new();
    let mut methods = String::new();
    for (key, text) in english {
        if !key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            problems.push(format!("{key}: keys are lowercase ASCII, digits and `_`"));
            continue;
        }
        let variant: String = key
            .split('_')
            .map(|word| {
                let mut chars = word.chars();
                chars
                    .next()
                    .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
                    .unwrap_or_default()
            })
            .collect();
        if let Some(other) = variants.insert(variant.clone(), key) {
            problems.push(format!("{key}: same variant name as {other}"));
        }
        let args = if LITERAL_BRACES.contains(&key.as_str()) {
            Vec::new()
        } else {
            placeholders(text)
        };
        let _ = writeln!(enum_body, "    {variant},");
        let _ = writeln!(as_str, "            Key::{variant} => \"{key}\",");
        let list: Vec<String> = args.iter().map(|name| format!("\"{name}\"")).collect();
        let _ = writeln!(
            names,
            "            Key::{variant} => &[{}],",
            list.join(", ")
        );
        if !args.is_empty() {
            if RESERVED.contains(&key.as_str()) {
                problems.push(format!("{key}: clashes with a method of Localizer"));
            }
            let params: Vec<String> = args.iter().map(|name| format!("{name}: &str")).collect();
            let pairs: Vec<String> = args
                .iter()
                .map(|name| format!("(\"{name}\", {name})"))
                .collect();
            let _ = writeln!(
                methods,
                "    #[allow(dead_code)]\n    pub fn {key}(&self, {}) -> String {{\n        self.fill(Key::{variant}, &[{}])\n    }}\n",
                params.join(", "),
                pairs.join(", ")
            );
        }
    }
    assert!(
        problems.is_empty(),
        "locales/*.json are inconsistent:\n{}",
        problems.join("\n")
    );
    let code = format!(
        "/// A key of the bundled catalogs in `locales/`; generated by `build.rs`. A text\n\
         /// used on some platforms only, or by no code yet, is no error.\n\
         #[allow(dead_code, clippy::enum_variant_names)]\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n\
         pub enum Key {{\n{enum_body}}}\n\n\
         impl Key {{\n    pub const fn as_str(self) -> &'static str {{\n        match self {{\n{as_str}        }}\n    }}\n\n\
         /// The placeholders of the text, in order of first appearance.\n\
         pub const fn placeholders(self) -> &'static [&'static str] {{\n        match self {{\n{names}        }}\n    }}\n}}\n\n\
         impl std::fmt::Display for Key {{\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{\n        f.write_str(self.as_str())\n    }}\n}}\n\n\
         impl Localizer {{\n{methods}}}\n"
    );
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("locale_keys.rs");
    fs::write(out, code).expect("could not write locale_keys.rs");
}

#[cfg(windows)]
fn windows_resources() {
    use std::{env, fs, path::PathBuf};

    println!("cargo:rerun-if-changed=resources/windows/cayenchat.rc");
    println!("cargo:rerun-if-changed=resources/windows/cayenchat.ico");
    // The binary FILEVERSION fields are 16-bit; the string version keeps the full value.
    let number = |name: &str| {
        let value = env::var(name).expect(name);
        value.parse::<u64>().map_or(65535, |n| n.min(65535))
    };
    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let numeric = format!(
        "{},{},{},0",
        number("CARGO_PKG_VERSION_MAJOR"),
        number("CARGO_PKG_VERSION_MINOR"),
        number("CARGO_PKG_VERSION_PATCH")
    );
    // The icon line comes from the checked-in rc; only VERSIONINFO is generated.
    let icon = fs::read_to_string("resources/windows/cayenchat.rc").expect("could not read rc");
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap().replace('\\', "/");
    let icon = icon.replace("\"resources/", &format!("\"{manifest_dir}/resources/"));
    let rc = format!(
        r#"{icon}
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEOS 0x40004
FILETYPE 0x1
{{
    BLOCK "StringFileInfo"
    {{
        BLOCK "040904B0"
        {{
            VALUE "CompanyName", "CayenChat"
            VALUE "FileDescription", "CayenChat IRC client"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "cayenchat"
            VALUE "OriginalFilename", "cayenchat.exe"
            VALUE "ProductName", "CayenChat"
            VALUE "ProductVersion", "{version}"
        }}
    }}
    BLOCK "VarFileInfo"
    {{
        VALUE "Translation", 0x409, 1200
    }}
}}
"#
    );
    let path = PathBuf::from(env::var("OUT_DIR").unwrap()).join("cayenchat.rc");
    fs::write(&path, rc).expect("could not write rc");
    embed_resource::compile(path, embed_resource::NONE)
        .manifest_required()
        .expect("could not embed CayenChat icon and version");
}
