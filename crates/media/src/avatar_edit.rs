// SPDX-License-Identifier: MPL-2.0
//! Preparing our own avatar image before it is uploaded: the user picks a
//! square of a photo, which is scaled down to a small image.
//!
//! Decoding uses the preview limits (the header and metadata are parsed by
//! the capped decoder under the process-wide decode lock) and
//! follows the EXIF orientation, so phone photos are upright. The decoded
//! image is kept at most [`MAX_WORKING_SIDE`] pixels a side while the editor
//! is open. Nothing is fetched or uploaded here.

use std::{borrow::Cow, io::Cursor, marker::PhantomData};

use cayenchat_model::attachment::ImageFormat as Sniffed;
use image::{
    DynamicImage, GenericImageView, ImageBuffer, ImageDecoder, ImageFormat, LumaA, Pixel, Rgba,
    imageops::{self, FilterType},
};

use crate::{Limits, LoadError, decode::Thumbnail};

/// Side of the uploaded avatar in pixels. Clients show avatars small (this
/// one at 16 logical pixels); 256 leaves room for larger displays and
/// `{size}`-aware hosts without uploading the whole photo.
pub const AVATAR_OUTPUT_SIDE: u32 = 256;
/// The decoded image is reduced to this while being edited.
pub const MAX_WORKING_SIDE: u32 = 2048;
/// Smallest square the user can select, in working pixels.
const MIN_CROP_SIDE: f64 = 32.0;

/// A decoded, upright image being edited.
pub struct AvatarSource {
    image: DynamicImage,
    /// Shrinking weights colours by alpha: the result keeps its
    /// transparency ([`open`], not [`open_for_wallpaper`]).
    weigh_alpha: bool,
}

impl std::fmt::Debug for AvatarSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AvatarSource")
            .field("width", &self.width())
            .field("height", &self.height())
            .finish()
    }
}

/// The selected square, in working-image pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crop {
    pub x: f64,
    pub y: f64,
    pub side: f64,
}

/// A selected rectangle (a wallpaper's range, #950), in working-image
/// pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The image to upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedAvatar {
    pub bytes: Vec<u8>,
    /// Always `png`, for the upload's file name.
    pub extension: &'static str,
}

/// Decodes `bytes` for editing. PNG, JPEG, GIF (first frame), WebP, BMP and
/// TIFF are accepted; HEIC and AVIF are not decodable here.
pub fn open(bytes: &[u8]) -> Result<AvatarSource, LoadError> {
    decode_source(bytes, true)
}

/// [`open`] for a wallpaper, which is drawn without its alpha: shrinking
/// averages the stored colours, so what is transparent around a shape keeps
/// showing as its own colour and not as an outline of the shape's.
pub fn open_for_wallpaper(bytes: &[u8]) -> Result<AvatarSource, LoadError> {
    decode_source(bytes, false)
}

fn decode_source(bytes: &[u8], weigh_alpha: bool) -> Result<AvatarSource, LoadError> {
    let format = match Sniffed::sniff(bytes) {
        Some(Sniffed::Png) => ImageFormat::Png,
        Some(Sniffed::Jpeg) => ImageFormat::Jpeg,
        Some(Sniffed::Gif) => ImageFormat::Gif,
        Some(Sniffed::Webp) => ImageFormat::WebP,
        Some(Sniffed::Bmp) => ImageFormat::Bmp,
        Some(Sniffed::Tiff) => ImageFormat::Tiff,
        Some(_) => return Err(LoadError::Unsupported),
        None => return Err(LoadError::NotImage),
    };
    let limits = Limits::default();
    let _decoding = crate::decode::DECODE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let failed = |error: image::ImageError| match error {
        image::ImageError::Limits(_) => LoadError::TooLarge,
        _ => LoadError::Malformed,
    };
    let (mut decoder, reserved_copy_bytes) =
        crate::decode::limited_decoder(bytes, format, &limits).map_err(failed)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(LoadError::Malformed);
    }
    if width > limits.max_source_side
        || height > limits.max_source_side
        || u64::from(width) * u64::from(height) > limits.max_source_pixels
        || decoder.total_bytes() > limits.max_decode_bytes
    {
        return Err(LoadError::TooLarge);
    }
    crate::decode::reserve_source_image(&mut decoder, &limits, reserved_copy_bytes)
        .map_err(failed)?;
    let mut decoder = decoder;
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(failed)?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    // Before scaling: everything made from the working image expects straight
    // alpha.
    crate::decode::divide_associated_alpha(&mut image, bytes, format)?;
    if image.width() > MAX_WORKING_SIDE || image.height() > MAX_WORKING_SIDE {
        // A box filter writes straight into the smaller image; `resize`
        // would add a floating-point intermediate several times the size of
        // the result, outside the decode budget.
        let (width, height) = crate::decode::fit(
            image.width(),
            image.height(),
            MAX_WORKING_SIDE,
            MAX_WORKING_SIDE,
        );
        image = scaled_to(Cow::Owned(image), width, height, None, weigh_alpha);
    }
    Ok(AvatarSource { image, weigh_alpha })
}

