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
        // The file system resolves the link (a relative target from the
        // link's directory); only a link that is seen to reach this very
        // executable is ours. Whatever cannot be resolved or checked (a
        // missing or unreadable target, a path that merely looks the same)
        // is not.
        Ok(metadata) if metadata.file_type().is_symlink() => {
            // `canonicalize` may drop a trailing `/` (macOS `realpath`), so
            // the target as written must also be reachable by itself.
            match (
                std::fs::metadata(link),
                std::fs::canonicalize(link),
                std::fs::canonicalize(executable),
            ) {
                (Ok(_), Ok(reached), Ok(own)) if reached == own => Status::Installed,
                _ => Status::Occupied,
            }
        }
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

    /// An executable file at `directory/name/CayenChat`.
    fn executable(directory: &Path, name: &str) -> PathBuf {
        let path = directory.join(name).join("CayenChat");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
        path
    }

    #[test]
    fn only_a_link_to_this_executable_is_made_and_removed() {
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("bin").join("cayenslate");
        let app = executable(directory.path(), "Here");
        assert_eq!(status(&link, &app), Status::Missing);
        install(&link, &app).unwrap();
        assert_eq!(status(&link, &app), Status::Installed);
        assert_eq!(std::fs::read_link(&link).unwrap(), app);
        install(&link, &app).unwrap();
        remove(&link, &app).unwrap();
        assert_eq!(status(&link, &app), Status::Missing);
        remove(&link, &app).unwrap();

        // A relative link that reaches it is read from the link's directory.
        std::os::unix::fs::symlink("../Here/CayenChat", &link).unwrap();
        assert_eq!(status(&link, &app), Status::Installed);
        remove(&link, &app).unwrap();
        assert_eq!(status(&link, &app), Status::Missing);

        // A path that only looks the same, but cannot be reached.
        let mut shaped = app.clone().into_os_string();
        shaped.push("/");
        std::os::unix::fs::symlink(&shaped, &link).unwrap();
        assert_kept(&link, &app);
        std::fs::remove_file(&link).unwrap();

        std::fs::write(&link, "mine").unwrap();
        assert_kept(&link, &app);
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "mine");
    }

    #[test]
    fn a_link_to_another_installation_is_kept() {
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("cayenslate");
        let app = executable(directory.path(), "Here");
        let other = executable(directory.path(), "Other");
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert_kept(&link, &app);
        assert_eq!(std::fs::read_link(&link).unwrap(), other);
        // The same relative to the link's directory, and one that leads nowhere.
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("Other/CayenChat", &link).unwrap();
        assert_kept(&link, &app);
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/usr/bin/other", &link).unwrap();
        assert_kept(&link, &app);
    }

    #[test]
    fn a_link_whose_target_cannot_be_checked_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("cayenslate");
        // The link's text equals this executable's path, but the directory
        // in between cannot be searched, so it is not seen to reach it.
        let app = executable(directory.path(), "Closed");
        std::os::unix::fs::symlink(&app, &link).unwrap();
        let closed = app.parent().unwrap();
        std::fs::set_permissions(closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_kept(&link, &app);
        std::fs::set_permissions(closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), app);
    }
}
