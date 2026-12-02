// SPDX-License-Identifier: MPL-2.0
//! The model file: which one, where it is kept and whether it is there.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{CancelToken, Error};

const CHUNK: usize = 64 * 1024;

pub(crate) enum HashError {
    Cancelled,
    Io(io::Error),
}

/// Lowercase hex SHA-256 of the next `total` bytes of `file` (it stops early
/// at the end of the file). `progress` gets the bytes read so far after each
/// chunk. `cancel` is looked at before each chunk.
pub(crate) fn hash(
    file: &mut File,
    total: u64,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(u64),
) -> Result<String, HashError> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; CHUNK];
    let mut done = 0u64;
    while done < total {
        if cancel.is_cancelled() {
            return Err(HashError::Cancelled);
        }
        let want = buffer.len().min((total - done) as usize);
        let read = file.read(&mut buffer[..want]).map_err(HashError::Io)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        done += read as u64;
        progress(done);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// What tells one file state from another without reading it: size,
/// modification time and the time of the last change of the file itself (which
/// a rewritten file with a restored modification time still moves), plus the
/// device and inode on Unix.
fn identity(meta: &fs::Metadata) -> String {
    let nanos = |time: io::Result<std::time::SystemTime>| {
        time.ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos())
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{} {} {}.{} {}.{}",
            meta.len(),
            nanos(meta.modified()),
            meta.ctime(),
            meta.ctime_nsec(),
            meta.dev(),
            meta.ino()
        )
    }
    #[cfg(not(unix))]
    {
        format!(
            "{} {} {}",
            meta.len(),
            nanos(meta.modified()),
            nanos(meta.created())
        )
    }
}

/// A downloadable GGUF file, pinned by repository commit so the URL always
/// serves the bytes `sha256` describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelSpec {
    pub repo: &'static str,
    pub revision: &'static str,
    pub file_name: &'static str,
    pub bytes: u64,
    /// Lowercase hex SHA-256 of the file.
    pub sha256: &'static str,
}

/// PLaMo 3 Translate 0.8B, Q4_K_M (about 547 MiB): the smallest file the
/// publisher recommends. The pinned commit is the one of the repository
/// whose `LICENSE/en` and `LICENSE/ja` the consent text summarizes.
pub const PLAMO_3_TRANSLATE_0_8B: ModelSpec = ModelSpec {
    repo: "pfnet/plamo-3-translate-0.8b-GGUF",
    revision: "7de4409f84a9d70e3a5e87b81e84883d49f77b58",
    file_name: "plamo-3-translate-0.8b-Q4_K_M.gguf",
    bytes: 573_126_848,
    sha256: "70891ec70dc7ab4205745a38307867c2881b99239f20327927633abfe4bc9ec6",
};

/// PLaMo 3 Translate 2B, Q4_K_M (about 1.8 GB). Same license texts as the
/// 0.8B (the files of `LICENSE/` have the same SHA-256 in all four
/// repositories at their pinned commits, checked on 2026-12-02).
pub const PLAMO_3_TRANSLATE_2B: ModelSpec = ModelSpec {
    repo: "pfnet/plamo-3-translate-2b-GGUF",
    revision: "caf0267797e8a4ae418e7d8c480746be2ea6040c",
    file_name: "plamo-3-translate-2b-Q4_K_M.gguf",
    bytes: 1_807_203_040,
    sha256: "1ffd9073afcc70e35ccc942428aa2b73d7aa2b9ea779bf504b775369e0276c13",
};

/// PLaMo 3 Translate 8B, Q4_K_M (about 5.3 GB).
pub const PLAMO_3_TRANSLATE_8B: ModelSpec = ModelSpec {
    repo: "pfnet/plamo-3-translate-8b-GGUF",
    revision: "724c63780fbdbd821c86d7b3378a630b10176246",
    file_name: "plamo-3-translate-8b-Q4_K_M.gguf",
    bytes: 5_280_445_728,
    sha256: "94e5d3f91b421f7c8900ddaac27b11a19f7441426c954bbb25a2fd60a1640187",
};

/// PLaMo 3 Translate 31B, Q4_K_M (about 19.5 GB).
pub const PLAMO_3_TRANSLATE_31B: ModelSpec = ModelSpec {
    repo: "pfnet/plamo-3-translate-31b-GGUF",
    revision: "7d170d025221a9301f2eec5e38cb3d2361814339",
    file_name: "plamo-3-translate-31b-Q4_K_M.gguf",
    bytes: 19_526_593_952,
    sha256: "47788c3eb71b830919a8454022381de943a43edfab65dad9e742997028d1f9df",
};

