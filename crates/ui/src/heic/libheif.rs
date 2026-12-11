// SPDX-License-Identifier: GPL-3.0-only
//! The HEIC/HEIF conversion with the system's libheif (LGPL), loaded at run
//! time: nothing links to it, so the app starts without it and only the
//! conversion is then missing. A HEVC decoder is libheif's to find.

use std::{
    ffi::{c_int, c_void},
    ptr,
    sync::OnceLock,
};

use cayenchat_media::resize::Options;
use image::{GenericImageView, Rgb, codecs::jpeg::JpegEncoder, imageops};
use libloading::Library;

/// The same soname on Linux and FreeBSD.
const SONAME: &str = "libheif.so.1";

// `heif_colorspace_RGB`, `heif_chroma_interleaved_RGB`,
// `heif_chroma_interleaved_RGBA` and `heif_channel_interleaved` of `heif_image.h`.
const COLORSPACE_RGB: c_int = 1;
const CHROMA_INTERLEAVED_RGB: c_int = 10;
const CHROMA_INTERLEAVED_RGBA: c_int = 11;
const CHANNEL_INTERLEAVED: c_int = 10;

/// `struct heif_error`; a code of 0 is success.
#[repr(C)]
struct Error {
    code: c_int,
    subcode: c_int,
    message: *const std::ffi::c_char,
}

/// Declares the functions used and loads them all, or none.
macro_rules! functions {
    ($($name:ident: fn($($argument:ty),*) $(-> $result:ty)?;)*) => {
        struct Api {
            $($name: unsafe extern "C" fn($($argument),*) $(-> $result)?,)*
            /// Keeps the functions above loaded.
            _library: Library,
        }

        impl Api {
            fn load(name: &str) -> Option<Self> {
                // SAFETY: loading runs the library's initializers; this is
                // the system's libheif, found by the loader's usual search.
                let library = unsafe { Library::new(name) }.ok()?;
                // SAFETY: the signatures below are those of `heif.h`.
                unsafe {
                    Some(Self {
                        $($name: *library.get(concat!(stringify!($name), "\0").as_bytes()).ok()?,)*
                        _library: library,
                    })
                }
            }
        }
    };
}

functions! {
    heif_context_alloc: fn() -> *mut c_void;
    heif_context_free: fn(*mut c_void);
    heif_context_set_maximum_image_size_limit: fn(*mut c_void, c_int);
    heif_context_read_from_memory_without_copy:
        fn(*mut c_void, *const c_void, usize, *const c_void) -> Error;
    heif_context_get_primary_image_handle: fn(*mut c_void, *mut *mut c_void) -> Error;
    heif_image_handle_get_width: fn(*const c_void) -> c_int;
    heif_image_handle_get_height: fn(*const c_void) -> c_int;
    heif_image_handle_has_alpha_channel: fn(*const c_void) -> c_int;
    heif_image_handle_is_premultiplied_alpha: fn(*const c_void) -> c_int;
    heif_image_handle_release: fn(*const c_void);
    heif_decode_image:
        fn(*const c_void, *mut *mut c_void, c_int, c_int, *const c_void) -> Error;
    heif_image_get_width: fn(*const c_void, c_int) -> c_int;
    heif_image_get_height: fn(*const c_void, c_int) -> c_int;
    heif_image_get_bits_per_pixel_range: fn(*const c_void, c_int) -> c_int;
    heif_image_get_plane_readonly: fn(*const c_void, c_int, *mut c_int) -> *const u8;
    heif_image_release: fn(*const c_void);
}

/// The loaded library. A failure is not remembered, so installing libheif
/// takes effect without a restart; once loaded it stays loaded.
fn api() -> Option<&'static Api> {
    static API: OnceLock<Api> = OnceLock::new();
    if let Some(api) = API.get() {
        return Some(api);
    }
    let api = Api::load(SONAME)?;
    Some(API.get_or_init(|| api))
}

/// A libheif object, released when dropped.
struct Owned<T: Copy> {
    object: T,
    release: unsafe extern "C" fn(T),
}

impl<T: Copy> Drop for Owned<T> {
    fn drop(&mut self) {
        // SAFETY: `object` is a live object that only this owner releases,
        // with the release function of its kind.
        unsafe { (self.release)(self.object) }
    }
}

