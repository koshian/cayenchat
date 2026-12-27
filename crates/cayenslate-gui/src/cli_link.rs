// SPDX-License-Identifier: GPL-3.0-only
//! The `cayenslate` link of the macOS settings (#1179, #2080): a symbolic
//! link in `~/.local/bin` to the command inside `Cayenslate.app`, made and
//! removed by the user's own choice. Nothing is written outside the user's
//! home. A file or link that is neither ours nor the one CayenChat used to
//! make is never touched.

use std::io;
use std::path::{Path, PathBuf};

/// The command's file name, beside the window's and as the link's.
const COMMAND: &str = "cayenslate";

/// What is at the link's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Nothing is there.
    Missing,
    /// A link that is known to lead to this install's command.
    Installed,
    /// The link an earlier CayenChat made to itself: it may be replaced.
    CayenChat,
    /// Anything else (another file, a link to another installation, a link
    /// whose target is gone or cannot be checked): it is never touched.
    Occupied,
}

/// Where the link goes and what it points to.
#[derive(Clone, Debug)]
pub struct Paths {
    pub link: PathBuf,
    pub command: PathBuf,
}

/// `~/.local/bin/cayenslate` and the command beside this program; `None`
/// without a home directory or the command.
pub fn paths() -> Option<Paths> {
    let home = PathBuf::from(std::env::var_os("HOME").filter(|home| !home.is_empty())?);
    let command = std::env::current_exe().ok()?.with_file_name(COMMAND);
    command.is_file().then(|| Paths {
        link: home.join(".local").join("bin").join(COMMAND),
        command,
    })
}

/// Whether `target` is an executable of a CayenChat app bundle, as the links
/// CayenChat made spell it. The app may have been moved or removed since.
fn is_cayenchat(target: &Path) -> bool {
    // The text as written: `Path::components` would overlook a trailing `/`
    // or `/.`, which CayenChat never wrote.
    let bundle = target
        .as_os_str()
        .as_encoded_bytes()
        .strip_suffix(b".app/Contents/MacOS/CayenChat");
    target.is_absolute() && bundle.is_some_and(|bundle| !bundle.ends_with(b"/"))
}

pub fn status(paths: &Paths) -> Status {
    let link = &paths.link;
    match std::fs::symlink_metadata(link) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Status::Missing,
        // The file system resolves the link (a relative target from the
        // link's directory); only a link that is seen to reach this very
        // command is ours. Whatever cannot be resolved or checked (a
        // missing or unreadable target, a path that merely looks the same)
        // is not.
        Ok(metadata) if metadata.file_type().is_symlink() => {
            // `canonicalize` may drop a trailing `/` (macOS `realpath`), so
            // the target as written must also be reachable by itself.
            match (
                std::fs::metadata(link),
                std::fs::canonicalize(link),
                std::fs::canonicalize(&paths.command),
            ) {
                (Ok(_), Ok(reached), Ok(own)) if reached == own => Status::Installed,
                _ if std::fs::read_link(link).is_ok_and(|target| is_cayenchat(&target)) => {
                    Status::CayenChat
                }
                _ => Status::Occupied,
            }
        }
        // Not a link, or not even readable: not ours.
        _ => Status::Occupied,
    }
}

/// Makes the link where nothing is, or in place of CayenChat's.
pub fn install(paths: &Paths) -> io::Result<()> {
    match status(paths) {
        Status::Installed => return Ok(()),
        Status::Occupied => return Err(io::ErrorKind::AlreadyExists.into()),
        Status::CayenChat => std::fs::remove_file(&paths.link)?,
        Status::Missing => {
            if let Some(directory) = paths.link.parent() {
                std::fs::create_dir_all(directory)?;
            }
        }
    }
    std::os::unix::fs::symlink(&paths.command, &paths.link)
}

