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
}
