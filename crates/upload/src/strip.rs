// SPDX-License-Identifier: MPL-2.0
//! Removes metadata from an image before it goes to a public host (#1277).
//!
//! The file is never decoded or re-encoded: the container is walked segment
//! by segment (JPEG) or chunk by chunk (PNG), the segments that can carry
//! personal data are left out and every other byte is copied as it was, so
//! the pixels are identical. Input that cannot be walked to its end is an
//! error; the original bytes are never handed back as a fallback.
//!
//! Formats are told apart by their signature in [`strip_metadata`]; another
//! format (WebP, #1276) is one more module and one more arm there.

use std::fmt;

/// Why a file could not be stripped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripError {
    /// Not a format this module knows how to strip.
    Unsupported,
    /// The container structure is truncated or inconsistent; the text says where.
    Malformed(&'static str),
}

impl fmt::Display for StripError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("the image format cannot be cleaned of metadata"),
            Self::Malformed(why) => write!(f, "the image structure is damaged: {why}"),
        }
    }
}

impl std::error::Error for StripError {}

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Returns `bytes` without metadata. Supports JPEG and PNG.
pub fn strip_metadata(bytes: &[u8]) -> Result<Vec<u8>, StripError> {
    if bytes.starts_with(PNG_SIGNATURE) {
        strip_png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        strip_jpeg(bytes)
    } else {
        Err(StripError::Unsupported)
    }
}

/// Chunks dropped from a PNG: Exif, the three text kinds, and the
/// modification time.
fn png_chunk_dropped(kind: &[u8]) -> bool {
    matches!(kind, b"eXIf" | b"tEXt" | b"iTXt" | b"zTXt" | b"tIME")
}

fn strip_png(bytes: &[u8]) -> Result<Vec<u8>, StripError> {
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(PNG_SIGNATURE);
    let mut pos = PNG_SIGNATURE.len();
    let mut first = true;
    loop {
        let header = bytes
            .get(pos..pos + 8)
            .ok_or(StripError::Malformed("truncated PNG chunk header"))?;
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let kind = &header[4..8];
        if length > i32::MAX as u32 {
            return Err(StripError::Malformed("PNG chunk length out of range"));
        }
        if first && kind != b"IHDR" {
            return Err(StripError::Malformed("PNG does not start with IHDR"));
        }
        first = false;
        // length + type + data + CRC, computed without overflow on 32-bit targets.
        let end = (pos + 8)
            .checked_add(length as usize)
            .and_then(|end| end.checked_add(4))
            .filter(|end| *end <= bytes.len())
            .ok_or(StripError::Malformed("PNG chunk runs past the end"))?;
        if !png_chunk_dropped(kind) {
            out.extend_from_slice(&bytes[pos..end]);
        }
        pos = end;
        if kind == b"IEND" {
            // Anything after IEND is not part of the image.
            return Ok(out);
        }
    }
}

/// Whether a JPEG segment is copied. Only what decoding or display needs is
/// kept: JFIF (APP0), the ICC profile (APP2) and Adobe's colour transform
/// flag (APP14). Everything else in APP0-APP15 (Exif and XMP in APP1, IPTC
/// and Photoshop resources in APP13, vendor data) and COM is dropped. The one
/// thing put back is the Exif orientation, see [`orientation_segment`].
fn jpeg_segment_kept(marker: u8, payload: &[u8]) -> bool {
    match marker {
        0xE0 => payload.starts_with(b"JFIF\0"),
        0xE2 => payload.starts_with(b"ICC_PROFILE\0"),
        0xEE => payload.starts_with(b"Adobe"),
        0xE1 | 0xE3..=0xED | 0xEF | 0xFE => false,
        _ => true,
    }
}

