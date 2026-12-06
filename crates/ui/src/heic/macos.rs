// SPDX-License-Identifier: GPL-3.0-only
//! The HEIC/HEIF conversion with ImageIO.

use std::ptr;

use core_foundation::{
    base::{CFType, CFTypeRef, TCFType},
    boolean::CFBoolean,
    data::CFData,
    dictionary::{CFDictionary, CFDictionaryRef},
    number::CFNumber,
    string::{CFString, CFStringRef},
};
use core_foundation_sys::data::{CFDataCreateMutable, CFDataRef, CFMutableDataRef};

/// ImageIO's lossy quality, from 0 to 1.
const QUALITY: f64 = 0.9;

// The ImageIO objects are Core Foundation objects, held here as `CFTypeRef`.
#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCGImagePropertyPixelWidth: CFStringRef;
    static kCGImagePropertyPixelHeight: CFStringRef;
    static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
    static kCGImageSourceCreateThumbnailWithTransform: CFStringRef;
    static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
    static kCGImageDestinationLossyCompressionQuality: CFStringRef;
    fn CGImageSourceCreateWithData(data: CFDataRef, options: CFDictionaryRef) -> CFTypeRef;
    fn CGImageSourceGetPrimaryImageIndex(source: CFTypeRef) -> usize;
    fn CGImageSourceCopyPropertiesAtIndex(
        source: CFTypeRef,
        index: usize,
        options: CFDictionaryRef,
    ) -> CFDictionaryRef;
    fn CGImageSourceCreateThumbnailAtIndex(
        source: CFTypeRef,
        index: usize,
        options: CFDictionaryRef,
    ) -> CFTypeRef;
    fn CGImageDestinationCreateWithData(
        data: CFMutableDataRef,
        kind: CFStringRef,
        count: usize,
        options: CFDictionaryRef,
    ) -> CFTypeRef;
    fn CGImageDestinationAddImage(
        destination: CFTypeRef,
        image: CFTypeRef,
        properties: CFDictionaryRef,
    );
    fn CGImageDestinationFinalize(destination: CFTypeRef) -> bool;
}

type Properties = CFDictionary<CFString, CFType>;

pub(crate) fn to_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    let data = CFData::from_buffer(bytes);
    // SAFETY: the data is a live CFData; NULL options are allowed.
    let source =
        owned(unsafe { CGImageSourceCreateWithData(data.as_concrete_TypeRef(), ptr::null()) })?;
    // SAFETY: `source` is a live image source.
    let index = unsafe { CGImageSourceGetPrimaryImageIndex(source.as_CFTypeRef()) };
    // The size is judged from the header, before anything is decoded.
    let properties = properties(&source, index)?;
    let side = |name: CFStringRef| {
        let value = properties.find(name)?.downcast::<CFNumber>()?.to_i64()?;
        u32::try_from(value).ok()
    };
    // SAFETY: ImageIO's constant keys live as long as the process.
    let (width, height) = unsafe {
        (
            side(kCGImagePropertyPixelWidth)?,
            side(kCGImagePropertyPixelHeight)?,
        )
    };
    if !super::within_limits(width, height) {
        return None;
    }

    // A "thumbnail" of the full size is how ImageIO hands out the picture with
    // its rotation and mirroring applied to the pixels.
    // SAFETY: as above.
    let options = unsafe {
        dictionary(&[
            (
                kCGImageSourceCreateThumbnailFromImageAlways,
                CFBoolean::true_value().as_CFType(),
            ),
            (
                kCGImageSourceCreateThumbnailWithTransform,
                CFBoolean::true_value().as_CFType(),
            ),
            (
                kCGImageSourceThumbnailMaxPixelSize,
                CFNumber::from(i64::from(width.max(height))).as_CFType(),
            ),
        ])
    };
    // SAFETY: `source` is a live image source and `options` a live dictionary.
    let image = owned(unsafe {
        CGImageSourceCreateThumbnailAtIndex(
            source.as_CFTypeRef(),
            index,
            options.as_concrete_TypeRef(),
        )
    })?;

    // SAFETY: a capacity of 0 means unbounded; the result is owned below.
    let output = unsafe { CFDataCreateMutable(ptr::null(), 0) };
    if output.is_null() {
        return None;
    }
    // SAFETY: a non-null result of a Create function.
    let jpeg = unsafe { CFData::wrap_under_create_rule(output) };
    let kind = CFString::from_static_string("public.jpeg");
    // SAFETY: `output` is the live mutable data held by `jpeg`.
    let destination = owned(unsafe {
        CGImageDestinationCreateWithData(output, kind.as_concrete_TypeRef(), 1, ptr::null())
    })?;
    // Only the quality: nothing of the source's properties is passed on.
    // SAFETY: as above.
    let quality = unsafe {
        dictionary(&[(
            kCGImageDestinationLossyCompressionQuality,
            CFNumber::from(QUALITY).as_CFType(),
        )])
    };
    // SAFETY: the destination, image and dictionary are all live.
    let written = unsafe {
        CGImageDestinationAddImage(
            destination.as_CFTypeRef(),
            image.as_CFTypeRef(),
            quality.as_concrete_TypeRef(),
        );
        CGImageDestinationFinalize(destination.as_CFTypeRef())
    };
    written.then(|| jpeg.bytes().to_vec())
}

