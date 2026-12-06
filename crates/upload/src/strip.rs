// SPDX-License-Identifier: MPL-2.0
//! Removes metadata from an image before it goes to a public host (#1277).
//!
//! The file is never decoded or re-encoded: the container is walked segment
//! by segment (JPEG), chunk by chunk (PNG, WebP) or block by block (GIF), the
//! parts that can carry personal data are left out and every other byte is
//! copied as it was, so the pixels are identical. BMP has no metadata blocks,
//! so it is put together again from its headers, colour table, pixels and
//! profile, leaving out anything between or after them. Input that cannot be walked to its
//! end is an error; the original bytes are never handed back as a fallback.
//! TIFF and HEIF/HEIC/AVIF can carry a location and are not walked here, so
//! they are [`StripError::Unsupported`].
//!
//! Formats are told apart by their signature in [`strip_metadata`]; another
//! format is one more module and one more arm there.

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

/// Returns `bytes` without metadata. Supports JPEG, PNG, WebP, GIF and BMP.
pub fn strip_metadata(bytes: &[u8]) -> Result<Vec<u8>, StripError> {
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        strip_gif(bytes)
    } else if bytes.starts_with(b"BM") {
        strip_bmp(bytes)
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        strip_webp(bytes)
    } else if bytes.starts_with(PNG_SIGNATURE) {
        strip_png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        strip_jpeg(bytes)
    } else {
        Err(StripError::Unsupported)
    }
}

/// Size of the colour table announced by a GIF packed byte.
fn gif_color_table(packed: u8) -> usize {
    if packed & 0x80 != 0 {
        3 << ((packed & 0x07) + 1)
    } else {
        0
    }
}

/// Where the data sub-blocks starting at `pos` end, terminator included.
fn gif_sub_blocks_end(bytes: &[u8], mut pos: usize) -> Result<usize, StripError> {
    loop {
        let length = usize::from(
            *bytes
                .get(pos)
                .ok_or(StripError::Malformed("GIF ends inside a block"))?,
        );
        pos += 1 + length;
        if length == 0 {
            return Ok(pos);
        }
    }
}

/// The loop count among the data sub-blocks of a looping extension.
fn gif_loop_count(mut blocks: &[u8]) -> Option<[u8; 2]> {
    while let Some((&length, rest)) = blocks.split_first() {
        if length == 0 {
            break;
        }
        let (block, rest) = rest.split_at_checked(length.into())?;
        if let [1, low, high] = *block {
            return Some([low, high]);
        }
        blocks = rest;
    }
    None
}

/// Appends what display needs of the extension holding `blocks`: the graphic
/// control, the loop count and the ICC profile. A looping extension is written
/// anew with the count alone. Comments, XMP, plain text (viewers do not draw
/// it) and every other application or unknown extension are dropped.
fn gif_extension_out(out: &mut Vec<u8>, label: u8, blocks: &[u8]) -> Result<(), StripError> {
    match (label, blocks) {
        // One block of exactly four bytes, then the terminator.
        (0xF9, [4, _, _, _, _, 0]) => {
            out.extend_from_slice(&[0x21, label]);
            out.extend_from_slice(blocks);
        }
        (0xF9, _) => return Err(StripError::Malformed("bad GIF graphic control")),
        (0xFF, [11, rest @ ..]) => match rest.split_at_checked(11) {
            Some((b"ICCRGBG1012", _)) => {
                out.extend_from_slice(&[0x21, label]);
                out.extend_from_slice(blocks);
            }
            Some((id @ (b"NETSCAPE2.0" | b"ANIMEXTS1.0"), data)) => {
                if let Some([low, high]) = gif_loop_count(data) {
                    out.extend_from_slice(&[0x21, label, 11]);
                    out.extend_from_slice(id);
                    out.extend_from_slice(&[3, 1, low, high, 0]);
                }
            }
            _ => {}
        },
        _ => {}
    }
    Ok(())
}