/// One of the four sizes the app can use. Only Q4_K_M files are offered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ModelId {
    #[default]
    Plamo0_8b,
    Plamo2b,
    Plamo8b,
    Plamo31b,
}

impl ModelId {
    pub const ALL: [ModelId; 4] = [
        ModelId::Plamo0_8b,
        ModelId::Plamo2b,
        ModelId::Plamo8b,
        ModelId::Plamo31b,
    ];

    /// The name on the command line (`--model`) and in the socket protocol.
    pub const fn code(self) -> &'static str {
        match self {
            ModelId::Plamo0_8b => "0.8b",
            ModelId::Plamo2b => "2b",
            ModelId::Plamo8b => "8b",
            ModelId::Plamo31b => "31b",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|model| model.code() == code)
    }

    pub const fn spec(self) -> ModelSpec {
        match self {
            ModelId::Plamo0_8b => PLAMO_3_TRANSLATE_0_8B,
            ModelId::Plamo2b => PLAMO_3_TRANSLATE_2B,
            ModelId::Plamo8b => PLAMO_3_TRANSLATE_8B,
            ModelId::Plamo31b => PLAMO_3_TRANSLATE_31B,
        }
    }
}

/// The official texts of the PLaMo Community License.
pub const LICENSE_URL_EN: &str = "https://plamo.preferredai.jp/info/plamo-community-license-en";
pub const LICENSE_URL_JA: &str = "https://plamo.preferredai.jp/info/plamo-community-license-ja";

impl ModelSpec {
    pub fn url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            self.repo, self.revision, self.file_name
        )
    }
}

/// The directory the model is kept in.
#[derive(Clone, Debug)]
pub struct ModelStore {
    directory: PathBuf,
    spec: ModelSpec,
}