/// `image` (straight alpha) scaled to `width` × `height`, with a box filter
/// or with `filter`; unchanged at its own size.
///
/// `image`'s scaling mixes every pixel's colour with the same weight. With
/// `weigh_alpha`, colours are multiplied by alpha around it: otherwise the
/// colour of transparent pixels darkens (or tints) the edges next to them
/// when the result is composited. 8-bit samples are not multiplied in place:
/// rounded back to 8 bits, the colour of a nearly transparent pixel would turn
/// black or white (#1309). The box filter sums them exactly
/// ([`area_average_weighted`]) and the others read them in 16 bits
/// ([`Weighted`]), neither keeping a wide copy of the source or the result.
pub(crate) fn scaled_to(
    image: Cow<'_, DynamicImage>,
    width: u32,
    height: u32,
    filter: Option<FilterType>,
    weigh_alpha: bool,
) -> DynamicImage {
    if (width, height) == (image.width(), image.height()) {
        return image.into_owned();
    }
    let scale = |image: &DynamicImage| match filter {
        Some(filter) => image.resize_exact(width, height, filter),
        None => image.thumbnail_exact(width, height),
    };
    if !weigh_alpha || !image.color().has_alpha() {
        return scale(&image);
    }
    match (&*image, filter) {
        (DynamicImage::ImageRgba8(image), None) => {
            return DynamicImage::ImageRgba8(area_average_weighted(image, width, height));
        }
        (DynamicImage::ImageLumaA8(image), None) => {
            return DynamicImage::ImageLumaA8(area_average_weighted(image, width, height));
        }
        (DynamicImage::ImageRgba8(image), Some(filter)) => {
            return DynamicImage::ImageRgba8(resized_weighted::<_, Rgba<u16>>(
                image, width, height, filter,
            ));
        }
        (DynamicImage::ImageLumaA8(image), Some(filter)) => {
            return DynamicImage::ImageLumaA8(resized_weighted::<_, LumaA<u16>>(
                image, width, height, filter,
            ));
        }
        _ => {}
    }
    // 16 bits and floating point are multiplied in place: what their rounding
    // loses is at alphas an 8-bit display or file shows as transparent.
    let mut image = image.into_owned();
    crate::decode::premultiply(&mut image);
    let mut scaled = scale(&image);
    drop(image);
    crate::decode::unpremultiply(&mut scaled);
    scaled
}

/// `image` (8 bits, alpha last) scaled to `width` × `height` by the average
/// over the area each output pixel covers, colours weighted by alpha. The
/// sums are exact integers, kept for one output row at a time.
fn area_average_weighted<P: Pixel<Subpixel = u8>>(
    image: &ImageBuffer<P, Vec<u8>>,
    width: u32,
    height: u32,
) -> ImageBuffer<P, Vec<u8>> {
    let channels = usize::from(P::CHANNEL_COUNT);
    let alpha = channels - 1;
    let (source_width, source_height) = image.dimensions();
    // What every output pixel's weights add up to (see `overlaps`).
    let area = u64::from(source_width) * u64::from(source_height);
    let mut out = ImageBuffer::<P, Vec<u8>>::new(width, height);
    // Per sample of an output row: colour × alpha × weight, then alpha ×
    // weight. At most 255² × 16384² each, well inside `u64`.
    let mut sums = vec![0u64; width as usize * channels];
    let row_length = width as usize * channels;
    for (y, row) in (0..height).zip(out.chunks_exact_mut(row_length)) {
        sums.fill(0);
        for (source_y, weight_y) in overlaps(y, source_height, height) {
            for (x, sum) in (0..width).zip(sums.chunks_exact_mut(channels)) {
                for (source_x, weight_x) in overlaps(x, source_width, width) {
                    let pixel = image.get_pixel(source_x, source_y).channels();
                    let weight = weight_x * weight_y * u64::from(pixel[alpha]);
                    for (sum, &colour) in sum[..alpha].iter_mut().zip(pixel) {
                        *sum += u64::from(colour) * weight;
                    }
                    sum[alpha] += weight;
                }
            }
        }
        for (pixel, sum) in row
            .chunks_exact_mut(channels)
            .zip(sums.chunks_exact(channels))
        {
            let weight = sum[alpha];
            for (sample, &colour) in pixel[..alpha].iter_mut().zip(sum) {
                // Rounded to the nearest value; fully transparent is black.
                *sample = (colour + weight / 2).checked_div(weight).unwrap_or(0) as u8;
            }
            pixel[alpha] = ((weight + area / 2) / area) as u8;
        }
    }
    out
}