pub(crate) fn to_jpeg(bytes: &[u8], options: Options) -> Option<super::Converted> {
    let api = api()?;
    // SAFETY: no arguments; NULL means failure.
    let context = unsafe { (api.heif_context_alloc)() };
    let context = (!context.is_null()).then_some(Owned {
        object: context,
        release: api.heif_context_free,
    })?;
    // libheif refuses larger pictures itself, including any whose real size
    // turns out larger than the one declared and checked below. libheif takes
    // the square of this limit as an area (#1401), so it is the pixel limit's
    // root, not `max_source_side`, which would allow four times the area.
    let side = cayenchat_media::Limits::own_file()
        .max_source_pixels
        .isqrt();
    // SAFETY: `context` is a live context.
    unsafe {
        (api.heif_context_set_maximum_image_size_limit)(context.object, c_int::try_from(side).ok()?)
    };
    // SAFETY: `bytes` outlives `context` and every object made from it, so
    // libheif may read it without a copy; NULL options are allowed.
    let read = unsafe {
        (api.heif_context_read_from_memory_without_copy)(
            context.object,
            bytes.as_ptr().cast(),
            bytes.len(),
            ptr::null(),
        )
    };
    if read.code != 0 {
        return None;
    }

    let mut handle = ptr::null_mut();
    // SAFETY: `context` is live and `handle` is valid to write to.
    let found = unsafe { (api.heif_context_get_primary_image_handle)(context.object, &mut handle) };
    if found.code != 0 || handle.is_null() {
        return None;
    }
    let handle = Owned {
        object: handle.cast_const(),
        release: api.heif_image_handle_release,
    };
    // The size is judged from the header, before anything is decoded.
    // SAFETY: `handle` is a live image handle.
    let (width, height, alpha, premultiplied) = unsafe {
        (
            (api.heif_image_handle_get_width)(handle.object),
            (api.heif_image_handle_get_height)(handle.object),
            (api.heif_image_handle_has_alpha_channel)(handle.object) != 0,
            (api.heif_image_handle_is_premultiplied_alpha)(handle.object) != 0,
        )
    };
    // An alpha channel is asked for only where there is one.
    let (chroma, channels) = if alpha {
        (CHROMA_INTERLEAVED_RGBA, 4)
    } else {
        (CHROMA_INTERLEAVED_RGB, 3)
    };
    let fits = |width, height| super::within_limits(width, height, channels as u64);
    if !fits(u32::try_from(width).ok()?, u32::try_from(height).ok()?) {
        return None;
    }

    let mut image = ptr::null_mut();
    // SAFETY: `handle` is live and `image` is valid to write to. NULL options
    // are the defaults, which apply `irot`, `imir` and `clap` to the pixels.
    let decoded = unsafe {
        (api.heif_decode_image)(
            handle.object,
            &mut image,
            COLORSPACE_RGB,
            chroma,
            ptr::null(),
        )
    };
    if decoded.code != 0 || image.is_null() {
        return None;
    }
    let image = Owned {
        object: image.cast_const(),
        release: api.heif_image_release,
    };
    let mut stride: c_int = 0;
    // SAFETY: `image` is a live image and `stride` is valid to write to. The
    // other functions answer -1 for a missing plane.
    let (width, height, depth, plane) = unsafe {
        (
            (api.heif_image_get_width)(image.object, CHANNEL_INTERLEAVED),
            (api.heif_image_get_height)(image.object, CHANNEL_INTERLEAVED),
            (api.heif_image_get_bits_per_pixel_range)(image.object, CHANNEL_INTERLEAVED),
            (api.heif_image_get_plane_readonly)(image.object, CHANNEL_INTERLEAVED, &mut stride),
        )
    };
    // What came out is checked again rather than taken from the header.
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    if !fits(width, height) || depth != 8 || plane.is_null() {
        return None;
    }
    let row_length = width as usize * channels;
    let stride = usize::try_from(stride).ok().filter(|&s| s >= row_length)?;
    stride
        .checked_mul(height as usize)
        .filter(|&length| length <= isize::MAX as usize)?;
    let pixels = Plane {
        // SAFETY: libheif's plane holds `height` rows of `stride` bytes, each
        // starting with `width` decoded pixels of `channels` bytes, while
        // `image` is alive, which is longer than `pixels`; the checks above
        // keep `row_length` within a row.
        rows: unsafe { rows(plane, stride, row_length, height as usize) },
        width,
        channels,
        premultiplied,
    };

    // A new JPEG from the pixels alone: nothing of the source is passed on.
    // They are read from libheif's plane, so there is no second full-size
    // copy: only the shrunk picture is held besides it.
    let (small_width, small_height) = options.size_for(width, height);
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, options.jpeg_quality);
    if (small_width, small_height) == (width, height) {
        encoder.encode_image(&pixels).ok()?;
    } else {
        let small = imageops::thumbnail(&pixels, small_width, small_height);
        encoder.encode_image(&small).ok()?;
    }
    Some((jpeg, (width, height)))
}