impl ModelStore {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self::with_spec(directory, PLAMO_3_TRANSLATE_0_8B)
    }

    /// The store of one of the four models.
    pub fn for_model(directory: impl Into<PathBuf>, model: ModelId) -> Self {
        Self::with_spec(directory, model.spec())
    }

    pub fn with_spec(directory: impl Into<PathBuf>, spec: ModelSpec) -> Self {
        Self {
            directory: directory.into(),
            spec,
        }
    }

    pub fn spec(&self) -> &ModelSpec {
        &self.spec
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The finished file. It is only ever put there by a download whose
    /// SHA-256 matched, by a rename.
    pub fn path(&self) -> PathBuf {
        self.directory.join(self.spec.file_name)
    }

    /// The partial file of a download in progress or interrupted.
    pub fn partial_path(&self) -> PathBuf {
        self.directory.join(format!("{}.part", self.spec.file_name))
    }

    /// The small record that says which file was verified (#1205).
    pub fn record_path(&self) -> PathBuf {
        self.directory
            .join(format!("{}.verified", self.spec.file_name))
    }

    /// Whether the finished file is there with the expected size. This is a
    /// cheap check for the UI thread and does **not** say the content is
    /// right: [`ModelStore::verify`] does, and the worker calls it before the
    /// file reaches llama.cpp.
    pub fn is_installed(&self) -> bool {
        fs::metadata(self.path()).is_ok_and(|meta| meta.is_file() && meta.len() == self.spec.bytes)
    }

    /// Checks the finished file against the SHA-256 of its [`ModelSpec`]
    /// before it is loaded (#1205). Blocks (reads the whole file the first
    /// time); run it on a background thread. `cancel` is looked at between
    /// chunks.
    ///
    /// A successful check is recorded next to the file (`<file>.verified`:
    /// the hash and the file's size, modification and change time, and on
    /// Unix its device and inode). The record is trusted only while the file
    /// still has that identity, so an unchanged file is hashed once, not at
    /// every load, and a file that was replaced or rewritten is hashed again.
    /// A missing, unreadable or foreign record means "hash it".
    ///
    /// Limits: the record is a cache, not a defence against the same user on
    /// purpose (they can write the record too). And the file is opened again by
    /// llama.cpp after this returns, so a swap in between is not detected
    /// (the same user, or a process running as them, can do that anyway).
    ///
    /// Nothing is deleted on a mismatch; the user removes the file in the
    /// settings and downloads it again.
    pub fn verify(&self, cancel: &CancelToken) -> Result<(), Error> {
        let path = self.path();
        let meta = fs::metadata(&path)
            .ok()
            .filter(|meta| meta.is_file() && meta.len() == self.spec.bytes)
            .ok_or(Error::NoModel)?;
        if self.recorded(&meta) {
            return Ok(());
        }
        let io_error =
            |error: io::Error| Error::Engine(format!("could not read the model: {error}"));
        let mut file = File::open(&path).map_err(io_error)?;
        // The identity before the hash is what gets recorded; the hash is of
        // the bytes read through this handle.
        let before = file.metadata().map_err(io_error)?;
        if before.len() != self.spec.bytes || identity(&before) != identity(&meta) {
            return Err(Error::Engine(
                "the model file changed while it was checked".into(),
            ));
        }
        let digest =
            hash(&mut file, self.spec.bytes, cancel, &mut |_| {}).map_err(|error| match error {
                HashError::Cancelled => Error::Cancelled,
                HashError::Io(error) => io_error(error),
            })?;
        let after = file.metadata().map_err(io_error)?;
        if identity(&after) != identity(&before) {
            return Err(Error::Engine(
                "the model file changed while it was checked".into(),
            ));
        }
        if digest != self.spec.sha256 {
            let _ = fs::remove_file(self.record_path());
            return Err(Error::Engine(format!(
                "the model file {} does not match its official SHA-256 (it is damaged or was \
                 replaced). It was not loaded and not deleted: remove the model in the \
                 translation settings and download it again",
                self.spec.file_name
            )));
        }
        self.write_record(&after);
        Ok(())
    }

    fn recorded(&self, meta: &fs::Metadata) -> bool {
        fs::read_to_string(self.record_path())
            .is_ok_and(|text| text.trim_end() == self.record_line(meta))
    }

    fn record_line(&self, meta: &fs::Metadata) -> String {
        format!("{} {}", self.spec.sha256, identity(meta))
    }

    /// Records that the file as it is now matches the spec. Called with a hash
    /// just computed (download, [`ModelStore::verify`]). Best effort: without
    /// a record the file is hashed again next time.
    pub(crate) fn write_record(&self, meta: &fs::Metadata) {
        if let Err(error) = fs::write(self.record_path(), self.record_line(meta)) {
            log::debug!("could not record the verified model: {error}");
        }
    }

    /// [`ModelStore::write_record`] for the finished file as it is on disk.
    pub(crate) fn record_finished(&self) {
        if let Ok(meta) = fs::metadata(self.path()) {
            self.write_record(&meta);
        }
    }

    /// Size of the partial file, if any (what a resumed download continues
    /// from).
    pub fn partial_bytes(&self) -> u64 {
        fs::metadata(self.partial_path()).map_or(0, |meta| meta.len())
    }

    /// Deletes the finished file and any partial one. Missing files are fine.
    pub fn remove(&self) -> io::Result<()> {
        for path in [self.record_path(), self.path(), self.partial_path()] {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_is_pinned_to_the_revision() {
        assert_eq!(
            PLAMO_3_TRANSLATE_0_8B.url(),
            "https://huggingface.co/pfnet/plamo-3-translate-0.8b-GGUF/resolve/\
             7de4409f84a9d70e3a5e87b81e84883d49f77b58/plamo-3-translate-0.8b-Q4_K_M.gguf"
        );
    }

    #[test]
    fn every_model_has_its_own_pinned_file() {
        let mut names = Vec::new();
        for model in ModelId::ALL {
            let spec = model.spec();
            assert_eq!(ModelId::from_code(model.code()), Some(model));
            assert_eq!(spec.sha256.len(), 64);
            assert!(spec.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(spec.file_name.ends_with("-Q4_K_M.gguf"));
            assert_eq!(spec.revision.len(), 40);
            assert!(spec.bytes > 0);
            names.push(spec.file_name);
        }
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 4);
        // The 0.8B that is already on disk keeps its file and size.
        assert_eq!(ModelId::default(), ModelId::Plamo0_8b);
        assert_eq!(ModelId::default().spec(), PLAMO_3_TRANSLATE_0_8B);
        assert_eq!(ModelId::from_code("3b"), None);
    }

    #[test]
    fn models_in_one_directory_do_not_share_files() {
        let dir = tempfile::tempdir().unwrap();
        let small = ModelStore::for_model(dir.path(), ModelId::Plamo0_8b);
        let big = ModelStore::for_model(dir.path(), ModelId::Plamo2b);
        assert_ne!(small.path(), big.path());
        assert_ne!(small.partial_path(), big.partial_path());
    }

    #[test]
    fn installed_needs_the_exact_size_and_remove_clears_both_files() {
        let dir = tempfile::tempdir().unwrap();
        let spec = ModelSpec {
            bytes: 4,
            ..PLAMO_3_TRANSLATE_0_8B
        };
        let store = ModelStore::with_spec(dir.path(), spec);
        assert!(!store.is_installed());
        fs::write(store.path(), b"123").unwrap();
        assert!(!store.is_installed());
        fs::write(store.path(), b"1234").unwrap();
        fs::write(store.partial_path(), b"12").unwrap();
        assert!(store.is_installed());
        assert_eq!(store.partial_bytes(), 2);
        store.remove().unwrap();
        assert!(!store.is_installed());
        assert_eq!(store.partial_bytes(), 0);
        store.remove().unwrap();
    }

    const BODY: &[u8] = b"synthetic model";

    fn digest(bytes: &[u8]) -> &'static str {
        let hex: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Box::leak(hex.into_boxed_str())
    }

    fn store_of(dir: &Path, model: ModelId, body: &[u8]) -> ModelStore {
        let spec = ModelSpec {
            bytes: body.len() as u64,
            sha256: digest(BODY),
            ..model.spec()
        };
        let store = ModelStore::with_spec(dir, spec);
        fs::write(store.path(), body).unwrap();
        store
    }

    fn engine_message(result: Result<(), Error>) -> String {
        match result {
            Err(Error::Engine(message)) => message,
            other => panic!("expected an engine error, got {other:?}"),
        }
    }

    #[test]
    fn verify_accepts_the_right_file_and_records_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_of(dir.path(), ModelId::Plamo0_8b, BODY);
        store.verify(&CancelToken::new()).unwrap();
        assert!(store.record_path().exists());
        // Unchanged: the record is enough, so even a cancelled token (which
        // a hash would notice) passes.
        let cancelled = CancelToken::new();
        cancelled.cancel();
        store.verify(&cancelled).unwrap();
    }

    #[test]
    fn verify_refuses_a_same_size_file_without_deleting_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut bad = BODY.to_vec();
        bad[0] ^= 1;
        let store = store_of(dir.path(), ModelId::Plamo0_8b, &bad);
        let message = engine_message(store.verify(&CancelToken::new()));
        assert!(message.contains("download it again"), "{message}");
        assert!(store.path().exists());
        assert!(!store.record_path().exists());
    }

    #[test]
    fn verify_hashes_again_after_the_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_of(dir.path(), ModelId::Plamo0_8b, BODY);
        store.verify(&CancelToken::new()).unwrap();
        // Same size, different bytes: the record no longer fits the file.
        let mut bad = BODY.to_vec();
        bad[3] ^= 1;
        fs::remove_file(store.path()).unwrap();
        fs::write(store.path(), &bad).unwrap();
        engine_message(store.verify(&CancelToken::new()));
        assert!(!store.record_path().exists());
        // Restored: verified again and recorded.
        fs::write(store.path(), BODY).unwrap();
        store.verify(&CancelToken::new()).unwrap();
        assert!(store.record_path().exists());
    }

    #[test]
    fn a_record_of_another_hash_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_of(dir.path(), ModelId::Plamo0_8b, BODY);
        store.verify(&CancelToken::new()).unwrap();
        let record = fs::read_to_string(store.record_path()).unwrap();
        let (_, identity) = record.split_once(' ').unwrap();
        let mut bad = BODY.to_vec();
        bad[0] ^= 1;
        let other = store_of(dir.path(), ModelId::Plamo0_8b, &bad);
        fs::write(
            other.record_path(),
            format!("{} {identity}", "0".repeat(64)),
        )
        .unwrap();
        engine_message(other.verify(&CancelToken::new()));
        fs::write(other.record_path(), "garbage").unwrap();
        engine_message(other.verify(&CancelToken::new()));
    }

    #[test]
    fn verify_state_is_kept_per_model() {
        let dir = tempfile::tempdir().unwrap();
        let good = store_of(dir.path(), ModelId::Plamo0_8b, BODY);
        let mut bad = BODY.to_vec();
        bad[0] ^= 1;
        let broken = store_of(dir.path(), ModelId::Plamo2b, &bad);
        good.verify(&CancelToken::new()).unwrap();
        engine_message(broken.verify(&CancelToken::new()));
        assert_ne!(good.record_path(), broken.record_path());
        assert!(good.record_path().exists());
        good.verify(&CancelToken::new()).unwrap();
    }

    #[test]
    fn verify_reports_a_missing_or_short_file_and_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_of(dir.path(), ModelId::Plamo0_8b, BODY);
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(matches!(store.verify(&cancelled), Err(Error::Cancelled)));
        assert!(!store.record_path().exists());
        fs::write(store.path(), b"short").unwrap();
        assert!(matches!(
            store.verify(&CancelToken::new()),
            Err(Error::NoModel)
        ));
        store.remove().unwrap();
        assert!(matches!(
            store.verify(&CancelToken::new()),
            Err(Error::NoModel)
        ));
    }

    #[test]
    fn remove_deletes_the_record() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_of(dir.path(), ModelId::Plamo0_8b, BODY);
        store.verify(&CancelToken::new()).unwrap();
        store.remove().unwrap();
        assert!(!store.record_path().exists());
    }
}