/// The source pixels output pixel `at` of `outputs` covers along one axis of
/// `sources`, each with the length it covers in units of 1 / `outputs` of a
/// source pixel; the lengths add up to `sources`.
fn overlaps(at: u32, sources: u32, outputs: u32) -> impl Iterator<Item = (u32, u64)> {
    let (sources, outputs) = (u64::from(sources), u64::from(outputs));
    let start = u64::from(at) * sources;
    let end = start + sources;
    (start / outputs..end.div_ceil(outputs)).map(move |source| {
        let covered = end.min((source + 1) * outputs) - start.max(source * outputs);
        (source as u32, covered)
    })
}

/// An 8-bit image with alpha (alpha last) seen as 16-bit samples multiplied
/// by alpha, without rounding: colour × alpha and alpha × 255, both at most
/// 255². Read pixel by pixel, so there is no widened copy of the image.
struct Weighted<'a, P: Pixel<Subpixel = u8>, W>(&'a ImageBuffer<P, Vec<u8>>, PhantomData<W>);

impl<P: Pixel<Subpixel = u8>, W: Pixel<Subpixel = u16>> GenericImageView for Weighted<'_, P, W> {
    type Pixel = W;

    fn dimensions(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    fn get_pixel(&self, x: u32, y: u32) -> W {
        let samples = self.0.get_pixel(x, y).channels();
        let mut wide = [0u16; 4];
        if let Some((&alpha, colours)) = samples.split_last() {
            let alpha = u16::from(alpha);
            for (wide, &colour) in wide.iter_mut().zip(colours) {
                *wide = u16::from(colour) * alpha;
            }
            wide[colours.len()] = alpha * 255;
        }
        *W::from_slice(&wide[..samples.len()])
    }
}

/// `image` resized with `filter`, weighting by alpha in 16 bits
/// ([`Weighted`]), and divided back into 8-bit straight alpha. Only for small
/// results (the uploaded avatar): the 16-bit result is a second copy.
fn resized_weighted<P: Pixel<Subpixel = u8>, W: Pixel<Subpixel = u16> + 'static>(
    image: &ImageBuffer<P, Vec<u8>>,
    width: u32,
    height: u32,
    filter: FilterType,
) -> ImageBuffer<P, Vec<u8>> {
    let view = Weighted::<P, W>(image, PhantomData);
    let scaled = imageops::resize(&view, width, height, filter);
    ImageBuffer::from_fn(width, height, |x, y| {
        let samples = scaled.get_pixel(x, y).channels();
        let mut narrow = [0u8; 4];
        if let Some((&alpha, colours)) = samples.split_last() {
            let alpha = u32::from(alpha);
            for (narrow, &colour) in narrow.iter_mut().zip(colours) {
                // Rounded to the nearest value; a colour above its alpha
                // (ringing) saturates; fully transparent stays black.
                *narrow = match alpha {
                    0 => 0,
                    _ => ((u32::from(colour) * 255 + alpha / 2) / alpha).min(255) as u8,
                };
            }
            // Ringing may also take alpha past 255².
            narrow[colours.len()] = ((alpha + 127) / 255).min(255) as u8;
        }
        *P::from_slice(&narrow[..samples.len()])
    })
}

impl AvatarSource {
    pub fn width(&self) -> u32 {
        self.image.width()
    }

    pub fn height(&self) -> u32 {
        self.image.height()
    }

    /// The whole image fitted into `max_side` pixels, for the editor.
    pub fn preview(&self, max_side: u32) -> Thumbnail {
        let (width, height) = crate::decode::fit(self.width(), self.height(), max_side, max_side);
        let small = scaled_to(
            Cow::Borrowed(&self.image),
            width,
            height,
            None,
            self.weigh_alpha,
        );
        Thumbnail {
            width,
            height,
            source_width: self.width(),
            source_height: self.height(),
            bgra: crate::decode::into_bgra(small),
        }
    }