/// The pixel bytes of each row of a plane. The padding that follows them up to
/// `stride` is not borrowed: libheif need not have initialized it.
///
/// # Safety
/// For every `y < height`, the `row_length` bytes at `plane + y * stride` must
/// be initialized and stay unchanged for `'a`, all within one allocation.
unsafe fn rows<'a>(
    plane: *const u8,
    stride: usize,
    row_length: usize,
    height: usize,
) -> Vec<&'a [u8]> {
    (0..height)
        // SAFETY: the caller's promise.
        .map(|y| unsafe { std::slice::from_raw_parts(plane.add(y * stride), row_length) })
        .collect()
}

/// libheif's interleaved plane, seen as the RGB picture to be encoded.
struct Plane<'a> {
    /// `width` pixels each, from the top.
    rows: Vec<&'a [u8]>,
    width: u32,
    /// 3 (RGB) or 4 (RGBA).
    channels: usize,
    premultiplied: bool,
}

impl GenericImageView for Plane<'_> {
    type Pixel = Rgb<u8>;

    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.rows.len() as u32)
    }

    fn get_pixel(&self, x: u32, y: u32) -> Rgb<u8> {
        let at = x as usize * self.channels;
        let pixel = &self.rows[y as usize][at..at + self.channels];
        Rgb(match *pixel {
            [r, g, b, a] => on_white([r, g, b, a], self.premultiplied),
            _ => [pixel[0], pixel[1], pixel[2]],
        })
    }
}

