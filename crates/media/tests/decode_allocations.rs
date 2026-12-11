// SPDX-License-Identifier: MPL-2.0
//! Measures allocations made by the public media decode entry points.

use std::alloc::{GlobalAlloc, Layout, System};
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use cayenchat_media::{CancelFlag, Limits, avatar_edit, decode};

struct TrackingAllocator;

static TRACK: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static LARGEST: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;

unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            record_allocation(layout.size());
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            record_allocation(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
        unsafe { System.dealloc(pointer, layout) };
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let result = unsafe { System.realloc(pointer, layout, size) };
        if !result.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
            record_allocation(size);
        }
        result
    }
}

fn record_allocation(size: usize) {
    let live = LIVE.fetch_add(size, Ordering::SeqCst) + size;
    PEAK.fetch_max(live, Ordering::SeqCst);
    if TRACK.load(Ordering::SeqCst) {
        LARGEST.fetch_max(size, Ordering::SeqCst);
    }
}

/// The counters are process-wide, so each test holds this for its whole run.
static MEASURING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn within_budget<T>(budget: usize, decode: impl FnOnce() -> T) -> T {
    let baseline = LIVE.load(Ordering::SeqCst);
    PEAK.store(baseline, Ordering::SeqCst);
    LARGEST.store(0, Ordering::SeqCst);
    TRACK.store(true, Ordering::SeqCst);
    let result = decode();
    TRACK.store(false, Ordering::SeqCst);

    let largest = LARGEST.load(Ordering::SeqCst);
    let peak = PEAK.load(Ordering::SeqCst).saturating_sub(baseline);
    assert!(largest <= budget, "single allocation {largest} > {budget}");
    assert!(peak <= budget, "simultaneous allocations {peak} > {budget}");
    result
}

fn png_with_icc(profile_bytes: usize) -> Vec<u8> {
    let mut info = png::Info::with_size(1, 1);
    info.color_type = png::ColorType::Rgb;
    info.bit_depth = png::BitDepth::Eight;
    info.icc_profile = Some(Cow::Owned(vec![0; profile_bytes]));
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::with_info(&mut bytes, info).unwrap();
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[255, 0, 0]).unwrap();
    drop(writer);
    bytes
}

fn png_with_text(width: u32, height: u32, text_bytes: usize) -> Vec<u8> {
    let mut info = png::Info::with_size(width, height);
    info.color_type = png::ColorType::Rgba;
    info.bit_depth = png::BitDepth::Eight;
    info.uncompressed_latin1_text
        .push(png::text_metadata::TEXtChunk::new(
            "Comment",
            "x".repeat(text_bytes),
        ));
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::with_info(&mut bytes, info).unwrap();
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![0; width as usize * height as usize * 4])
        .unwrap();
    drop(writer);
    bytes
}

#[test]
fn image_allocations_obey_decode_budgets() {
    let _serial = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    let png = png_with_icc(2 * 1024 * 1024);
    let preview_budget = 1024 * 1024;
    let limits = Limits {
        max_decode_bytes: preview_budget as u64,
        ..Limits::default()
    };
    let thumbnail = within_budget(preview_budget, || {
        decode::thumbnail(&png, &limits, &CancelFlag::default())
    });
    assert!(thumbnail.is_ok());

    assert!(within_budget(24 * 1024 * 1024, || {
        decode::is_small_original(&png)
    }));
    assert!(within_budget(48 * 1024 * 1024, || avatar_edit::open(&png)).is_ok());

    let gif = include_bytes!("../src/testdata/partial-frame.gif");
    let limits = Limits {
        max_source_pixels: 3000 * 3000,
        ..Limits::default()
    };
    let result = within_budget(48 * 1024 * 1024, || {
        decode::thumbnail(gif, &limits, &CancelFlag::default())
    });
    assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge));

    let text_png = png_with_text(1, 1, 1536 * 1024);
    let small_budget = 1024 * 1024;
    let limits = Limits {
        max_decode_bytes: small_budget as u64,
        ..Limits::default()
    };
    let result = within_budget(small_budget, || {
        decode::thumbnail(&text_png, &limits, &CancelFlag::default())
    });
    assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge));

    let raster_png = png_with_text(4096, 2800, 7 * 1024 * 1024);
    let result = within_budget(48 * 1024 * 1024, || {
        decode::thumbnail(&raster_png, &Limits::default(), &CancelFlag::default())
    });
    assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge));
    let result = within_budget(48 * 1024 * 1024, || avatar_edit::open(&raster_png));
    assert!(matches!(result, Err(cayenchat_media::LoadError::TooLarge)));

    let original_png = png_with_text(2048, 3200, 64 * 1024);
    assert!(original_png.len() <= 256 * 1024);
    assert!(!within_budget(24 * 1024 * 1024, || {
        decode::is_small_original(&original_png)
    }));

    let (width, height) = (4096u32, 2800u32);
    let mut info = png::Info::with_size(width, height);
    info.color_type = png::ColorType::Rgba;
    info.bit_depth = png::BitDepth::Eight;
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::with_info(&mut bytes, info).unwrap();
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![255; width as usize * height as usize * 4])
        .unwrap();
    drop(writer);

    // The decoded source (at most 48 MiB) plus the 2048 × 1400 result; no
    // floating-point intermediate of the resize.
    let source = within_budget(64 * 1024 * 1024, || avatar_edit::open(&bytes)).unwrap();
    assert_eq!((source.width(), source.height()), (2048, 1400));
}

