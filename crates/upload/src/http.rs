// SPDX-License-Identifier: MPL-2.0
//! HTTP pieces shared by providers: an agent with upload-appropriate limits,
//! multipart encoding, and sanitized transport errors.

use std::{
    borrow::Cow,
    net::SocketAddr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cayenchat_model::{
    attachment::{Attachment, ImageFormat, MAX_ATTACHMENT_BYTES},
    display,
};

use crate::{
    NETWORK_CONNECTION_FAILED, NETWORK_HOST_NOT_FOUND, NETWORK_OTHER, NETWORK_REPLY_TOO_LARGE,
    NETWORK_TIMEOUT, ProviderInfo, UploadError, strip::strip_metadata,
};

/// Upload raw bytes to a FILEHOST endpoint. When `check_accept_post` is set,
/// an OPTIONS request must advertise the requested media type first.
pub fn post_filehost(
    endpoint: &str,
    bytes: &[u8],
    content_type: &str,
    filename: &str,
    check_accept_post: bool,
) -> Result<String, UploadError> {
    let parsed = url::Url::parse(endpoint)
        .map_err(|_| UploadError::Rejected("invalid upload endpoint".into()))?;
    if parsed.scheme() != "https" || publish_endpoint(endpoint).is_err() {
        return Err(UploadError::Rejected("invalid upload endpoint".into()));
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(UploadError::TooLarge {
            limit: MAX_ATTACHMENT_BYTES,
        });
    }
    let agent = filehost_agent();
    post_filehost_request(
        &agent,
        &parsed,
        bytes,
        content_type,
        filename,
        check_accept_post,
    )
}

fn post_filehost_request(
    agent: &ureq::Agent,
    endpoint: &url::Url,
    bytes: &[u8],
    content_type: &str,
    filename: &str,
    check_accept_post: bool,
) -> Result<String, UploadError> {
    let endpoint_text = endpoint.as_str();
    if check_accept_post {
        let response = agent
            .options(endpoint_text)
            .call()
            .map_err(|error| UploadError::Network(network_error(&error)))?;
        let accepted = response
            .headers()
            .get("Accept-Post")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(',')
                    .any(|item| item.trim().eq_ignore_ascii_case(content_type))
            });
        if !accepted {
            return Err(UploadError::Rejected(
                "server does not accept this media type".into(),
            ));
        }
    }
    let disposition = format!(
        "attachment; filename=\"{}\"",
        filename
            .chars()
            .map(|c| if c.is_control() || matches!(c, '"' | '\\') {
                '_'
            } else {
                c
            })
            .collect::<String>()
    );
    let response = agent
        .post(endpoint_text)
        .header("Content-Type", content_type)
        .header("Content-Disposition", &disposition)
        .header("Content-Length", bytes.len().to_string())
        .send(bytes)
        .map_err(|error| UploadError::Network(network_error(&error)))?;
    if response.status().as_u16() != 201 {
        return Err(UploadError::Rejected(format!(
            "unexpected upload status (HTTP {})",
            response.status().as_u16()
        )));
    }
    let location = response
        .headers()
        .get("Location")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| UploadError::Rejected("upload reply did not contain a location".into()))?;
    let resolved = resolve_location(endpoint, location)?;
    let text = resolved.as_str();
    crate::checked_url(text).ok_or_else(|| {
        UploadError::Rejected("upload reply location is not a publishable URL".into())
    })
}

fn resolve_location(endpoint: &url::Url, location: &str) -> Result<url::Url, UploadError> {
    endpoint
        .join(location)
        .map_err(|_| UploadError::Rejected("invalid upload location".into()))
}

fn publish_endpoint(text: &str) -> Result<(), cayenchat_media::policy::PublishProblem> {
    cayenchat_media::policy::publishable_url(text)
}

/// FILEHOST comes from an IRC server, so resolve once and connect only to
/// public addresses. This prevents a server-provided hostname reaching local
/// services, including when DNS returns a private address.
fn filehost_agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .proxy(None)
        .https_only(true)
        .user_agent(concat!("CayenChat/", env!("CARGO_PKG_VERSION")))
        .build();
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        PublicResolver,
    )
}

#[derive(Debug)]
struct PublicResolver;

