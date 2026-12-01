// SPDX-License-Identifier: MPL-2.0
//! The Unix domain socket transport. Only the owner can reach it: the socket
//! lives in a directory of mode 0700 that the owner owns (checked, not
//! assumed), and the socket file itself is 0600.

use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::Duplex;

/// How long `accept` waits before it returns `TimedOut` for the caller to look
/// at its stop flag.
const ACCEPT_SLICE_MS: libc::c_int = 250;

/// How long a peer may take to send its request or to read the answer.
const IO_TIMEOUT: Duration = Duration::from_secs(10);

impl Duplex for UnixStream {
    fn aborter(&self) -> Option<super::Aborter> {
        let stream = self.try_clone().ok()?;
        Some(Box::new(move || {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }))
    }
}

pub(super) struct Listener {
    listener: UnixListener,
    path: PathBuf,
    /// The inode of our socket: only that file is removed at the end.
    inode: u64,
}

/// The directory of the socket, made private to the owner.
fn private_directory(directory: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let metadata = fs::symlink_metadata(directory)?;
    // SAFETY: geteuid has no preconditions.
    let owner = unsafe { libc::geteuid() };
    if !metadata.is_dir() || metadata.uid() != owner {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the socket directory is not a directory of this user",
        ));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(super) fn bind(path: &Path) -> io::Result<Listener> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    private_directory(directory)?;
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !metadata.file_type().is_socket() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the socket path is taken by another file",
            ));
        }
        if UnixStream::connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "another CayenChat is listening",
            ));
        }
        // A socket nobody listens on is what a crashed run left.
        fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let inode = fs::symlink_metadata(path)?.ino();
    Ok(Listener {
        listener,
        path: path.to_owned(),
        inode,
    })
}

impl Listener {
    pub(super) fn accept(&self) -> io::Result<Box<dyn Duplex>> {
        // Wait in slices, so the thread ends (and the stop is seen) even when
        // the socket file was removed and `wake` cannot reach it.
        let mut poll = libc::pollfd {
            fd: self.listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd that lives through the call.
        let ready = unsafe { libc::poll(&mut poll, 1, ACCEPT_SLICE_MS) };
        if ready == 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if ready < 0 {
            let error = io::Error::last_os_error();
            return Err(if error.kind() == io::ErrorKind::Interrupted {
                io::ErrorKind::TimedOut.into()
            } else {
                error
            });
        }
        let (stream, _) = self.listener.accept()?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        Ok(Box::new(stream))
    }

    /// Ends a blocking `accept`; false when it could not be reached (the
    /// socket file was removed by someone else).
    pub(super) fn wake(&self) -> bool {
        UnixStream::connect(&self.path).is_ok()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Not a newer socket that took the place after ours was removed.
        if fs::symlink_metadata(&self.path).is_ok_and(|metadata| metadata.ino() == self.inode) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(super) fn connect(path: &Path) -> io::Result<Box<dyn Duplex>> {
    let stream = UnixStream::connect(path)?;
    // The name is not trusted (a shared `/tmp` directory can be taken by
    // another user first): nothing is sent to a server of another user.
    if peer_uid(&stream)? != own_uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the socket is served by another user",
        ));
    }
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    // The answer waits for the translation, which has its own bounds.
    Ok(Box::new(stream))
}

fn own_uid() -> libc::uid_t {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// The user of the process that listens on the other end of `stream`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
    let mut credentials: libc::ucred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the pointers refer to a ucred and its length, valid for the call.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut length,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(credentials.uid)
}

/// The user of the process that listens on the other end of `stream`.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: the pointers refer to two integers valid for the call.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_peer_of_a_socket_is_found_by_its_user() {
        let (a, _b) = UnixStream::pair().unwrap();
        assert_eq!(peer_uid(&a).unwrap(), own_uid());
    }
}