#[test]
fn decoder_construction_does_not_allocate_raster_sized_memory() {
    let _serial = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    // The header declares a 4096 × 2800 RGBA raster (about 44 MiB) while the
    // data itself compresses to a few kilobytes. Rejecting it against a
    // 16 MiB decode budget must not allocate anything near the raster size,
    // so the decoder's construction itself is cheap.
    let png = png_with_text(4096, 2800, 0);
    assert!(png.len() < 256 * 1024);
    let limits = Limits {
        max_decode_bytes: 16 * 1024 * 1024,
        ..Limits::default()
    };
    let result = within_budget(1024 * 1024, || {
        decode::thumbnail(&png, &limits, &CancelFlag::default())
    });
    assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge));
}

#[test]
fn retained_exif_is_charged_to_the_decode_budget() {
    let _serial = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    // `png` retains eXIf twice for the decoder's lifetime and its internal
    // allocation limit is fixed at construction, so the 6 MiB of eXIf must be
    // charged (twice) before the 44 MiB raster, which then no longer fits.
    let (width, height) = (4096u32, 2800u32);
    let mut info = png::Info::with_size(width, height);
    info.color_type = png::ColorType::Rgba;
    info.bit_depth = png::BitDepth::Eight;
    info.exif_metadata = Some(Cow::Owned(vec![0; 6 * 1024 * 1024]));
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::with_info(&mut bytes, info).unwrap();
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![0; width as usize * height as usize * 4])
        .unwrap();
    drop(writer);

    let result = within_budget(48 * 1024 * 1024, || {
        decode::thumbnail(&bytes, &Limits::default(), &CancelFlag::default())
    });
    assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge));
}

fn png_raster(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![7; width as usize * height as usize * 4])
        .unwrap();
    drop(writer);
    bytes
}

#[test]
fn png_raster_declared_by_ihdr_leaves_less_for_png_internal_buffers() {
    let _serial = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    // Rasters of 2 MiB under, and just over, a 4 MiB budget. `png`'s own
    // allocation limit is fixed when the decoder is built, so it must already
    // exclude the raster: the sum of both may not exceed the budget.
    let budget = 4 * 1024 * 1024;
    let limits = Limits {
        max_decode_bytes: budget as u64,
        ..Limits::default()
    };
    let near = png_raster(1024, 700);
    let result = within_budget(budget, || {
        decode::thumbnail(&near, &limits, &CancelFlag::default())
    });
    assert!(result.is_ok());
    let over = png_raster(1024, 1100);
    let result = within_budget(budget, || {
        decode::thumbnail(&over, &limits, &CancelFlag::default())
    });
    assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge));
}

