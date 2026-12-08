// SPDX-License-Identifier: MPL-2.0
//! HTTP pieces shared by providers: an agent with upload-appropriate limits,
//! multipart encoding, and sanitized transport errors.

use std::{
    borrow::Cow,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cayenchat_model::{
    attachment::{Attachment, ImageFormat},
    display,
};

use crate::{
    NETWORK_CONNECTION_FAILED, NETWORK_HOST_NOT_FOUND, NETWORK_OTHER, NETWORK_REPLY_TOO_LARGE,
    NETWORK_TIMEOUT, ProviderInfo, UploadError, strip::strip_metadata,
};

/// Replies are small JSON documents; anything larger is not trusted.
pub(crate) const RESPONSE_LIMIT: u64 = 64 * 1024;

/// An agent that never follows redirects (a 3xx is reported to the provider
/// code) and treats HTTP error statuses as ordinary responses.
pub(crate) fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .user_agent(concat!("CayenChat/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Posts a multipart form and returns the status and the (bounded) body.
pub(crate) fn post_form(
    agent: &ureq::Agent,
    url: &str,
    (content_type, body): (String, Vec<u8>),
) -> Result<(u16, String), UploadError> {
    let mut response = agent
        .post(url)
        .header("Content-Type", &content_type)
        .header("Accept", "application/json")
        .send(&body[..])
        .map_err(|error| UploadError::Network(network_error(&error)))?;
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .with_config()
        .limit(RESPONSE_LIMIT)
        .read_to_string()
        .map_err(|error| UploadError::Network(network_error(&error)))?;
    Ok((status, text))
}

fn network_error(error: &ureq::Error) -> String {
    match error {
        ureq::Error::Timeout(_) => NETWORK_TIMEOUT.into(),
        ureq::Error::HostNotFound => NETWORK_HOST_NOT_FOUND.into(),
        ureq::Error::ConnectionFailed => NETWORK_CONNECTION_FAILED.into(),
        ureq::Error::BodyExceedsLimit(_) => NETWORK_REPLY_TOO_LARGE.into(),
        // The text of other errors names the library and may carry its
        // documentation URLs, so it is not shown.
        _ => NETWORK_OTHER.into(),
    }
}

/// The format and bytes `provider` gets for `attachment`: without the
/// metadata for a [`public_image_host`](ProviderInfo::public_image_host), or
/// nothing when that cannot be removed. The size limit is not judged here, so
/// a confirmation can say how large an image over it is.
pub fn outgoing<'a>(
    provider: &ProviderInfo,
    attachment: &'a Attachment,
) -> Result<(ImageFormat, Cow<'a, [u8]>), UploadError> {
    if !provider.public_image_host {
        return Ok((attachment.format, Cow::Borrowed(&attachment.bytes[..])));
    }
    let bytes = strip_metadata(&attachment.bytes)?;
    // Of what is sent: stripping turns a BMP or TIFF into a PNG.
    let format = ImageFormat::sniff(&bytes).unwrap_or(attachment.format);
    Ok((format, Cow::Owned(bytes)))
}

/// Encodes text `fields` followed by the attachment as file field `file`.
/// Returns the Content-Type header and the body. The boundary is chosen so it
/// does not occur in the image data.
///
/// This is the gate for what leaves the computer: the image is what
/// [`outgoing`] gives, named `image.<ext>` (`avatar.<ext>` for the avatar
/// editor's own encoding) for a
/// [`public_image_host`](ProviderInfo::public_image_host). No provider is
/// sent more than its `max_bytes`.
pub(crate) fn multipart(
    provider: &ProviderInfo,
    fields: &[(&str, &str)],
    file: &str,
    attachment: &Attachment,
) -> Result<(String, Vec<u8>), UploadError> {
    let (format, bytes) = outgoing(provider, attachment)?;
    let filename = if provider.public_image_host {
        // Chosen here, never taken from the attachment's name.
        let stem = if attachment.avatar { "avatar" } else { "image" };
        Cow::Owned(format!("{stem}.{}", format.extension()))
    } else {
        Cow::Borrowed(attachment.name.as_str())
    };
    // Of what is sent: an image within the limit can be a PNG over it.
    if bytes.len() > provider.max_bytes {
        return Err(UploadError::TooLarge {
            limit: provider.max_bytes,
        });
    }
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_nanos())
        .unwrap_or_default();
    let boundary = loop {
        let candidate = format!("----CayenChatBoundary{seed:032x}");
        if !contains(&bytes, candidate.as_bytes()) {
            break candidate;
        }
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    };
    let quoted = |value: &str| -> String {
        value
            .chars()
            .map(|ch| {
                if matches!(ch, '"' | '\\') || ch.is_control() {
                    '_'
                } else {
                    ch
                }
            })
            .collect()
    };
    let mut body = Vec::with_capacity(bytes.len() + 512);
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n",
                quoted(name)
            )
            .as_bytes(),
        );
        body.extend_from_slice(value.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
            quoted(file),
            quoted(&filename),
            format.media_type()
        )
        .as_bytes(),
    );
    body.extend_from_slice(&bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// A provider message made safe to show: one line, bounded
/// ([`display::shown_line`]).
pub(crate) fn display_message(text: &str) -> String {
    display::shown_line(text, Some(160))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FAKE_PROVIDER;
    use cayenchat_model::attachment::AttachmentSource;

    #[test]
    fn unclassified_transport_errors_show_no_library_text() {
        let error = ureq::Error::Io(std::io::Error::other(
            "peer closed connection without sending TLS close_notify: https://docs.rs/rustls/",
        ));
        assert_eq!(network_error(&error), "a communication error occurred");
        assert_eq!(
            network_error(&ureq::Error::HostNotFound),
            "the server name could not be resolved"
        );
    }

    #[test]
    fn the_limit_applies_to_the_bytes_that_are_sent() {
        // One 24-bit pixel: 58 bytes as a BMP, more as a PNG.
        let mut bmp = vec![0; 58];
        bmp[..2].copy_from_slice(b"BM");
        for (at, value) in [(2, 58), (10, 54), (14, 40), (18, 1), (22, 1)] {
            bmp[at] = value;
        }
        bmp[26] = 1;
        bmp[28] = 24;
        let attachment = Attachment::image(None, bmp, AttachmentSource::Clipboard).unwrap();
        let provider = ProviderInfo {
            public_image_host: true,
            max_bytes: attachment.bytes.len(),
            ..FAKE_PROVIDER
        };
        assert_eq!(
            multipart(&provider, &[], "image", &attachment),
            Err(UploadError::TooLarge { limit: 58 })
        );
    }

    #[test]
    fn multipart_carries_fields_and_named_file() {
        let attachment = Attachment::image(
            Some("a\"b.png"),
            b"\x89PNG\r\n\x1a\nDATA".to_vec(),
            AttachmentSource::Clipboard,
        )
        .unwrap();
        // Not a public image host: the bytes and the name go as they are,
        // even though these bytes could not be stripped.
        let (content_type, body) =
            multipart(&FAKE_PROVIDER, &[("key", "k1")], "image", &attachment).unwrap();
        let boundary = content_type
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with(&format!("--{boundary}\r\n")));
        assert!(text.contains("name=\"key\"\r\n\r\nk1\r\n"));
        assert!(text.contains("name=\"image\"; filename=\"a_b.png\""));
        assert!(text.contains("Content-Type: image/png\r\n\r\n\u{fffd}PNG\r\n\u{1a}\nDATA\r\n--"));
        assert!(text.ends_with(&format!("\r\n--{boundary}--\r\n")));
        assert_eq!(display_message("a\r\nb"), "a  b");
        assert_eq!(
            display_message("a\u{202E}b\u{2066}\x07\n"),
            "a\u{200B}b\u{200B}"
        );
    }
}