    /// The part `crop` of the image fitted into `max_side` pixels, for
    /// showing a selection enlarged.
    pub fn square_preview(&self, crop: Crop, max_side: u32) -> Thumbnail {
        let crop = self.clamp(crop);
        let side = crop.side.round().max(1.0) as u32;
        let x = (crop.x.round() as u32).min(self.width() - side);
        let y = (crop.y.round() as u32).min(self.height() - side);
        let out = side.min(max_side);
        let square = self.image.crop_imm(x, y, side, side);
        let small = scaled_to(Cow::Owned(square), out, out, None, self.weigh_alpha);
        Thumbnail {
            width: out,
            height: out,
            source_width: side,
            source_height: side,
            bgra: crate::decode::into_bgra(small),
        }
    }

    /// The part `region` of the image fitted into `max_side` pixels, for
    /// showing a rectangle enlarged.
    pub fn region_preview(&self, region: Region, max_side: u32) -> Thumbnail {
        let region = self.clamp_region(region);
        let width = (region.width.round().max(1.0) as u32).min(self.width());
        let height = (region.height.round().max(1.0) as u32).min(self.height());
        let x = (region.x.round() as u32).min(self.width() - width);
        let y = (region.y.round() as u32).min(self.height() - height);
        let (out_width, out_height) = crate::decode::fit(width, height, max_side, max_side);
        let part = self.image.crop_imm(x, y, width, height);
        let small = scaled_to(
            Cow::Owned(part),
            out_width,
            out_height,
            None,
            self.weigh_alpha,
        );
        Thumbnail {
            width: out_width,
            height: out_height,
            source_width: width,
            source_height: height,
            bgra: crate::decode::into_bgra(small),
        }
    }

    /// The square a drag from `anchor` to `to` (working pixels) outlines:
    /// its side is the larger of the two distances, it grows from the
    /// anchor in the drag's direction and stops at the image's edges.
    pub fn square_from_drag(&self, anchor: (f64, f64), to: (f64, f64)) -> Crop {
        let (width, height) = (f64::from(self.width()), f64::from(self.height()));
        let anchor = (anchor.0.clamp(0.0, width), anchor.1.clamp(0.0, height));
        let (dx, dy) = (to.0 - anchor.0, to.1 - anchor.1);
        let room_x = if dx < 0.0 { anchor.0 } else { width - anchor.0 };
        let room_y = if dy < 0.0 {
            anchor.1
        } else {
            height - anchor.1
        };
        let side = dx.abs().max(dy.abs()).min(room_x).min(room_y);
        Crop {
            x: if dx < 0.0 { anchor.0 - side } else { anchor.0 },
            y: if dy < 0.0 { anchor.1 - side } else { anchor.1 },
            side,
        }
    }

    /// Whether `crop` is large enough to be used.
    pub fn usable(&self, crop: Crop) -> bool {
        crop.side >= MIN_CROP_SIDE.min(f64::from(self.width().min(self.height())))
    }

    /// The largest centered square: the starting selection.
    pub fn initial_crop(&self) -> Crop {
        let (width, height) = (f64::from(self.width()), f64::from(self.height()));
        let side = width.min(height);
        Crop {
            x: (width - side) / 2.0,
            y: (height - side) / 2.0,
            side,
        }
    }

    /// `crop` kept inside the image, no larger than it and not tiny.
    pub fn clamp(&self, crop: Crop) -> Crop {
        let (width, height) = (f64::from(self.width()), f64::from(self.height()));
        let side = crop
            .side
            .clamp(MIN_CROP_SIDE.min(width.min(height)), width.min(height));
        Crop {
            x: crop.x.clamp(0.0, width - side),
            y: crop.y.clamp(0.0, height - side),
            side,
        }
    }

    /// Moves the selection by working pixels.
    pub fn moved(&self, crop: Crop, dx: f64, dy: f64) -> Crop {
        self.clamp(Crop {
            x: crop.x + dx,
            y: crop.y + dy,
            ..crop
        })
    }

    /// Resizes the selection by `factor` around its center (below 1 zooms
    /// in).
    pub fn scaled(&self, crop: Crop, factor: f64) -> Crop {
        let side = crop.side * factor;
        let center = (crop.x + crop.side / 2.0, crop.y + crop.side / 2.0);
        self.clamp(Crop {
            x: center.0 - side / 2.0,
            y: center.1 - side / 2.0,
            side,
        })
    }

