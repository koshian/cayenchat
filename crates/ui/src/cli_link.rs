// SPDX-License-Identifier: GPL-3.0-only
//! The `cayenslate` link of the macOS settings (#1179): a symbolic link to
//! the app's executable in `~/.local/bin`, made and removed by the user's
//! own choice in Settings > Experimental. The executable decides what to do
//! by the name it was started with (`cli::translate_arguments`). Nothing is
//! written outside the user's home, and a file that is not our link is never
//! touched.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::io;
use std::path::{Path, PathBuf};

/// What is at the link's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Nothing is there.
    Missing,
    /// A link that is known to lead to this executable.
    Installed,
    /// Anything else (another file, a link to another installation, a link
    /// whose target is gone or cannot be checked): it is never touched.
    Occupied,
}

/// `~/.local/bin/cayenslate`.
pub fn link_path() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").filter(|home| !home.is_empty())?);
    Some(
        home.join(".local")
            .join("bin")
            .join(crate::cli::COMMAND_NAME),
    )
}

#[cfg(unix)]
pub fn status(link: &Path, executable: &Path) -> Status {
    match std::fs::symlink_metadata(link) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Status::Missing,
        Ok(metadata) if metadata.file_type().is_symlink() => match std::fs::read_link(link) {
            // A relative target is relative to the link's directory.
            Ok(target) if link.parent().unwrap_or(Path::new("")).join(&target) == executable => {
                Status::Installed
            }
            _ => Status::Occupied,
        },
        // Not a link, or not even readable: not ours.
        _ => Status::Occupied,
    }
}

/// Makes the link where nothing is.
#[cfg(unix)]
pub fn install(link: &Path, executable: &Path) -> io::Result<()> {
    match status(link, executable) {
        Status::Installed => return Ok(()),
        Status::Occupied => return Err(io::ErrorKind::AlreadyExists.into()),
        Status::Missing => {
            if let Some(directory) = link.parent() {
                std::fs::create_dir_all(directory)?;
            }
        }
    }
    std::os::unix::fs::symlink(executable, link)
}

/// Removes the link when it leads to this executable.
#[cfg(unix)]
pub fn remove(link: &Path, executable: &Path) -> io::Result<()> {
    match status(link, executable) {
        Status::Missing => Ok(()),
        Status::Occupied => Err(io::ErrorKind::AlreadyExists.into()),
        Status::Installed => std::fs::remove_file(link),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A link that must be left as it is, by status, install and remove.
    fn assert_kept(link: &Path, app: &Path) {
        assert_eq!(status(link, app), Status::Occupied);
        assert!(install(link, app).is_err());
        assert!(remove(link, app).is_err());
        assert!(std::fs::symlink_metadata(link).is_ok());
    }

    #[test]
    fn only_a_link_to_this_executable_is_made_and_removed() {
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("bin").join("cayenslate");
        let app = Path::new("/Applications/CayenChat");
        assert_eq!(status(&link, app), Status::Missing);
        install(&link, app).unwrap();
        assert_eq!(status(&link, app), Status::Installed);
        assert_eq!(std::fs::read_link(&link).unwrap(), app);
        install(&link, app).unwrap();
        // The app moved: the old link is not ours to replace or remove.
        assert_kept(&link, Path::new("/Elsewhere/CayenChat"));
        remove(&link, app).unwrap();
        assert_eq!(status(&link, app), Status::Missing);
        remove(&link, app).unwrap();

        // A relative link to this executable is read from the link's directory.
        let bin = directory.path().join("bin");
        let relative = directory.path().join("Here").join("CayenChat");
        std::os::unix::fs::symlink("../Here/CayenChat", &link).unwrap();
        assert_eq!(
            status(&link, &bin.join("../Here/CayenChat")),
            Status::Installed
        );
        assert_eq!(status(&link, &relative), Status::Occupied);
        std::fs::remove_file(&link).unwrap();

        std::fs::write(&link, "mine").unwrap();
        assert_kept(&link, app);
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "mine");
    }

    #[test]
    fn a_link_to_another_installation_is_kept() {
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("cayenslate");
        let app = Path::new("/Applications/CayenChat");
        let other = directory.path().join("Other").join("CayenChat");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, "").unwrap();
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert_kept(&link, app);
        assert_eq!(std::fs::read_link(&link).unwrap(), other);
        // The same relative to the link's directory, and one that leads nowhere.
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("Other/CayenChat", &link).unwrap();
        assert_kept(&link, app);
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/usr/bin/other", &link).unwrap();
        assert_kept(&link, app);
    }

    #[test]
    fn a_link_whose_target_cannot_be_checked_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("cayenslate");
        let app = Path::new("/Applications/CayenChat");
        let closed = directory.path().join("Closed");
        std::fs::create_dir(&closed).unwrap();
        std::fs::write(closed.join("CayenChat"), "").unwrap();
        std::os::unix::fs::symlink("Closed/CayenChat", &link).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_kept(&link, app);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            Path::new("Closed/CayenChat")
        );
    }
}
