// SPDX-License-Identifier: GPL-3.0-only
//! HEIC/HEIF to JPEG, for pictures bound for a public image host (D109). The
//! decoder is the system's: no HEVC decoder is bundled, and the core crates
//! stay free of the OS image libraries.
//!
//! `to_jpeg` gives the primary picture of a HEIC/HEIF file as a JPEG, with its
//! rotation and mirroring applied to the pixels and none of its metadata
//! passed on, or `None` when this system cannot read it. It blocks while
//! decoding, so run it off the UI thread.

use cayenchat_model::attachment::ImageFormat;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::to_jpeg;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub(crate) use self::windows::to_jpeg;

#[cfg(unix_desktop)]
mod libheif;
#[cfg(unix_desktop)]
pub(crate) use libheif::to_jpeg;

/// No converter for this system.
#[cfg(not(any(target_os = "macos", target_os = "windows", unix_desktop)))]
pub(crate) fn to_jpeg(_bytes: &[u8]) -> Option<Vec<u8>> {
    None
}

/// The reason given on Windows for a HEIC/HEIF that stayed unconverted:
/// `NOT_SENT_FORMAT` and what converting it here needs.
pub(crate) const NOT_SENT_NEEDS_EXTENSIONS: &str = "metadata such as the location cannot be removed \
    from this image format; convert it to JPEG or PNG. Converting HEIC/HEIF automatically needs \
    HEIF Image Extensions and HEVC Video Extensions from the Microsoft Store";

/// The reason to show for `format` that was not sent because of `reason`.
pub(crate) fn not_sent_reason(format: ImageFormat, reason: String) -> String {
    if cfg!(target_os = "windows")
        && matches!(format, ImageFormat::Heic | ImageFormat::Heif)
        && reason == cayenchat_upload::NOT_SENT_FORMAT
    {
        NOT_SENT_NEEDS_EXTENSIONS.into()
    } else {
        reason
    }
}

/// Whether a picture declaring this size may be decoded: the limits of the
/// link previews.
#[cfg(any(target_os = "macos", target_os = "windows", unix_desktop, test))]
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

    /// A 128 × 64 picture, left half red and right half blue, to be shown
    /// turned a quarter clockwise (`irot`), with an Exif block holding that
    /// orientation and a GPS position. Made for this test: a JPEG drawn with
    /// ImageMagick 7.1.1, given a hand-written Exif segment, and converted to
    /// HEIC by ImageMagick with libheif 1.23.6 (x265).
    #[cfg(any(target_os = "macos", target_os = "windows", unix_desktop))]
    pub(super) const ROTATED_GPS: &[u8] = include_bytes!("heic/rotated-gps.heic");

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
