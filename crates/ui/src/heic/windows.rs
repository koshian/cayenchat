// SPDX-License-Identifier: GPL-3.0-only
//! The HEIC/HEIF conversion with WIC. WIC reads these files only with the
//! "HEIF Image Extensions" installed, and their HEVC pictures only with the
//! "HEVC Video Extensions" too; without them one of the calls below fails.

use cayenchat_media::resize::Options;
use image::{ExtendedColorType, ImageEncoder, codecs::jpeg::JpegEncoder};
use windows::{
    Win32::{
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_WICPixelFormat24bppRGB, IWICBitmapFrameDecode,
            IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
            WICBitmapPaletteTypeCustom, WICColorContextProfile, WICDecodeMetadataCacheOnDemand,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
    },
    core::Result,
};

/// The largest colour profile carried over; camera profiles are a few KiB.
const MAX_PROFILE: u32 = 1 << 20;

pub(crate) fn to_jpeg(bytes: &[u8], options: Options) -> Option<super::Converted> {
    // Declared first, so that it outlives every COM object of `convert`.
    let _com = Com::enter();
    convert(bytes, options).ok().flatten()
}

/// COM on this thread for as long as the value lives.
struct Com(bool);

impl Com {
    fn enter() -> Self {
        // SAFETY: no reserved pointer; a success is balanced by `drop`. A
        // thread already set up the other way is left as it is and works too.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful call in `enter`.
            unsafe { CoUninitialize() };
        }
    }
}

fn convert(bytes: &[u8], options: Options) -> Result<Option<super::Converted>> {
    // SAFETY: COM is set up by the caller.
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
    // SAFETY: the stream reads `bytes` in place, and it and the decoder made
    // from it are dropped before this function returns.
    let frame = unsafe {
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        // The first frame is the primary picture.
        factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?
            .GetFrame(0)?
    };
    // The size is judged from the header, before anything is decoded.
    let (mut width, mut height) = (0, 0);
    // SAFETY: both point to live integers.
    unsafe { frame.GetSize(&mut width, &mut height)? };
    // The raster is RGB; `pixels` below holds it, shrunk where asked.
    if !super::within_limits(width, height, 3) {
        return Ok(None);
    }

    // The decoder hands out the pixels with the container's rotation and
    // mirroring (`irot`/`imir`) already applied, so nothing turns them here,
    // and the Exif orientation, which describes the same turn, is not read.
    let (small_width, small_height) = options.size_for(width, height);
    let stride = small_width * 3;
    let mut pixels = vec![0; stride as usize * small_height as usize];
    // SAFETY: `frame` is live, no palette is used, and the buffer holds
    // `small_height` rows of `stride` bytes, the size of what is copied from.
    unsafe {
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat24bppRGB,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        if (small_width, small_height) == (width, height) {
            converter.CopyPixels(std::ptr::null(), stride, &mut pixels)?;
        } else {
            // The scaler pulls the rows it needs from the decoder, so the
            // picture is not held at full size here.
            let scaler = factory.CreateBitmapScaler()?;
            scaler.Initialize(
                &converter,
                small_width,
                small_height,
                WICBitmapInterpolationModeFant,
            )?;
            scaler.CopyPixels(std::ptr::null(), stride, &mut pixels)?;
        }
    }

    // The encoder gets the pixels and the colour profile alone: nothing of the
    // source's metadata is passed on.
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, options.jpeg_quality);
    if let Some(profile) = color_profile(&factory, &frame)
        && encoder.set_icc_profile(profile).is_err()
    {
        return Ok(None);
    }
    let written = encoder.write_image(&pixels, small_width, small_height, ExtendedColorType::Rgb8);
    Ok(written.is_ok().then_some((jpeg, (width, height))))
}

