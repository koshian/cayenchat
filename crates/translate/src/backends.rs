// SPDX-License-Identifier: MPL-2.0
//! The manifest of the backend modules the engine may load (#1467).
//!
//! With llama.cpp's dynamic backends the CPU and every GPU backend are shared
//! libraries, and loading one runs its code. llama.cpp would search the
//! executable's and the current directory for them; the engine instead loads
//! only the files this module has checked against `manifest.json` in one
//! trusted directory: the manifest's key must equal the key of this build, and
//! each file's SHA-256 must equal the manifest's. A file that does not match is
//! left alone (the others are still used), and without a verified CPU module
//! nothing is loaded at all (`spec/translation-gpu-ci-distribution-2026-12-11.md`).
//!
//! The manifest is written by the packaging step that builds the modules
//! (#1469) and sits in the directory with them:
//!
//! ```json
//! {"schema": 1, "key": "<key>", "modules": [
//!   {"backend": "cpu", "path": "libggml-cpu-zen4.so", "sha256": "<64 hex>"},
//!   {"backend": "vulkan", "path": "libggml-vulkan.so", "sha256": "<64 hex>"}]}
//! ```
//!
//! The module list is loaded in a fixed order: the CPU first (`register_cpu`),
//! and the GPU modules (`register_gpus`) only once the CPU is registered and has
//! a device and a GPU is asked for, so a GPU library's code never runs in a
//! process that translates on the CPU or cannot translate at all.
//!
//! Add-on packages (#2110) put one GPU module each in `backends.d/<name>/`
//! beside the installation's own directory, with a manifest of their own. Each
//! is checked against the same key on its own (`verify_addons`), so a stale or
//! broken add-on is left out alone. Only the names of `ADDONS` are looked at,
//! and only for their one module file. A directory set by `set_directory` is
//! trusted alone: nothing beside it is.
//!
//! This is not a defence against someone who can write to the trusted
//! directory between the check and the load: the directory belongs to the
//! installation, like the executable.

// The dynamic engine (`modules.rs`) is the only user outside the tests.
#![cfg_attr(
    not(all(cayenchat_dynamic_backends, not(all(windows, target_arch = "aarch64")))),
    allow(dead_code)
)]

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) const MANIFEST_FILE: &str = "manifest.json";
const SCHEMA: u64 = 1;
const MAX_MANIFEST_BYTES: u64 = 1 << 20;
const MAX_MODULES: usize = 64;
pub(crate) const CPU: &str = "cpu";
/// The directory of the add-on packages, a sibling of the trusted directory.
const ADDON_DIRECTORY: &str = "backends.d";
/// The add-on backends there are: (the name of the directory, of the manifest
/// entry and in the module's file name; the name ggml's registry has once the
/// module is loaded). The HIP backend calls itself ROCm.
const ADDONS: [(&str, &str); 2] = [("cuda", "CUDA"), ("hip", "ROCm")];

/// The key a manifest must carry to be used by this build. Modules built
/// for another llama.cpp, target, ABI or CMake configuration are not
/// compatible, and nothing short of an exact match says they are. Only the
/// packaging step knows all of that, and it passes the key in
/// `CAYENCHAT_BACKEND_KEY` when it builds the app; without it no module is
/// trusted (`None`).
pub(crate) fn expected_key() -> Option<&'static str> {
    option_env!("CAYENCHAT_BACKEND_KEY").filter(|key| !key.is_empty())
}

static DIRECTORY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Sets the trusted directory instead of the default (`default_directory`).
/// Only the first call before the engine starts counts. No add-on beside it is
/// loaded.
pub fn set_directory(directory: PathBuf) {
    let _ = DIRECTORY.set(directory);
}

/// Where an installation keeps the modules of the executable `exe`: `backends`
/// beside it, except in two layouts. A Linux executable in a `bin` directory
/// uses `../lib/cayenchat/backends`, where the package puts it: the FHS keeps
/// sub directories out of `/usr/bin` (#1481). A macOS app bundle keeps them in
/// `Contents/Resources/backends`, because everything in `Contents/MacOS` has to
/// be signed code and the manifest is not (#1480).
fn default_directory(exe: &Path) -> Option<PathBuf> {
    let parent = exe.parent()?;
    if cfg!(target_os = "linux") && parent.file_name().is_some_and(|name| name == "bin") {
        return Some(parent.parent()?.join("lib/cayenchat/backends"));
    }
    if cfg!(target_os = "macos") && parent.ends_with("Contents/MacOS") {
        return parent
            .parent()
            .map(|contents| contents.join("Resources/backends"));
    }
    Some(parent.join("backends"))
}

/// The directories modules are loaded from: never the current directory, and
/// no search path.
pub(crate) fn directories() -> Result<Directories, String> {
    let exe = std::env::current_exe().map_err(|e| format!("executable path: {e}"));
    resolve(DIRECTORY.get().map(PathBuf::as_path), exe)
}