/// Takes ownership of the result of a Create function; `None` for NULL.
fn owned(object: CFTypeRef) -> Option<CFType> {
    // SAFETY: only called with such results, and not for NULL.
    (!object.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(object) })
}

fn properties(source: &CFType, index: usize) -> Option<Properties> {
    // SAFETY: `source` is a live image source; NULL options are allowed.
    let properties =
        unsafe { CGImageSourceCopyPropertiesAtIndex(source.as_CFTypeRef(), index, ptr::null()) };
    // SAFETY: a non-null result of a Copy function.
    (!properties.is_null()).then(|| unsafe { Properties::wrap_under_create_rule(properties) })
}

/// # Safety
/// The keys must be valid `CFString`s.
unsafe fn dictionary(pairs: &[(CFStringRef, CFType)]) -> Properties {
    let pairs: Vec<_> = pairs
        .iter()
        // SAFETY: the caller's promise.
        .map(|(key, value)| {
            (
                unsafe { CFString::wrap_under_get_rule(*key) },
                value.clone(),
            )
        })
        .collect();
    Properties::from_CFType_pairs(&pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 128 × 64 picture, left half red and right half blue, to be shown
    /// turned a quarter clockwise (`irot`), with an Exif block holding that
    /// orientation and a GPS position. Made for this test: a JPEG drawn with
    /// ImageMagick 7.1.1, given a hand-written Exif segment, and converted to
    /// HEIC by ImageMagick with libheif 1.23.6 (x265).
    const ROTATED_GPS: &[u8] = include_bytes!("rotated-gps.heic");

    /// The primary picture's properties, as ImageIO reads them.
    fn read(bytes: &[u8]) -> Properties {
        let data = CFData::from_buffer(bytes);
        // SAFETY: as in `to_jpeg`.
        let source =
            owned(unsafe { CGImageSourceCreateWithData(data.as_concrete_TypeRef(), ptr::null()) })
                .unwrap();
        properties(&source, 0).unwrap()
    }

    fn has(properties: &Properties, key: &'static str) -> bool {
        properties
            .find(CFString::from_static_string(key).as_concrete_TypeRef())
            .is_some()
    }

    #[test]
    fn a_heic_becomes_an_upright_jpeg_without_metadata() {
        // The check below can see the position in the original.
        assert!(has(&read(ROTATED_GPS), "{GPS}"));

        let jpeg = to_jpeg(ROTATED_GPS).expect("ImageIO reads HEIC");
        assert!(!has(&read(&jpeg), "{GPS}"));
        let xmp = b"ns.adobe.com/xap";
        assert!(!jpeg.windows(xmp.len()).any(|window| window == xmp));
        // What the public host's gate then sends has no Exif at all, so
        // nothing is left to turn the picture a second time.
        let sent = cayenchat_upload::strip::strip_metadata(&jpeg).unwrap();
        assert!(!sent.windows(4).any(|window| window == b"Exif"));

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
    fn what_cannot_be_read_is_not_converted() {
        assert_eq!(to_jpeg(b"\0\0\0\x14ftypheic\0\0\0\0mif1"), None);
        assert_eq!(to_jpeg(&ROTATED_GPS[..200]), None);
    }
}
