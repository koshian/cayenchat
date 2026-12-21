// SPDX-License-Identifier: MPL-2.0
//! ImgBB upload API v1 (<https://api.imgbb.com/>).
//!
//! `POST https://api.imgbb.com/1/upload` with `key` (the account's API key)
//! and `image` (a file up to 32 MB). An optional `expiration` (60–15552000 s)
//! deletes the upload later; CayenChat does not set it. A success reply is
//! `{"data": {"url": ..., "url_viewer": ..., "delete_url": ...}, "success":
//! true, "status": 200}`; `url` is the direct image link. An invalid or
//! missing key is answered with HTTP 400 and `{"error": {"message": "Invalid
//! API v1 key.", "code": 100}}`.
//!
//! The key travels in the multipart body rather than the URL the docs'
//! example uses, so it cannot appear in logged URLs.

use cayenchat_model::attachment::Attachment;
use cayenchat_storage::Secret;

use crate::{
    ExternalUploader, Prepared, ProviderInfo, UploadError, UploadedImage, checked_url,
    http::{self, display_message},
};

pub const ID: &str = "imgbb";
pub const INFO: ProviderInfo = ProviderInfo {
    id: ID,
    name: "ImgBB",
    setup_url: "https://api.imgbb.com/",
    // The API documents "up to 32 MB"; imgbb.com's configuration states
    // 32,000,000 bytes.
    max_bytes: 32_000_000,
    public_image_host: true,
};
const ENDPOINT: &str = "https://api.imgbb.com/1/upload";
/// ImgBB's error code for an invalid API key.
const INVALID_KEY: i64 = 100;

pub struct ImgBb {
    key: Secret,
    agent: ureq::Agent,
}

impl ImgBb {
    pub fn new(key: Secret) -> Self {
        Self {
            key,
            agent: http::agent(),
        }
    }

    /// The request body for `attachment`.
    fn form(&self, attachment: &Attachment) -> Result<(String, Vec<u8>), UploadError> {
        http::multipart(&INFO, &[("key", self.key.expose())], "image", attachment)
    }
}

impl ExternalUploader for ImgBb {
    fn provider(&self) -> &'static ProviderInfo {
        &INFO
    }

    fn upload(&self, image: &Prepared) -> Result<UploadedImage, UploadError> {
        let (status, body) = http::post_form(&self.agent, ENDPOINT, self.form(&image.0)?)?;
        interpret(status, &body)
    }
}