/// Where modules may be loaded from.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Directories {
    pub trusted: PathBuf,
    /// The add-on packages' directory: only an installation has one. Whoever
    /// sets a directory vouches for it, not for what lies beside it.
    pub addons: Option<PathBuf>,
}

fn resolve(set: Option<&Path>, exe: Result<PathBuf, String>) -> Result<Directories, String> {
    let (trusted, addons) = match set {
        Some(directory) => (directory.to_owned(), None),
        None => {
            let trusted = default_directory(&exe?).ok_or("executable has no directory")?;
            let addons = trusted.parent().map(|p| p.join(ADDON_DIRECTORY));
            (trusted, addons)
        }
    };
    // The files are checked and then handed to the loader by this very path;
    // a relative one (or an empty one, which would pass a bare file name to
    // `dlopen`'s library search) could name different files to the two.
    if !trusted.is_absolute() {
        return Err("backend directory is not an absolute path".into());
    }
    Ok(Directories { trusted, addons })
}

/// A module whose file matched the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Module {
    pub backend: String,
    pub path: PathBuf,
}

impl Module {
    /// Whether the file is the backend's plain `[lib]ggml-<backend>.<ext>`
    /// rather than one of its CPU variants (`ggml-cpu-zen4`).
    fn is_base_file(&self) -> bool {
        let Some(stem) = self.path.file_stem().and_then(|s| s.to_str()) else {
            return false;
        };
        let stem = stem.strip_prefix("lib").unwrap_or(stem);
        stem.strip_prefix("ggml-") == Some(self.backend.as_str())
    }
}

/// The modules of `directory` that match its manifest, CPU first. An error
/// means nothing may be loaded: the manifest is missing, broken or for
/// another build, or no CPU module matched.
pub(crate) fn verify(directory: &Path, key: &str) -> Result<Vec<Module>, String> {
    let mut modules = matching(directory, listed(directory, key)?);
    if !modules.iter().any(|m| m.backend == CPU) {
        return Err("no verified CPU module".into());
    }
    // Stable: the CPU first, the others in manifest order.
    modules.sort_by_key(|m| m.backend != CPU);
    Ok(modules)
}

/// A manifest entry: backend, file name and SHA-256.
type Entry = (String, PathBuf, String);

/// What the manifest of `directory` lists, when the whole of it is well formed
/// and it is for the build of `key`. No listed file has been looked at yet.
fn listed(directory: &Path, key: &str) -> Result<Vec<Entry>, String> {
    let manifest = read_manifest(directory)?;
    if manifest.get("schema").and_then(Value::as_u64) != Some(SCHEMA) {
        return Err("unsupported manifest schema".into());
    }
    if manifest.get("key").and_then(Value::as_str) != Some(key) {
        return Err("manifest is for another build".into());
    }
    let entries = manifest
        .get("modules")
        .and_then(Value::as_array)
        .ok_or("manifest has no module list")?;
    if entries.len() > MAX_MODULES {
        return Err("manifest lists too many modules".into());
    }
    entries.iter().map(parse_entry).collect()
}

/// The listed files that are regular files with the listed SHA-256, each once.
fn matching(directory: &Path, entries: Vec<Entry>) -> Vec<Module> {
    let mut modules: Vec<Module> = Vec::new();
    for (backend, relative, sha256) in entries {
        let path = directory.join(&relative);
        if modules.iter().any(|m| m.path == path) {
            continue;
        }
        match file_sha256(&path) {
            Ok(actual) if actual == sha256 => modules.push(Module { backend, path }),
            Ok(_) => log::warn!("backend module {relative:?} does not match its checksum"),
            Err(error) => log::warn!("backend module {relative:?} cannot be read: {error}"),
        }
    }
    modules
}

/// The modules of the add-ons installed under `root`, at most one of each of
/// `ADDONS`. An add-on that does not verify is logged and left out; one whose
/// backend `bundled` already has is not registered twice.
pub(crate) fn verify_addons(root: &Path, key: &str, bundled: &[Module]) -> Vec<Module> {
    ADDONS
        .iter()
        .filter(|(name, _)| !bundled.iter().any(|m| m.backend == *name))
        .filter_map(|(name, _)| {
            verify_addon(root, name, key).unwrap_or_else(|why| {
                log::warn!("add-on backend {name} is not used: {why}");
                None
            })
        })
        .collect()
}

