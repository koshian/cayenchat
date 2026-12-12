// SPDX-License-Identifier: MPL-2.0
//! Attachments the user chose to send, independent of how a protocol
//! transports them. IRC uploads them to an external host and sends a link;
//! a protocol with native media (such as Matrix) would upload them itself.

use std::{
    fmt,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    sync::Arc,
};

/// Largest attachment read into memory. A local guard against unbounded
/// reads, not a limit published by any hosting provider.
pub const MAX_ATTACHMENT_BYTES: usize = 32 * 1024 * 1024;

/// Largest file that is not an image sent, streamed from disk. A local guard,
/// not a host's limit: the host may refuse less (soju takes 50 MiB).
pub const MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024;

/// The media type a file that is not an image is sent with: the host is
/// told nothing about its content, which only its name describes.
pub const FILE_MEDIA_TYPE: &str = "application/octet-stream";

/// How many leading bytes decide whether a file is an image
/// ([`ImageFormat::sniff`] reads no further).
pub const SNIFF_BYTES: usize = FTYP_SCAN_LIMIT;

/// How the user supplied the attachment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentSource {
    Clipboard,
    Drop,
    /// Picked in the system file dialog.
    Chooser,
}

/// Image formats recognized from their leading bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
    Tiff,
    /// HEIF with HEVC images, the default photo format on iPhone and in
    /// macOS Photos libraries.
    Heic,
    /// HEIF without a more specific brand.
    Heif,
    Avif,
}

impl ImageFormat {
    pub fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Bmp => "image/bmp",
            Self::Tiff => "image/tiff",
            Self::Heic => "image/heic",
            Self::Heif => "image/heif",
            Self::Avif => "image/avif",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
            Self::Heic => "heic",
            Self::Heif => "heif",
            Self::Avif => "avif",
        }
    }

    /// File name extensions of the formats [`sniff`](Self::sniff) accepts,
    /// for a file dialog to offer only those files. The check on the content
    /// stays the authority: a name proves nothing.
    pub const FILE_EXTENSIONS: &'static [&'static str] = &[
        "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif",
    ];

    /// Identifies the format from file content, not from a name or a
    /// declared type, so a renamed file cannot pass as an image.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else if bytes.starts_with(b"BM") && bytes.len() > 14 {
            Some(Self::Bmp)
        } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
            Some(Self::Tiff)
        } else {
            Self::sniff_heif(bytes)
        }
    }

    /// Reads the brands of an ISO base media `ftyp` box (ISO/IEC 23008-12
    /// for HEIF, AV1 Image File Format for AVIF). Video brands are ignored.
    /// Brands past [`FTYP_SCAN_LIMIT`] are not read: an AVIF that names
    /// itself only there is taken for a HEIF.
    fn sniff_heif(bytes: &[u8]) -> Option<Self> {
        let (brands, _) = ftyp_brands(bytes)?;
        let mut heif = false;
        for brand in brands {
            match brand {
                b"avif" | b"avis" => return Some(Self::Avif),
                b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"hevm" | b"hevs" => {
                    return Some(Self::Heic);
                }
                b"mif1" | b"msf1" => heif = true,
                _ => {}
            }
        }
        heif.then_some(Self::Heif)
    }

    /// Whether a HEIF file says it holds an image sequence (an animation), by
    /// its major or a compatible brand. A still picture may come beside it.
    /// `None` when it cannot be told: no such brand within
    /// [`FTYP_SCAN_LIMIT`], but the box lists more brands past it.
    pub fn is_heif_sequence(bytes: &[u8]) -> Option<bool> {
        let Some((mut brands, complete)) = ftyp_brands(bytes) else {
            return Some(false);
        };
        if brands.any(|brand| matches!(brand, b"msf1" | b"hevc" | b"hevx" | b"hevm" | b"hevs")) {
            Some(true)
        } else {
            complete.then_some(false)
        }
    }
}

/// How far into a file a leading `ftyp` box is read for brands, whatever size
/// it declares: room for about a thousand compatible brands, where real files
/// carry a handful. Past it lie other boxes and the picture, whose bytes are
/// not brands, and a declared size is no reason to scan up to 32 MiB.
const FTYP_SCAN_LIMIT: usize = 4096;

