// SPDX-License-Identifier: MPL-2.0
//! Shrinking a picture the user chose to upload to a longest side (#1331).
//!
//! The decode is that of `Limits::own_file` under the process-wide decode
//! gate. The result carries the pixels and, where the format keeps one, the
//! colour description: nothing else of the file. A picture within the longest
//! side is not decoded or re-encoded. A failure is an error, never the
//! original bytes. HEIC/HEIF are read by the system's decoders in `ui`.

use std::{borrow::Cow, io::Cursor};

use cayenchat_model::attachment::ImageFormat as Sniffed;
use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageError, ImageFormat,
    codecs::{jpeg::JpegEncoder, webp::WebPEncoder},
};

use crate::{
    Limits, LoadError,
    decode::{self, PngChunks},
};

/// How an upload is converted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// The longest side in pixels, or `None` to keep the original size.
    pub max_long_edge: Option<u32>,
    /// 1 to 100, used only where a JPEG has to be encoded.
    pub jpeg_quality: u8,
}

impl Default for Options {
    /// The original size, and the quality conversions have always used.
    fn default() -> Self {
        Self {
            max_long_edge: None,
            jpeg_quality: 90,
        }
    }
}

impl Options {
    /// The size a `width` × `height` picture is sent at: the aspect ratio is
    /// kept and nothing is enlarged.
    pub fn size_for(self, width: u32, height: u32) -> (u32, u32) {
        match self.max_long_edge {
            Some(edge) => decode::fit(width, height, edge.max(1), edge.max(1)),
            None => (width, height),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResizeError {
    /// An animation over the longest side: only a still picture could be made.
    Animated,
    /// Unreadable, over the decode limits, or not a format read here.
    Failed(LoadError),
}

impl From<ImageError> for ResizeError {
    fn from(error: ImageError) -> Self {
        Self::Failed(match error {
            ImageError::Limits(_) => LoadError::TooLarge,
            ImageError::Unsupported(_) => LoadError::Unsupported,
            _ => LoadError::Malformed,
        })
    }
}

/// `bytes` shrunk as `options` says, or `None` when they are to be sent as
/// they are. A JPEG, PNG or WebP stays one (a WebP becomes lossless); a GIF,
/// BMP or TIFF comes back as a PNG. Blocking; not for the UI thread.
pub fn shrink(bytes: &[u8], options: Options) -> Result<Option<Vec<u8>>, ResizeError> {
    if options.max_long_edge.is_none() {
        return Ok(None);
    }
    let format = match Sniffed::sniff(bytes) {
        Some(Sniffed::Png) => ImageFormat::Png,
        Some(Sniffed::Jpeg) => ImageFormat::Jpeg,
        Some(Sniffed::Gif) => ImageFormat::Gif,
        Some(Sniffed::Webp) => ImageFormat::WebP,
        Some(Sniffed::Bmp) => ImageFormat::Bmp,
        Some(Sniffed::Tiff) => ImageFormat::Tiff,
        Some(_) => return Err(ResizeError::Failed(LoadError::Unsupported)),
        None => return Err(ResizeError::Failed(LoadError::NotImage)),
    };
    let mut limits = Limits::own_file();
    let _decoding = decode::gate();
    let (mut decoder, copy_bytes) = decode::limited_decoder(bytes, format, &limits)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(ResizeError::Failed(LoadError::Malformed));
    }
    // Turning the picture swaps the sides but not the longest one.
    let size = options.size_for(width, height);
    if size == (width, height) {
        return Ok(None);
    }
    check_still(bytes, format)?;
    if u64::from(width) * u64::from(height) > limits.max_source_pixels {
        return Err(ResizeError::Failed(LoadError::TooLarge));
    }
    // `image` reports a JPEG's and a WebP's profile; a PNG's is copied below.
    let profile = match format {
        ImageFormat::Jpeg | ImageFormat::WebP => decoder.icc_profile()?,
        _ => None,
    };
    let (image, orientation) =
        decode::decode_own_file(decoder, copy_bytes, &mut limits, bytes, format)
            .map_err(ResizeError::Failed)?;
    // Scaled before it is turned, so only the small picture is copied.
    let mut image = crate::avatar_edit::scaled_to(Cow::Owned(image), size.0, size.1, None, true);
    image.apply_orientation(orientation);
    encode(&image, format, profile, bytes, options.jpeg_quality).map(Some)
}

fn encode(
    image: &DynamicImage,
    format: ImageFormat,
    profile: Option<Vec<u8>>,
    source: &[u8],
    quality: u8,
) -> Result<Vec<u8>, ResizeError> {
    // A profile for other colours than the output's (CMYK) would distort it.
    let space: &[u8] = if image.color().has_color() {
        b"RGB "
    } else {
        b"GRAY"
    };
    let profile = profile.filter(|profile| profile.get(16..20) == Some(space));
    let mut out = Vec::new();
    match format {
        ImageFormat::Jpeg => {
            let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
            if let Some(profile) = profile {
                encoder
                    .set_icc_profile(profile)
                    .map_err(ImageError::Unsupported)?;
            }
            image.write_with_encoder(encoder)?;
        }
        ImageFormat::WebP => {
            let mut encoder = WebPEncoder::new_lossless(&mut out);
            if let Some(profile) = profile {
                encoder
                    .set_icc_profile(profile)
                    .map_err(ImageError::Unsupported)?;
            }
            image.write_with_encoder(encoder)?;
        }
        _ => {
            image.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)?;
            if format == ImageFormat::Png {
                copy_png_colour(source, &mut out);
            }
        }
    }
    Ok(out)
}

/// Puts the chunks of `source` that say what its colours mean into `png`,
/// right after IHDR. They are copied as they are, so nothing is inflated: the
/// first of each kind from where PNG allows them, before the palette and the
/// pixels. One with a wrong checksum or length is passed over, as a decoder
/// does, so it does not take the place of a good one.
fn copy_png_colour(source: &[u8], png: &mut Vec<u8>) {
    let mut seen = Vec::new();
    let chunks: Vec<u8> = PngChunks::new(source)
        .take_while(|(kind, _)| !matches!(kind, b"PLTE" | b"IDAT" | b"IEND"))
        .filter(|(kind, range)| {
            // The type and data, which the checksum covers, then the checksum.
            let (body, crc) = source[range.start + 4..range.end].split_at(range.len() - 8);
            let usable = matches!(
                (kind, body.len() - 4),
                (b"iCCP", _) | (b"sRGB", 1) | (b"gAMA" | b"cICP", 4) | (b"cHRM", 32)
            ) && crc == crc32fast::hash(body).to_be_bytes();
            let first = usable && !seen.contains(kind);
            if first {
                seen.push(*kind);
            }
            first
        })
        .flat_map(|(_, range)| &source[range])
        .copied()
        .collect();
    if let Some((_, header)) = PngChunks::new(png).next() {
        png.splice(header.end..header.end, chunks);
    }
}

/// Refuses what a still picture cannot stand for.
fn check_still(bytes: &[u8], format: ImageFormat) -> Result<(), ResizeError> {
    let animated = match format {
        ImageFormat::Png => PngChunks::new(bytes)
            .take_while(|(kind, _)| kind != b"IEND")
            .any(|(kind, _)| &kind == b"acTL"),
        // The animation flag of the extended header.
        ImageFormat::WebP => {
            bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|flags| flags & 2 != 0)
        }
        ImageFormat::Gif => return check_still_gif(bytes),
        _ => false,
    };
    if animated {
        Err(ResizeError::Animated)
    } else {
        Ok(())
    }
}

