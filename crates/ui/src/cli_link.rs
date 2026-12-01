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
    /// A link to this executable.
    Installed,
    /// A link to an executable of the same name that is no longer there (the
    /// app was moved or removed): it can be replaced.
    Stale,
    /// Something that is not our link (another file, or a link to another
    /// program); it is left alone.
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
        Err(_) => Status::Missing,
        Ok(metadata) if metadata.file_type().is_symlink() => {
            match std::fs::read_link(link) {
                Ok(target) if target == executable => Status::Installed,
                // Ours only when it points to where the app was and no longer
                // is: a link to another program that exists, even another
                // installation of the app, was somebody's choice and stays.
                // A relative target is relative to the link's directory.
                Ok(target)
                    if target.file_name() == executable.file_name()
                        && !link
                            .parent()
                            .unwrap_or(Path::new(""))
                            .join(&target)
                            .exists() =>
                {
                    Status::Stale
                }
                _ => Status::Occupied,
            }
        }
        Ok(_) => Status::Occupied,
    }
}

/// Makes the link, replacing a stale one.
#[cfg(unix)]
pub fn install(link: &Path, executable: &Path) -> io::Result<()> {
    match status(link, executable) {
        Status::Installed => return Ok(()),
        Status::Occupied => return Err(io::ErrorKind::AlreadyExists.into()),
        Status::Stale => std::fs::remove_file(link)?,
        Status::Missing => {
            if let Some(directory) = link.parent() {
                std::fs::create_dir_all(directory)?;
            }
        }
    }
    std::os::unix::fs::symlink(executable, link)
}

/// Removes the link when it is ours (a link, not another file).
#[cfg(unix)]
pub fn remove(link: &Path, executable: &Path) -> io::Result<()> {
    match status(link, executable) {
        Status::Missing => Ok(()),
        Status::Occupied => Err(io::ErrorKind::AlreadyExists.into()),
        Status::Installed | Status::Stale => std::fs::remove_file(link),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_link_is_made_replaced_and_removed_but_other_files_stay() {
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("bin").join("cayenslate");
        let (app, moved) = (
            Path::new("/Applications/CayenChat"),
            Path::new("/Elsewhere/CayenChat"),
        );
        assert_eq!(status(&link, app), Status::Missing);
        install(&link, app).unwrap();
        assert_eq!(status(&link, app), Status::Installed);
        assert_eq!(std::fs::read_link(&link).unwrap(), app);
        install(&link, app).unwrap();
        // The app moved: the old link is replaced.
        assert_eq!(status(&link, moved), Status::Stale);
        install(&link, moved).unwrap();
        assert_eq!(status(&link, moved), Status::Installed);
        remove(&link, moved).unwrap();
        assert_eq!(status(&link, moved), Status::Missing);
        remove(&link, moved).unwrap();

        std::fs::write(&link, "mine").unwrap();
        assert_eq!(status(&link, app), Status::Occupied);
        assert!(install(&link, app).is_err());
        assert!(remove(&link, app).is_err());
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "mine");

        // A link to another installation that is there is somebody's choice.
        let other = directory.path().join("Other").join("CayenChat");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, "").unwrap();
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert_eq!(status(&link, app), Status::Occupied);
        assert!(install(&link, app).is_err());
        assert!(remove(&link, app).is_err());
        assert_eq!(std::fs::read_link(&link).unwrap(), other);

        // The same holds for a relative link, which is read from the link's
        // own directory, not from the working directory.
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("../Other/CayenChat", &link).unwrap();
        assert_eq!(status(&link, app), Status::Occupied);
        assert!(install(&link, app).is_err());
        assert!(remove(&link, app).is_err());
        assert!(std::fs::symlink_metadata(&link).is_ok());

        // Somebody else's link to another program is not ours either.
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/usr/bin/other", &link).unwrap();
        assert_eq!(status(&link, app), Status::Occupied);
        assert!(install(&link, app).is_err());
        assert!(remove(&link, app).is_err());
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            Path::new("/usr/bin/other")
        );
    }
}
