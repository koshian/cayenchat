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

fn lock_path(path: &Path) -> io::Result<PathBuf> {
    // Keep the complete socket name as the key. Replacing its extension would
    // make e.g. `sample.sock` and `sample.other` share `sample.lock`.
    let mut lock_name = path
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
        .to_os_string();
    lock_name.push(".cayenchat-translate.lock");
    Ok(path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
        .join(lock_name))
}

fn lock_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .write(true)
        .mode(0o600)
        // Not through a link, and never blocked opening a FIFO put there.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    options
}

/// Whether a server holds the lock of `path`: it is listening, or has stopped
/// taking clients and is not done yet. A shared lock is tried and given back
/// at once.
pub(crate) fn is_held(path: &Path) -> io::Result<bool> {
    let lock = match lock_options().open(lock_path(path)?) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    // SAFETY: flock on a descriptor the file owns.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
        return Ok(false);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::WouldBlock {
        Ok(true)
    } else {
        Err(error)
    }
}

/// Takes a lock file beside the socket, so that of two processes that start listening at the
/// same moment only one goes on to look at the socket: checking the socket
/// and replacing a stale one is not atomic (#1411). The lock is an advisory
/// `flock`, given back by the system when the process ends, crashed or not.
/// The file itself is left in place: removing it would let a third process
/// lock a new file while the second still holds the old one.
fn lock_beside(path: &Path) -> io::Result<fs::File> {
    let lock = lock_options().create(true).open(lock_path(path)?)?;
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

    /// Stops taking new clients: once the socket file is gone nobody else can
    /// connect, and `accept` still hands out those already waiting.
    pub(super) fn retire(&self) {
        self.remove_socket();
    }

    fn remove_socket(&self) {
        // Not a newer socket that took the place after ours was removed.
        if fs::symlink_metadata(&self.path).is_ok_and(|metadata| metadata.ino() == self.inode) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.remove_socket();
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

/// The user the server of `stream` runs as, as the system reports it for the
/// connection: unlike a look at the path, nobody can swap it underneath.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_user(stream: &UnixStream) -> io::Result<libc::uid_t> {
    // SAFETY: an all-zero ucred is valid.
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the buffer is a ucred of the length given.
    let done = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &mut length,
        )
    };
    if done != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(credentials.uid)
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn peer_user(stream: &UnixStream) -> io::Result<libc::uid_t> {
    let (mut user, mut group) = (0, 0);
    // SAFETY: two valid places for the ids.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut user, &mut group) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(user)
}

/// Whether `user`, as the system reports a peer, can only mean that user.
/// Linux reports a peer whose id has no mapping in our user namespace as the
/// overflow id, so where we run as that id it names anybody, unless the
/// namespace maps every id. What cannot be read counts as ambiguous.
///
/// `overflow` is read after the peer query and assumed unchanged in between:
/// only the host's root can change it, and that root can read the text anyway.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn names_one_user(user: libc::uid_t, overflow: Option<&str>, uid_map: Option<&str>) -> bool {
    let Some(Ok(overflow)) = overflow.map(|id| id.trim().parse::<libc::uid_t>()) else {
        return false;
    };
    user != overflow
        || uid_map.is_some_and(|map| map.split_whitespace().eq(["0", "0", "4294967295"]))
}

/// Whether the server of `stream` is known to run as `user`.
fn served_by(stream: &UnixStream, user: libc::uid_t) -> io::Result<bool> {
    let same = peer_user(stream)? == user;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let same = same && {
        let read = |path| fs::read_to_string(path).ok();
        names_one_user(
            user,
            read("/proc/sys/kernel/overflowuid").as_deref(),
            read("/proc/self/uid_map").as_deref(),
        )
    };
    Ok(same)
}

/// Connects to a server that runs as `user`; any other gets nothing.
pub(crate) fn connect_to_user(
    path: &Path,
    deadline: Instant,
    user: libc::uid_t,
) -> io::Result<Box<dyn Duplex>> {
    let stream = connect_until(path, deadline)?;
    if !served_by(&stream, user)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the socket is not served by this user",
        ));
    }
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    // The answer waits for the translation: the caller's watchdog ends the
    // call at the deadline.
    Ok(Box::new(stream))
}

/// Connects to a server of this user only: the path alone does not say who
/// listens there, least of all in a shared place (`/tmp`, for a path too long
/// for a socket address).
pub(crate) fn connect(path: &Path, deadline: Instant) -> io::Result<Box<dyn Duplex>> {
    // SAFETY: geteuid has no preconditions.
    connect_to_user(path, deadline, unsafe { libc::geteuid() })
}

pub(crate) use connect as connect_own_user;

#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
mod tests {
    use super::names_one_user;

    #[test]
    fn the_overflow_id_names_nobody_where_ids_are_unmapped() {
        let all = Some("         0          0 4294967295\n");
        let some = Some("65534 1000 1\n");
        let overflow = Some("65534\n");
        // An unmapped peer is reported as our own id here.
        assert!(!names_one_user(65534, overflow, some));
        assert!(!names_one_user(65534, overflow, Some("")));
        // Another overflow id than the default one.
        assert!(!names_one_user(1000, Some("1000\n"), some));
        // Nothing is unmapped, or the id is not the overflow id.
        assert!(names_one_user(65534, overflow, all));
        assert!(names_one_user(1000, overflow, some));
        // Unknown counts as ambiguous.
        assert!(!names_one_user(1000, None, all));
        assert!(!names_one_user(65534, overflow, None));
    }
}
