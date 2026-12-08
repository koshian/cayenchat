// SPDX-License-Identifier: GPL-3.0-only
//! HEIC/HEIF to JPEG, for pictures bound for a public image host (D109). The
//! decoder is the system's: no HEVC decoder is bundled, and the core crates
//! stay free of the OS image libraries.
//!
//! `to_jpeg` gives the primary picture of a HEIC/HEIF file as a JPEG, shrunk
//! and encoded as its `Options` say (one decode and one encode, #1331), with
//! its rotation and mirroring applied to the pixels and none of its metadata
//! passed on, or `None` when this system cannot read it. It blocks while
//! decoding and while waiting for its turn, so run it off the UI thread.

use cayenchat_media::resize::Options;
use cayenchat_model::attachment::ImageFormat;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use self::windows as system;

#[cfg(unix_desktop)]
mod libheif;
#[cfg(unix_desktop)]
use libheif as system;

/// No converter for this system.
#[cfg(not(any(target_os = "macos", target_os = "windows", unix_desktop)))]
mod system {
    pub(super) fn to_jpeg(_bytes: &[u8], _options: super::Options) -> Option<Vec<u8>> {
        None
    }
}

pub(crate) fn to_jpeg(bytes: &[u8], options: Options) -> Option<Vec<u8>> {
    in_decode_gate(|| system::to_jpeg(bytes, options))
}

/// Whether the file is an image sequence (an animation), by its major brand.
/// Converting one would leave a still picture.
pub(crate) fn is_sequence(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(8..12),
        Some(b"msf1" | b"hevc" | b"hevx" | b"hevm" | b"hevs")
    )
}

/// Runs `convert` as the process's one decode at a time (`media::decode`), so
/// conversions neither run together nor beside a preview's decode.
fn in_decode_gate<T>(convert: impl FnOnce() -> T) -> T {
    let _decoding = cayenchat_media::decode::gate();
    convert()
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
/// link previews, with the decoded raster of `bytes_per_pixel` within their
/// decode budget.
#[cfg(any(target_os = "macos", target_os = "windows", unix_desktop, test))]
fn within_limits(width: u32, height: u32, bytes_per_pixel: u64) -> bool {
    let limits = cayenchat_media::Limits::default();
    let pixels = u64::from(width) * u64::from(height);
    width > 0
        && height > 0
        && width.max(height) <= limits.max_source_side
        && pixels <= limits.max_source_pixels
        && pixels.saturating_mul(bytes_per_pixel) <= limits.max_decode_bytes
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    use super::{in_decode_gate, within_limits};

    #[test]
    fn conversions_run_one_at_a_time() {
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    in_decode_gate(|| {
                        let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                        most.fetch_max(now, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(20));
                        running.fetch_sub(1, Ordering::SeqCst);
                    });
                });
            }
        });
        assert_eq!(most.into_inner(), 1);
    }

    /// The entry the upload uses takes the same gate as the previews.
    #[test]
    fn a_conversion_waits_for_the_decode_gate() {
        let gate = cayenchat_media::decode::gate();
        let (started, has_started) = std::sync::mpsc::channel();
        let conversion = std::thread::spawn(move || {
            started.send(()).unwrap();
            super::to_jpeg(b"", Default::default())
        });
        // The wait below is not spent on the thread's own start.
        has_started.recv().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!conversion.is_finished());
        drop(gate);
        assert_eq!(conversion.join().unwrap(), None);
    }

    /// A 128 × 64 picture, left half red and right half blue, to be shown
    /// turned a quarter clockwise (`irot`), with an Exif block holding that
    /// orientation and a GPS position. Made for this test: a JPEG drawn with
    /// ImageMagick 7.1.1, given a hand-written Exif segment, and converted to
    /// HEIC by ImageMagick with libheif 1.23.6 (x265).
    #[cfg(any(target_os = "macos", target_os = "windows", unix_desktop))]
    pub(super) const ROTATED_GPS: &[u8] = include_bytes!("heic/rotated-gps.heic");

    #[test]
    fn only_pictures_within_the_preview_limits_are_decoded() {
        assert!(within_limits(4032, 3024, 3));
        assert!(within_limits(4096, 4096, 3));
        assert!(!within_limits(4097, 4096, 3));
        assert!(!within_limits(8193, 1, 3));
        assert!(!within_limits(0, 100, 3));
        assert!(!within_limits(u32::MAX, u32::MAX, 4));
    }

    /// With four bytes a pixel the 48 MiB budget ends at 12.6 megapixels,
    /// which still takes a 12 megapixel photo.
    #[test]
    fn the_decoded_raster_stays_within_the_decode_budget() {
        assert!(within_limits(4032, 3024, 4));
        assert!(within_limits(4096, 3072, 4));
        assert!(!within_limits(4096, 3073, 4));
        assert!(!within_limits(4096, 4096, 4));
    }
}