/// Inserts a valid tEXt chunk between the signature and IHDR.
fn with_text_before_ihdr(png: &[u8]) -> Vec<u8> {
    let (kind, body) = (b"tEXt", b"Comment\0x");
    let mut crc = 0xffff_ffffu32;
    for &byte in kind.iter().chain(body.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    let mut out = png[..8].to_vec();
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out.extend_from_slice(&(!crc).to_be_bytes());
    out.extend_from_slice(&png[8..]);
    out
}

#[test]
fn chunk_before_ihdr_does_not_skip_the_raster_reservation() {
    let _serial = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    // 8192 × 100 RGBA (3.1 MiB) in a 3.2 MiB budget leaves no room for the
    // headroom, so the ordinary file is refused. Moving a tEXt chunk ahead of
    // IHDR must not turn the estimate into 0 and let the stripped file in.
    let budget = 3_281_237usize;
    let limits = Limits {
        max_decode_bytes: budget as u64,
        ..Limits::default()
    };
    let plain = png_raster(8192, 100);
    let result = within_budget(budget, || {
        decode::thumbnail(&plain, &limits, &CancelFlag::default())
    });
    assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge));
    let tricky = with_text_before_ihdr(&plain);
    let result = within_budget(budget, || {
        decode::thumbnail(&tricky, &limits, &CancelFlag::default())
    });
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn png_decode_peak_stays_within_the_default_budget_near_the_limit() {
    let _serial = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    let budget = Limits::default().max_decode_bytes as usize;
    // 4096 × 3070 RGBA is 50,298,880 B: within the budget by 32 KiB, so the
    // headroom for `png`'s unreserved buffers makes it TooLarge.
    let plain = png_raster(4096, 3070);
    let adam7 = include_bytes!("adam7-4096x3070.png");
    for bytes in [&plain[..], &adam7[..]] {
        let result = within_budget(budget, || {
            decode::thumbnail(bytes, &Limits::default(), &CancelFlag::default())
        });
        assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge));
    }
    // The edge is the budget less 512 KiB of headroom (49,807,360 B), less
    // what `png` itself reserves. 4096 × 3030 RGBA (49,643,520 B) decodes with
    // a peak under the budget (the unreserved buffers measured 282,616 B
    // plain and 299,000 B Adam7, so 512 KiB leaves about 1.7×); 4096 × 3041
    // is past the edge.
    let fits = png_raster(4096, 3030);
    let result = within_budget(budget, || {
        decode::thumbnail(&fits, &Limits::default(), &CancelFlag::default())
    });
    assert!(result.is_ok(), "{result:?}");
    let over = png_raster(4096, 3041);
    let result = within_budget(budget, || {
        decode::thumbnail(&over, &Limits::default(), &CancelFlag::default())
    });
    assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge));
}

#[path = "../src/format_fixtures.rs"]
mod format_fixtures;

fn encoded(format: image::ImageFormat, width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(width, height, image::Rgba([255, 0, 0, 255]))
        .write_to(&mut std::io::Cursor::new(&mut bytes), format)
        .unwrap();
    bytes
}

/// BMP and ICO decoders do not honour `max_alloc` (`image` ignores it), so
/// their real allocations are measured against the default 48 MiB budget:
/// large valid files, and headers declaring much more than the data holds.
#[test]
fn bmp_and_ico_decodes_stay_within_the_default_budget() {
    let _serial = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    let budget = Limits::default().max_decode_bytes as usize;
    let decode = |bytes: &[u8]| {
        within_budget(budget, || {
            decode::thumbnail(bytes, &Limits::default(), &CancelFlag::default())
        })
    };
    // Valid and large: 2000 × 2000 RGBA (16 MB).
    let result = decode(&encoded(image::ImageFormat::Bmp, 2000, 2000));
    assert!(result.is_ok(), "{result:?}");
    // A raster past the budget, within the pixel limit: refused up front.
    assert_eq!(
        decode(&encoded(image::ImageFormat::Bmp, 4096, 4096)),
        Err(cayenchat_media::LoadError::TooLarge)
    );
    // BMP fits up to the budget (3000 × 3000 RGBA, 36 MB).
    assert!(decode(&encoded(image::ImageFormat::Bmp, 3000, 3000)).is_ok());
    let png = encoded(image::ImageFormat::Png, 256, 256);
    let ico = format_fixtures::ico_of(&[(0, 0, png.clone())]);
    assert!(decode(&ico).is_ok());

    // A PNG entry takes the PNG path whatever the directory says: a 16 × 16
    // directory over a 4096 × 3070 PNG (50.3 MB of raster) is over the budget,
    // and a 20 MiB compressed iCCP is stripped, not inflated.
    use format_fixtures::*;
    let real_png = |width: u32, height: u32, icc: Option<usize>| {
        let mut info = png::Info::with_size(width, height);
        info.color_type = png::ColorType::Rgba;
        info.bit_depth = png::BitDepth::Eight;
        info.icc_profile = icc.map(|len| std::borrow::Cow::Owned(vec![0; len]));
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::with_info(&mut bytes, info).unwrap();
        encoder.set_compression(png::Compression::High);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&vec![0; width as usize * height as usize * 4])
            .unwrap();
        drop(writer);
        bytes
    };
    let huge_icc = ico_of(&[(16, 16, real_png(16, 16, Some(20 * 1024 * 1024)))]);
    assert!(huge_icc.len() < 1024 * 1024);
    assert!(decode(&huge_icc).is_ok());
    let big = ico_of(&[(16, 16, real_png(4096, 3070, None))]);
    assert_eq!(decode(&big), Err(cayenchat_media::LoadError::TooLarge));

    // Hostile: far more declared than present.
    // Run-length data that ends early decodes to a mostly empty image: only
    // the budget is at stake here.
    let _ = decode(&bmp_rle8(4000, 4000));
    for (name, bytes) in [
        ("bmp 4000²", bmp_declaring(4000, 4000, 64)),
        ("bmp 8192²", bmp_declaring(8192, 8192, 64)),
        (
            "ico png 60000²",
            ico_of(&[(0, 0, png_declaring(png.clone(), 60_000, 60_000))]),
        ),
        (
            "ico png 4096²",
            ico_of(&[(0, 0, png_declaring(png.clone(), 4096, 4096))]),
        ),
    ] {
        assert!(decode(&bytes).is_err(), "{name}");
    }
}

