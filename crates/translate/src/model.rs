// SPDX-License-Identifier: MPL-2.0
//! The model file: which one, where it is kept and whether it is there.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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

    /// Whether the finished file is there with the expected size. The hash was
    /// checked when it was downloaded; checking it on every use would read
    /// half a gigabyte.
    pub fn is_installed(&self) -> bool {
        fs::metadata(self.path()).is_ok_and(|meta| meta.is_file() && meta.len() == self.spec.bytes)
    }

    /// Size of the partial file, if any (what a resumed download continues
    /// from).
    pub fn partial_bytes(&self) -> u64 {
        fs::metadata(self.partial_path()).map_or(0, |meta| meta.len())
    }

    /// Deletes the finished file and any partial one. Missing files are fine.
    pub fn remove(&self) -> io::Result<()> {
        for path in [self.path(), self.partial_path()] {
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
}