fn strip_gif(bytes: &[u8]) -> Result<Vec<u8>, StripError> {
    // Header (6 bytes), logical screen descriptor (7) and global colour table.
    let mut pos = bytes
        .get(10)
        .map(|packed| 13 + gif_color_table(*packed))
        .filter(|pos| *pos <= bytes.len())
        .ok_or(StripError::Malformed("truncated GIF header"))?;
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[..pos]);
    loop {
        pos = match bytes.get(pos) {
            Some(0x3B) => {
                // Anything after the trailer is not part of the image.
                out.push(0x3B);
                return Ok(out);
            }
            Some(0x2C) => {
                let packed = *bytes
                    .get(pos + 9)
                    .ok_or(StripError::Malformed("truncated GIF image descriptor"))?;
                // Descriptor, local colour table, LZW minimum code size.
                let data = pos + 10 + gif_color_table(packed) + 1;
                let end = gif_sub_blocks_end(bytes, data)?;
                let image = bytes
                    .get(pos..end)
                    .ok_or(StripError::Malformed("GIF block runs past the end"))?;
                out.extend_from_slice(image);
                end
            }
            Some(0x21) => {
                let label = *bytes
                    .get(pos + 1)
                    .ok_or(StripError::Malformed("truncated GIF extension"))?;
                let end = gif_sub_blocks_end(bytes, pos + 2)?;
                let blocks = bytes
                    .get(pos + 2..end)
                    .ok_or(StripError::Malformed("GIF block runs past the end"))?;
                gif_extension_out(&mut out, label, blocks)?;
                end
            }
            Some(_) => return Err(StripError::Malformed("unexpected GIF block")),
            None => return Err(StripError::Malformed("GIF ends before the trailer")),
        };
    }
}