/// AVIF goes through `rav1d`, which has no allocation limit to set: the memory
/// it needs is estimated from the sequence header before decoding. The estimate
/// must stay above what is really allocated, so a budget just above it still
/// holds, and frames that do not fit are refused before any frame memory exists.
#[test]
fn avif_decodes_stay_within_the_estimate_and_the_default_budget() {
    let _serial = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    // 4096 × 4096, 8 bit, 4:2:0: peak measured at 32 MiB (planes 24 MiB).
    let flat = include_bytes!("../src/testdata/plasma4096.avif");
    // 4096 × 4096, 10 bit, 4:4:4: 96 MiB of planes alone.
    let wide = include_bytes!("../src/testdata/plasma4096_444_10.avif");
    let default_budget = Limits::default().max_decode_bytes as usize;
    let result = within_budget(default_budget, || {
        decode::thumbnail(flat, &Limits::default(), &CancelFlag::default())
    });
    assert_eq!(result.map(|thumb| thumb.source_width), Ok(4096));
    // The estimate for the first is 25.2 + 16.7 MB; 44 MiB holds it.
    let tight = Limits {
        max_decode_bytes: 44 * 1024 * 1024,
        ..Limits::default()
    };
    let result = within_budget(44 * 1024 * 1024, || {
        decode::thumbnail(flat, &tight, &CancelFlag::default())
    });
    assert!(result.is_ok(), "{result:?}");
    let result = within_budget(1024 * 1024, || {
        decode::thumbnail(wide, &Limits::default(), &CancelFlag::default())
    });
    assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge));
    // Smaller frames are fine in a bigger budget, still inside the estimate.
    let roomy = Limits {
        max_decode_bytes: 160 * 1024 * 1024,
        ..Limits::default()
    };
    let result = within_budget(160 * 1024 * 1024, || {
        decode::thumbnail(wide, &roomy, &CancelFlag::default())
    });
    assert!(result.is_ok(), "{result:?}");
}

