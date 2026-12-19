// SPDX-License-Identifier: GPL-3.0-only
//! The HKCU `Run` key, and the record Task Manager and Settings keep of the
//! entries the user turned off.

use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

use super::Status;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Task Manager and Settings record their on/off choice for `Run` entries
/// here: the first byte is even when enabled and odd when disabled.
const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(Some(0))
        .collect()
}

struct Key(HKEY);

impl Key {
    fn open(path: &str, access: u32) -> Result<Option<Self>, String> {
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `path` is NUL-terminated and `key` is a valid out pointer.
        let code =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), 0, access, &mut key) };
        match code {
            ERROR_SUCCESS => Ok(Some(Self(key))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            code => Err(format!("registry error {code}")),
        }
    }

    /// Opens the key, creating it when it does not exist.
    fn create(path: &str, access: u32) -> Result<Self, String> {
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `path` is NUL-terminated and `key` is a valid out pointer.
        let code = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(path).as_ptr(),
                0,
                std::ptr::null(),
                0,
                access,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        match code {
            ERROR_SUCCESS => Ok(Self(key)),
            code => Err(format!("registry error {code}")),
        }
    }

    fn first_byte(&self, value: &str) -> Result<Option<u8>, String> {
        let mut buffer = [0u8; 16];
        let mut size = buffer.len() as u32;
        // SAFETY: the buffer and its size describe the same memory.
        let code = unsafe {
            RegQueryValueExW(
                self.0,
                wide(value).as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                buffer.as_mut_ptr(),
                &mut size,
            )
        };
        match code {
            ERROR_SUCCESS | 234 /* ERROR_MORE_DATA */ => Ok(Some(buffer[0])),
            ERROR_FILE_NOT_FOUND => Ok(None),
            code => Err(format!("registry error {code}")),
        }
    }

    fn delete(&self, value: &str) -> Result<(), String> {
        // SAFETY: the value name is NUL-terminated.
        match unsafe { RegDeleteValueW(self.0, wide(value).as_ptr()) } {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            code => Err(format!("registry error {code}")),
        }
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by `open` and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

/// The registration named `value`.
pub fn status(value: &str) -> Result<Status, String> {
    let registered = match Key::open(RUN_KEY, KEY_READ)? {
        Some(key) => key.first_byte(value)?.is_some(),
        None => false,
    };
    if !registered {
        return Ok(Status::Disabled);
    }
    let approval = match Key::open(APPROVED_KEY, KEY_READ)? {
        Some(key) => key.first_byte(value)?,
        None => None,
    };
    Ok(match approval {
        Some(byte) if byte & 1 == 1 => Status::DisabledByUser,
        _ => Status::Enabled,
    })
}

/// Writes the entry. Leaves what the user turned off in the system's settings
/// turned off; see [`clear_disabled`].
pub fn register(value: &str, command: &str) -> Result<(), String> {
    register_under(RUN_KEY, value, command)
}

/// Writes the value under `path`, creating the key first: a fresh user
/// profile may not have a `Run` key yet.
fn register_under(path: &str, value: &str, command: &str) -> Result<(), String> {
    let data = wide(command);
    let key = Key::create(path, KEY_SET_VALUE)?;
    // SAFETY: `data` is NUL-terminated UTF-16 and the size counts its bytes.
    let code = unsafe {
        RegSetValueExW(
            key.0,
            wide(value).as_ptr(),
            0,
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    };
    if code != ERROR_SUCCESS {
        return Err(format!("registry error {code}"));
    }
    Ok(())
}

/// Forgets that the user turned the entry off. Only for an explicit choice.
pub fn clear_disabled(value: &str) -> Result<(), String> {
    match Key::open(APPROVED_KEY, KEY_SET_VALUE)? {
        Some(key) => key.delete(value),
        None => Ok(()),
    }
}

pub fn remove(value: &str) -> Result<(), String> {
    match Key::open(RUN_KEY, KEY_SET_VALUE)? {
        Some(key) => key.delete(value),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::RegDeleteKeyW;

    use super::*;

    #[test]
    fn register_creates_a_missing_key() {
        let path = format!(r"Software\CayenChatTest\autostart-{}", std::process::id());
        assert!(Key::open(&path, KEY_READ).unwrap().is_none());

        register_under(&path, "CayenChat", r#""C:\cayenchat.exe" --autostart"#).unwrap();
        let registered = Key::open(&path, KEY_READ).unwrap().unwrap();
        assert!(registered.first_byte("CayenChat").unwrap().is_some());
        drop(registered);

        // SAFETY: the paths are NUL-terminated.
        unsafe {
            RegDeleteKeyW(HKEY_CURRENT_USER, wide(&path).as_ptr());
            RegDeleteKeyW(HKEY_CURRENT_USER, wide(r"Software\CayenChatTest").as_ptr());
        }
    }
}