/// Walks the blocks of a GIF up to its trailer or second image. The decoder
/// stops after the first image, so what follows is judged here: damage, a
/// missing trailer and plain text (drawn, but not by the decoder) are errors,
/// as they are to the upload's metadata removal.
fn check_still_gif(bytes: &[u8]) -> Result<(), ResizeError> {
    let table = |packed: u8| {
        if packed & 0x80 != 0 {
            3 << ((packed & 7) + 1)
        } else {
            0
        }
    };
    // `None` is a file that ends too early.
    let walk = || -> Option<Result<(), ResizeError>> {
        let mut at = 13 + table(*bytes.get(10)?);
        let mut images = 0;
        loop {
            // Where the data sub-blocks of this block begin.
            at = match bytes.get(at)? {
                0x2C => {
                    images += 1;
                    if images > 1 {
                        return Some(Err(ResizeError::Animated));
                    }
                    // Descriptor, local colour table, LZW minimum code size.
                    at + 10 + table(*bytes.get(at + 9)?) + 1
                }
                0x21 if *bytes.get(at + 1)? == 0x01 => {
                    return Some(Err(ResizeError::Failed(LoadError::Unsupported)));
                }
                0x21 => at + 2,
                0x3B => return Some(Ok(())),
                _ => return None,
            };
            loop {
                let length = usize::from(*bytes.get(at)?);
                at += 1 + length;
                if length == 0 {
                    break;
                }
            }
        }
    };
    walk().unwrap_or(Err(ResizeError::Failed(LoadError::Malformed)))
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    use super::*;
    use crate::testing::{encode as picture, gif_two_frames};

    fn to(edge: u32) -> Options {
        Options {
            max_long_edge: Some(edge),
            ..Options::default()
        }
    }

    fn shrunk(bytes: &[u8], edge: u32) -> Vec<u8> {
        shrink(bytes, to(edge)).unwrap().expect("shrunk")
    }

    fn size(bytes: &[u8]) -> (u32, u32) {
        let image = image::load_from_memory(bytes).unwrap();
        (image.width(), image.height())
    }

    fn contains(bytes: &[u8], part: &[u8]) -> bool {
        bytes.windows(part.len()).any(|window| window == part)
    }

    /// A JPEG whose left half is red and right half blue, with `exif`.
    fn halves(width: u32, height: u32, exif: Option<Vec<u8>>) -> Vec<u8> {
        let image = RgbImage::from_fn(width, height, |x, _| {
            Rgb(if x < width / 2 {
                [255, 0, 0]
            } else {
                [0, 0, 255]
            })
        });
        let mut out = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut out, 90);
        if let Some(exif) = exif {
            encoder.set_exif_metadata(exif).unwrap();
        }
        image.write_with_encoder(encoder).unwrap();
        out
    }

    /// Exif holding Orientation 6 (a quarter turn clockwise) and a marker.
    fn turned_exif() -> Vec<u8> {
        let mut exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0".to_vec();
        exif.extend_from_slice(b"\0\0\0\0SECRET-PLACE");
        exif
    }

    #[test]
    fn the_longest_side_is_fitted_and_nothing_is_enlarged() {
        let two_k = to(2048);
        assert_eq!(two_k.size_for(5712, 4284), (2048, 1536));
        assert_eq!(two_k.size_for(4284, 5712), (1536, 2048));
        assert_eq!(two_k.size_for(8064, 6048), (2048, 1536));
        assert_eq!(two_k.size_for(3000, 3000), (2048, 2048));
        assert_eq!(two_k.size_for(2048, 100), (2048, 100));
        assert_eq!(two_k.size_for(100, 50), (100, 50));
        assert_eq!(Options::default().size_for(8064, 6048), (8064, 6048));
        assert_eq!(to(0).size_for(10, 10), (1, 1));
    }

    #[test]
    fn photo_sizes_over_the_preview_limits_are_shrunk() {
        for (width, height, expected) in [
            (5712, 4284, (2048, 1536)),
            (4284, 5712, (1536, 2048)),
            (8064, 6048, (2048, 1536)),
        ] {
            let source = picture(ImageFormat::Jpeg, width, height);
            assert_eq!(size(&shrunk(&source, 2048)), expected);
        }
    }

    #[test]
    fn small_pictures_and_the_original_size_are_left_alone() {
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Gif,
            ImageFormat::WebP,
            ImageFormat::Bmp,
            ImageFormat::Tiff,
        ] {
            let source = picture(format, 80, 40);
            assert_eq!(shrink(&source, to(80)), Ok(None), "{format:?}");
            assert_eq!(shrink(&source, Options::default()), Ok(None));
        }
        // An animation that needs no change is fine too.
        assert_eq!(shrink(&gif_two_frames(), to(800)), Ok(None));
        // Nothing is read for the original size.
        assert_eq!(shrink(b"not a picture", Options::default()), Ok(None));
    }

    #[test]
    fn each_format_keeps_its_kind() {
        for (source, result) in [
            (ImageFormat::Png, ImageFormat::Png),
            (ImageFormat::Jpeg, ImageFormat::Jpeg),
            (ImageFormat::WebP, ImageFormat::WebP),
            (ImageFormat::Gif, ImageFormat::Png),
            (ImageFormat::Bmp, ImageFormat::Png),
            (ImageFormat::Tiff, ImageFormat::Png),
        ] {
            let out = shrunk(&picture(source, 80, 40), 20);
            assert_eq!(image::guess_format(&out).unwrap(), result, "{source:?}");
            assert_eq!(size(&out), (20, 10));
        }
    }

    #[test]
    fn transparency_is_kept_without_darkening_the_edges() {
        let source = RgbaImage::from_fn(64, 64, |x, _| {
            Rgba(if x < 33 {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 0]
            })
        });
        for format in [ImageFormat::Png, ImageFormat::WebP, ImageFormat::Tiff] {
            let mut bytes = Vec::new();
            source
                .write_to(&mut Cursor::new(&mut bytes), format)
                .unwrap();
            let out = image::load_from_memory(&shrunk(&bytes, 32))
                .unwrap()
                .to_rgba8();
            assert_eq!(out.get_pixel(0, 0).0, [255, 255, 255, 255]);
            assert_eq!(out.get_pixel(31, 0).0[3], 0, "{format:?}");
            // The column holding one opaque and one clear source column.
            let edge = out.get_pixel(16, 0).0;
            assert!((100..160).contains(&edge[3]), "{format:?} {edge:?}");
            assert!(edge[0] > 250, "{format:?} {edge:?}");
        }
    }

    #[test]
    fn the_orientation_goes_into_the_pixels_and_the_exif_goes() {
        let source = halves(128, 64, Some(turned_exif()));
        assert!(contains(&source, b"SECRET-PLACE"));
        let out = shrunk(&source, 64);
        assert!(!contains(&out, b"SECRET-PLACE"));
        assert!(!contains(&out, b"Exif"));
        let image = image::load_from_memory(&out).unwrap().to_rgb8();
        assert_eq!(image.dimensions(), (32, 64));
        let (top, bottom) = (image.get_pixel(16, 8).0, image.get_pixel(16, 56).0);
        assert!(top[0] > 180 && top[2] < 80, "red on top: {top:?}");
        assert!(bottom[2] > 180 && bottom[0] < 80, "blue below: {bottom:?}");
    }

    #[test]
    fn the_quality_sets_the_size_of_a_re_encoded_jpeg() {
        let noise = RgbImage::from_fn(256, 256, |x, y| {
            let v = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)).to_le_bytes();
            Rgb([v[0], v[1], v[2]])
        });
        let mut source = Vec::new();
        noise
            .write_to(&mut Cursor::new(&mut source), ImageFormat::Jpeg)
            .unwrap();
        let length = |jpeg_quality| {
            let options = Options {
                max_long_edge: Some(200),
                jpeg_quality,
            };
            shrink(&source, options).unwrap().unwrap().len()
        };
        assert!(length(50) < length(100));
    }

    #[test]
    fn colour_profiles_stay_with_jpeg_webp_and_png() {
        let mut profile = vec![0; 128];
        profile[16..20].copy_from_slice(b"RGB ");
        let image = RgbImage::from_pixel(40, 40, Rgb([200, 10, 10]));
        let mut jpeg = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, 90);
        encoder.set_icc_profile(profile.clone()).unwrap();
        image.write_with_encoder(encoder).unwrap();
        let mut webp = Vec::new();
        let mut encoder = WebPEncoder::new_lossless(&mut webp);
        encoder.set_icc_profile(profile.clone()).unwrap();
        image.write_with_encoder(encoder).unwrap();
        for source in [jpeg, webp] {
            let out = shrunk(&source, 20);
            let mut decoder = image::ImageReader::new(Cursor::new(&out))
                .with_guessed_format()
                .unwrap()
                .into_decoder()
                .unwrap();
            assert_eq!(decoder.icc_profile().unwrap(), Some(profile.clone()));
        }
        let mut png = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut png);
        encoder.set_icc_profile(profile.clone()).unwrap();
        image.write_with_encoder(encoder).unwrap();
        let out = shrunk(&png, 20);
        let chunk = |bytes: &[u8]| {
            PngChunks::new(bytes)
                .find(|(kind, _)| kind == b"iCCP")
                .map(|(_, range)| bytes[range].to_vec())
        };
        assert!(chunk(&png).is_some());
        assert_eq!(chunk(&out), chunk(&png));
        assert_eq!(size(&out), (20, 20));
    }

    #[test]
    fn animations_over_the_longest_side_are_refused() {
        assert_eq!(shrink(&gif_two_frames(), to(2)), Err(ResizeError::Animated));

        // An acTL chunk after IHDR makes a PNG an APNG; its CRC is that of
        // two frames played for ever.
        let mut apng = picture(ImageFormat::Png, 8, 8);
        let actl = b"\0\0\0\x08acTL\0\0\0\x02\0\0\0\0\xf3\x8d\x93\x70";
        apng.splice(33..33, actl.iter().copied());
        assert_eq!(shrink(&apng, to(4)), Err(ResizeError::Animated));

        // A WebP with the extended header's animation flag.
        let mut webp = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x02\0\0\0\x07\0\0\x07\0\0".to_vec();
        let still = picture(ImageFormat::WebP, 8, 8);
        webp.extend_from_slice(&still[12..]);
        let length = u32::try_from(webp.len() - 8).unwrap();
        webp[4..8].copy_from_slice(&length.to_le_bytes());
        assert_eq!(
            check_still(&webp, ImageFormat::WebP),
            Err(ResizeError::Animated)
        );
        assert_eq!(check_still(&still, ImageFormat::WebP), Ok(()));
        assert!(!matches!(shrink(&webp, to(4)), Ok(Some(_))));
    }

    #[test]
    fn what_a_still_gif_would_lose_is_an_error() {
        let still = picture(ImageFormat::Gif, 8, 8);
        let (body, trailer) = still.split_at(still.len() - 1);
        assert_eq!(trailer, b";");
        let error = |bytes: &[u8]| match shrink(bytes, to(4)) {
            Err(ResizeError::Failed(error)) => error,
            other => panic!("{other:?}"),
        };
        // A plain text extension draws on the picture.
        let mut text = body.to_vec();
        text.extend_from_slice(b"\x21\x01\x0c\0\0\0\0\x08\0\x08\0\x08\x08\x01\0\x01A\0;");
        assert_eq!(error(&text), LoadError::Unsupported);
        // No trailer, an unknown block and a block cut short.
        assert_eq!(error(body), LoadError::Malformed);
        for rest in [&b"\x99;"[..], b"\x21\xfe\x05ab"] {
            assert_eq!(error(&[body, rest].concat()), LoadError::Malformed);
        }
        // Whatever follows the trailer is not part of the picture.
        let padded = [&still[..], b"\x99"].concat();
        assert_eq!(size(&shrunk(&padded, 4)), (4, 4));
    }

    #[test]
    fn png_colour_chunks_are_taken_once_from_where_they_belong() {
        let chunk = |kind: &[u8; 4], data: &[u8]| {
            let mut chunk = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
            chunk.extend_from_slice(kind);
            chunk.extend_from_slice(data);
            let crc = crc32fast::hash(&chunk[4..]);
            chunk.extend_from_slice(&crc.to_be_bytes());
            chunk
        };
        let all = |bytes: &[u8], wanted: &[u8; 4]| {
            PngChunks::new(bytes)
                .filter(|(kind, _)| kind == wanted)
                .map(|(_, range)| bytes[range].to_vec())
                .collect::<Vec<_>>()
        };
        let gamma = chunk(b"gAMA", &50000u32.to_be_bytes());
        let mut damaged = chunk(b"gAMA", &45455u32.to_be_bytes());
        *damaged.last_mut().unwrap() ^= 1;
        let short = chunk(b"gAMA", &[0; 3]);
        let later = chunk(b"gAMA", &45455u32.to_be_bytes());
        let mut source = picture(ImageFormat::Png, 8, 8);
        // Two unreadable gAMA, two good ones, and a cHRM after IEND.
        source.splice(33..33, [damaged, short, gamma.clone(), later].concat());
        source.extend_from_slice(&chunk(b"cHRM", &[0; 32]));
        let out = shrunk(&source, 4);
        assert_eq!(all(&out, b"gAMA"), [gamma]);
        assert!(all(&out, b"cHRM").is_empty());
    }

    #[test]
    fn what_cannot_be_read_is_an_error() {
        let failed = |bytes: &[u8]| match shrink(bytes, to(4)) {
            Err(ResizeError::Failed(error)) => error,
            other => panic!("{other:?}"),
        };
        assert_eq!(failed(b"not a picture"), LoadError::NotImage);
        failed(b"\xff\xd8\xff\xe0");
        let png = picture(ImageFormat::Png, 64, 64);
        failed(&png[..png.len() / 2]);
        // Over the limits for the user's own files, from the header alone.
        let mut huge = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        huge.extend_from_slice(&16000u32.to_be_bytes());
        huge.extend_from_slice(&16000u32.to_be_bytes());
        huge.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        failed(&huge);
    }
}