fn be32(bytes: &[u8], at: usize) -> usize {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

fn put_be32(bytes: &mut [u8], at: usize, value: usize) {
    bytes[at..at + 4].copy_from_slice(&(value as u32).to_be_bytes());
}

fn find(bytes: &[u8], tag: &[u8; 4]) -> usize {
    bytes.windows(4).position(|w| w == tag).unwrap()
}

/// The AV1 data of a single item file made by the fixtures here (`iloc`
/// version 0 with one extent, `mdat` last).
fn av1_data(avif: &[u8]) -> &[u8] {
    let iloc = find(avif, b"iloc");
    let (offset, length) = (be32(avif, iloc + 16), be32(avif, iloc + 26));
    &avif[offset..offset + length]
}

/// `avif` with `extra` added to the end of `mdat`, and the length of the
/// primary item (`iloc`, extent length) grown to cover it.
fn with_item_tail(avif: &[u8], extra: &[u8]) -> Vec<u8> {
    let mut out = avif.to_vec();
    out.extend_from_slice(extra);
    let iloc = find(&out, b"iloc");
    let length = be32(&out, iloc + 26);
    put_be32(&mut out, iloc + 26, length + extra.len());
    let mdat = find(&out, b"mdat") - 4;
    let size = be32(&out, mdat);
    put_be32(&mut out, mdat, size + extra.len());
    out
}

/// The sequence header OBU (type 1, with its size field) inside `av1`.
fn sequence_header_obu(av1: &[u8]) -> Vec<u8> {
    let mut rest = av1;
    while !rest.is_empty() {
        let size = rest[1] as usize; // sizes here are below 128
        let (obu, tail) = rest.split_at(2 + size);
        if (obu[0] >> 3) & 15 == 1 {
            return obu.to_vec();
        }
        rest = tail;
    }
    panic!("no sequence header");
}

/// Files that are well formed but whose headers promise less than the decoder
/// would be given must be refused before any large allocation.
#[test]
fn avif_files_that_hide_large_frames_are_refused_before_decoding() {
    let _serial = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    let budget = Limits::default().max_decode_bytes as usize;
    let small = include_bytes!("../src/testdata/opaque8.avif");
    let wide = include_bytes!("../src/testdata/plasma4096_444_10.avif");
    let alpha = include_bytes!("../src/testdata/alpha.avif");

    // Two sequence headers in the primary item: the small one comes last.
    let two_headers = with_item_tail(wide, &sequence_header_obu(av1_data(small)));
    let result = within_budget(budget, || {
        decode::thumbnail(&two_headers, &Limits::default(), &CancelFlag::default())
    });
    assert!(result.is_err(), "{result:?}");

    // An alpha item holding a 4096 × 4096 4:4:4 10 bit picture.
    let mut big_alpha = alpha.to_vec();
    let data = av1_data(wide);
    let at = big_alpha.len();
    big_alpha.extend_from_slice(data);
    let iloc = find(&big_alpha, b"iloc");
    put_be32(&mut big_alpha, iloc + 34, at);
    put_be32(&mut big_alpha, iloc + 44, data.len());
    let mdat = find(&big_alpha, b"mdat") - 4;
    let size = be32(&big_alpha, mdat);
    put_be32(&mut big_alpha, mdat, size + data.len());
    let result = within_budget(budget, || {
        decode::thumbnail(&big_alpha, &Limits::default(), &CancelFlag::default())
    });
    assert!(result.is_err(), "{result:?}");
}

/// A blank TIFF of `rows` rows a strip, with PackBits (which `tiff` always
/// decodes) or uncompressed. `write_strip` writes broken compressed strips in
/// `tiff` 0.11.3, so the whole raster is written at once.
fn blank_tiff<C: tiff::encoder::colortype::ColorType>(
    width: u32,
    height: u32,
    rows: u32,
    compression: tiff::encoder::Compression,
) -> Vec<u8>
where
    C::Inner: Default + Clone,
    [C::Inner]: tiff::encoder::TiffValue,
{
    let mut bytes = std::io::Cursor::new(Vec::new());
    let mut encoder = tiff::encoder::TiffEncoder::new(&mut bytes)
        .unwrap()
        .with_compression(compression);
    let mut image = encoder.new_image::<C>(width, height).unwrap();
    image.rows_per_strip(rows).unwrap();
    let samples = width as usize * height as usize * C::BITS_PER_SAMPLE.len();
    image
        .write_data(&vec![C::Inner::default(); samples])
        .unwrap();
    bytes.into_inner()
}

/// The user's own TIFF (`decode::to_png`, as `resize::shrink` decodes it) is
/// held to `Limits::own_file`: a raster at the limit converts within three
/// rasters, the TIFF allocation budget, and one past it is refused from the
/// header before any raster memory exists (#1401).
#[test]
fn tiff_conversion_holds_the_own_file_limits() {
    use tiff::encoder::Compression::{Packbits, Uncompressed};
    use tiff::encoder::colortype::{RGBA8, RGBA16};
    let _serial = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    let raster = Limits::own_file().max_decode_bytes as usize;
    let converts = |name: &str, bytes: Vec<u8>| {
        let result = within_budget(3 * raster, || decode::to_png(&bytes));
        assert!(result.is_ok(), "{name}: {result:?}");
    };
    // 8192 × 8192 RGBA, 8 bit: the pixel and raster limits at once. The
    // uncompressed single strip, as screenshots are saved, is a raster that
    // `tiff` reads into a buffer of its own.
    converts(
        "8192² rgba8 in strips",
        blank_tiff::<RGBA8>(8192, 8192, 64, Packbits),
    );
    converts(
        "8192² rgba8 in one raw strip",
        blank_tiff::<RGBA8>(8192, 8192, 8192, Uncompressed),
    );
    // 5792 × 5792 RGBA, 16 bit: just under the raster limit.
    converts(
        "5792² rgba16",
        blank_tiff::<RGBA16>(5792, 5792, 64, Packbits),
    );

    // Past the pixel limit, or past the raster limit within it.
    for (name, bytes) in [
        (
            "8193 × 8192 rgba8",
            blank_tiff::<RGBA8>(8193, 8192, 64, Packbits),
        ),
        (
            "5793² rgba16",
            blank_tiff::<RGBA16>(5793, 5793, 64, Packbits),
        ),
    ] {
        let result = within_budget(1 << 20, || decode::to_png(&bytes));
        assert_eq!(result, Err(cayenchat_media::LoadError::TooLarge), "{name}");
    }
}