impl ureq::unversioned::resolver::Resolver for PublicResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        use ureq::unversioned::resolver::DefaultResolver;
        let resolved = DefaultResolver::default().resolve(uri, config, timeout)?;
        let mut allowed = self.empty();
        for address in resolved
            .iter()
            .filter(|address: &&SocketAddr| cayenchat_media::policy::is_public_ip(address.ip()))
        {
            allowed.push(*address);
        }
        if allowed.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(allowed)
    }
}

#[cfg(test)]
mod filehost_tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn filehost_requires_a_public_https_endpoint_before_network_access() {
        for endpoint in [
            "http://files.example/upload",
            "https://localhost/upload",
            "https://user@files.example/upload",
        ] {
            assert!(
                post_filehost(
                    endpoint,
                    b"raw",
                    "application/octet-stream",
                    "file.bin",
                    false
                )
                .is_err()
            );
        }
    }

    #[test]
    fn filehost_location_is_resolved_from_the_upload_uri_and_checked() {
        let base = url::Url::parse("https://files.example/upload/path").unwrap();
        assert_eq!(
            resolve_location(&base, "object/1").unwrap().as_str(),
            "https://files.example/upload/object/1"
        );
        assert!(crate::checked_url("https://127.0.0.1/object").is_none());
    }

    #[test]
    fn raw_filehost_post_sends_exact_bytes_headers_and_optional_accept_post() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut options, _) = listener.accept().unwrap();
            let options_request = read_request(&mut options);
            options.write_all(b"HTTP/1.1 204 No Content\r\nAccept-Post: application/octet-stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            let (mut post, _) = listener.accept().unwrap();
            let post_request = read_request(&mut post);
            post.write_all(b"HTTP/1.1 201 Created\r\nLocation: https://files.example/files/1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            (options_request, post_request)
        });
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .proxy(None)
            .build();
        let agent: ureq::Agent = config.into();
        let endpoint = url::Url::parse(&format!("http://{address}/upload/path")).unwrap();
        let result = post_filehost_request(
            &agent,
            &endpoint,
            b"\0raw\xffbody",
            "application/octet-stream",
            "a\"b.bin",
            true,
        );
        assert_eq!(result.unwrap(), "https://files.example/files/1");
        let (options, post) = server.join().unwrap();
        assert!(options.starts_with("OPTIONS /upload/path HTTP/1.1\r\n"));
        assert!(post.starts_with("POST /upload/path HTTP/1.1\r\n"));
        assert!(
            post.to_ascii_lowercase()
                .contains("content-type: application/octet-stream\r\n")
        );
        assert!(
            post.to_ascii_lowercase()
                .contains("content-disposition: attachment; filename=\"a_b.bin\"\r\n")
        );
        assert!(post.to_ascii_lowercase().contains("content-length: 9\r\n"));
        assert!(!post.to_ascii_lowercase().contains("authorization:"));
        assert!(post.ends_with("\r\n\r\n\0raw\u{fffd}body"));
    }

    #[test]
    fn raw_filehost_post_skips_options_when_accept_post_check_is_off() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let request = read_request(&mut socket);
            socket
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            request
        });
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .proxy(None)
            .build()
            .into();
        let endpoint = url::Url::parse(&format!("http://{address}/upload")).unwrap();
        assert!(
            post_filehost_request(
                &agent,
                &endpoint,
                b"x",
                "application/octet-stream",
                "x.bin",
                false
            )
            .is_err()
        );
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /upload HTTP/1.1\r\n"));
        assert!(!request.to_ascii_lowercase().contains("authorization:"));
    }

    #[test]
    fn raw_filehost_post_does_not_follow_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let request = read_request(&mut socket);
            socket.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            request
        });
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .proxy(None)
            .build()
            .into();
        let endpoint = url::Url::parse(&format!("http://{address}/upload")).unwrap();
        assert!(matches!(
            post_filehost_request(&agent, &endpoint, b"x", "application/octet-stream", "x", false),
            Err(UploadError::Rejected(message)) if message.contains("HTTP 307")
        ));
        assert!(
            server
                .join()
                .unwrap()
                .starts_with("POST /upload HTTP/1.1\r\n")
        );
    }

    fn read_request(socket: &mut std::net::TcpStream) -> String {
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            headers.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        let length = headers
            .lines()
            .find_map(|line| {
                line.strip_prefix("Content-Length: ")
                    .or_else(|| line.strip_prefix("content-length: "))
            })
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        headers.push_str(&String::from_utf8_lossy(&body));
        headers
    }
}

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
