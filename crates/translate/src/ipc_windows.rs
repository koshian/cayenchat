// SPDX-License-Identifier: MPL-2.0
//! The named pipe transport. The pipe's name holds the user's SID, and its
//! security descriptor lets only that user in (not even other administrators'
//! sessions); remote clients are refused, so the pipe never reaches the
//! network. A client checks that the process serving the pipe it opened runs as
//! the same user before it sends anything, and gives the server no right to
//! act as it.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS,
    SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::IO::CancelIoEx;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT, PeekNamedPipe,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenMutexW, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, SYNCHRONIZATION_SYNCHRONIZE,
};

use super::{Aborter, Duplex, Probe};

/// How long a client waits for the server to make its next pipe instance.
const BUSY_WAIT: Duration = Duration::from_secs(3);

impl Duplex for File {
    fn finish(&mut self) -> io::Result<()> {
        // Returns once the client has read everything; closing the pipe
        // earlier would throw the answer away.
        if unsafe { FlushFileBuffers(self.as_raw_handle() as HANDLE) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn aborter(&self) -> Option<Aborter> {
        // The server calls this only while the connection is registered, which
        // ends before the handle is closed.
        let handle = self.as_raw_handle() as usize;
        Some(Box::new(move || unsafe {
            CancelIoEx(handle as HANDLE, ptr::null());
            DisconnectNamedPipe(handle as HANDLE);
        }))
    }

    fn probe(&self) -> Option<Probe> {
        // Only used while the pipe is served, which keeps the handle open.
        let handle = self.as_raw_handle() as usize;
        // A pipe whose client has closed fails to be peeked (broken pipe).
        Some(Box::new(move || unsafe {
            PeekNamedPipe(
                handle as HANDLE,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            ) == 0
        }))
    }
}

pub(super) struct Listener {
    name: Vec<u16>,
    path: PathBuf,
    sddl: Vec<u16>,
    /// The next instance, made before the last client was handed on so that a
    /// client that comes at once finds one to open.
    pending: Mutex<Option<File>>,
    /// Set when no further instance is to be made.
    retiring: AtomicBool,
    /// The named mutex of the pipe's name, which stays when the last instance
    /// has closed: a server that is closing still has work to finish.
    /// Declared last, so it is let go after the instances.
    _lock: OwnedHandle,
}

/// The name of the mutex that stands for the pipe at `path`, in the namespace
/// all sessions of the machine share, as pipe names are. Pipe names ignore
/// case and mutex names do not, so it is made of one spelling.
fn lock_name(path: &Path) -> Vec<u16> {
    let path = path.to_string_lossy();
    let name = path.rsplit('\\').next().unwrap_or_default();
    wide(&format!(
        r"Global\cayenchat-lock-{}",
        name.to_ascii_lowercase()
    ))
}

/// Creates the mutex, owner only; fails when another server holds it. Only its
/// existence counts, and the system closes it when the process ends.
fn take_lock(path: &Path, sddl: &[u16]) -> io::Result<OwnedHandle> {
    let name = lock_name(path);
    unsafe {
        let mut descriptor = ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let handle = CreateMutexW(&attributes, 0, name.as_ptr());
        // Read before anything else changes it; set also on success.
        let error = GetLastError();
        LocalFree(descriptor);
        if handle.is_null() {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        let lock = OwnedHandle::from_raw_handle(handle);
        if error == ERROR_ALREADY_EXISTS {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "another CayenChat is listening",
            ));
        }
        Ok(lock)
    }
}

/// Whether a server holds the lock of `prefix`'s pipe: it is listening, or has
/// stopped taking clients and is not done yet.
pub(crate) fn is_held(prefix: &Path) -> io::Result<bool> {
    let (path, _) = pipe_name(prefix)?;
    let name = lock_name(&path);
    let handle = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) };
    if !handle.is_null() {
        unsafe { CloseHandle(handle) };
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
        Ok(false)
    } else {
        Err(error)
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// The user of a token, in a buffer that holds the SID too.
struct TokenUserBuffer(Vec<u64>);

impl TokenUserBuffer {
    fn of(token: HANDLE) -> io::Result<Self> {
        unsafe {
            let mut needed = 0u32;
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
            let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
            if GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut needed,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(buffer))
        }
    }

    fn sid(&self) -> *mut core::ffi::c_void {
        // SAFETY: filled in by GetTokenInformation, and the SID it points to
        // lies in the same buffer.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

/// Runs `body` with the token of `process`, closing it afterwards.
fn with_token<T>(process: HANDLE, body: impl FnOnce(HANDLE) -> io::Result<T>) -> io::Result<T> {
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = body(token);
        CloseHandle(token);
        result
    }
}

fn current_user() -> io::Result<TokenUserBuffer> {
    with_token(unsafe { GetCurrentProcess() }, TokenUserBuffer::of)
}

/// The prefix of the pipe name with this user's SID (`S-1-5-…`, which holds
/// only letters, digits and `-`), and the SID.
///
/// The prefix is `\\.\pipe\<name>`, the name ASCII and with no separator:
/// another way to write one pipe (`//./pipe/`, letters outside ASCII that
/// differ in case) could stand for another lock.
fn pipe_name(prefix: &Path) -> io::Result<(PathBuf, String)> {
    const ROOT: &str = r"\\.\pipe\";
    let plain = prefix
        .to_str()
        .and_then(|prefix| prefix.split_at_checked(ROOT.len()))
        .is_some_and(|(root, name)| {
            root.eq_ignore_ascii_case(ROOT)
                && !name.is_empty()
                && name.is_ascii()
                && !name.contains(['\\', '/'])
        });
    if !plain {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let user = current_user()?;
    unsafe {
        let mut text: *mut u16 = ptr::null_mut();
        if ConvertSidToStringSidW(user.sid(), &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut length = 0;
        while *text.add(length) != 0 {
            length += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        let path = PathBuf::from(format!("{}-{sid}", prefix.display()));
        Ok((path, sid))
    }
}

/// `D:P(A;;GA;;;<sid>)`: protected, and the one user has all access.
fn owner_only_sddl(sid: &str) -> Vec<u16> {
    wide(&format!("D:P(A;;GA;;;{sid})"))
}

/// One instance of the pipe, with the owner-only descriptor.
fn create(listener: &Listener, first: bool) -> io::Result<File> {
    unsafe {
        let mut descriptor = ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            listener.sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let mut open = PIPE_ACCESS_DUPLEX;
        if first {
            open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let handle = CreateNamedPipeW(
            listener.name.as_ptr(),
            open,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            &attributes,
        );
        let error = io::Error::last_os_error();
        LocalFree(descriptor);
        if handle == INVALID_HANDLE_VALUE {
            return Err(error);
        }
        Ok(File::from_raw_handle(handle))
    }
}

pub(super) fn bind(prefix: &Path) -> io::Result<Listener> {
    let (path, sid) = pipe_name(prefix)?;
    let sddl = owner_only_sddl(&sid);
    let listener = Listener {
        name: wide(&path.to_string_lossy()),
        _lock: take_lock(&path, &sddl)?,
        sddl,
        path,
        pending: Mutex::new(None),
        retiring: AtomicBool::new(false),
    };
    // The first instance decides whether this process owns the pipe name: a
    // program that took it first without the mutex fails here.
    let first = create(&listener, true)?;
    *listener.pending.lock().unwrap() = Some(first);
    Ok(listener)
}

impl Listener {
    pub(super) fn accept(&self) -> io::Result<Box<dyn Duplex>> {
        let pipe = match self.pending.lock().unwrap().take() {
            Some(pipe) => pipe,
            None if self.retiring.load(Ordering::SeqCst) => {
                return Err(io::ErrorKind::NotFound.into());
            }
            None => create(self, false)?,
        };
        let connected =
            unsafe { ConnectNamedPipe(pipe.as_raw_handle() as HANDLE, ptr::null_mut()) };
        if connected == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
            return Err(io::Error::last_os_error());
        }
        // Ready for the next client before this one is served. When it fails
        // `accept` makes the instance itself.
        if !self.retiring.load(Ordering::SeqCst) {
            *self.pending.lock().unwrap() = create(self, false).ok();
        }
        Ok(Box::new(pipe))
    }

    /// Stops taking new clients: the instance that is listening is the last
    /// one. Whoever opens it (a client, or `wake`) is still served.
    pub(super) fn retire(&self) {
        self.retiring.store(true, Ordering::SeqCst);
    }

    /// Ends a blocking `accept` by connecting to it; false when that failed.
    pub(super) fn wake(&self) -> bool {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)
            .is_ok()
    }
}

/// Fails unless the process serving `pipe` runs as the user of this process:
/// whoever took the name first must not get the text.
fn check_server(pipe: &File) -> io::Result<()> {
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the pipe is not served by this user's CayenChat",
        )
    };
    let mut process_id = 0u32;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle() as HANDLE, &mut process_id) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let own = current_user()?;
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if process.is_null() {
        return Err(denied());
    }
    let same = with_token(process, |token| {
        let server = TokenUserBuffer::of(token)?;
        Ok(unsafe { EqualSid(own.sid(), server.sid()) } != 0)
    });
    unsafe { CloseHandle(process) };
    if same? { Ok(()) } else { Err(denied()) }
}

/// The same as [`connect`], which already refuses another user's server.
pub(crate) fn connect_own_user(prefix: &Path, deadline: Instant) -> io::Result<Box<dyn Duplex>> {
    connect(prefix, deadline)
}

pub(crate) fn connect(prefix: &Path, deadline: Instant) -> io::Result<Box<dyn Duplex>> {
    let (path, _) = pipe_name(prefix)?;
    let started = Instant::now();
    // Never past the caller's deadline.
    let busy_wait = BUSY_WAIT.min(deadline.saturating_duration_since(started));
    let pipe = loop {
        // The server does not act as this user (anonymous impersonation).
        match OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS)
            .open(&path)
        {
            Ok(pipe) => break pipe,
            // All instances are in use for a moment: the server makes the
            // next one at once. Not "not running".
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && started.elapsed() < busy_wait =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(error),
        }
    };
    check_server(&pipe)?;
    Ok(Box::new(pipe))
}