/// The Orientation (1-8) in IFD0 of an Exif APP1 payload, after its
/// `Exif\0\0` header. `None` if it is absent, unreadable or out of range, or if
/// IFD0 is not whole. What IFD0 points to (GPS, thumbnail) is not followed.
fn exif_orientation(tiff: &[u8]) -> Option<u8> {
    let big_endian = match tiff.get(..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    let u16_at = |at: usize| {
        let b = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    };
    let u32_at = |at: usize| {
        let b = tiff.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    };
    if u16_at(2)? != 42 {
        return None;
    }
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    // IFD0 lies after the header, on a word boundary.
    if ifd < 8 || ifd % 2 != 0 {
        return None;
    }
    let count = usize::from(u16_at(ifd)?);
    // The count, every entry and the next-IFD offset must all be there, or
    // readers may ignore an orientation that we would then turn into a real one.
    tiff.get(ifd..)?.get(..2 + count * 12 + 4)?;
    for index in 0..count {
        let entry = ifd + 2 + index * 12;
        if u16_at(entry)? == 0x0112 {
            // One SHORT, stored in the entry itself.
            if u16_at(entry + 2)? != 3 || u32_at(entry + 4)? != 1 {
                return None;
            }
            let value = u16_at(entry + 8)?;
            return u8::try_from(value).ok().filter(|v| (1..=8).contains(v));
        }
    }
    None
}

/// A new Exif APP1 holding nothing but the orientation, so that a photo stored
/// sideways is still shown upright (#1281). No byte of the original Exif is
/// carried over.
fn orientation_segment(orientation: u8) -> [u8; 36] {
    let mut segment = *b"\xFF\xE1\x00\x22Exif\0\0\
        MM\x00\x2A\x00\x00\x00\x08\
        \x00\x01\
        \x01\x12\x00\x03\x00\x00\x00\x01\x00\x00\x00\x00\
        \x00\x00\x00\x00";
    segment[29] = orientation;
    segment
}

fn strip_jpeg(bytes: &[u8]) -> Result<Vec<u8>, StripError> {
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    let mut pos = 2;
    let mut scanned = false;
    let mut seen_exif = false;
    loop {
        // Marker: 0xFF, optional 0xFF fill bytes, then the code.
        if *bytes
            .get(pos)
            .ok_or(StripError::Malformed("JPEG ends before EOI"))?
            != 0xFF
        {
            return Err(StripError::Malformed("JPEG marker expected"));
        }
        while bytes.get(pos + 1) == Some(&0xFF) {
            pos += 1;
        }
        let marker = *bytes
            .get(pos + 1)
            .ok_or(StripError::Malformed("JPEG ends inside a marker"))?;
        match marker {
            0xD9 => {
                if !scanned {
                    return Err(StripError::Malformed("JPEG has no image data"));
                }
                out.extend_from_slice(&[0xFF, 0xD9]);
                // Anything after EOI is not part of the image.
                return Ok(out);
            }
            // Standalone markers and stray data bytes cannot start a segment here.
            0x00 | 0x01 | 0xD0..=0xD8 => {
                return Err(StripError::Malformed("unexpected JPEG marker"));
            }
            _ => {}
        }
        let length_at = pos + 2;
        let length = bytes
            .get(length_at..length_at + 2)
            .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
            .ok_or(StripError::Malformed("truncated JPEG segment length"))?;
        if length < 2 {
            return Err(StripError::Malformed("JPEG segment length too small"));
        }
        let end = length_at + length;
        let payload = bytes
            .get(length_at + 2..end)
            .ok_or(StripError::Malformed("JPEG segment runs past the end"))?;
        if jpeg_segment_kept(marker, payload) {
            out.extend_from_slice(&bytes[pos..end]);
        }
        // Only the first Exif segment ahead of the image data is read, and
        // its replacement goes where it was (after JFIF, if there is one).
        if marker == 0xE1
            && !scanned
            && !seen_exif
            && let Some(tiff) = payload.strip_prefix(b"Exif\0\0")
        {
            seen_exif = true;
            if let Some(orientation @ 2..) = exif_orientation(tiff) {
                out.extend_from_slice(&orientation_segment(orientation));
            }
        }
        pos = end;
        if marker == 0xDA {
            scanned = true;
            // Entropy-coded data runs to the next marker that is not a
            // stuffed 0xFF00, a restart (RSTn) or fill.
            let start = pos;
            loop {
                let rest = bytes
                    .get(pos..)
                    .ok_or(StripError::Malformed("JPEG ends before EOI"))?;
                let Some(ff) = rest.iter().position(|b| *b == 0xFF) else {
                    return Err(StripError::Malformed("JPEG ends before EOI"));
                };
                let mut next = pos + ff + 1;
                while bytes.get(next) == Some(&0xFF) {
                    next += 1;
                }
                match bytes.get(next) {
                    None => return Err(StripError::Malformed("JPEG ends before EOI")),
                    Some(0x00 | 0xD0..=0xD7) => pos = next + 1,
                    Some(_) => {
                        // `next - 1` is the 0xFF that starts the marker.
                        pos = next - 1;
                        break;
                    }
                }
            }
            out.extend_from_slice(&bytes[start..pos]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ExtendedColorType, ImageEncoder, codecs, load_from_memory};

    const GPS: &[u8] = b"GPSLatitude-35.6586";

    fn raster() -> Vec<u8> {
        (0..16 * 16 * 3).map(|i| (i * 7 % 251) as u8).collect()
    }

    fn jpeg() -> Vec<u8> {
        let mut out = Vec::new();
        codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
            .write_image(&raster(), 16, 16, ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    fn png() -> Vec<u8> {
        let mut out = Vec::new();
        codecs::png::PngEncoder::new(&mut out)
            .write_image(&raster(), 16, 16, ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    fn jpeg_segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut seg = vec![0xFF, marker];
        seg.extend_from_slice(&(payload.len() as u16 + 2).to_be_bytes());
        seg.extend_from_slice(payload);
        seg
    }

    /// `jpeg` with `segments` inserted right after SOI.
    fn jpeg_with(segments: &[Vec<u8>]) -> Vec<u8> {
        let base = jpeg();
        let mut out = base[..2].to_vec();
        for seg in segments {
            out.extend_from_slice(seg);
        }
        out.extend_from_slice(&base[2..]);
        out
    }

    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(data);
        chunk.extend_from_slice(&[0, 0, 0, 0]); // CRC is not checked
        chunk
    }

    /// `png` with `chunks` inserted right after IHDR.
    fn png_with(chunks: &[Vec<u8>]) -> Vec<u8> {
        let base = png();
        let at = 8 + 8 + 13 + 4;
        let mut out = base[..at].to_vec();
        for chunk in chunks {
            out.extend_from_slice(chunk);
        }
        out.extend_from_slice(&base[at..]);
        out
    }

    fn pixels(bytes: &[u8]) -> Vec<u8> {
        load_from_memory(bytes).unwrap().to_rgb8().into_raw()
    }

    #[test]
    fn jpeg_drops_exif_xmp_comment_and_keeps_icc() {
        let icc = jpeg_segment(0xE2, b"ICC_PROFILE\0\x01\x01profile-data");
        let input = jpeg_with(&[
            jpeg_segment(0xE1, &[b"Exif\0\0".as_slice(), GPS].concat()),
            jpeg_segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>"),
            jpeg_segment(0xED, b"Photoshop 3.0\0IPTC"),
            jpeg_segment(0xFE, b"made by someone"),
            icc.clone(),
        ]);
        assert!(contains(&input, GPS));
        let out = strip_metadata(&input).unwrap();
        for gone in [GPS, b"xmpmeta", b"IPTC", b"made by someone", b"Exif"] {
            assert!(!contains(&out, gone));
        }
        assert!(contains(&out, &icc));
        assert!(out.len() < input.len());
        assert_eq!(pixels(&out), pixels(&input));
    }

    /// 35 deg 39' 30.97" as the three RATIONALs of GPSLatitude.
    fn latitude(big_endian: bool) -> Vec<u8> {
        [35u32, 1, 39, 1, 3097, 100]
            .into_iter()
            .flat_map(|v| {
                if big_endian {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                }
            })
            .collect()
    }

    /// An Exif APP1 whose IFD0 has Make, an Orientation of the given type,
    /// count and value, and a pointer to a GPS IFD holding a latitude.
    fn exif(big_endian: bool, kind: u16, count: u32, value: u16) -> Vec<u8> {
        let short = |v: u16| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let long = |v: u32| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend_from_slice(if big_endian { b"MM" } else { b"II" });
        payload.extend_from_slice(&short(42));
        payload.extend_from_slice(&long(8));
        let entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
            [
                &short(tag)[..],
                &short(kind),
                &long(count),
                value.as_slice(),
            ]
            .concat()
        };
        // A SHORT value sits in the first half of the value field.
        let in_short = |v: u16| {
            let [a, b] = short(v);
            [a, b, 0, 0]
        };
        // IFD0 at 8: three entries, ending at 50.
        payload.extend_from_slice(&short(3));
        payload.extend(entry(0x010F, 2, 4, *b"ABC\0"));
        payload.extend(entry(0x0112, kind, count, in_short(value)));
        payload.extend(entry(0x8825, 4, 1, long(50)));
        payload.extend_from_slice(&long(0));
        // GPS IFD at 50: two entries, with the latitude at 80.
        payload.extend_from_slice(&short(2));
        payload.extend(entry(0x0001, 2, 2, *b"N\0\0\0"));
        payload.extend(entry(0x0002, 5, 3, long(80)));
        payload.extend_from_slice(&long(0));
        payload.extend(latitude(big_endian));
        jpeg_segment(0xE1, &payload)
    }

    fn orientation_of(bytes: &[u8]) -> image::metadata::Orientation {
        let mut decoder =
            codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(bytes)).expect("decoder");
        image::ImageDecoder::orientation(&mut decoder).unwrap()
    }

    #[test]
    fn jpeg_keeps_only_the_exif_orientation() {
        for big_endian in [true, false] {
            for value in 2..=8u8 {
                let input = jpeg_with(&[
                    jpeg_segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>"),
                    exif(big_endian, 3, 1, value.into()),
                ]);
                assert!(contains(&input, &latitude(big_endian)));
                let out = strip_metadata(&input).unwrap();
                // Exactly the new segment and the image: nothing of the
                // original Exif or XMP is left, and the scan is untouched.
                assert_eq!(out, jpeg_with(&[orientation_segment(value).to_vec()]));
                assert!(!contains(&out, &latitude(big_endian)));
                assert_eq!(
                    orientation_of(&out),
                    image::metadata::Orientation::from_exif(value).unwrap()
                );
                assert_eq!(pixels(&out), pixels(&input));
                assert_eq!(strip_metadata(&out).unwrap(), out);
            }
        }
    }

    #[test]
    fn jpeg_without_a_usable_orientation_gets_no_app1() {
        let mut cases = vec![
            exif(true, 3, 1, 1),
            exif(true, 3, 1, 0),
            exif(true, 3, 1, 9),
            exif(true, 3, 1, 0x0106),
            exif(true, 4, 1, 6),
            exif(true, 3, 2, 6),
            jpeg_segment(0xE1, b"Exif\0\0"),
            jpeg_segment(0xE1, b"Exif\0\0XX\0\x2A\0\0\0\x08"),
            // IFD0 offset far outside the segment.
            jpeg_segment(0xE1, b"Exif\0\0MM\0\x2A\xFF\xFF\xFF\xFF"),
        ];
        // IFD0 inside the TIFF header: at 6, its count would be the offset's
        // low half and its first entry would start right after the header.
        let mut inside = b"Exif\0\0MM\0\x2A\0\0\0\x06".to_vec();
        inside.extend_from_slice(b"\x01\x12\0\x03\0\0\0\x01\0\x06\0\0");
        inside.resize(6 + 6 + 2 + 6 * 12 + 4, 0);
        cases.push(jpeg_segment(0xE1, &inside));
        // IFD0 on an odd offset.
        cases.push(jpeg_segment(
            0xE1,
            b"Exif\0\0MM\0\x2A\0\0\0\x09\0\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0",
        ));
        // Every truncation of a good Exif segment that stops inside IFD0:
        // the header (6 + 8 bytes), the count, three entries and the offset.
        let good = exif(false, 3, 1, 6);
        let whole = 6 + 8 + 2 + 3 * 12 + 4;
        cases.extend((0..whole).map(|len| jpeg_segment(0xE1, &good[4..4 + len])));
        for case in cases {
            assert_eq!(strip_metadata(&jpeg_with(&[case])).unwrap(), jpeg());
        }
        // What lies past IFD0 does not matter.
        let cut = jpeg_segment(0xE1, &good[4..4 + whole]);
        assert_eq!(
            strip_metadata(&jpeg_with(&[cut])).unwrap(),
            jpeg_with(&[orientation_segment(6).to_vec()])
        );
    }

    #[test]
    fn jpeg_without_metadata_is_unchanged_and_trailer_is_dropped() {
        let plain = jpeg();
        assert_eq!(strip_metadata(&plain).unwrap(), plain);
        let mut trailing = plain.clone();
        trailing.extend_from_slice(b"hidden trailer");
        assert_eq!(strip_metadata(&trailing).unwrap(), plain);
    }

    #[test]
    fn jpeg_scan_data_with_stuffing_is_copied_verbatim() {
        // Rewriting a segment inside the scan would corrupt it; a scan with
        // 0xFF00 stuffing and RST markers must pass through byte for byte.
        let mut input = Vec::new();
        input.extend_from_slice(&[0xFF, 0xD8]);
        input.extend_from_slice(&jpeg_segment(0xFE, b"c"));
        input.extend_from_slice(&jpeg_segment(0xDA, &[1, 2, 3]));
        let scan = [1, 0xFF, 0x00, 2, 0xFF, 0xD0, 3, 0xFF, 0xFF, 0x00];
        input.extend_from_slice(&scan);
        input.extend_from_slice(&jpeg_segment(0xE1, b"Exif\0\0later"));
        input.extend_from_slice(&jpeg_segment(0xDA, &[1, 2, 3]));
        input.extend_from_slice(&scan);
        input.extend_from_slice(&[0xFF, 0xD9]);
        let out = strip_metadata(&input).unwrap();
        let mut expected = vec![0xFF, 0xD8];
        expected.extend_from_slice(&jpeg_segment(0xDA, &[1, 2, 3]));
        expected.extend_from_slice(&scan);
        expected.extend_from_slice(&jpeg_segment(0xDA, &[1, 2, 3]));
        expected.extend_from_slice(&scan);
        expected.extend_from_slice(&[0xFF, 0xD9]);
        assert_eq!(out, expected);
    }

    #[test]
    fn png_drops_exif_and_text_chunks_and_keeps_icc() {
        let icc = png_chunk(b"iCCP", b"name\0\0compressed");
        let input = png_with(&[
            png_chunk(b"eXIf", GPS),
            png_chunk(b"tEXt", b"Author\0someone"),
            png_chunk(b"iTXt", b"XML:com.adobe.xmp\0\0\0\0\0<xmp/>"),
            png_chunk(b"zTXt", b"Comment\0\0zz"),
            png_chunk(b"tIME", &[7, 234, 1, 1, 0, 0, 0]),
            icc.clone(),
        ]);
        assert!(contains(&input, GPS));
        let out = strip_metadata(&input).unwrap();
        let gone: [&[u8]; 5] = [GPS, b"someone", b"xmp", b"Comment", b"tIME"];
        for gone in gone {
            assert!(!contains(&out, gone));
        }
        assert!(contains(&out, &icc));
        assert_eq!(pixels(&out), pixels(&input));
        // Applying it twice changes nothing more.
        assert_eq!(strip_metadata(&out).unwrap(), out);
    }

    #[test]
    fn png_data_after_iend_is_dropped() {
        let plain = png();
        let mut input = plain.clone();
        input.extend_from_slice(b"trailer");
        assert_eq!(strip_metadata(&input).unwrap(), plain);
    }

    #[test]
    fn truncated_files_are_errors_at_every_length() {
        for input in [
            jpeg_with(&[jpeg_segment(0xE1, b"Exif\0\0x")]),
            png_with(&[png_chunk(b"eXIf", GPS)]),
        ] {
            for len in 0..input.len() {
                // JPEG and PNG both end exactly at EOI / IEND, so every
                // proper prefix is incomplete.
                assert!(strip_metadata(&input[..len]).is_err(), "prefix {len}");
            }
        }
    }

    #[test]
    fn broken_lengths_are_errors() {
        // PNG chunk longer than the file, and longer than the 31-bit limit.
        for length in [1_000_000u32, 0x8000_0000, u32::MAX] {
            let mut input = png();
            input[8..12].copy_from_slice(&length.to_be_bytes());
            assert!(matches!(
                strip_metadata(&input),
                Err(StripError::Malformed(_))
            ));
        }
        // PNG that does not start with IHDR.
        let mut input = png();
        input[12..16].copy_from_slice(b"IDAT");
        assert!(strip_metadata(&input).is_err());
        // JPEG segment length past the end, and below the minimum of 2.
        let mut input = jpeg_with(&[jpeg_segment(0xE1, b"Exif\0\0")]);
        input[4..6].copy_from_slice(&u16::MAX.to_be_bytes());
        assert!(strip_metadata(&input).is_err());
        input[4..6].copy_from_slice(&1u16.to_be_bytes());
        assert!(strip_metadata(&input).is_err());
    }

    #[test]
    fn other_input_is_unsupported() {
        for input in [&b""[..], b"GIF89a", b"RIFF....WEBP", b"\xFF"] {
            assert!(strip_metadata(input).is_err());
        }
        assert_eq!(strip_metadata(b"GIF89a"), Err(StripError::Unsupported));
    }
}