    /// The selected square scaled to [`AVATAR_OUTPUT_SIDE`] (never
    /// enlarged beyond the selection), always as PNG.
    /// The whole image as a region.
    pub fn full_region(&self) -> Region {
        Region {
            x: 0.0,
            y: 0.0,
            width: f64::from(self.width()),
            height: f64::from(self.height()),
        }
    }

    /// `region` kept inside the image, each side at least the minimum
    /// (or the image's own side when that is smaller).
    pub fn clamp_region(&self, region: Region) -> Region {
        let (full_width, full_height) = (f64::from(self.width()), f64::from(self.height()));
        let width = region
            .width
            .clamp(MIN_CROP_SIDE.min(full_width), full_width);
        let height = region
            .height
            .clamp(MIN_CROP_SIDE.min(full_height), full_height);
        Region {
            x: region.x.clamp(0.0, full_width - width),
            y: region.y.clamp(0.0, full_height - height),
            width,
            height,
        }
    }

    /// The rectangle a drag from the corner `anchor` to `to` outlines,
    /// kept inside the image.
    pub fn region_from_drag(&self, anchor: (f64, f64), to: (f64, f64)) -> Region {
        let (width, height) = (f64::from(self.width()), f64::from(self.height()));
        let (ax, ay) = (anchor.0.clamp(0.0, width), anchor.1.clamp(0.0, height));
        let (bx, by) = (to.0.clamp(0.0, width), to.1.clamp(0.0, height));
        Region {
            x: ax.min(bx),
            y: ay.min(by),
            width: (ax - bx).abs(),
            height: (ay - by).abs(),
        }
    }

    /// Whether `region` is large enough to use.
    pub fn region_usable(&self, region: Region) -> bool {
        region.width >= MIN_CROP_SIDE.min(f64::from(self.width()))
            && region.height >= MIN_CROP_SIDE.min(f64::from(self.height()))
    }

    /// `region` moved by (`dx`, `dy`), kept inside the image.
    pub fn moved_region(&self, region: Region, dx: f64, dy: f64) -> Region {
        self.clamp_region(Region {
            x: region.x + dx,
            y: region.y + dy,
            ..region
        })
    }

    /// `region` as a PNG, shrunk (keeping its proportions) to at most
    /// `max_side` pixels a side.
    pub fn encode_region(&self, region: Region, max_side: u32) -> Result<Vec<u8>, LoadError> {
        let region = self.clamp_region(region);
        let width = (region.width.round().max(1.0) as u32).min(self.width());
        let height = (region.height.round().max(1.0) as u32).min(self.height());
        let x = (region.x.round() as u32).min(self.width() - width);
        let y = (region.y.round() as u32).min(self.height() - height);
        let part = self.image.crop_imm(x, y, width, height);
        let (out_width, out_height) = crate::decode::fit(width, height, max_side, max_side);
        let part = scaled_to(
            Cow::Owned(part),
            out_width,
            out_height,
            Some(FilterType::Lanczos3),
            self.weigh_alpha,
        );
        let mut bytes = Vec::new();
        part.to_rgba8()
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .map_err(|_| LoadError::Malformed)?;
        Ok(bytes)
    }