/// An RGBA pixel over white, as JPEG has no alpha. Merely dropping it would
/// show whatever colors lie under transparent areas.
fn on_white(pixel: [u8; 4], premultiplied: bool) -> [u8; 3] {
    let alpha = u32::from(pixel[3]);
    std::array::from_fn(|i| {
        let color = u32::from(pixel[i]);
        let color = if premultiplied {
            color
        } else {
            (color * alpha + 127) / 255
        };
        (color + 255 - alpha).min(255) as u8
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heic::tests::ROTATED_GPS;

    /// The conversion at the original size.
    fn to_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
        shrunk(bytes, Options::default())
    }

    fn shrunk(bytes: &[u8], options: Options) -> Option<Vec<u8>> {
        super::to_jpeg(bytes, options).map(|(jpeg, _)| jpeg)
    }

    fn contains(bytes: &[u8], part: &[u8]) -> bool {
        bytes.windows(part.len()).any(|window| window == part)
    }

    /// Encodes a plane whose rows are followed by padding that, as in older
    /// libheif, was never written.
    fn encode_padded<const N: usize>(rows_of_pixels: [[u8; N]; 2], channels: usize) -> Vec<u8> {
        const PADDING: usize = 5;
        let stride = N + PADDING;
        let mut plane = Box::<[u8]>::new_uninit_slice(stride * rows_of_pixels.len());
        for (y, row) in rows_of_pixels.iter().enumerate() {
            for (x, &byte) in row.iter().enumerate() {
                plane[y * stride + x].write(byte);
            }
        }
        let pixels = Plane {
            // SAFETY: the `N` bytes of each row were written just above, and
            // `plane` outlives `pixels`.
            rows: unsafe { rows(plane.as_ptr().cast(), stride, N, rows_of_pixels.len()) },
            width: (N / channels) as u32,
            channels,
            premultiplied: false,
        };
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, Options::default().jpeg_quality)
            .encode_image(&pixels)
            .unwrap();
        jpeg
    }

    /// Checks a 1 × 2 JPEG, within the encoder's rounding.
    fn assert_rows(jpeg: &[u8], expected: [[u8; 3]; 2]) {
        let image = image::load_from_memory(jpeg).unwrap().to_rgb8();
        assert_eq!(image.dimensions(), (1, 2));
        for (pixel, expected) in image.pixels().zip(expected) {
            let near = pixel.0.iter().zip(expected).all(|(a, b)| a.abs_diff(b) < 8);
            assert!(near, "{:?} is not {expected:?}", pixel.0);
        }
    }

    #[test]
    fn a_padded_rgb_plane_is_encoded_from_its_pixels_alone() {
        let jpeg = encode_padded([[200, 200, 200], [40, 40, 40]], 3);
        assert_rows(&jpeg, [[200, 200, 200], [40, 40, 40]]);
    }

    #[test]
    fn a_padded_rgba_plane_is_encoded_over_white() {
        let jpeg = encode_padded([[40, 40, 40, 255], [40, 40, 40, 0]], 4);
        assert_rows(&jpeg, [[40, 40, 40], [255, 255, 255]]);
    }

    #[test]
    fn without_the_library_there_is_no_converter() {
        assert!(Api::load("libcayenchat-no-such-heif.so.1").is_none());
    }

    /// Passes with or without libheif.
    #[test]
    fn what_cannot_be_read_is_not_converted() {
        assert_eq!(to_jpeg(b""), None);
        assert_eq!(to_jpeg(b"\0\0\0\x14ftypheic\0\0\0\0mif1"), None);
        assert_eq!(to_jpeg(&ROTATED_GPS[..200]), None);
    }

    #[test]
    fn transparency_goes_over_white() {
        assert_eq!(on_white([10, 20, 30, 255], false), [10, 20, 30]);
        assert_eq!(on_white([10, 20, 30, 0], false), [255, 255, 255]);
        assert_eq!(on_white([200, 0, 0, 128], false), [227, 127, 127]);
        assert_eq!(on_white([100, 0, 0, 128], true), [227, 127, 127]);
        assert_eq!(on_white([255, 255, 255, 1], true), [255, 255, 255]);
    }

    /// The size of an iPhone 15's photos, over the preview limits. The fixture
    /// is one colour, made with `magick -size 5712x4284 xc:'#c00000' -depth 8
    /// -strip -quality 50` (ImageMagick 7.1.1, libheif 1.23.6 with x265).
    #[test]
    #[ignore = "needs the system's libheif with a HEVC decoder; run with -- --ignored"]
    fn a_24_megapixel_heic_is_converted() {
        let jpeg = to_jpeg(include_bytes!("large.heic")).expect("libheif reads HEIC");
        let image = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();
        assert_eq!(image.dimensions(), (5712, 4284));
    }

    #[test]
    #[ignore = "needs the system's libheif with a HEVC decoder; run with -- --ignored"]
    fn a_heic_becomes_an_upright_jpeg_without_metadata() {
        // The check below can see the metadata in the original.
        assert!(contains(ROTATED_GPS, b"Exif"));

        let jpeg = to_jpeg(ROTATED_GPS).expect("libheif reads HEIC");
        assert!(!contains(&jpeg, b"Exif"));
        assert!(!contains(&jpeg, b"ns.adobe.com/xap"));
        // The public host's gate accepts it as any other JPEG.
        let sent = cayenchat_upload::strip::strip_metadata(&jpeg).unwrap();

        let image = image::load_from_memory_with_format(&sent, image::ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        assert_eq!(image.dimensions(), (64, 128));
        let top = image.get_pixel(32, 16).0;
        let bottom = image.get_pixel(32, 112).0;
        assert!(top[0] > 180 && top[2] < 80, "red on top: {top:?}");
        assert!(bottom[2] > 180 && bottom[0] < 80, "blue below: {bottom:?}");
    }

    #[test]
    #[ignore = "needs the system's libheif with a HEVC decoder; run with -- --ignored"]
    fn a_heic_is_shrunk_upright_in_the_same_conversion() {
        let options = Options {
            max_long_edge: Some(64),
            jpeg_quality: 90,
        };
        let jpeg = shrunk(ROTATED_GPS, options).expect("libheif reads HEIC");
        assert!(!contains(&jpeg, b"Exif"));
        let image = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        assert_eq!(image.dimensions(), (32, 64));
        let (top, bottom) = (image.get_pixel(16, 8).0, image.get_pixel(16, 56).0);
        assert!(top[0] > 180 && top[2] < 80, "red on top: {top:?}");
        assert!(bottom[2] > 180 && bottom[0] < 80, "blue below: {bottom:?}");
    }
}