/// The major brand of a leading `ftyp` box, then every compatible brand of it
/// within [`FTYP_SCAN_LIMIT`], and whether those were all of them. A size of 0
/// (to the end of the file, meant for a last box) is read up to the limit too.
fn ftyp_brands(bytes: &[u8]) -> Option<(impl Iterator<Item = &[u8; 4]>, bool)> {
    if bytes.len() < 16 || &bytes[4..8] != b"ftyp" {
        return None;
    }
    let size = match u32::from_be_bytes(bytes[..4].try_into().ok()?) {
        0 => bytes.len(),
        size => size as usize,
    };
    let box_end = size.clamp(16, bytes.len());
    let end = box_end.min(FTYP_SCAN_LIMIT);
    // The compatible brands follow the minor version.
    let (compatible, _) = bytes[16..end].as_chunks();
    let major = bytes[8..].first_chunk::<4>().into_iter();
    Some((major.chain(compatible), box_end - end < 4))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachmentError {
    NotAnImage,
    TooLarge { limit: usize },
}

/// An image selected for sending. Cloning shares the bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub format: ImageFormat,
    pub bytes: Arc<[u8]>,
    pub source: AttachmentSource,
    /// A picture the avatar editor encoded itself; see [`Attachment::avatar`].
    pub avatar: bool,
}

impl fmt::Debug for Attachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attachment")
            .field("name", &self.name)
            .field("format", &self.format)
            .field("len", &self.bytes.len())
            .field("source", &self.source)
            .finish()
    }
}

impl Attachment {
    /// Accepts `bytes` only when they are a recognized image within the size
    /// guard. The name is kept as given, control characters too, so a host
    /// that is sent the original gets the original: each place that shows or
    /// sends it makes it safe there. A missing name, or one with nothing but
    /// spaces and control characters, becomes `image.<ext>`.
    pub fn image(
        name: Option<&str>,
        bytes: impl Into<Arc<[u8]>>,
        source: AttachmentSource,
    ) -> Result<Self, AttachmentError> {
        let bytes = bytes.into();
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(AttachmentError::TooLarge {
                limit: MAX_ATTACHMENT_BYTES,
            });
        }
        let format = ImageFormat::sniff(&bytes).ok_or(AttachmentError::NotAnImage)?;
        let name = name
            .filter(|name| {
                name.chars()
                    .any(|ch| !ch.is_control() && !ch.is_whitespace())
            })
            .map_or_else(|| format!("image.{}", format.extension()), str::to_owned);
        Ok(Self {
            name,
            format,
            bytes,
            source,
            avatar: false,
        })
    }

    /// The avatar editor's own encoding of the user's picture, named
    /// `avatar.<ext>`: nothing in its name comes from the original file.
    pub fn avatar(
        bytes: impl Into<Arc<[u8]>>,
        source: AttachmentSource,
    ) -> Result<Self, AttachmentError> {
        let mut attachment = Self::image(None, bytes, source)?;
        attachment.name = format!("avatar.{}", attachment.format.extension());
        attachment.avatar = true;
        Ok(attachment)
    }

    pub fn size_text(&self) -> String {
        format_size(self.bytes.len())
    }
}

/// A file that is not an image, sent as it is. It is not read into memory:
/// the file opened when it was chosen is streamed when it is sent, so a
/// promised file the system deletes afterwards (macOS) or a path that is
/// replaced meanwhile still sends what was chosen. Cloning shares the file.
#[derive(Clone)]
pub struct FileAttachment {
    /// The name as it was read, control characters too (see
    /// [`Attachment::image`]).
    pub name: String,
    file: Arc<File>,
    /// The length when it was opened, which is what is sent.
    pub len: u64,
    pub source: AttachmentSource,
}

impl fmt::Debug for FileAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileAttachment")
            .field("name", &self.name)
            .field("len", &self.len)
            .field("source", &self.source)
            .finish()
    }
}

impl FileAttachment {
    /// Accepts an open file of `len` bytes within [`MAX_FILE_BYTES`]. A
    /// missing or blank name becomes `file`.
    pub fn new(
        name: Option<&str>,
        file: File,
        len: u64,
        source: AttachmentSource,
    ) -> Result<Self, AttachmentError> {
        if len > MAX_FILE_BYTES {
            return Err(AttachmentError::TooLarge {
                limit: usize::try_from(MAX_FILE_BYTES).unwrap_or(usize::MAX),
            });
        }
        let name = name
            .filter(|name| {
                name.chars()
                    .any(|ch| !ch.is_control() && !ch.is_whitespace())
            })
            .unwrap_or("file")
            .to_owned();
        Ok(Self {
            name,
            file: Arc::new(file),
            len,
            source,
        })
    }

    /// The content from its start, [`len`](Self::len) bytes at most. A
    /// file that shrank meanwhile ends early, which the sender reports. One
    /// reader at a time: they share the file's position.
    pub fn reader(&self) -> io::Result<impl Read + use<>> {
        let mut file = self.file.try_clone()?;
        file.seek(SeekFrom::Start(0))?;
        Ok(file.take(self.len))
    }