    pub fn encode(&self, crop: Crop) -> Result<EncodedAvatar, LoadError> {
        let crop = self.clamp(crop);
        let side = crop.side.round().max(1.0) as u32;
        let x = (crop.x.round() as u32).min(self.width() - side);
        let y = (crop.y.round() as u32).min(self.height() - side);
        let square = self.image.crop_imm(x, y, side, side);
        let out = side.min(AVATAR_OUTPUT_SIDE);
        let square = scaled_to(
            Cow::Owned(square),
            out,
            out,
            Some(FilterType::Lanczos3),
            self.weigh_alpha,
        );
        let mut bytes = Vec::new();
        square
            .to_rgba8()
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .map_err(|_| LoadError::Malformed)?;
        Ok(EncodedAvatar {
            bytes,
            extension: "png",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::encode;

    #[test]
    fn large_photos_become_a_small_square_of_the_chosen_part() {
        let bytes = encode(ImageFormat::Jpeg, 3000, 2000);
        let source = open(&bytes).unwrap();
        // Reduced for editing, aspect kept.
        assert_eq!((source.width(), source.height()), (2048, 1365));
        let crop = source.initial_crop();
        assert_eq!(crop.side, 1365.0);
        assert!((crop.x - (2048.0 - 1365.0) / 2.0).abs() < 1.0);
        let out = source.encode(crop).unwrap();
        assert_eq!(out.extension, "png");
        let decoded = image::load_from_memory(&out.bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (256, 256));
        assert!(out.bytes.len() < 512 * 1024, "{}", out.bytes.len());
        // A small selection is not enlarged.
        let small = source.clamp(Crop {
            x: 10.0,
            y: 10.0,
            side: 100.0,
        });
        let decoded = image::load_from_memory(&source.encode(small).unwrap().bytes).unwrap();
        assert_eq!(decoded.width(), 100);
    }

    #[test]
    fn the_selection_stays_inside_the_image() {
        let source = open(&encode(ImageFormat::Png, 400, 200)).unwrap();
        let crop = source.initial_crop();
        assert_eq!(
            crop,
            Crop {
                x: 100.0,
                y: 0.0,
                side: 200.0
            }
        );
        let moved = source.moved(crop, 1000.0, -50.0);
        assert_eq!((moved.x, moved.y), (200.0, 0.0));
        let zoomed = source.scaled(moved, 0.5);
        assert_eq!(zoomed.side, 100.0);
        assert_eq!((zoomed.x, zoomed.y), (250.0, 50.0), "around the center");
        assert_eq!(source.scaled(zoomed, 10.0).side, 200.0, "at most the image");
        assert_eq!(source.scaled(zoomed, 0.001).side, MIN_CROP_SIDE);
        let preview = source.preview(320);
        assert_eq!((preview.width, preview.height), (320, 160));
        assert_eq!(preview.bgra.len(), 320 * 160 * 4);
    }

    #[test]
    fn dragging_outlines_a_square_inside_the_image() {
        let source = open(&encode(ImageFormat::Png, 400, 200)).unwrap();
        // Down-right: the larger distance wins.
        assert_eq!(
            source.square_from_drag((10.0, 20.0), (60.0, 40.0)),
            Crop {
                x: 10.0,
                y: 20.0,
                side: 50.0
            }
        );
        // Up-left from the anchor, stopped by the top edge.
        assert_eq!(
            source.square_from_drag((300.0, 50.0), (100.0, 0.0)),
            Crop {
                x: 250.0,
                y: 0.0,
                side: 50.0
            }
        );
        // Beyond the right edge.
        let crop = source.square_from_drag((380.0, 10.0), (500.0, 150.0));
        assert_eq!(crop.side, 20.0);
        assert!(!source.usable(crop), "too small to use");
        assert!(source.usable(source.square_from_drag((0.0, 0.0), (100.0, 100.0))));
        // A selection shown enlarged, at most the requested size.
        let preview = source.square_preview(
            Crop {
                x: 0.0,
                y: 0.0,
                side: 100.0,
            },
            640,
        );
        assert_eq!((preview.width, preview.height), (100, 100));
        let preview = source.square_preview(source.initial_crop(), 64);
        assert_eq!((preview.width, preview.height), (64, 64));
    }

    #[test]
    fn a_region_is_any_rectangle_inside_the_image() {
        let source = open(&encode(ImageFormat::Png, 400, 200)).unwrap();
        assert_eq!(
            source.full_region(),
            Region {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 200.0
            }
        );
        // A drag in any direction outlines the same rectangle, cut at the edges.
        let outlined = Region {
            x: 50.0,
            y: 20.0,
            width: 100.0,
            height: 60.0,
        };
        assert_eq!(
            source.region_from_drag((50.0, 20.0), (150.0, 80.0)),
            outlined
        );
        assert_eq!(
            source.region_from_drag((150.0, 80.0), (50.0, 20.0)),
            outlined
        );
        let cut = source.region_from_drag((350.0, 150.0), (900.0, -40.0));
        assert_eq!(
            cut,
            Region {
                x: 350.0,
                y: 0.0,
                width: 50.0,
                height: 150.0
            }
        );
        assert!(source.region_usable(cut));
        assert!(!source.region_usable(source.region_from_drag((0.0, 0.0), (300.0, 10.0))));
        let moved = source.moved_region(outlined, 1000.0, -1000.0);
        assert_eq!((moved.x, moved.y), (300.0, 0.0));
        let png = source.encode_region(outlined, 1280).unwrap();
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (100, 60));
        let png = source.encode_region(source.full_region(), 100).unwrap();
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (100, 50));
    }

    #[test]
    fn transparency_is_kept_as_png() {
        let mut image = image::RgbaImage::new(64, 64);
        image.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        let source = open(&bytes).unwrap();
        assert_eq!(
            source.encode(source.initial_crop()).unwrap().extension,
            "png"
        );
        // Opaque images are PNG too.
        let opaque = open(&encode(ImageFormat::Png, 64, 64)).unwrap();
        let out = opaque.encode(opaque.initial_crop()).unwrap();
        assert_eq!(out.extension, "png");
        let decoded = image::load_from_memory(&out.bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (64, 64));
    }

    #[test]
    fn shrinking_does_not_darken_the_edge_of_transparency() {
        // A white square over transparent black, whose edges fall inside
        // output pixels at every size below.
        let draw = |x: u32, y: u32, side: u32| {
            let inside = side * 3 / 10 + 2..side * 7 / 10 + 3;
            if inside.contains(&x) && inside.contains(&y) {
                255
            } else {
                0
            }
        };
        // White everywhere it shows at all, and partly transparent somewhere.
        let check = |what: &str, pixels: &[u8]| {
            let mut partial = false;
            for pixel in pixels.as_chunks::<4>().0 {
                if pixel[3] != 0 {
                    assert!(
                        pixel[..3].iter().all(|&c| c >= 254),
                        "{what}: {pixel:?} is darkened"
                    );
                    partial |= pixel[3] < 255;
                }
            }
            assert!(partial, "{what}: no edge was sampled");
        };
        let rgba = |side| {
            DynamicImage::ImageRgba8(image::RgbaImage::from_fn(side, side, |x, y| {
                image::Rgba([draw(x, y, side); 4])
            }))
        };
        // RGBA and gray with alpha, in 8 and 16 bits; the last one is also
        // reduced while being opened.
        let small = rgba(1024);
        for image in [
            DynamicImage::ImageRgba16(small.to_rgba16()),
            DynamicImage::ImageLumaA8(small.to_luma_alpha8()),
            DynamicImage::ImageLumaA16(small.to_luma_alpha16()),
            small,
            rgba(MAX_WORKING_SIDE + 152),
        ] {
            let mut bytes = Vec::new();
            image
                .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
                .unwrap();
            let source = open(&bytes).unwrap();
            let what = format!("{} {:?}", image.width(), image.color());
            let decoded = |png: &[u8]| {
                image::load_from_memory(png)
                    .unwrap()
                    .into_rgba8()
                    .into_raw()
            };
            let crop = source.initial_crop();
            check(&what, &decoded(&source.encode(crop).unwrap().bytes));
            check(&what, &source.preview(300).bgra);
            check(&what, &source.square_preview(crop, 300).bgra);
            check(
                &what,
                &source.region_preview(source.full_region(), 300).bgra,
            );
        }
    }

    #[test]
    fn shrinking_keeps_the_colour_of_nearly_transparent_pixels() {
        // An opaque grey rectangle ending at output column 122, then two
        // source columns of the same grey at alpha 1: 127 above, 128 below.
        let grey = |y: u32| if y < 200 { 127 } else { 128 };
        let image = image::RgbaImage::from_fn(800, 400, |x, y| {
            let alpha = match x {
                0..246 => 255,
                246 | 247 => 1,
                _ => 0,
            };
            let value = if alpha == 0 { 0 } else { grey(y) };
            image::Rgba([value, value, value, alpha])
        });
        let rgba = DynamicImage::ImageRgba8(image);
        let mut sources = Vec::new();
        for image in [
            rgba.clone(),
            DynamicImage::ImageLumaA8(rgba.to_luma_alpha8()),
        ] {
            let mut bytes = Vec::new();
            image
                .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
                .unwrap();
            sources.push((format!("{:?}", image.color()), open(&bytes).unwrap()));
        }
        for (what, source) in sources {
            let preview = source.preview(400);
            assert_eq!((preview.width, preview.height), (400, 200));
            let pixel = |x: usize, y: usize| {
                let at = (y * 400 + x) * 4;
                preview.bgra[at..at + 4].to_vec()
            };
            assert_eq!(pixel(123, 50), [127, 127, 127, 1], "{what}");
            assert_eq!(pixel(123, 150), [128, 128, 128, 1], "{what}");
            assert_eq!(pixel(122, 50), [127, 127, 127, 255], "{what}");
            // The uploaded square, 400 shrunk to 256, is made with another
            // filter; near the middle row the two greys mix. Only partly
            // transparent pixels are checked: Lanczos3 overshoots alpha
            // past opaque at the edge, where it is cut off and the colour
            // brightens (as before #1309, and not about faint pixels).
            let crop = Crop {
                x: 0.0,
                y: 0.0,
                side: 400.0,
            };
            let encoded = source.encode(crop).unwrap();
            let encoded = image::load_from_memory(&encoded.bytes)
                .unwrap()
                .into_rgba8();
            assert_eq!(encoded.dimensions(), (256, 256));
            let mut faint = false;
            for (x, y, pixel) in encoded.enumerate_pixels() {
                if (1..255).contains(&pixel[3]) {
                    let expected = grey(y * 400 / 256);
                    assert!(
                        pixel.0[..3].iter().all(|&c| c.abs_diff(expected) <= 1),
                        "{what}: {pixel:?} at {x},{y}"
                    );
                    // At alpha 5, 8-bit weighting turned this grey to 102.
                    faint |= pixel[3] <= 5;
                }
            }
            assert!(faint, "{what}: no nearly transparent pixel was sampled");
        }
    }

    #[test]
    fn a_wallpaper_does_not_outline_shapes_on_transparency() {
        // Colour equals alpha in every pixel here and has to stay so: the
        // colour, which is all a wallpaper draws, then fades as the shape's
        // coverage does.
        for side in [1024, MAX_WORKING_SIDE + 152] {
            let image = image::RgbaImage::from_fn(side, side, |x, y| {
                let inside = side * 3 / 10 + 2..side * 7 / 10 + 3;
                let value = u8::from(inside.contains(&x) && inside.contains(&y));
                image::Rgba([value * 255; 4])
            });
            let mut bytes = Vec::new();
            image
                .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
                .unwrap();
            let source = open_for_wallpaper(&bytes).unwrap();
            let region = source.full_region();
            let encoded = source.encode_region(region, 300).unwrap();
            let encoded = image::load_from_memory(&encoded).unwrap().into_rgba8();
            for pixels in [
                encoded.into_raw(),
                source.preview(300).bgra,
                source.region_preview(region, 300).bgra,
            ] {
                for pixel in pixels.as_chunks::<4>().0 {
                    assert_eq!(pixel[..3], [pixel[3]; 3], "{side}");
                }
            }
        }
    }

    #[test]
    fn unsupported_oversized_and_broken_input_is_refused() {
        assert_eq!(open(b"not an image").unwrap_err(), LoadError::NotImage);
        let mut heic = vec![0, 0, 0, 24];
        heic.extend_from_slice(b"ftypheic\0\0\0\0mif1heic");
        assert_eq!(open(&heic).unwrap_err(), LoadError::Unsupported);
        let mut broken = encode(ImageFormat::Png, 64, 64);
        broken.truncate(60);
        assert!(open(&broken).is_err());
        // Beyond the preview decode limits.
        let huge = encode(ImageFormat::Png, 8193, 1);
        assert_eq!(open(&huge).unwrap_err(), LoadError::TooLarge);
    }

    #[test]
    fn associated_alpha_of_a_tiff_is_divided_out_for_editing() {
        use tiff::{encoder::colortype::RGBA8, tags::Tag};

        // Opaque, half transparent and fully transparent, in every row.
        let row = [200, 100, 50, 255, 100, 50, 25, 128, 0, 0, 0, 0];
        let straight = [200, 100, 50, 255, 199, 100, 50, 128, 0, 0, 0, 0];
        // `ExtraSamples` 1 is associated alpha, 2 is straight already.
        for (extra, expected) in [(1u16, straight), (2, row)] {
            let mut bytes = Cursor::new(Vec::new());
            let mut encoder = tiff::encoder::TiffEncoder::new(&mut bytes).unwrap();
            let mut page = encoder.new_image::<RGBA8>(3, 3).unwrap();
            page.encoder()
                .write_tag(Tag::ExtraSamples, &[extra][..])
                .unwrap();
            page.write_data(&row.repeat(3)).unwrap();
            let source = open(bytes.get_ref()).unwrap();
            let png = source.encode_region(source.full_region(), 3).unwrap();
            let out = image::load_from_memory(&png).unwrap().into_rgba8();
            assert_eq!(out.into_raw(), expected.repeat(3), "{extra}");
        }
    }

    #[test]
    fn bmp_and_tiff_from_the_clipboard_can_be_edited() {
        for format in [ImageFormat::Bmp, ImageFormat::Tiff] {
            let mut bytes = Vec::new();
            image::RgbImage::from_pixel(40, 30, image::Rgb([0, 128, 255]))
                .write_to(&mut Cursor::new(&mut bytes), format)
                .unwrap();
            let source = open(&bytes).unwrap();
            assert_eq!((source.width(), source.height()), (40, 30), "{format:?}");
        }
    }
}
