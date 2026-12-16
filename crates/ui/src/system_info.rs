// SPDX-License-Identifier: GPL-3.0-only
//! The operating system and its version for the About window's bug report
//! text (#1324). Only the system's name, version and kernel release are read:
//! never the user, host name, paths or anything about connections.

use cayenchat_model::display;

/// The longest part read from the system that is kept, in characters.
const PART_LIMIT: usize = 100;

/// The operating system and its version, such as `macOS 15.1`,
/// `Windows 10.0.26100.2314 (24H2)` or
/// `Debian GNU/Linux 13 (trixie), Linux 6.12.0-amd64`. Reads a file or the
/// registry, so it is called off the UI thread.
pub(crate) fn os_version() -> String {
    platform::os_version()
}

/// One line of a value the system gave, made safe to copy and show.
fn part(text: &str) -> String {
    display::shown_line(text, Some(PART_LIMIT))
}

/// The distribution's name from an `os-release` file: `PRETTY_NAME`, or else
/// `NAME` with `VERSION_ID`. Values may be quoted, as in a shell.
#[cfg_attr(not(unix_desktop), allow(dead_code))]
fn os_release_name(text: &str) -> Option<String> {
    let mut name = None;
    let mut version = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = unquote(value.trim());
        match key.trim() {
            "PRETTY_NAME" if !value.is_empty() => return Some(part(&value)),
            "NAME" => name = Some(value),
            "VERSION_ID" => version = Some(value),
            _ => {}
        }
    }
    let joined = match (name, version) {
        (Some(name), Some(version)) => format!("{name} {version}"),
        (Some(name), None) => name,
        _ => return None,
    };
    Some(part(&joined)).filter(|joined| !joined.is_empty())
}

/// A shell-quoted `os-release` value without its quotes and escapes.
#[cfg_attr(not(unix_desktop), allow(dead_code))]
fn unquote(value: &str) -> String {
    let inner = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .unwrap_or(value);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            out.extend(chars.next());
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(unix_desktop)]
mod platform {
    use std::ffi::CStr;

    /// The distribution from `os-release` and the kernel from `uname`. The
    /// node name `uname` also gives is the host name, and is not read.
    pub(super) fn os_version() -> String {
        let distribution = ["/etc/os-release", "/usr/lib/os-release"]
            .iter()
            .find_map(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| super::os_release_name(&text));
        let kernel = kernel();
        super::join_os_kernel(distribution, kernel)
    }