    pub fn size_text(&self) -> String {
        format_size(usize::try_from(self.len).unwrap_or(usize::MAX))
    }
}

/// What the user chose to send: an image, which may be converted or
/// stripped first, or another file, which is sent as it is.
#[derive(Clone, Debug)]
pub enum Outgoing {
    Image(Attachment),
    File(FileAttachment),
}

impl Outgoing {
    pub fn name(&self) -> &str {
        match self {
            Self::Image(image) => &image.name,
            Self::File(file) => &file.name,
        }
    }

    pub fn size_text(&self) -> String {
        match self {
            Self::Image(image) => image.size_text(),
            Self::File(file) => file.size_text(),
        }
    }
}

/// A compact size such as `512 B`, `12.3 KB`, `4.0 MB` or `1.5 GB`
/// (1024-based).
pub fn format_size(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KB {
        format!("{bytes} B")
    } else if value < KB * KB {
        format!("{:.1} KB", value / KB)
    } else if value < KB * KB * KB {
        format!("{:.1} MB", value / KB / KB)
    } else {
        format!("{:.1} GB", value / KB / KB / KB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_recognized_by_content() {
        let png = b"\x89PNG\r\n\x1a\n rest".to_vec();
        let attachment = Attachment::image(None, png, AttachmentSource::Clipboard).unwrap();
        assert_eq!(attachment.format, ImageFormat::Png);
        assert_eq!(attachment.name, "image.png");
        assert_eq!(attachment.format.media_type(), "image/png");
        assert_eq!(
            Attachment::image(Some("a.png"), b"hello".to_vec(), AttachmentSource::Drop),
            Err(AttachmentError::NotAnImage)
        );
        let webp = b"RIFF\0\0\0\0WEBPVP8 ".to_vec();
        assert_eq!(ImageFormat::sniff(&webp), Some(ImageFormat::Webp));
        assert_eq!(ImageFormat::sniff(b"GIF89a.."), Some(ImageFormat::Gif));
        assert_eq!(
            ImageFormat::sniff(b"\xff\xd8\xff\xe0"),
            Some(ImageFormat::Jpeg)
        );
    }

    #[test]
    fn the_file_dialog_offers_every_format_it_accepts() {
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Gif,
            ImageFormat::Webp,
            ImageFormat::Bmp,
            ImageFormat::Tiff,
            ImageFormat::Heic,
            ImageFormat::Heif,
            ImageFormat::Avif,
        ] {
            assert!(ImageFormat::FILE_EXTENSIONS.contains(&format.extension()));
        }
    }

    fn ftyp(major: &[u8; 4], compatible: &[&[u8; 4]]) -> Vec<u8> {
        let size = 16 + 4 * compatible.len();
        let mut bytes = (size as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(b"ftyp");
        bytes.extend_from_slice(major);
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        for brand in compatible {
            bytes.extend_from_slice(*brand);
        }
        bytes.extend_from_slice(b"\0\0\0\x08meta");
        bytes
    }

    #[test]
    fn heif_family_is_recognized_by_brand() {
        // An iPhone photo: major brand heic, compatible mif1/heic.
        let heic = ftyp(b"heic", &[b"mif1", b"heic"]);
        assert_eq!(ImageFormat::sniff(&heic), Some(ImageFormat::Heic));
        let photo = Attachment::image(Some("IMG_0001.HEIC"), heic, AttachmentSource::Drop).unwrap();
        assert_eq!(photo.format.media_type(), "image/heic");
        assert_eq!(
            ImageFormat::sniff(&ftyp(b"mif1", &[b"mif1", b"heic"])),
            Some(ImageFormat::Heic)
        );
        assert_eq!(
            ImageFormat::sniff(&ftyp(b"avif", &[b"mif1", b"miaf"])),
            Some(ImageFormat::Avif)
        );
        assert_eq!(
            ImageFormat::sniff(&ftyp(b"mif1", &[b"mif1"])),
            Some(ImageFormat::Heif)
        );
        // MP4 and QuickTime videos share the box format but are not images.
        assert_eq!(ImageFormat::sniff(&ftyp(b"isom", &[b"mp41"])), None);
        assert_eq!(ImageFormat::sniff(&ftyp(b"qt  ", &[b"qt  "])), None);
    }

    #[test]
    fn heif_sequences_are_told_by_any_brand() {
        let sequence = ImageFormat::is_heif_sequence;
        assert_eq!(sequence(&ftyp(b"msf1", &[b"hevc"])), Some(true));
        // A still picture and a sequence in one file.
        assert_eq!(
            sequence(&ftyp(b"mif1", &[b"mif1", b"msf1", b"hevc"])),
            Some(true)
        );
        assert_eq!(sequence(&ftyp(b"heic", &[b"mif1", b"hevx"])), Some(true));
        assert_eq!(sequence(&ftyp(b"heic", &[b"mif1", b"heic"])), Some(false));
        // Past the `ftyp` box nothing is a brand.
        assert_eq!(sequence(&ftyp(b"heic", &[])[..16]), Some(false));
        assert_eq!(sequence(b"not a picture"), Some(false));
        // However far into the box the brand is.
        let mut compatible = vec![b"mif1"; 100];
        compatible.push(b"msf1");
        assert_eq!(sequence(&ftyp(b"mif1", &compatible)), Some(true));
        // A box of size 0 runs to the end of the file.
        let mut open = ftyp(b"mif1", &[b"msf1"]);
        open[..4].fill(0);
        assert_eq!(sequence(&open), Some(true));
    }

    #[test]
    fn ftyp_brands_are_read_only_up_to_the_scan_limit() {
        // A brand in the payload past the limit, under a box that claims to
        // run to the end (size 0) or to cover the whole file.
        let mut file = ftyp(b"mif1", &[b"mif1"]);
        file.resize(FTYP_SCAN_LIMIT, 0);
        file.extend_from_slice(b"msf1heic");
        for size in [0, file.len() as u32, u32::MAX] {
            file[..4].copy_from_slice(&size.to_be_bytes());
            let (brands, complete) = ftyp_brands(&file).unwrap();
            assert_eq!(brands.count(), FTYP_SCAN_LIMIT / 4 - 3);
            assert!(!complete);
            // The brands left unread might say it is a sequence.
            assert_eq!(ImageFormat::is_heif_sequence(&file), None);
            assert_eq!(ImageFormat::sniff(&file), Some(ImageFormat::Heif));
        }
        // A brand just inside the limit is still read.
        file[FTYP_SCAN_LIMIT - 4..FTYP_SCAN_LIMIT].copy_from_slice(b"msf1");
        assert_eq!(ImageFormat::is_heif_sequence(&file), Some(true));
        // A box that ends at the limit is read whole, whatever follows it.
        file[FTYP_SCAN_LIMIT - 4..FTYP_SCAN_LIMIT].copy_from_slice(b"mif1");
        file[..4].copy_from_slice(&(FTYP_SCAN_LIMIT as u32).to_be_bytes());
        assert!(ftyp_brands(&file).unwrap().1);
        assert_eq!(ImageFormat::is_heif_sequence(&file), Some(false));
        // So is one that declares more than the file holds.
        file.truncate(FTYP_SCAN_LIMIT);
        file[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(ImageFormat::is_heif_sequence(&file), Some(false));
    }

    #[test]
    fn oversized_input_is_rejected_and_names_are_kept() {
        let big = vec![0u8; MAX_ATTACHMENT_BYTES + 1];
        assert!(matches!(
            Attachment::image(None, big, AttachmentSource::Drop),
            Err(AttachmentError::TooLarge { .. })
        ));
        let gif = b"GIF89a....".to_vec();
        let named =
            Attachment::image(Some("shot\t\n.gif"), gif.clone(), AttachmentSource::Drop).unwrap();
        assert_eq!(named.name, "shot\t\n.gif");
        let blank = Attachment::image(Some(" \u{7}\t"), gif.clone(), AttachmentSource::Drop);
        assert_eq!(blank.unwrap().name, "image.gif");
        assert!(!format!("{named:?}").contains("GIF89a"));
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2.0 KB");
        assert_eq!(format_size(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(format_size(3 << 29), "1.5 GB");
    }

    #[test]
    fn files_are_read_from_the_start_up_to_their_length() {
        let open = || File::open(env!("CARGO_MANIFEST_PATH")).unwrap();
        let whole = std::fs::read(env!("CARGO_MANIFEST_PATH")).unwrap();
        let file =
            FileAttachment::new(Some("Cargo.toml"), open(), 10, AttachmentSource::Drop).unwrap();
        for _ in 0..2 {
            let mut read = Vec::new();
            file.reader().unwrap().read_to_end(&mut read).unwrap();
            assert_eq!(read, whole[..10]);
        }
        assert_eq!(file.size_text(), "10 B");
        let blank = FileAttachment::new(Some("\t "), open(), 1, AttachmentSource::Drop).unwrap();
        assert_eq!(blank.name, "file");
        assert!(matches!(
            FileAttachment::new(None, open(), MAX_FILE_BYTES + 1, AttachmentSource::Drop),
            Err(AttachmentError::TooLarge { .. })
        ));
    }
}