/// The picture's RGB ICC profile, without which the wide-gamut colours of
/// phone photos come out dull. `None` when it has none that can be read.
fn color_profile(factory: &IWICImagingFactory, frame: &IWICBitmapFrameDecode) -> Option<Vec<u8>> {
    let mut count = 0;
    // SAFETY: an empty list only asks for the number of contexts.
    unsafe { frame.GetColorContexts(&mut [], &mut count) }.ok()?;
    // A picture has one or two; the bound is against a broken file.
    let mut contexts = (0..count.min(4))
        // SAFETY: the factory is live.
        .map(|_| unsafe { factory.CreateColorContext() }.map(Some))
        .collect::<Result<Vec<_>>>()
        .ok()?;
    // SAFETY: every element is a live context to be filled.
    unsafe { frame.GetColorContexts(&mut contexts, &mut count) }.ok()?;
    contexts.into_iter().flatten().find_map(|context| {
        // SAFETY: `context` is live, and an empty buffer asks for the length.
        unsafe {
            if context.GetType().ok()? != WICColorContextProfile {
                return None;
            }
            let mut length = 0;
            context.GetProfileBytes(&mut [], &mut length).ok()?;
            if length > MAX_PROFILE {
                return None;
            }
            let mut profile = vec![0; length as usize];
            context.GetProfileBytes(&mut profile, &mut length).ok()?;
            // Bytes 16..20 name the profile's colour space.
            (profile.get(16..20) == Some(&b"RGB "[..])).then_some(profile)
        }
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

    /// The fixture with its rotation box (`irot`, a quarter turn clockwise)
    /// replaced by another transform of the same size.
    fn transformed(name: &[u8; 4], value: u8) -> Vec<u8> {
        let mut bytes = ROTATED_GPS.to_vec();
        let at = bytes.windows(4).position(|w| w == b"irot").unwrap();
        bytes[at..at + 4].copy_from_slice(name);
        bytes[at + 4] = value;
        bytes
    }

    /// Checks the size, the colour near both ends of the long side (`true`
    /// for red, `false` for blue) and that no metadata is there.
    fn check(jpeg: &[u8], size: (u32, u32), first_is_red: bool) {
        for name in [&b"Exif"[..], b"ns.adobe.com/xap"] {
            assert!(!jpeg.windows(name.len()).any(|window| window == name));
        }
        let image = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        assert_eq!(image.dimensions(), size);
        let (width, height) = size;
        let first = image.get_pixel(width / 4, height / 4).0;
        let last = image.get_pixel(width - width / 4, height - height / 4).0;
        let (red, blue) = if first_is_red {
            (first, last)
        } else {
            (last, first)
        };
        assert!(red[0] > 180 && red[2] < 80, "red: {first:?} {last:?}");
        assert!(blue[2] > 180 && blue[0] < 80, "blue: {first:?} {last:?}");
    }

    #[test]
    fn what_cannot_be_read_is_not_converted() {
        assert_eq!(to_jpeg(b""), None);
        assert_eq!(to_jpeg(b"\0\0\0\x14ftypheic\0\0\0\0mif1"), None);
        assert_eq!(to_jpeg(&ROTATED_GPS[..200]), None);
    }

    /// WIC reads PNG on every Windows, so this runs all but the HEIF decoder
    /// on the CI runners.
    #[test]
    fn what_wic_reads_is_written_as_a_jpeg() {
        let picture = image::RgbImage::from_fn(128, 64, |x, _| {
            image::Rgb(if x < 64 { [255, 0, 0] } else { [0, 0, 255] })
        });
        let mut png = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let jpeg = to_jpeg(png.get_ref()).expect("WIC reads PNG");
        check(&jpeg, (128, 64), true);
        let options = Options {
            max_long_edge: Some(64),
            jpeg_quality: 90,
        };
        let jpeg = shrunk(png.get_ref(), options).expect("WIC scales");
        check(&jpeg, (64, 32), true);
    }

    /// Without the extensions, as on the CI runners, this is `None`; a system
    /// that has them must give the right picture.
    #[test]
    fn a_heic_is_refused_or_converted_upright() {
        match to_jpeg(ROTATED_GPS) {
            None => eprintln!("WIC cannot read HEIC here"),
            Some(jpeg) => check(&jpeg, (64, 128), true),
        }
    }

    /// Run with `cargo test -p cayenchat-ui heic -- --ignored` where both
    /// extensions are installed.
    #[test]
    #[ignore = "needs the HEIF and HEVC extensions"]
    fn with_the_extensions_rotation_and_mirroring_go_into_the_pixels() {
        let convert = |bytes: &[u8]| to_jpeg(bytes).expect("WIC reads HEIC here");
        // A quarter turn clockwise: red on top.
        check(&convert(ROTATED_GPS), (64, 128), true);
        // `irot` counts quarter turns anticlockwise: a half turn.
        check(&convert(&transformed(b"irot", 2)), (128, 64), false);
        // `imir` 1 swaps left and right.
        check(&convert(&transformed(b"imir", 1)), (128, 64), false);
        // Shrunk through the scaler, still turned.
        let options = Options {
            max_long_edge: Some(64),
            jpeg_quality: 90,
        };
        let jpeg = shrunk(ROTATED_GPS, options).expect("WIC scales HEIC");
        check(&jpeg, (32, 64), true);
    }
}