/// Rebuilds a BMP from its headers (with channel masks), colour table, pixel
/// rows and, for a V5 header, embedded colour profile, so nothing between or
/// after them is copied. Only uncompressed pixels have a size the header
/// proves: run-length encoded data and a wrapped JPEG or PNG are refused, as is
/// a colour profile named by its file path.
fn strip_bmp(bytes: &[u8]) -> Result<Vec<u8>, StripError> {
    const FILE_HEADER: usize = 14;
    const PROFILE_LINKED: u32 = u32::from_be_bytes(*b"LINK");
    const PROFILE_EMBEDDED: u32 = u32::from_be_bytes(*b"MBED");
    let truncated = StripError::Malformed("truncated BMP header");
    let u16_at = |at: usize| {
        bytes
            .get(at..)
            .and_then(<[u8]>::first_chunk)
            .map(|b| u16::from_le_bytes(*b))
            .ok_or(truncated)
    };
    let u32_at = |at: usize| {
        bytes
            .get(at..)
            .and_then(<[u8]>::first_chunk)
            .map(|b| u32::from_le_bytes(*b))
            .ok_or(truncated)
    };
    let offset = u64::from(u32_at(10)?);
    let header = u32_at(FILE_HEADER)?;
    if !matches!(header, 12 | 40 | 52 | 56 | 108 | 124) {
        return Err(StripError::Unsupported);
    }
    let headers = FILE_HEADER as u64 + u64::from(header);
    if headers > bytes.len() as u64 || offset < headers {
        return Err(truncated);
    }
    let (width, height, depth, compression, colors) = if header == 12 {
        let (width, height) = (u16_at(18)?, u16_at(20)?);
        (width.into(), height.into(), u16_at(24)?, 0, 0)
    } else {
        // A negative height means the rows run top down.
        let width = u32_at(18)?.cast_signed().unsigned_abs();
        let height = u32_at(22)?.cast_signed().unsigned_abs();
        (width, height, u16_at(28)?, u32_at(30)?, u32_at(46)?)
    };
    // Channel masks follow a 40-byte header; later headers hold them.
    let masks = match (header, compression) {
        (40, 3) => 12,
        (40, 6) => 16,
        (_, 0 | 3 | 6) => 0,
        _ => return Err(StripError::Unsupported),
    };
    // Only indexed pixels need the colour table; an optional one is left out.
    let entries = match depth {
        1 | 4 | 8 if colors == 0 => 1 << depth,
        1 | 4 | 8 if colors <= 1 << depth => colors,
        1 | 4 | 8 => return Err(StripError::Malformed("BMP colour table too large")),
        16 | 24 | 32 => 0,
        _ => return Err(StripError::Unsupported),
    };
    let entry = if header == 12 { 3 } else { 4 };
    let table_end = headers + masks + u64::from(entries) * entry;
    if offset < table_end {
        return Err(truncated);
    }
    let part = |start: u64, length: u64| {
        let end = start.checked_add(length)?;
        bytes.get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
    };
    let past_end = StripError::Malformed("BMP data runs past the end");
    // Uncompressed rows are padded to 4-byte units.
    let pixels = (u64::from(width) * u64::from(depth))
        .div_ceil(32)
        .checked_mul(4)
        .and_then(|row| row.checked_mul(height.into()))
        .and_then(|length| part(offset, length))
        .ok_or(past_end)?;
    let mut out = part(0, table_end).ok_or(past_end)?.to_vec();
    out.extend_from_slice(pixels);
    // Reserved words, then where the pixels now start.
    out[6..10].fill(0);
    let to_u32 = |value: usize| u32::try_from(value).map_err(|_| past_end);
    out[10..14].copy_from_slice(&to_u32(table_end as usize)?.to_le_bytes());
    if entries == 0 && header != 12 {
        out[46..50].fill(0);
    }
    if header == 124 {
        match u32_at(FILE_HEADER + 56)? {
            PROFILE_LINKED => return Err(StripError::Unsupported),
            PROFILE_EMBEDDED => {
                let at = u64::from(u32_at(FILE_HEADER + 112)?);
                let size = u64::from(u32_at(FILE_HEADER + 116)?);
                let profile = part(FILE_HEADER as u64 + at, size).ok_or(past_end)?;
                let moved = to_u32(out.len() - FILE_HEADER)?;
                out[FILE_HEADER + 112..FILE_HEADER + 116].copy_from_slice(&moved.to_le_bytes());
                out.extend_from_slice(profile);
            }
            _ => {}
        }
    }
    let size = to_u32(out.len())?;
    out[2..6].copy_from_slice(&size.to_le_bytes());
    Ok(out)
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

/// VP8X flag bits for the chunks that are dropped (Exif and XMP).
const WEBP_FLAG_EXIF: u8 = 0x08;
const WEBP_FLAG_XMP: u8 = 0x04;
const WEBP_FLAG_ANIMATION: u8 = 0x02;

/// Drops the `EXIF` and `XMP ` chunks of a WebP. Every other chunk (image
/// data, animation frames, `ICCP`, `ALPH`, unknown ones) is copied as it was.
/// The VP8X flags for the dropped chunks are cleared and the RIFF size is
/// rewritten. Data after the RIFF payload is not part of the image and is
/// dropped. This is not a WebP validator: chunk order and other faults that
/// only affect decoding are not checked, since they cannot leak metadata.
fn strip_webp(bytes: &[u8]) -> Result<Vec<u8>, StripError> {
    // The caller checked "RIFF" and "WEBP"; the size sits between them.
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let end = riff_size
        .checked_add(8)
        .filter(|end| *end <= bytes.len())
        .ok_or(StripError::Malformed("WebP RIFF size runs past the end"))?;
    if riff_size < 4 || !riff_size.is_multiple_of(2) {
        return Err(StripError::Malformed("WebP RIFF size is invalid"));
    }
    let mut out = Vec::with_capacity(end);
    out.extend_from_slice(&bytes[..12]);
    let mut pos = 12;
    let mut first = true;
    let mut animated = false;
    let mut has_anim = false;
    let mut has_frame = false;
    let mut has_still = false;
    while pos < end {
        let (kind, length, chunk_end) = webp_chunk_at(bytes, pos, end)?;
        let is_vp8x = kind == b"VP8X";
        if is_vp8x && !first {
            return Err(StripError::Malformed("WebP VP8X is not the first chunk"));
        }
        if is_vp8x && length >= 10 {
            animated = bytes[pos + 8] & WEBP_FLAG_ANIMATION != 0;
        }
        first = false;
        if kind == b"ANMF" {
            webp_check_frame(&bytes[pos + 8..pos + 8 + length])?;
            has_frame = true;
        } else if kind == b"ANIM" {
            // Background colour (4 bytes) and loop count (2 bytes).
            if length < 6 {
                return Err(StripError::Malformed("WebP ANIM chunk too short"));
            }
            has_anim = true;
        } else if matches!(kind, b"VP8 " | b"VP8L") {
            if length == 0 {
                return Err(StripError::Malformed("WebP image chunk is empty"));
            }
            has_still = true;
        }
        if kind == b"EXIF" || kind == b"XMP " {
            // Dropped, with its padding.
        } else if is_vp8x {
            if length < 10 {
                return Err(StripError::Malformed("WebP VP8X chunk too short"));
            }
            let at = out.len();
            out.extend_from_slice(&bytes[pos..chunk_end]);
            out[at + 8] &= !(WEBP_FLAG_EXIF | WEBP_FLAG_XMP);
        } else {
            out.extend_from_slice(&bytes[pos..chunk_end]);
        }
        pos = chunk_end;
    }
    // An animation needs its control chunk and frames; a still image needs an
    // image chunk. The flag decides which, so one cannot stand in for the other.
    let readable = if animated {
        has_anim && has_frame
    } else {
        has_still
    };
    if !readable {
        return Err(StripError::Malformed("WebP has no image data"));
    }
    let size = u32::try_from(out.len() - 8)
        .map_err(|_| StripError::Malformed("WebP too large"))?
        .to_le_bytes();
    out[4..8].copy_from_slice(&size);
    Ok(out)
}

/// Reads the RIFF chunk header at `pos` inside `..end`. Returns the chunk
/// kind, its declared length and where the chunk ends, padding included.
fn webp_chunk_at(
    bytes: &[u8],
    pos: usize,
    end: usize,
) -> Result<(&[u8], usize, usize), StripError> {
    let header = bytes
        .get(pos..pos + 8)
        .filter(|_| pos + 8 <= end)
        .ok_or(StripError::Malformed("truncated WebP chunk header"))?;
    let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    // Chunk payloads are padded to an even length.
    let chunk_end = (pos + 8)
        .checked_add(length)
        .and_then(|e| e.checked_add(length & 1))
        .filter(|e| *e <= end)
        .ok_or(StripError::Malformed("WebP chunk runs past the end"))?;
    Ok((&header[..4], length, chunk_end))
}

/// Checks the structure of an `ANMF` payload: the 16-byte frame header, then
/// sub-chunks that fit exactly, including an image chunk. The frame is copied
/// unchanged; this only refuses frames that cannot be read.
fn webp_check_frame(payload: &[u8]) -> Result<(), StripError> {
    if payload.len() < 16 {
        return Err(StripError::Malformed("WebP ANMF frame too short"));
    }
    let mut pos = 16;
    let mut has_image = false;
    while pos < payload.len() {
        let (kind, length, next) = webp_chunk_at(payload, pos, payload.len())?;
        if kind == b"EXIF" || kind == b"XMP " {
            // These are only valid at the top level; stripping inside the
            // frame would mean rewriting it, so refuse.
            return Err(StripError::Malformed("WebP metadata chunk inside ANMF"));
        }
        if matches!(kind, b"VP8 " | b"VP8L") {
            if length == 0 {
                return Err(StripError::Malformed("WebP image chunk is empty"));
            }
            has_image = true;
        }
        pos = next;
    }
    if !has_image {
        return Err(StripError::Malformed("WebP ANMF frame has no image data"));
    }
    Ok(())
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

    fn webp_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut chunk = kind.to_vec();
        chunk.extend_from_slice(&(data.len() as u32).to_le_bytes());
        chunk.extend_from_slice(data);
        if data.len() % 2 == 1 {
            chunk.push(0);
        }
        chunk
    }

    fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = chunks.concat();
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32 + 4).to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend_from_slice(&body);
        out
    }

    /// The `VP8L` chunk of a lossless 16x16 image.
    fn vp8l() -> Vec<u8> {
        let mut out = Vec::new();
        codecs::webp::WebPEncoder::new_lossless(&mut out)
            .write_image(&raster(), 16, 16, ExtendedColorType::Rgb8)
            .unwrap();
        assert_eq!(&out[12..16], b"VP8L");
        out[12..].to_vec()
    }

    fn vp8x(flags: u8) -> Vec<u8> {
        let mut data = vec![flags, 0, 0, 0];
        data.extend_from_slice(&[15, 0, 0, 15, 0, 0]); // canvas 16x16
        webp_chunk(b"VP8X", &data)
    }

    fn webp_metadata() -> Vec<Vec<u8>> {
        vec![
            webp_chunk(b"EXIF", &[b"Exif\0\0".as_slice(), GPS].concat()),
            webp_chunk(b"XMP ", b"<x:xmpmeta>odd</x:xmpmeta>"),
        ]
    }

    fn webp_still(with_metadata: bool, icc: &[u8]) -> Vec<u8> {
        let mut flags = 0x20; // ICC
        if with_metadata {
            flags |= 0x08 | 0x04;
        }
        let mut chunks = vec![vp8x(flags), webp_chunk(b"ICCP", icc), vp8l()];
        if with_metadata {
            chunks.extend(webp_metadata());
        }
        riff(&chunks)
    }

    /// An `ANMF` payload: frame header (16x16 at 0,0, 100 ms) and `sub`.
    fn anmf_payload(duration: u8, sub: &[u8]) -> Vec<u8> {
        let mut frame = vec![0u8; 12]; // x, y
        frame[6..9].copy_from_slice(&[15, 0, 0]);
        frame[9..12].copy_from_slice(&[15, 0, 0]);
        frame.extend_from_slice(&[duration, 0, 0, 0]); // duration, flags
        frame.extend_from_slice(sub);
        frame
    }

    fn webp_animated(with_metadata: bool) -> Vec<u8> {
        webp_animation(
            with_metadata,
            &[webp_chunk(b"ANMF", &anmf_payload(100, &vp8l()))],
        )
    }

    fn webp_animation(with_metadata: bool, frames: &[Vec<u8>]) -> Vec<u8> {
        let mut flags = 0x02;
        if with_metadata {
            flags |= 0x08 | 0x04;
        }
        let mut chunks = vec![vp8x(flags), webp_chunk(b"ANIM", &[0, 0, 0, 0, 0, 0])];
        chunks.extend(frames.iter().cloned());
        if with_metadata {
            chunks.extend(webp_metadata());
        }
        riff(&chunks)
    }

    fn assert_webp_consistent(out: &[u8]) {
        let riff_size = u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff_size + 8, out.len());
    }

    #[test]
    fn webp_still_drops_exif_xmp_and_fixes_header() {
        let icc = b"icc-profile-data!";
        let input = webp_still(true, icc);
        assert!(contains(&input, GPS));
        let out = strip_metadata(&input).unwrap();
        for gone in [GPS, b"xmpmeta", b"EXIF", b"XMP "] {
            assert!(!contains(&out, gone));
        }
        assert!(contains(&out, icc));
        assert_webp_consistent(&out);
        // VP8X flags: ICC stays, Exif and XMP are cleared.
        assert_eq!(out[12..16], *b"VP8X");
        assert_eq!(out[20], 0x20);
        assert_eq!(out, webp_still(false, icc));
        assert_eq!(pixels(&out), pixels(&input));
        assert_eq!(strip_metadata(&out).unwrap(), out);
    }

    #[test]
    fn webp_animation_keeps_frames_and_drops_metadata() {
        let input = webp_animated(true);
        let out = strip_metadata(&input).unwrap();
        for gone in [GPS, b"xmpmeta", b"EXIF", b"XMP "] {
            assert!(!contains(&out, gone));
        }
        assert!(contains(&out, b"ANIM") && contains(&out, b"ANMF"));
        assert_webp_consistent(&out);
        assert_eq!(out[20], 0x02);
        assert_eq!(out, webp_animated(false));
        assert_eq!(pixels(&out), pixels(&input));
    }

    /// Every frame's pixels and delay.
    fn frames(bytes: &[u8]) -> Vec<(Vec<u8>, (u32, u32))> {
        use image::AnimationDecoder;
        let decoder = codecs::webp::WebPDecoder::new(std::io::Cursor::new(bytes)).unwrap();
        decoder
            .into_frames()
            .map(|f| {
                let f = f.unwrap();
                (f.buffer().as_raw().clone(), f.delay().numer_denom_ms())
            })
            .collect()
    }

    #[test]
    fn webp_multi_frame_animation_decodes_the_same() {
        // A second, different frame so that a damaged later frame would show.
        let mut other = Vec::new();
        let rgb: Vec<u8> = raster().iter().map(|b| b.wrapping_add(77)).collect();
        codecs::webp::WebPEncoder::new_lossless(&mut other)
            .write_image(&rgb, 16, 16, ExtendedColorType::Rgb8)
            .unwrap();
        let second = webp_chunk(b"ANMF", &anmf_payload(40, &other[12..]));
        let first = webp_chunk(b"ANMF", &anmf_payload(100, &vp8l()));
        let input = webp_animation(true, &[first, second]);
        let out = strip_metadata(&input).unwrap();
        assert_eq!(frames(&out), frames(&input));
        assert_eq!(frames(&out).len(), 2);
        assert!(!contains(&out, b"EXIF"));
    }

    #[test]
    fn broken_animation_frames_and_missing_image_are_errors() {
        let good = webp_chunk(b"ANMF", &anmf_payload(100, &vp8l()));
        // The second frame's sub-chunk claims more than the frame holds.
        let mut payload = anmf_payload(40, &vp8l());
        payload[20..24].copy_from_slice(&1_000u32.to_le_bytes());
        let bad = webp_chunk(b"ANMF", &payload);
        assert!(strip_metadata(&webp_animation(true, &[good.clone(), bad])).is_err());
        // Frame header cut short, and a frame without image data.
        let short = webp_chunk(b"ANMF", &anmf_payload(100, &[])[..14]);
        assert!(strip_metadata(&webp_animation(true, &[good.clone(), short])).is_err());
        let empty = webp_chunk(b"ANMF", &anmf_payload(100, &[]));
        assert!(strip_metadata(&webp_animation(true, &[empty])).is_err());
        // Stray bytes after the last sub-chunk.
        let stray = webp_chunk(b"ANMF", &anmf_payload(100, &[vp8l(), vec![1, 2]].concat()));
        assert!(strip_metadata(&webp_animation(true, &[stray])).is_err());
        // Metadata inside a frame would survive a plain copy.
        for kind in [b"EXIF", b"XMP "] {
            let sub = [vp8l(), webp_chunk(kind, b"secret")].concat();
            let meta = webp_chunk(b"ANMF", &anmf_payload(100, &sub));
            assert!(strip_metadata(&webp_animation(true, &[good.clone(), meta])).is_err());
        }
        // Image chunks with no payload, in a still, a frame and as an unknown kind.
        for kind in [b"VP8 ", b"VP8L"] {
            assert!(strip_metadata(&riff(&[webp_chunk(kind, &[])])).is_err());
            let empty = webp_chunk(b"ANMF", &anmf_payload(100, &webp_chunk(kind, &[])));
            assert!(strip_metadata(&webp_animation(false, &[good.clone(), empty])).is_err());
        }
        // Animation flag without frames, a still image standing in, or no ANIM.
        let anim = webp_chunk(b"ANIM", &[0; 6]);
        assert!(strip_metadata(&riff(&[vp8x(0x02), anim.clone(), vp8l()])).is_err());
        assert!(strip_metadata(&riff(&[vp8x(0x02), good.clone()])).is_err());
        let short_anim = webp_chunk(b"ANIM", &[0; 4]);
        assert!(strip_metadata(&riff(&[vp8x(0x02), short_anim, good.clone()])).is_err());
        assert!(strip_metadata(&riff(&[vp8x(0x02), anim, good.clone()])).is_ok());
        // Metadata only: nothing to show.
        assert!(strip_metadata(&riff(&webp_metadata())).is_err());
        assert!(strip_metadata(&riff(&[vp8x(0x08), webp_chunk(b"EXIF", b"Exif")])).is_err());
    }

    #[test]
    fn webp_without_vp8x_or_metadata_is_unchanged_and_trailer_is_dropped() {
        let plain = riff(&[vp8l()]);
        assert_eq!(strip_metadata(&plain).unwrap(), plain);
        let mut trailing = plain.clone();
        trailing.extend_from_slice(b"hidden trailer");
        assert_eq!(strip_metadata(&trailing).unwrap(), plain);
        // An odd-sized chunk keeps its padding byte.
        let odd = riff(&[vp8l(), webp_chunk(b"ODDx", b"abc")]);
        assert_eq!(strip_metadata(&odd).unwrap(), odd);
        assert_eq!(pixels(&odd), pixels(&plain));
    }

    #[test]
    fn broken_webp_is_an_error_at_every_length_and_never_panics() {
        let input = webp_still(true, b"icc");
        for len in 0..input.len() {
            assert!(strip_metadata(&input[..len]).is_err(), "prefix {len}");
        }
        // RIFF size too big, odd, too small.
        for size in [input.len() as u32, 5, 2, u32::MAX, u32::MAX - 3] {
            let mut bad = input.clone();
            bad[4..8].copy_from_slice(&size.to_le_bytes());
            assert!(strip_metadata(&bad).is_err(), "riff size {size}");
        }
        // Chunk length past the end, and past the 32-bit range.
        for length in [1_000_000u32, u32::MAX, u32::MAX - 1] {
            let mut bad = input.clone();
            bad[16..20].copy_from_slice(&length.to_le_bytes());
            assert!(strip_metadata(&bad).is_err(), "chunk length {length}");
        }
        // VP8X not first, VP8X too short, no chunks, stray bytes at the end.
        assert!(strip_metadata(&riff(&[vp8l(), vp8x(0)])).is_err());
        assert!(strip_metadata(&riff(&[webp_chunk(b"VP8X", &[0; 4])])).is_err());
        assert!(strip_metadata(&riff(&[])).is_err());
        let mut stray = riff(&[vp8l()]);
        stray.extend_from_slice(&[1, 2, 3]);
        let size = (stray.len() - 8) as u32;
        stray[4..8].copy_from_slice(&size.to_le_bytes());
        assert!(strip_metadata(&stray).is_err());
    }

    /// A two-frame looping animation.
    fn gif() -> Vec<u8> {
        use image::{Delay, Frame, RgbaImage, codecs::gif};
        let mut out = Vec::new();
        {
            let mut encoder = gif::GifEncoder::new(&mut out);
            encoder.set_repeat(gif::Repeat::Infinite).unwrap();
            for shade in [10u8, 200] {
                let image = RgbaImage::from_pixel(16, 16, image::Rgba([shade, 0, 0, 255]));
                let delay = Delay::from_numer_denom_ms(100, 1);
                encoder
                    .encode_frame(Frame::from_parts(image, 0, 0, delay))
                    .unwrap();
            }
        }
        out
    }

    fn gif_extension(label: u8, blocks: &[&[u8]]) -> Vec<u8> {
        let mut out = vec![0x21, label];
        for block in blocks {
            out.push(block.len() as u8);
            out.extend_from_slice(block);
        }
        out.push(0);
        out
    }

    fn gif_frames(bytes: &[u8]) -> Vec<Vec<u8>> {
        use image::AnimationDecoder;
        let decoder = codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).unwrap();
        decoder
            .into_frames()
            .map(|f| f.unwrap().into_buffer().into_raw())
            .collect()
    }

    #[test]
    fn gif_drops_comments_and_xmp_and_keeps_animation() {
        let plain = gif();
        assert_eq!(strip_metadata(&plain).unwrap(), plain);
        assert!(contains(&plain, b"NETSCAPE2.0"));
        // Insert before the trailer, and add bytes after it.
        let mut input = plain[..plain.len() - 1].to_vec();
        input.extend(gif_extension(0xFE, &[GPS]));
        input.extend(gif_extension(0xFF, &[b"XMP DataXMP", b"<xmpmeta/>"]));
        input.extend(gif_extension(0x99, &[b"unknown-data"]));
        input.push(0x3B);
        input.extend_from_slice(b"hidden trailer");
        let out = strip_metadata(&input).unwrap();
        assert_eq!(out, plain);
        assert_eq!(gif_frames(&out).len(), 2);
        assert_eq!(gif_frames(&out), gif_frames(&plain));
    }

    fn bmp() -> Vec<u8> {
        let mut out = Vec::new();
        codecs::bmp::BmpEncoder::new(&mut out)
            .write_image(&raster(), 16, 16, ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    #[test]
    fn bmp_loses_what_follows_its_image_and_wrapped_files_are_refused() {
        let plain = bmp();
        assert_eq!(strip_metadata(&plain).unwrap(), plain);
        let mut input = plain.clone();
        input.extend_from_slice(GPS);
        let out = strip_metadata(&input).unwrap();
        assert!(!contains(&out, GPS));
        assert_eq!(out.len(), plain.len());
        assert_eq!(pixels(&out), pixels(&plain));
        // BI_JPEG and BI_PNG hold a whole file with its own metadata.
        for compression in [4u32, 5] {
            let mut wrapped = plain.clone();
            wrapped[30..34].copy_from_slice(&compression.to_le_bytes());
            assert_eq!(strip_metadata(&wrapped), Err(StripError::Unsupported));
        }
        // A V5 header that names a profile file.
        let mut linked = b"BM".to_vec();
        linked.resize(14 + 124 + 4, 0);
        linked[2] = 142;
        linked[10..14].copy_from_slice(&138u32.to_le_bytes());
        linked[14..18].copy_from_slice(&124u32.to_le_bytes());
        linked[18] = 1;
        linked[22] = 1;
        linked[28] = 32;
        assert_eq!(strip_metadata(&linked).unwrap(), linked);
        linked[70..74].copy_from_slice(b"KNIL");
        assert_eq!(strip_metadata(&linked), Err(StripError::Unsupported));
        // Impossible sizes are errors, not panics.
        let mut huge = plain.clone();
        huge[18..30].fill(0xFF);
        assert!(strip_metadata(&huge).is_err());
    }

    #[test]
    fn gif_extensions_that_are_kept_carry_nothing_extra() {
        let plain = gif();
        let find = |needle: &[u8]| {
            plain
                .windows(needle.len())
                .position(|window| window == needle)
                .unwrap()
        };
        // A second sub-block before the terminator of a graphic control.
        let control = find(&[0x21, 0xF9, 4]) + 7;
        let mut stuffed = plain[..control].to_vec();
        stuffed.push(GPS.len() as u8);
        stuffed.extend_from_slice(GPS);
        stuffed.extend_from_slice(&plain[control..]);
        assert!(matches!(
            strip_metadata(&stuffed),
            Err(StripError::Malformed(_))
        ));
        // More sub-blocks after the loop count: the count alone is kept.
        let looping = find(b"NETSCAPE2.0") + 11 + 4;
        let mut stuffed = plain[..looping].to_vec();
        stuffed.push(GPS.len() as u8);
        stuffed.extend_from_slice(GPS);
        stuffed.extend_from_slice(&plain[looping..]);
        let out = strip_metadata(&stuffed).unwrap();
        assert_eq!(out, plain);
        assert_eq!(gif_frames(&out), gif_frames(&plain));
        // A looping extension without a count, and plain text.
        let mut input = plain[..plain.len() - 1].to_vec();
        input.extend(gif_extension(0xFF, &[b"ANIMEXTS1.0", GPS]));
        input.extend(gif_extension(0x01, &[&[0; 12], GPS]));
        input.push(0x3B);
        assert_eq!(strip_metadata(&input).unwrap(), plain);
    }

    #[test]
    fn bmp_leaves_out_what_lies_between_its_parts() {
        let put = |bytes: &mut [u8], at: usize, value: usize| {
            bytes[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
        };
        // Reserved words, and a gap between the headers and the pixels.
        let plain = bmp();
        let offset = u32::from_le_bytes(plain[10..14].try_into().unwrap()) as usize;
        let mut gap = plain[..offset].to_vec();
        gap.extend_from_slice(GPS);
        gap.extend_from_slice(&plain[offset..]);
        gap[6..10].copy_from_slice(b"HOME");
        put(&mut gap, 10, offset + GPS.len());
        let size = gap.len();
        put(&mut gap, 2, size);
        assert_eq!(pixels(&gap), pixels(&plain));
        assert_eq!(strip_metadata(&gap).unwrap(), plain);
        // A V5 1×1 image with gaps before the pixels and before the profile.
        let mut v5 = b"BM".to_vec();
        v5.resize(14 + 124, 0);
        put(&mut v5, 14, 124);
        v5[18] = 1;
        v5[22] = 1;
        v5[28] = 32;
        v5[70..74].copy_from_slice(b"DEBM");
        let mut tidy = v5.clone();
        v5.extend_from_slice(GPS);
        let pixels_at = v5.len();
        put(&mut v5, 10, pixels_at);
        v5.extend_from_slice(&[1, 2, 3, 4]);
        v5.extend_from_slice(GPS);
        let profile_at = v5.len() - 14;
        put(&mut v5, 126, profile_at);
        put(&mut v5, 130, 3);
        v5.extend_from_slice(b"icc");
        tidy.extend_from_slice(&[1, 2, 3, 4]);
        tidy.extend_from_slice(b"icc");
        let size = tidy.len();
        put(&mut tidy, 2, size);
        put(&mut tidy, 10, 138);
        put(&mut tidy, 126, 138 + 4 - 14);
        put(&mut tidy, 130, 3);
        assert_eq!(strip_metadata(&v5).unwrap(), tidy);
        // Run-length data can go on after its end marker.
        for compression in [1u32, 2] {
            let mut rle = plain.clone();
            rle[28] = 8;
            rle[30..34].copy_from_slice(&compression.to_le_bytes());
            assert_eq!(strip_metadata(&rle), Err(StripError::Unsupported));
        }
    }

    #[test]
    fn truncated_gif_and_bmp_are_errors_at_every_length() {
        for input in [gif(), bmp()] {
            for len in 0..input.len() {
                assert!(strip_metadata(&input[..len]).is_err(), "prefix {len}");
            }
        }
    }

    #[test]
    fn other_input_is_unsupported() {
        for input in [&b""[..], b"GIF89a", b"RIFF....WEBP", b"\xFF", b"BM"] {
            assert!(strip_metadata(input).is_err());
        }
        for input in [
            &b"II*\0\x08\0\0\0"[..],
            b"MM\0*\0\0\0\x08",
            b"\0\0\0\x14ftypheic\0\0\0\0mif1",
            b"\0\0\0\x14ftypavif\0\0\0\0mif1",
        ] {
            assert_eq!(strip_metadata(input), Err(StripError::Unsupported));
        }
    }
}