/// The module of the add-on `name` under `root`, `None` when it is not
/// installed.
fn verify_addon(root: &Path, name: &str, key: &str) -> Result<Option<Module>, String> {
    let directory = root.join(name);
    // A link could lead out of the installation, so neither level may be one.
    for part in [root, &directory] {
        match std::fs::symlink_metadata(part) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(format!("{part:?} is not a directory (links are refused)")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("{part:?}: {error}")),
        }
    }
    let entries = listed(&directory, key)?;
    let file = module_file(name);
    if entries
        .iter()
        .any(|(backend, path, _)| backend != name || path.as_os_str() != file.as_str())
    {
        return Err(format!(
            "its manifest lists something other than {file} of {name}"
        ));
    }
    matching(&directory, entries)
        .pop()
        .map(Some)
        .ok_or_else(|| format!("no {file} that matches its manifest"))
}

/// Whether `registry` is the name of an add-on's backend in ggml.
pub(crate) fn is_addon_registry(registry: &str) -> bool {
    ADDONS.iter().any(|(_, name)| *name == registry)
}

/// The file name ggml gives the module of a backend: `libggml-cuda.so`,
/// `ggml-cuda.dll`.
fn module_file(backend: &str) -> String {
    use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
    format!("{DLL_PREFIX}ggml-{backend}{DLL_SUFFIX}")
}

fn read_manifest(directory: &Path) -> Result<Value, String> {
    let path = directory.join(MANIFEST_FILE);
    let metadata = std::fs::symlink_metadata(&path).map_err(|e| format!("manifest: {e}"))?;
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES {
        return Err("manifest is not a regular file of a sane size".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|file| file.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("manifest: {e}"))?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err("manifest is too large".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("manifest: {e}"))
}

/// A malformed entry makes the whole manifest untrustworthy.
fn parse_entry(entry: &Value) -> Result<(String, PathBuf, String), String> {
    let field = |name: &str| entry.get(name).and_then(Value::as_str);
    let backend = field("backend").ok_or("module without backend")?;
    let valid_backend = !backend.is_empty()
        && backend.len() <= 32
        && backend
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !valid_backend {
        return Err("module with an invalid backend name".into());
    }
    // A file name, not a path: a link in a sub directory could lead out of the
    // trusted directory, and the last component alone is what is checked below.
    let relative = PathBuf::from(field("path").ok_or("module without path")?);
    let mut components = relative.components();
    let file_name = matches!(components.next(), Some(Component::Normal(_)));
    if !file_name || components.next().is_some() {
        return Err("module path is not a file name of the backend directory".into());
    }
    let sha256 = field("sha256").ok_or("module without sha256")?;
    let valid_hash = sha256.len() == 64
        && sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !valid_hash {
        return Err("module with an invalid sha256".into());
    }
    Ok((backend.to_owned(), relative, sha256.to_owned()))
}

fn file_sha256(path: &Path) -> std::io::Result<String> {
    // A link could point out of the directory.
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// What the registration asks of the loader, so the order of its calls can be
/// tested without a real library.
pub(crate) trait Loader {
    /// What a module's `ggml_backend_init` returns.
    type Registry;
    /// The module's `ggml_backend_score`, `None` where it has none
    /// (0: this system cannot run it).
    fn score(&mut self, module: &Module) -> Option<i32>;
    /// Initialises the module's backend without registering it.
    fn init(&mut self, module: &Module) -> Result<Self::Registry, String>;
    /// Whether the registry has this ggml's backend API version. No function
    /// of one that has not may be called.
    fn is_compatible(&mut self, registry: &Self::Registry) -> bool;
    /// The backend's name, from the registry's own function.
    fn name(&mut self, registry: &Self::Registry) -> Vec<u8>;
    /// Registers the module; false when it could not be loaded.
    fn register(&mut self, module: &Module) -> bool;
    /// Whether the registry has a CPU device now.
    fn has_cpu_device(&mut self) -> bool;
}

/// The CPU module to register, as llama.cpp's own search chooses it: the one
/// with the highest positive score, failing that the plain `ggml-cpu` file.
/// Several variants must not all be registered: one the processor lacks the
/// instructions for would crash.
fn best_cpu<'a>(modules: &'a [Module], loader: &mut impl Loader) -> Option<&'a Module> {
    let mut best: Option<(i32, &Module)> = None;
    for module in modules.iter().filter(|m| m.backend == CPU) {
        if let Some(score) = loader
            .score(module)
            .filter(|s| *s > best.map_or(0, |b| b.0))
        {
            best = Some((score, module));
        }
    }
    best.map(|b| b.1).or_else(|| {
        modules
            .iter()
            .find(|m| m.backend == CPU && m.is_base_file())
    })
}

/// Registers the best CPU variant of the verified `modules`, and no GPU module
/// (loading one initialises its driver; see [`register_gpus`]). An error when
/// it cannot be loaded or the registry has no CPU device afterwards.
pub(crate) fn register_cpu(modules: &[Module], loader: &mut impl Loader) -> Result<(), String> {
    let cpu = best_cpu(modules, loader).ok_or("no CPU module this processor can run")?;
    if !loader.register(cpu) {
        return Err(format!("CPU module {:?} could not be loaded", cpu.path));
    }
    if !loader.has_cpu_device() {
        return Err(format!(
            "CPU module {:?} registered no CPU device",
            cpu.path
        ));
    }
    Ok(())
}

