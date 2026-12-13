// SPDX-License-Identifier: MPL-2.0
//! The Unix domain socket transport. Only the owner can reach it: the socket
//! lives in a directory of mode 0700 that the owner owns (checked, not
//! assumed), and the socket file itself is 0600.

use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

    fn probe(&self) -> Option<super::Probe> {
        // Only used while the stream is served, which keeps the descriptor open.
        let fd = self.as_raw_fd();
        Some(Box::new(move || peer_closed(fd)))
    }
}

/// Whether the other end is closed: the descriptor is readable and a peek finds
/// the end of the stream, or it reports a hang-up or an error.
fn peer_closed(fd: libc::c_int) -> bool {
    let mut poll = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd that lives through the call.
    let ready = unsafe { libc::poll(&mut poll, 1, 0) };
    if ready <= 0 {
        return false;
    }
    if poll.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        return true;
    }
    let mut byte = 0u8;
    // SAFETY: a one byte buffer that lives through the call; MSG_PEEK leaves
    // the data in place.
    let read = unsafe {
        libc::recv(
            fd,
            (&mut byte as *mut u8).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    read == 0
}

pub(super) struct Listener {
    listener: UnixListener,
    path: PathBuf,
    /// The inode of our socket: only that file is removed at the end.
    inode: u64,
    /// The lock beside the socket, held while we listen. Declared last, so it
    /// is let go only after the socket is removed and closed.
    _lock: fs::File,
}

/// Takes a lock file beside the socket, so that of two processes that start listening at the
/// same moment only one goes on to look at the socket: checking the socket
/// and replacing a stale one is not atomic (#1411). The lock is an advisory
/// `flock`, given back by the system when the process ends, crashed or not.
/// The file itself is left in place: removing it would let a third process
/// lock a new file while the second still holds the old one.
fn lock_beside(path: &Path) -> io::Result<fs::File> {
    // Keep the complete socket name as the key. Replacing its extension would
    // make e.g. `sample.sock` and `sample.other` share `sample.lock`.
    let mut lock_name = path
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
        .to_os_string();
    lock_name.push(".cayenchat-translate.lock");
    let lock_path = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
        .join(lock_name);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        // Not through a link, and never blocked opening a FIFO put there.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(lock_path)?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the lock path is taken by another file",
        ));
    }
    // SAFETY: flock on a descriptor the file owns.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = io::Error::last_os_error();
        return Err(if error.kind() == io::ErrorKind::WouldBlock {
            io::Error::new(io::ErrorKind::AddrInUse, "another CayenChat is listening")
        } else {
            error
        });
    }
    Ok(lock)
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
    let lock = lock_beside(path)?;
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !metadata.file_type().is_socket() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the socket path is taken by another file",
            ));
        }
        // A CayenChat from before the lock listens without taking it.
        if UnixStream::connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "another CayenChat is listening",
            ));
        }
        // With the lock held, a socket nobody listens on is what a crashed
        // run left.
        fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let inode = fs::symlink_metadata(path)?.ino();
    Ok(Listener {
        listener,
        path: path.to_owned(),
        inode,
        _lock: lock,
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

/// Connects without waiting past `deadline`: a server whose backlog is full
/// would otherwise hold a plain `connect` until it accepts.
pub(super) fn connect_until(path: &Path, deadline: Instant) -> io::Result<UnixStream> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: an all-zero sockaddr_un is valid.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    let bytes = path.as_os_str().as_bytes();
    // Leave room for the terminating NUL.
    if bytes.is_empty() || bytes.len() >= address.sun_path.len() || bytes.contains(&0) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (to, from) in address.sun_path.iter_mut().zip(bytes) {
        *to = *from as libc::c_char;
    }
    // SAFETY: plain system call; the descriptor is owned by the stream below.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a new socket nobody else owns.
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    // SAFETY: fcntl on our own descriptor.
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    stream.set_nonblocking(true)?;
    loop {
        // SAFETY: `address` is a valid sockaddr_un of the size given.
        let done = unsafe {
            libc::connect(
                fd,
                (&raw const address).cast(),
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            )
        };
        if done == 0 {
            break;
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EINTR) => {}
            // The backlog is full (Linux): try again until the deadline.
            Some(libc::EAGAIN) => {
                if Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            // Started: wait until it is writable, then ask how it ended.
            Some(libc::EINPROGRESS) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                let mut poll = libc::pollfd {
                    fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                let millis = wait.as_millis().min(libc::c_int::MAX as u128) as libc::c_int;
                // SAFETY: one valid pollfd that lives through the call.
                let ready = unsafe { libc::poll(&mut poll, 1, millis) };
                if ready == 0 {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                if let Some(error) = stream.take_error()? {
                    return Err(error);
                }
                if ready > 0 {
                    break;
                }
            }
            _ => return Err(error),
        }
    }
    stream.set_nonblocking(false)?;
    Ok(stream)
}

/// The effective user of the process listening at the other end, as the system
/// recorded it for the connection.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_user(stream: &UnixStream) -> io::Result<libc::uid_t> {
    // SAFETY: an all-zero ucred is valid.
    let mut peer: libc::ucred = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `peer` and `length` live through the call and agree in size.
    let done = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &mut length,
        )
    };
    if done != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(peer.uid)
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn peer_user(stream: &UnixStream) -> io::Result<libc::uid_t> {
    let (mut user, mut group) = (0, 0);
    // SAFETY: two valid out pointers and a descriptor the stream owns.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut user, &mut group) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(user)
}

/// Connects to a server that runs as `owner`, and refuses any other before a
/// byte is written: the path alone does not say who listens there (#1538).
pub(super) fn connect_owned(
    path: &Path,
    deadline: Instant,
    owner: libc::uid_t,
) -> io::Result<UnixStream> {
    let stream = connect_until(path, deadline)?;
    if peer_user(&stream)? != owner {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the socket is not served by this user's CayenChat",
        ));
    }
    Ok(stream)
}

pub(super) fn connect(path: &Path, deadline: Instant) -> io::Result<Box<dyn Duplex>> {
    // SAFETY: geteuid has no preconditions.
    let stream = connect_owned(path, deadline, unsafe { libc::geteuid() })?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    // The answer waits for the translation: the caller's watchdog ends the
    // call at the deadline.
    Ok(Box::new(stream))
}