    fn kernel() -> Option<String> {
        // SAFETY: `uname` fills the zeroed struct; its fields are
        // NUL-terminated arrays inside it.
        let name = unsafe {
            let mut name: libc::utsname = std::mem::zeroed();
            if libc::uname(&mut name) != 0 {
                return None;
            }
            name
        };
        let field = |field: &[libc::c_char]| {
            // SAFETY: `uname` NUL-terminates every field of the struct.
            let text = unsafe { CStr::from_ptr(field.as_ptr()) };
            super::part(&text.to_string_lossy())
        };
        let kernel = format!("{} {}", field(&name.sysname), field(&name.release));
        Some(kernel.trim().to_owned()).filter(|kernel| !kernel.is_empty())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    /// `macOS` and the product version, such as `15.1`.
    pub(super) fn os_version() -> String {
        let mut buffer = [0u8; 64];
        let mut size = buffer.len();
        // SAFETY: the name is NUL-terminated, and the buffer and its size
        // describe the same memory.
        let code = unsafe {
            libc::sysctlbyname(
                c"kern.osproductversion".as_ptr(),
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        let version = (code == 0)
            .then(|| buffer.get(..size))
            .flatten()
            .map(|bytes| super::part(&String::from_utf8_lossy(bytes)))
            .unwrap_or_default();
        format!("macOS {version}").trim().to_owned()
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
    };

    const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

    /// The version numbers and the feature update, such as
    /// `Windows 10.0.26100.2314 (24H2)`; Windows 11 is 10.0 with a build of
    /// 22000 or more.
    pub(super) fn os_version() -> String {
        let major = dword("CurrentMajorVersionNumber");
        let minor = dword("CurrentMinorVersionNumber");
        let build = string("CurrentBuildNumber");
        let update = dword("UBR");
        let mut version = match (major, minor) {
            (Some(major), Some(minor)) => format!("{major}.{minor}"),
            _ => string("CurrentVersion").unwrap_or_default(),
        };
        if let Some(build) = build {
            version = format!("{version}.{build}");
            if let Some(update) = update {
                version = format!("{version}.{update}");
            }
        }
        let mut text = format!("Windows {version}").trim().to_owned();
        if let Some(display) = string("DisplayVersion") {
            text = format!("{text} ({display})");
        }
        text
    }

    fn wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(Some(0))
            .collect()
    }

    fn dword(name: &str) -> Option<u32> {
        let mut value = 0u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: the strings are NUL-terminated, and `value` and `size`
        // describe the same memory.
        let code = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                wide(CURRENT_VERSION).as_ptr(),
                wide(name).as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&raw mut value).cast(),
                &mut size,
            )
        };
        (code == ERROR_SUCCESS).then_some(value)
    }

    fn string(name: &str) -> Option<String> {
        let mut buffer = [0u16; 128];
        let mut size = size_of_val(&buffer) as u32;
        // SAFETY: the strings are NUL-terminated, and the buffer and its size
        // in bytes describe the same memory.
        let code = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                wide(CURRENT_VERSION).as_ptr(),
                wide(name).as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if code != ERROR_SUCCESS {
            return None;
        }
        let units = &buffer[..(size as usize / 2).min(buffer.len())];
        let end = units
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(units.len());
        Some(super::part(&String::from_utf16_lossy(&units[..end]))).filter(|s| !s.is_empty())
    }
}

#[cfg(not(any(unix_desktop, target_os = "macos", target_os = "windows")))]
mod platform {
    pub(super) fn os_version() -> String {
        std::env::consts::OS.to_owned()
    }
}

#[cfg_attr(not(unix_desktop), allow(dead_code))]
fn join_os_kernel(distribution: Option<String>, kernel: Option<String>) -> String {
    match (distribution, kernel) {
        (Some(distribution), Some(kernel)) if distribution == kernel => distribution,
        (Some(distribution), Some(kernel)) => format!("{distribution}, {kernel}"),
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => std::env::consts::OS.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::os_release_name;

    #[test]
    fn os_release_prefers_the_pretty_name() {
        let text = "NAME=\"Debian GNU/Linux\"\nVERSION_ID=\"13\"\n\
                    PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nID=debian\n";
        assert_eq!(
            os_release_name(text).as_deref(),
            Some("Debian GNU/Linux 13 (trixie)")
        );
    }

    #[test]
    fn os_release_without_a_pretty_name_joins_name_and_version() {
        let text = "NAME=FreeBSD\nVERSION_ID='14.1'\n";
        assert_eq!(os_release_name(text).as_deref(), Some("FreeBSD 14.1"));
        assert_eq!(os_release_name("ID=x\n"), None);
    }

    #[test]
    fn os_release_values_become_one_safe_line() {
        let text = "PRETTY_NAME=\"Evil \\\"OS\\\"\u{202E}\tlinux\"";
        assert_eq!(
            os_release_name(text).as_deref(),
            Some("Evil \"OS\"\u{200B} linux")
        );
        let long = format!("PRETTY_NAME={}", "a".repeat(500));
        assert_eq!(os_release_name(&long).unwrap().chars().count(), 100);
    }

    #[test]
    fn equal_os_and_kernel_versions_are_not_repeated() {
        let os = "FreeBSD 15.1-RELEASE-p8";
        assert_eq!(
            super::join_os_kernel(Some(os.to_owned()), Some(os.to_owned())),
            os
        );
        assert_eq!(
            super::join_os_kernel(
                Some("FreeBSD 15.1-RELEASE-p8".to_owned()),
                Some("FreeBSD 15.1-RELEASE".to_owned()),
            ),
            "FreeBSD 15.1-RELEASE-p8, FreeBSD 15.1-RELEASE"
        );
    }
}