/// Registers each GPU module on its own, once a GPU is asked for and after
/// [`register_cpu`] succeeded; one that fails is left out and the CPU
/// translates. Not before: a driver that crashes must not take down a process
/// that was asked to translate on the CPU.
///
/// The manifest only says what an add-on's file holds (a copy of the Vulkan
/// module under its name would register Vulkan's devices a second time), so
/// an add-on is asked for its backend's name first and registered only when it
/// is its own. Never registered and then taken out: another thread may be
/// listing ggml's devices, which aborts if their number drops meanwhile.
pub(crate) fn register_gpus(modules: &[Module], loader: &mut impl Loader) {
    for module in modules.iter().filter(|m| m.backend != CPU) {
        if let Some((_, expected)) = ADDONS.iter().find(|(name, _)| *name == module.backend) {
            match backend_name(module, loader) {
                Ok(name) if name == expected.as_bytes() => {}
                Ok(name) => {
                    let name = String::from_utf8_lossy(&name);
                    log::warn!(
                        "backend module {:?} is not used: it holds {name}",
                        module.path
                    );
                    continue;
                }
                Err(why) => {
                    log::warn!("backend module {:?} was refused: {why}", module.path);
                    continue;
                }
            }
        }
        // The loader logs why one fails.
        loader.register(module);
    }
}