fn interpret(status: u16, body: &str) -> Result<UploadedImage, UploadError> {
    let json: Option<serde_json::Value> = serde_json::from_str(body).ok();
    let error = json.as_ref().and_then(|value| value.get("error"));
    let code = error
        .and_then(|error| error.get("code"))
        .and_then(serde_json::Value::as_i64);
    let message = error
        .and_then(|error| error.get("message"))
        .and_then(serde_json::Value::as_str)
        .map(display_message)
        .filter(|message| !message.is_empty());
    if code == Some(INVALID_KEY) || status == 401 || status == 403 {
        return Err(UploadError::Authentication);
    }
    let rejected = |fallback: String| {
        UploadError::Rejected(match &message {
            Some(message) => format!("{fallback}: {message}"),
            None => fallback,
        })
    };
    match status {
        200..=299 => json
            .as_ref()
            .filter(|value| value.get("success") == Some(&serde_json::Value::Bool(true)))
            .and_then(|value| value.pointer("/data/url"))
            .and_then(serde_json::Value::as_str)
            .and_then(checked_url)
            .map(|url| UploadedImage { url })
            .ok_or_else(|| UploadError::Rejected("the reply did not contain an image link".into())),
        429 => Err(rejected("too many uploads; try again later".into())),
        300..=399 => Err(UploadError::Rejected(format!(
            "unexpected redirect (HTTP {status})"
        ))),
        400..=499 => Err(rejected(format!("HTTP {status}"))),
        _ => Err(rejected(format!("server error (HTTP {status})"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ImageMetadata;
    use cayenchat_model::attachment::AttachmentSource;

    fn attachment(name: &str, bytes: &[u8]) -> Attachment {
        Attachment::image(Some(name), bytes.to_vec(), AttachmentSource::Drop).unwrap()
    }

    #[test]
    fn the_request_carries_no_metadata_and_no_file_name() {
        // SOI, Exif, a comment, a scan and EOI.
        let jpeg = b"\xff\xd8\xff\xe1\x00\x0bExif\0\0GPS\
            \xff\xfe\x00\x06home\xff\xda\x00\x02\x01\xff\xd9";
        let (_, body) = ImgBb::new(Secret::new("key"))
            .form(&attachment("IMG_20261205_home.jpg", jpeg))
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("name=\"image\"; filename=\"image.jpg\""));
        for gone in ["Exif", "GPS", "home", "IMG_2026"] {
            assert!(!text.contains(gone), "{gone}");
        }
        let sent = b"\xff\xd8\xff\xda\x00\x02\x01\xff\xd9\r\n--";
        assert!(body.windows(sent.len()).any(|window| window == sent));
    }

    #[test]
    fn a_bmp_is_named_and_typed_as_the_png_that_is_sent() {
        // One 24-bit pixel behind a 40-byte header.
        let mut bmp = vec![0; 58];
        bmp[..2].copy_from_slice(b"BM");
        for (at, value) in [(2, 58), (10, 54), (14, 40), (18, 1), (22, 1)] {
            bmp[at] = value;
        }
        bmp[26] = 1;
        bmp[28] = 24;
        let (_, body) = ImgBb::new(Secret::new("key"))
            .form(&attachment("home.bmp", &bmp))
            .unwrap();
        let sent = b"filename=\"image.png\"\r\nContent-Type: image/png\r\n\r\n\x89PNG";
        assert!(body.windows(sent.len()).any(|window| window == sent));
    }

    #[test]
    fn a_tiff_is_named_and_typed_as_the_png_that_is_sent() {
        let mut tiff = std::io::Cursor::new(Vec::new());
        image::ImageEncoder::write_image(
            image::codecs::tiff::TiffEncoder::new(&mut tiff),
            &[7],
            1,
            1,
            image::ExtendedColorType::L8,
        )
        .unwrap();
        let (_, body) = ImgBb::new(Secret::new("key"))
            .form(&attachment("home.tiff", tiff.get_ref()))
            .unwrap();
        let sent = b"filename=\"image.png\"\r\nContent-Type: image/png\r\n\r\n\x89PNG";
        assert!(body.windows(sent.len()).any(|window| window == sent));
    }

    #[test]
    fn the_avatar_editors_picture_keeps_its_fixed_name() {
        let jpeg = b"\xff\xd8\xff\xda\x00\x02\x01\xff\xd9".to_vec();
        let avatar = Attachment::avatar(jpeg, AttachmentSource::Drop).unwrap();
        let uploader = ImgBb::new(Secret::new("key"));
        let (_, body) = uploader.form(&avatar).unwrap();
        assert!(String::from_utf8_lossy(&body).contains("filename=\"avatar.jpg\""));
        // A file the user happens to call that is an ordinary attachment.
        let named = attachment("avatar.jpg", &avatar.bytes);
        let (_, body) = uploader.form(&named).unwrap();
        assert!(String::from_utf8_lossy(&body).contains("filename=\"image.jpg\""));
    }

    #[test]
    fn files_that_cannot_be_cleaned_are_not_sent() {
        // Neither `prepare` nor the request body is made of these.
        let uploader = ImgBb::new(Secret::new("key"));
        for (bytes, reason) in [
            (
                &b"\xff\xd8\xff\xe1\x00\x40Exif"[..],
                crate::NOT_SENT_DAMAGED,
            ),
            (b"II*\0\x08\0\0\0GPS", crate::NOT_SENT_FORMAT),
            (b"\0\0\0\x14ftypheic\0\0\0\0mif1", crate::NOT_SENT_FORMAT),
        ] {
            let error = Err(UploadError::NotSent(reason.into()));
            assert_eq!(uploader.form(&attachment("a", bytes)).map(drop), error);
            let prepared = crate::prepare(&INFO, attachment("a", bytes), ImageMetadata::Keep);
            assert_eq!(prepared.map(drop), error);
        }
    }

    #[test]
    fn replies_map_to_links_or_errors() {
        let ok = r#"{"data":{"id":"2ndCYJK","url_viewer":"https://ibb.co/2ndCYJK","url":"https://i.ibb.co/w04Prt6/c1f64245afb2.gif","display_url":"https://i.ibb.co/98W13PY/c1f64245afb2.gif","delete_url":"https://ibb.co/2ndCYJK/670a"},"success":true,"status":200}"#;
        assert_eq!(
            interpret(200, ok).unwrap().url,
            "https://i.ibb.co/w04Prt6/c1f64245afb2.gif"
        );
        // Observed reply to an invalid key (2026-09-26).
        let bad_key = r#"{"status_code":400,"error":{"message":"Invalid API v1 key.","code":100},"status_txt":"Bad Request"}"#;
        assert_eq!(interpret(400, bad_key), Err(UploadError::Authentication));
        assert!(matches!(
            interpret(400, r#"{"status_code":400,"error":{"message":"Invalid\r\nimage","code":310}}"#),
            Err(UploadError::Rejected(message)) if message == "HTTP 400: Invalid  image"
        ));
        assert!(matches!(
            interpret(429, ""),
            Err(UploadError::Rejected(message)) if message.contains("too many")
        ));
        assert!(matches!(interpret(302, ""), Err(UploadError::Rejected(_))));
        assert!(matches!(
            interpret(503, "<html>"),
            Err(UploadError::Rejected(_))
        ));
        assert!(
            interpret(
                200,
                r#"{"data":{"url":"http://i.ibb.co/x.png"},"success":true}"#
            )
            .is_err()
        );
        for url in [
            "https://i.ibb.co@evil.example/x.png",
            "https://127.0.0.1:8443/x.png",
            "https://i.ibb.co:8443/x.png",
            "https://[2001:4860:{size}::8888]/x.png",
        ] {
            let body = format!(r#"{{"data":{{"url":"{url}"}},"success":true}}"#);
            assert!(
                matches!(interpret(200, &body), Err(UploadError::Rejected(_))),
                "{url}"
            );
        }
        assert!(
            interpret(
                200,
                r#"{"data":{"url":"https://i.ibb.co/x.png"},"success":false}"#
            )
            .is_err()
        );
        assert!(interpret(200, "not json").is_err());
    }
}
