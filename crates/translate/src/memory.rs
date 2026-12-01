// SPDX-License-Identifier: MPL-2.0
//! A refusal before a model is loaded that the machine cannot hold (#1189).
//!
//! The file size is not the memory a model needs: a loaded 8B was seen at
//! about 8.4 GiB for a 5.3 GB file, a 2B at about 2.9 GiB for 1.8 GB, a 0.8B
//! at about 0.8 GiB. The estimate is the measured use with a margin for those
//! three, and the file plus half of it plus 1 GiB for the 31B, and the limit is the memory the system says is free (Linux,
//! Windows) or its physical memory (other Unix, which has no portable number
//! for what is free). It is a guard against paging the whole machine, not a
//! promise: a model it lets through can still fail to load, and that is the
//! engine's own error.

use crate::Error;
use crate::model::ModelId;

const GIB: u64 = 1 << 30;

/// The memory a loaded `model` is expected to use, at most.
pub(crate) fn estimate(model: ModelId) -> u64 {
    match model {
        // Measured loaded (Linux x86-64 release build) plus a margin: the
        // 0.8B added about 0.8 GiB, the 2B about 2.9 GiB, the 8B about
        // 8.4 GiB. The 0.8B must keep loading where it always did.
        ModelId::Plamo0_8b => GIB,
        ModelId::Plamo2b => 3 * GIB,
        ModelId::Plamo8b => 9 * GIB,
        // Not measured: the file plus half of it plus 1 GiB.
        _ => {
            let bytes = model.spec().bytes;
            bytes + bytes / 2 + GIB
        }
    }
}

/// Refuses `model` before anything is loaded when its estimate is more than
/// `available` (unknown: allowed, the engine reports a failed load itself).
pub(crate) fn check_against(model: ModelId, available: Option<u64>) -> Result<(), Error> {
    match available {
        Some(available) if estimate(model) > available => Err(Error::Engine(format!(
            "not enough memory for {}: about {} MiB needed, {} MiB available",
            model.code(),
            estimate(model) >> 20,
            available >> 20
        ))),
        _ => Ok(()),
    }
}

/// [`check_against`] the memory of this machine.
pub(crate) fn check(model: ModelId) -> Result<(), Error> {
    check_against(model, available())
}

#[cfg(target_os = "linux")]
fn available() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text
        .lines()
        .find(|line| line.starts_with("MemAvailable:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kib.checked_mul(1024)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn available() -> Option<u64> {
    // hw.memsize on macOS, hw.physmem on the BSDs.
    let name: &[u8] = if cfg!(target_os = "macos") {
        b"hw.memsize\0"
    } else {
        b"hw.physmem\0"
    };
    let mut value: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: `name` is NUL terminated, `value` and `size` are valid for the
    // 8 bytes `size` says.
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr().cast(),
            (&raw mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (status == 0 && size == 8).then_some(value)
}

#[cfg(windows)]
fn available() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: the structure is zeroed with its length set, as the call needs.
    unsafe {
        let mut status: MEMORYSTATUSEX = std::mem::zeroed();
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut status) != 0).then_some(status.ullAvailPhys)
    }
}

#[cfg(not(any(unix, windows)))]
fn available() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_model_that_does_not_fit_before_loading() {
        // Every size is judged by its own estimate, whatever files exist.
        assert!(check_against(ModelId::Plamo31b, Some(16 * GIB)).is_err());
        assert!(check_against(ModelId::Plamo31b, Some(64 * GIB)).is_ok());
        assert!(check_against(ModelId::Plamo8b, Some(16 * GIB)).is_ok());
        assert!(check_against(ModelId::Plamo8b, Some(4 * GIB)).is_err());
        assert!(check_against(ModelId::Plamo0_8b, Some(GIB / 2)).is_err());
        // The default 0.8B loads where it always did (seen: 0.8 GiB).
        assert!(check_against(ModelId::Plamo0_8b, Some(12 * GIB / 10)).is_ok());
        // Unknown memory does not stop anything.
        assert!(check_against(ModelId::Plamo31b, None).is_ok());
    }

    #[test]
    fn estimates_stay_above_the_measured_use() {
        // Added by loading on Linux x86-64: 8B 8.4 GiB, 2B 2.9 GiB, 0.8B 0.8 GiB.
        assert!(estimate(ModelId::Plamo8b) > 84 * GIB / 10);
        assert!(estimate(ModelId::Plamo2b) > 29 * GIB / 10);
        assert!(estimate(ModelId::Plamo0_8b) > 8 * GIB / 10);
    }
}