/// Removes the link when it leads to this install's command.
pub fn remove(paths: &Paths) -> io::Result<()> {
    match status(paths) {
        Status::Missing => Ok(()),
        Status::CayenChat | Status::Occupied => Err(io::ErrorKind::AlreadyExists.into()),
        Status::Installed => std::fs::remove_file(&paths.link),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A link that must be left as it is, by status, install and remove.
    fn assert_kept(paths: &Paths) {
        let before = std::fs::read_link(&paths.link).ok();
        assert_eq!(status(paths), Status::Occupied);
        assert!(install(paths).is_err());
        assert!(remove(paths).is_err());
        assert!(std::fs::symlink_metadata(&paths.link).is_ok());
        assert_eq!(std::fs::read_link(&paths.link).ok(), before);
    }

    /// An executable file at `directory/name/cayenslate`.
    fn executable(directory: &Path, name: &str) -> PathBuf {
        let path = directory.join(name).join(COMMAND);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
        path
    }

    fn here(directory: &Path) -> Paths {
        Paths {
            link: directory.join("bin").join(COMMAND),
            command: executable(directory, "Here"),
        }
    }

    #[test]
    fn only_a_link_to_this_command_is_made_and_removed() {
        let directory = tempfile::tempdir().unwrap();
        let paths = here(directory.path());
        assert_eq!(status(&paths), Status::Missing);
        install(&paths).unwrap();
        assert_eq!(status(&paths), Status::Installed);
        assert_eq!(std::fs::read_link(&paths.link).unwrap(), paths.command);
        install(&paths).unwrap();
        remove(&paths).unwrap();
        assert_eq!(status(&paths), Status::Missing);
        remove(&paths).unwrap();

        // A relative link that reaches it is read from the link's directory.
        symlink("../Here/cayenslate", &paths.link).unwrap();
        assert_eq!(status(&paths), Status::Installed);
        remove(&paths).unwrap();
        assert_eq!(status(&paths), Status::Missing);

        // A path that only looks the same, but cannot be reached.
        let mut shaped = paths.command.clone().into_os_string();
        shaped.push("/");
        symlink(&shaped, &paths.link).unwrap();
        assert_kept(&paths);
        std::fs::remove_file(&paths.link).unwrap();

        std::fs::write(&paths.link, "mine").unwrap();
        assert_kept(&paths);
        assert_eq!(std::fs::read_to_string(&paths.link).unwrap(), "mine");
    }

    #[test]
    fn a_link_cayenchat_made_is_replaced_and_never_removed() {
        let directory = tempfile::tempdir().unwrap();
        let paths = here(directory.path());
        std::fs::create_dir_all(paths.link.parent().unwrap()).unwrap();
        // The app is there, or gone with its link left behind.
        let app = directory.path().join("CayenChat.app/Contents/MacOS");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("CayenChat"), "").unwrap();
        for target in [
            app.join("CayenChat"),
            PathBuf::from("/Applications/CayenChat Test.app/Contents/MacOS/CayenChat"),
        ] {
            symlink(&target, &paths.link).unwrap();
            assert_eq!(status(&paths), Status::CayenChat);
            assert!(remove(&paths).is_err());
            assert_eq!(std::fs::read_link(&paths.link).unwrap(), target);
            install(&paths).unwrap();
            assert_eq!(status(&paths), Status::Installed);
            remove(&paths).unwrap();
        }
    }

    #[test]
    fn any_other_link_is_kept() {
        let directory = tempfile::tempdir().unwrap();
        let paths = here(directory.path());
        std::fs::create_dir_all(paths.link.parent().unwrap()).unwrap();
        let other = executable(directory.path(), "Other");
        for target in [
            other.as_path(),
            Path::new("../Other/cayenslate"),
            Path::new("/usr/bin/other"),
            Path::new("/usr/local/bin/CayenChat"),
            Path::new("/Applications/Other.app/Contents/MacOS/Other"),
            Path::new("../CayenChat.app/Contents/MacOS/CayenChat"),
            Path::new("/Applications/CayenChat.app/Contents/MacOS/CayenChat/"),
            Path::new("/Applications/CayenChat.app/Contents/MacOS/CayenChat/."),
            Path::new("/Applications/CayenChat.app/Contents/MacOS/CayenChat\n"),
            Path::new("/Applications/.app/Contents/MacOS/CayenChat"),
        ] {
            symlink(target, &paths.link).unwrap();
            assert_kept(&paths);
            std::fs::remove_file(&paths.link).unwrap();
        }
    }

    #[test]
    fn a_link_whose_target_cannot_be_checked_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let paths = here(directory.path());
        std::fs::create_dir_all(paths.link.parent().unwrap()).unwrap();
        // The link's text equals this command's path, but the directory in
        // between cannot be searched, so it is not seen to reach it.
        symlink(&paths.command, &paths.link).unwrap();
        let closed = paths.command.parent().unwrap();
        std::fs::set_permissions(closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_kept(&paths);
        std::fs::set_permissions(closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(std::fs::read_link(&paths.link).unwrap(), paths.command);
    }
}