/// The name of the backend in a module, asked without registering it, after
/// the checks `ggml_backend_load` makes and in its order: a module built for
/// another processor crashes in its initialiser, and a registry of another API
/// version in its functions.
fn backend_name<L: Loader>(module: &Module, loader: &mut L) -> Result<Vec<u8>, String> {
    if loader.score(module) == Some(0) {
        return Err("this system cannot run it".into());
    }
    let registry = loader.init(module)?;
    if !loader.is_compatible(&registry) {
        return Err("its backend API version differs".into());
    }
    Ok(loader.name(&registry))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "test-key";

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// A directory with `files` and a manifest listing `(backend, file)`.
    fn directory(files: &[(&str, &[u8])], listed: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in files {
            std::fs::write(dir.path().join(name), bytes).unwrap();
        }
        let modules: Vec<Value> = listed
            .iter()
            .map(|(backend, name)| {
                let bytes = std::fs::read(dir.path().join(name)).unwrap_or_default();
                serde_json::json!({"backend": backend, "path": name, "sha256": sha(&bytes)})
            })
            .collect();
        let manifest = serde_json::json!({"schema": 1, "key": KEY, "modules": modules});
        std::fs::write(dir.path().join(MANIFEST_FILE), manifest.to_string()).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn default_directory_of_an_installed_and_a_loose_executable() {
        let of = |exe: &str| default_directory(Path::new(exe)).unwrap();
        let installed = if cfg!(target_os = "linux") {
            "/usr/lib/cayenchat/backends"
        } else {
            "/usr/bin/backends"
        };
        assert_eq!(of("/usr/bin/cayenchat"), Path::new(installed));
        assert_eq!(
            of("/src/target/release/cayenchat"),
            Path::new("/src/target/release/backends")
        );
        let bundled = if cfg!(target_os = "macos") {
            "/A/B.app/Contents/Resources/backends"
        } else {
            "/A/B.app/Contents/MacOS/backends"
        };
        assert_eq!(of("/A/B.app/Contents/MacOS/CayenChat"), Path::new(bundled));
        assert_eq!(default_directory(Path::new("/")), None);
    }

    fn names(modules: &[Module]) -> Vec<String> {
        modules
            .iter()
            .map(|m| m.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn matching_modules_are_returned_with_the_cpu_first() {
        let dir = directory(
            &[("libggml-vulkan.so", b"v"), ("libggml-cpu-x.so", b"c")],
            &[("vulkan", "libggml-vulkan.so"), ("cpu", "libggml-cpu-x.so")],
        );
        let modules = verify(dir.path(), KEY).unwrap();
        assert_eq!(names(&modules), ["libggml-cpu-x.so", "libggml-vulkan.so"]);
    }

    #[test]
    fn a_missing_manifest_loads_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("libggml-cpu-x.so"), b"c").unwrap();
        assert!(verify(dir.path(), KEY).is_err());
    }

    #[test]
    fn a_broken_manifest_loads_nothing() {
        for text in [
            "",
            "{",
            "[]",
            r#"{"schema":1,"key":"test-key"}"#,
            r#"{"schema":2,"key":"test-key","modules":[]}"#,
        ] {
            let dir = directory(&[("libggml-cpu-x.so", b"c")], &[]);
            std::fs::write(dir.path().join(MANIFEST_FILE), text).unwrap();
            assert!(verify(dir.path(), KEY).is_err(), "{text}");
        }
    }

    #[test]
    fn a_manifest_for_another_build_loads_nothing() {
        let dir = directory(
            &[("libggml-cpu-x.so", b"c")],
            &[("cpu", "libggml-cpu-x.so")],
        );
        assert!(verify(dir.path(), "another-key").is_err());
        assert!(verify(dir.path(), "test-key ").is_err());
    }

    #[test]
    fn an_entry_that_leaves_the_directory_or_is_malformed_voids_the_manifest() {
        let hash = sha(b"c");
        let bad = [
            serde_json::json!({"backend": "cpu", "path": "../x.so", "sha256": hash}),
            serde_json::json!({"backend": "cpu", "path": "/etc/x.so", "sha256": hash}),
            serde_json::json!({"backend": "cpu", "path": "", "sha256": hash}),
            serde_json::json!({"backend": "cpu", "path": "./x.so", "sha256": hash}),
            serde_json::json!({"backend": "cpu", "path": "sub/x.so", "sha256": hash}),
            serde_json::json!({"backend": "CPU/..", "path": "x.so", "sha256": hash}),
            serde_json::json!({"backend": "cpu", "path": "x.so", "sha256": "ABC"}),
            serde_json::json!({"backend": "cpu", "path": "x.so", "sha256": hash.to_uppercase()}),
            serde_json::json!({"backend": "cpu", "path": "x.so"}),
        ];
        for entry in bad {
            let dir = directory(&[("x.so", b"c")], &[]);
            let manifest = serde_json::json!({"schema": 1, "key": KEY, "modules": [entry]});
            std::fs::write(dir.path().join(MANIFEST_FILE), manifest.to_string()).unwrap();
            assert!(verify(dir.path(), KEY).is_err(), "{manifest}");
        }
    }

    #[test]
    fn a_module_with_another_checksum_is_left_out() {
        let dir = directory(
            &[("libggml-vulkan.so", b"v"), ("libggml-cpu-x.so", b"c")],
            &[("vulkan", "libggml-vulkan.so"), ("cpu", "libggml-cpu-x.so")],
        );
        std::fs::write(dir.path().join("libggml-vulkan.so"), b"tampered").unwrap();
        let modules = verify(dir.path(), KEY).unwrap();
        assert_eq!(names(&modules), ["libggml-cpu-x.so"]);
    }

    #[test]
    fn a_listed_but_missing_module_is_left_out() {
        let dir = directory(
            &[("libggml-cpu-x.so", b"c")],
            &[("cpu", "libggml-cpu-x.so")],
        );
        let manifest = std::fs::read_to_string(dir.path().join(MANIFEST_FILE)).unwrap();
        let mut value: Value = serde_json::from_str(&manifest).unwrap();
        value["modules"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!(
            {"backend": "vulkan", "path": "libggml-vulkan.so", "sha256": sha(b"v")}));
        std::fs::write(dir.path().join(MANIFEST_FILE), value.to_string()).unwrap();
        assert_eq!(
            names(&verify(dir.path(), KEY).unwrap()),
            ["libggml-cpu-x.so"]
        );
    }

    #[test]
    fn without_a_verified_cpu_module_nothing_is_loaded() {
        let dir = directory(
            &[("libggml-vulkan.so", b"v"), ("libggml-cpu-x.so", b"c")],
            &[("vulkan", "libggml-vulkan.so"), ("cpu", "libggml-cpu-x.so")],
        );
        std::fs::write(dir.path().join("libggml-cpu-x.so"), b"tampered").unwrap();
        assert!(verify(dir.path(), KEY).is_err());
        let only_gpu = directory(
            &[("libggml-vulkan.so", b"v")],
            &[("vulkan", "libggml-vulkan.so")],
        );
        assert!(verify(only_gpu.path(), KEY).is_err());
    }

    /// An installation: the bundled CPU and Vulkan in `backends`, and the
    /// trusted directory's path.
    fn installation() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let bundled = root.path().join("backends");
        write_modules(
            &bundled,
            KEY,
            &[("cpu", "libggml-cpu-x.so"), ("vulkan", "libggml-vulkan.so")],
        );
        (root, bundled)
    }

    fn write_modules(directory: &Path, key: &str, listed: &[(&str, &str)]) {
        std::fs::create_dir_all(directory).unwrap();
        let modules: Vec<Value> = listed
            .iter()
            .map(|(backend, name)| {
                std::fs::write(directory.join(name), name).unwrap();
                serde_json::json!(
                    {"backend": backend, "path": name, "sha256": sha(name.as_bytes())})
            })
            .collect();
        let manifest = serde_json::json!(
            {"schema": 1, "key": key, "package": {"backend": "x"}, "modules": modules});
        std::fs::write(directory.join(MANIFEST_FILE), manifest.to_string()).unwrap();
    }

    fn addon(root: &tempfile::TempDir, name: &str) -> PathBuf {
        root.path().join(ADDON_DIRECTORY).join(name)
    }

    fn install(root: &tempfile::TempDir, name: &str, key: &str) {
        let file = module_file(name);
        write_modules(&addon(root, name), key, &[(name, &file)]);
    }

    /// The bundled modules (which must verify whatever the add-ons are) and
    /// the files of the add-ons that are used.
    fn addons_of(bundled: &Path) -> Vec<String> {
        let modules = verify(bundled, KEY).unwrap();
        assert_eq!(names(&modules), ["libggml-cpu-x.so", "libggml-vulkan.so"]);
        let root = bundled.parent().unwrap().join(ADDON_DIRECTORY);
        names(&verify_addons(&root, KEY, &modules))
    }

    #[test]
    fn installed_add_ons_join_the_bundled_modules() {
        let (root, bundled) = installation();
        assert!(addons_of(&bundled).is_empty());
        install(&root, "hip", KEY);
        assert_eq!(addons_of(&bundled), [module_file("hip")]);
        install(&root, "cuda", KEY);
        assert_eq!(
            addons_of(&bundled),
            [module_file("cuda"), module_file("hip")]
        );
        // A directory the engine does not know is never looked at.
        install(&root, "rpc", KEY);
        assert_eq!(addons_of(&bundled).len(), 2);
    }

    #[test]
    fn a_stale_or_broken_add_on_is_left_out_alone() {
        let (root, bundled) = installation();
        install(&root, "hip", KEY);
        let directory = addon(&root, "cuda");
        let manifest = directory.join(MANIFEST_FILE);
        let file = directory.join(module_file("cuda"));
        let only_hip = [module_file("hip")];

        install(&root, "cuda", "another-build");
        assert_eq!(addons_of(&bundled), only_hip);

        install(&root, "cuda", KEY);
        std::fs::write(&file, b"tampered").unwrap();
        assert_eq!(addons_of(&bundled), only_hip);

        std::fs::remove_file(&file).unwrap();
        assert_eq!(addons_of(&bundled), only_hip);

        std::fs::write(&manifest, "{").unwrap();
        assert_eq!(addons_of(&bundled), only_hip);

        std::fs::remove_file(&manifest).unwrap();
        assert_eq!(addons_of(&bundled), only_hip);
    }

    #[test]
    fn an_add_on_may_list_only_its_own_module() {
        let cuda = module_file("cuda");
        let vulkan = module_file("vulkan");
        let lists: [&[(&str, &str)]; 5] = [
            &[("cpu", &cuda)],
            &[("vulkan", &vulkan)],
            &[("cuda", "libcudart.so")],
            &[("cuda", &cuda), ("cpu", "libggml-cpu-x.so")],
            &[],
        ];
        for listed in lists {
            let (root, bundled) = installation();
            write_modules(&addon(&root, "cuda"), KEY, listed);
            assert!(addons_of(&bundled).is_empty(), "{listed:?}");
        }
        // Listed twice, it is still one module.
        let (root, bundled) = installation();
        write_modules(
            &addon(&root, "cuda"),
            KEY,
            &[("cuda", &cuda), ("cuda", &cuda)],
        );
        assert_eq!(addons_of(&bundled), [cuda]);
    }

    #[test]
    fn a_backend_the_bundled_set_has_is_not_added_again() {
        let (root, _bundled) = installation();
        install(&root, "cuda", KEY);
        let have = [module("cuda", "libggml-cuda.so")];
        assert!(verify_addons(&root.path().join(ADDON_DIRECTORY), KEY, &have).is_empty());
    }

    #[test]
    fn only_an_installation_has_add_ons_beside_its_directory() {
        let (root, bundled) = installation();
        install(&root, "cuda", KEY);
        // A set directory is trusted alone, though a valid add-on lies beside.
        let set = resolve(Some(&bundled), Err("not needed".into())).unwrap();
        assert_eq!(set.trusted, bundled);
        assert_eq!(set.addons, None);

        let exe = root.path().join("cayenslated");
        let installed = resolve(None, Ok(exe)).unwrap();
        assert_eq!(installed.trusted, bundled);
        assert_eq!(installed.addons, Some(root.path().join(ADDON_DIRECTORY)));

        assert!(resolve(Some(Path::new("backends")), Err("unused".into())).is_err());
        assert!(resolve(None, Err("unknown".into())).is_err());
    }

    #[test]
    fn an_add_on_holding_another_backend_is_never_registered() {
        let modules = [
            module("vulkan", "libggml-vulkan.so"),
            // A copy of the Vulkan module under the add-on's name.
            module("cuda", "libggml-cuda.so"),
            module("hip", "libggml-hip.so"),
        ];
        let mut fake = Fake {
            names: vec![("libggml-cuda.so", "Vulkan"), ("libggml-hip.so", "ROCm")],
            ..Fake::default()
        };
        register_gpus(&modules, &mut fake);
        // The bundled module is not asked for a name.
        assert_eq!(
            fake.calls,
            [
                "register libggml-vulkan.so",
                "score libggml-cuda.so",
                "init libggml-cuda.so",
                "version libggml-cuda.so",
                "name libggml-cuda.so",
                "score libggml-hip.so",
                "init libggml-hip.so",
                "version libggml-hip.so",
                "name libggml-hip.so",
                "register libggml-hip.so",
            ]
        );
        // One that cannot be initialised is not registered either.
        let mut unopened = Fake::default();
        register_gpus(&modules[1..2], &mut unopened);
        assert_eq!(
            unopened.calls,
            ["score libggml-cuda.so", "init libggml-cuda.so"]
        );
    }

    #[test]
    fn an_incompatible_add_on_is_neither_run_further_nor_registered() {
        let modules = [
            module("cuda", "libggml-cuda.so"),
            module("hip", "libggml-hip.so"),
        ];
        let mut fake = Fake {
            // CUDA's cannot run here; HIP's is of another API version.
            scores: vec![("libggml-cuda.so", 0), ("libggml-hip.so", 1)],
            names: vec![("libggml-cuda.so", "CUDA"), ("libggml-hip.so", "ROCm")],
            other_version: vec!["libggml-hip.so"],
            ..Fake::default()
        };
        register_gpus(&modules, &mut fake);
        assert_eq!(
            fake.calls,
            [
                "score libggml-cuda.so",
                "score libggml-hip.so",
                "init libggml-hip.so",
                "version libggml-hip.so",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_add_on_directory_or_module_is_refused() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        let file = module_file("cuda");
        write_modules(outside.path(), KEY, &[("cuda", &file)]);

        let (root, bundled) = installation();
        std::fs::create_dir(root.path().join(ADDON_DIRECTORY)).unwrap();
        symlink(outside.path(), addon(&root, "cuda")).unwrap();
        assert!(addons_of(&bundled).is_empty());

        let (root, bundled) = installation();
        let parent = tempfile::tempdir().unwrap();
        write_modules(&parent.path().join("cuda"), KEY, &[("cuda", &file)]);
        symlink(parent.path(), root.path().join(ADDON_DIRECTORY)).unwrap();
        assert!(addons_of(&bundled).is_empty());

        let (root, bundled) = installation();
        install(&root, "cuda", KEY);
        let module = addon(&root, "cuda").join(&file);
        std::fs::remove_file(&module).unwrap();
        symlink(outside.path().join(&file), &module).unwrap();
        assert!(addons_of(&bundled).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_module_is_left_out() {
        let dir = directory(
            &[("libggml-cpu-x.so", b"c"), ("real.so", b"v")],
            &[("cpu", "libggml-cpu-x.so")],
        );
        std::os::unix::fs::symlink("real.so", dir.path().join("libggml-vulkan.so")).unwrap();
        let manifest = std::fs::read_to_string(dir.path().join(MANIFEST_FILE)).unwrap();
        let mut value: Value = serde_json::from_str(&manifest).unwrap();
        value["modules"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!(
            {"backend": "vulkan", "path": "libggml-vulkan.so", "sha256": sha(b"v")}));
        std::fs::write(dir.path().join(MANIFEST_FILE), value.to_string()).unwrap();
        assert_eq!(
            names(&verify(dir.path(), KEY).unwrap()),
            ["libggml-cpu-x.so"]
        );
    }

    // macOS file systems refuse names that are not valid UTF-8.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_directory_whose_name_is_not_utf8_works() {
        use std::os::unix::ffi::OsStrExt;
        let parent = tempfile::tempdir().unwrap();
        let odd = parent.path().join(std::ffi::OsStr::from_bytes(b"b\xFFd"));
        std::fs::create_dir(&odd).unwrap();
        let source = directory(
            &[("libggml-cpu-x.so", b"c")],
            &[("cpu", "libggml-cpu-x.so")],
        );
        for name in ["libggml-cpu-x.so", MANIFEST_FILE] {
            std::fs::copy(source.path().join(name), odd.join(name)).unwrap();
        }
        let modules = verify(&odd, KEY).unwrap();
        assert_eq!(modules[0].path, odd.join("libggml-cpu-x.so"));
    }

    fn module(backend: &str, file: &str) -> Module {
        Module {
            backend: backend.into(),
            path: PathBuf::from(file),
        }
    }

    /// Records what was asked; `scores` by file name, `fail` names that do not
    /// register, `device` whether a CPU device exists after the CPU, `names`
    /// the backend each file holds.
    #[derive(Default)]
    struct Fake {
        scores: Vec<(&'static str, i32)>,
        names: Vec<(&'static str, &'static str)>,
        fail: Vec<&'static str>,
        other_version: Vec<&'static str>,
        device: bool,
        calls: Vec<String>,
    }

    impl Loader for Fake {
        /// The file name of the module.
        type Registry = String;
        fn score(&mut self, module: &Module) -> Option<i32> {
            let name = module.path.to_str().unwrap();
            self.calls.push(format!("score {name}"));
            self.scores.iter().find(|s| s.0 == name).map(|s| s.1)
        }
        /// Fails for a module with no name given.
        fn init(&mut self, module: &Module) -> Result<String, String> {
            let name = module.path.to_str().unwrap();
            self.calls.push(format!("init {name}"));
            self.names
                .iter()
                .find(|n| n.0 == name)
                .map(|n| n.0.to_owned())
                .ok_or_else(|| "cannot be opened".into())
        }
        fn is_compatible(&mut self, registry: &String) -> bool {
            self.calls.push(format!("version {registry}"));
            !self.other_version.contains(&registry.as_str())
        }
        fn name(&mut self, registry: &String) -> Vec<u8> {
            self.calls.push(format!("name {registry}"));
            let name = self.names.iter().find(|n| n.0 == registry).unwrap().1;
            name.as_bytes().to_vec()
        }
        fn register(&mut self, module: &Module) -> bool {
            let name = module.path.to_str().unwrap();
            self.calls.push(format!("register {name}"));
            !self.fail.contains(&name)
        }
        fn has_cpu_device(&mut self) -> bool {
            self.calls.push("device".into());
            self.device
        }
    }

    fn modules() -> [Module; 4] {
        [
            module("vulkan", "libggml-vulkan.so"),
            module("cpu", "libggml-cpu-avx512.so"),
            module("cpu", "libggml-cpu-avx2.so"),
            module("cpu", "libggml-cpu-sse42.so"),
        ]
    }

    #[test]
    fn the_best_scoring_cpu_variant_is_the_only_one_registered() {
        let mut fake = Fake {
            scores: vec![
                ("libggml-cpu-avx512.so", 0),
                ("libggml-cpu-avx2.so", 9),
                ("libggml-cpu-sse42.so", 3),
            ],
            device: true,
            ..Fake::default()
        };
        let registered = |fake: &Fake| -> Vec<String> {
            fake.calls
                .iter()
                .filter(|c| c.starts_with("register"))
                .cloned()
                .collect()
        };
        register_cpu(&modules(), &mut fake).unwrap();
        // The CPU alone does not open a GPU library, not even to score it.
        assert_eq!(registered(&fake), ["register libggml-cpu-avx2.so"]);
        assert!(!fake.calls.iter().any(|c| c.contains("vulkan")));
        register_gpus(&modules(), &mut fake);
        assert_eq!(
            registered(&fake),
            ["register libggml-cpu-avx2.so", "register libggml-vulkan.so"]
        );
    }

    #[test]
    fn the_plain_cpu_file_is_the_fallback_without_a_score() {
        let all = [
            module("cpu", "libggml-cpu-a.so"),
            module("cpu", "libggml-cpu.so"),
        ];
        let mut fake = Fake {
            device: true,
            ..Fake::default()
        };
        register_cpu(&all, &mut fake).unwrap();
        assert!(fake.calls.contains(&"register libggml-cpu.so".to_owned()));
        let mut none = Fake::default();
        assert!(register_cpu(&[module("cpu", "libggml-cpu-a.so")], &mut none).is_err());
        assert!(!none.calls.iter().any(|c| c.starts_with("register")));
    }

    #[test]
    fn a_cpu_that_cannot_be_registered_is_an_error() {
        let scores = vec![("libggml-cpu-avx2.so", 9)];
        // No CPU module this processor can run.
        let mut unscored = Fake::default();
        assert!(register_cpu(&modules(), &mut unscored).is_err());
        // The CPU module is refused.
        let mut refused = Fake {
            scores: scores.clone(),
            fail: vec!["libggml-cpu-avx2.so"],
            device: true,
            ..Fake::default()
        };
        assert!(register_cpu(&modules(), &mut refused).is_err());
        // The CPU registers but leaves no device.
        let mut no_device = Fake {
            scores,
            device: false,
            ..Fake::default()
        };
        assert!(register_cpu(&modules(), &mut no_device).is_err());
    }

    #[test]
    fn a_gpu_module_that_fails_to_load_does_not_stop_the_next() {
        let mut fake = Fake {
            fail: vec!["libggml-vulkan.so"],
            ..Fake::default()
        };
        let gpus = [
            module("vulkan", "libggml-vulkan.so"),
            module("metal", "libggml-metal.so"),
        ];
        register_gpus(&gpus, &mut fake);
        assert_eq!(
            fake.calls,
            ["register libggml-vulkan.so", "register libggml-metal.so"]
        );
    }
}
