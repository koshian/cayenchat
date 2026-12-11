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
    pub(super) fn to_jpeg(_bytes: &[u8], _options: super::Options) -> Option<super::Converted> {
        None
    }
}

/// The JPEG, and the width and height of the picture it was made from.
pub(crate) type Converted = (Vec<u8>, (u32, u32));

pub(crate) fn to_jpeg(bytes: &[u8], options: Options) -> Option<Converted> {
    let (jpeg, source) = in_decode_gate(|| system::to_jpeg(bytes, options))?;
    // ImageIO states the size before the picture is turned.
    let source = upright(source, cayenchat_media::resize::dimensions(&jpeg));
    Some((jpeg, source))
}

/// `source` with its sides the way round they are in `shown`, a picture made
/// from it. A square `shown` says nothing about that.
fn upright(source: (u32, u32), shown: Option<(u32, u32)>) -> (u32, u32) {
    match shown {
        Some((width, height)) if width != height && (width > height) != (source.0 > source.1) => {
            (source.1, source.0)
        }
        _ => source,
    }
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

/// Whether a picture declaring this size may be decoded: the limits for the
/// user's own files, with the decoded raster of `bytes_per_pixel` within their
/// decode budget.
#[cfg(any(target_os = "macos", target_os = "windows", unix_desktop, test))]
fn within_limits(width: u32, height: u32, bytes_per_pixel: u64) -> bool {
    let limits = cayenchat_media::Limits::own_file();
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

    use super::{in_decode_gate, upright, within_limits};

    #[test]
    fn the_source_size_is_turned_like_the_picture_made_from_it() {
        assert_eq!(upright((4032, 3024), Some((1536, 2048))), (3024, 4032));
        assert_eq!(upright((3024, 4032), Some((1536, 2048))), (3024, 4032));
        assert_eq!(upright((4032, 3024), Some((800, 800))), (4032, 3024));
        assert_eq!(upright((4032, 3024), None), (4032, 3024));
    }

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

    /// 24 and 48 megapixel phone photos fit, with or without alpha.
    #[test]
    fn only_pictures_within_the_own_file_limits_are_decoded() {
        for bytes_per_pixel in [3, 4] {
            assert!(within_limits(5712, 4284, bytes_per_pixel));
            assert!(within_limits(8064, 6048, bytes_per_pixel));
            assert!(within_limits(8192, 8192, bytes_per_pixel));
            assert!(within_limits(16384, 1, bytes_per_pixel));
            assert!(within_limits(16384, 4096, bytes_per_pixel));
            assert!(!within_limits(16384, 4097, bytes_per_pixel));
            assert!(!within_limits(8193, 8192, bytes_per_pixel));
            assert!(!within_limits(16385, 1, bytes_per_pixel));
            assert!(!within_limits(1, 16385, bytes_per_pixel));
        }
        assert!(!within_limits(0, 100, 3));
        assert!(!within_limits(u32::MAX, u32::MAX, 4));
        // 256 MiB of raster, whatever the pixel count allows.
        assert!(!within_limits(8192, 8192, 5));
    }
}
