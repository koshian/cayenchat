// SPDX-License-Identifier: GPL-3.0-only
//! HEIC/HEIF to JPEG, for pictures bound for a public image host (D109). The
//! decoder is the system's: no HEVC decoder is bundled, and the core crates
//! stay free of the OS image libraries.
//!
//! `to_jpeg` gives the primary picture of a HEIC/HEIF file as a JPEG, with its
//! rotation and mirroring applied to the pixels and none of its metadata
//! passed on, or `None` when this system cannot read it. It blocks while
//! decoding, so run it off the UI thread.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::to_jpeg;

#[cfg(unix_desktop)]
mod libheif;
#[cfg(unix_desktop)]
pub(crate) use libheif::to_jpeg;

/// No converter for this system.
#[cfg(not(any(target_os = "macos", unix_desktop)))]
pub(crate) fn to_jpeg(_bytes: &[u8]) -> Option<Vec<u8>> {
    None
}

/// Whether a picture declaring this size may be decoded: the limits of the
/// link previews.
#[cfg(any(target_os = "macos", unix_desktop, test))]
fn within_limits(width: u32, height: u32) -> bool {
    let limits = cayenchat_media::Limits::default();
    width > 0
        && height > 0
        && width.max(height) <= limits.max_source_side
        && u64::from(width) * u64::from(height) <= limits.max_source_pixels
}

#[cfg(test)]
mod tests {
    use super::within_limits;

    #[test]
    fn only_pictures_within_the_preview_limits_are_decoded() {
        assert!(within_limits(4032, 3024));
        assert!(within_limits(4096, 4096));
        assert!(!within_limits(4097, 4096));
        assert!(!within_limits(8193, 1));
        assert!(!within_limits(0, 100));
        assert!(!within_limits(u32::MAX, u32::MAX));
    }
}
