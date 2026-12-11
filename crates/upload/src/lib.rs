// SPDX-License-Identifier: MPL-2.0
//! External image hosting for IRC.
//!
//! IRC has no attachments, so an image is uploaded to a hosting account the
//! user owns and the resulting link goes into the draft as ordinary text.
//! This crate is that path only: it does not know about IRC wire commands,
//! and protocols with native media uploads (such as a future Matrix client)
//! must not route through it.
//!
//! Providers implement [`ExternalUploader`]; the UI selects them by the
//! string IDs in [`providers`] and never sees provider-specific types. To add
//! a provider, add a module using the `http` helpers, list its [`ProviderInfo`]
//! in [`providers`], construct it in [`connect`], and add its setup text
//! (`image_setup_<id>`) to the locale catalogs and to `image_setup_text` in
//! the UI.

use std::{
    fmt,
    sync::{Arc, atomic::AtomicBool},
};

use cayenchat_media::policy::publishable_url;
use cayenchat_model::attachment::{Attachment, FileAttachment};
use cayenchat_storage::Secret;

mod http;
mod imgbb;
pub mod strip;
pub mod testing;

pub use http::{
    FileHostCredential, is_filehost_endpoint, outgoing, post_filehost, post_filehost_file,
};

/// Static description of a hosting provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderInfo {
    /// Stable ID stored in settings and in credential keys.
    pub id: &'static str,
    /// Name shown to the user.
    pub name: &'static str,
    /// Page where the user creates the credential CayenChat needs.
    pub setup_url: &'static str,
    /// Largest upload the provider accepts, in bytes.
    pub max_bytes: usize,
    /// Whether the upload becomes an image anyone with the link can fetch.
    /// Such a host gets no metadata and no file name: `http::multipart`
    /// strips the image and names it `image.<ext>`, or sends nothing.
    pub public_image_host: bool,
}

/// Providers available for selection.
pub fn providers() -> &'static [ProviderInfo] {
    &[imgbb::INFO]
}

pub fn provider(id: &str) -> Option<&'static ProviderInfo> {
    providers().iter().find(|provider| provider.id == id)
}

/// An uploader for `provider` authenticated with `credential`.
pub fn connect(provider: &str, credential: Secret) -> Option<Arc<dyn ExternalUploader>> {
    match provider {
        imgbb::ID => Some(Arc::new(imgbb::ImgBb::new(credential))),
        _ => None,
    }
}

/// Builds an uploader for the destination selected for one server connection.
/// FILEHOST is deliberately not part of the application-wide provider list.
pub fn connect_filehost(
    endpoint: String,
    credential: Option<FileHostCredential>,
) -> Arc<dyn ExternalUploader> {
    Arc::new(FileHostUploader {
        endpoint,
        credential,
    })
}

const FILEHOST_INFO: ProviderInfo = ProviderInfo {
    id: "filehost",
    name: "FILEHOST",
    setup_url: "",
    max_bytes: cayenchat_model::attachment::MAX_ATTACHMENT_BYTES,
    public_image_host: false,
};

struct FileHostUploader {
    endpoint: String,
    credential: Option<FileHostCredential>,
}

impl ExternalUploader for FileHostUploader {
    fn provider(&self) -> &'static ProviderInfo {
        &FILEHOST_INFO
    }

    fn upload(&self, attachment: &Attachment) -> Result<UploadedImage, UploadError> {
        let url = http::post_filehost(
            &self.endpoint,
            &attachment.bytes,
            attachment.format.media_type(),
            &attachment.name,
            false,
            self.credential.as_ref(),
        )?;
        Ok(UploadedImage { url })
    }

    fn upload_file(
        &self,
        file: &FileAttachment,
        cancelled: &AtomicBool,
    ) -> Result<UploadedImage, UploadError> {
        let mut reader = file
            .reader()
            .map_err(|_| UploadError::NotSent(NOT_SENT_UNREADABLE.into()))?;
        let url = http::post_filehost_file(
            &self.endpoint,
            &mut reader,
            file.len,
            &file.name,
            self.credential.as_ref(),
            cancelled,
        )?;
        Ok(UploadedImage { url })
    }
}

/// Where the uploaded image can be fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadedImage {
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadError {
    /// The provider did not accept the credential (expired, revoked, wrong).
    Authentication,
    /// The provider refused the upload; the text is safe to show.
    Rejected(String),
    /// The request did not complete. The text is one of the `NETWORK_*`
    /// constants, which the UI replaces with its own translation.
    Network(String),
    /// Nothing was sent because the metadata could not be removed. The text
    /// is one of the `NOT_SENT_*` constants, which the UI translates.
    NotSent(String),
    /// Nothing was sent because the bytes to be sent exceed the provider's
    /// `max_bytes`, which converting a BMP or TIFF can cause.
    TooLarge { limit: usize },
}

pub const NOT_SENT_FORMAT: &str = "metadata such as the location cannot be removed from this image format; \
     convert it to JPEG or PNG";
pub const NOT_SENT_DAMAGED: &str = "the image file is damaged, so its metadata cannot be removed";
pub const NOT_SENT_UNREADABLE: &str = "the file could not be read";
pub const NOT_SENT_IMAGES_ONLY: &str = "this host accepts images only";
/// The host answered 413 Content Too Large.
pub const REJECTED_TOO_LARGE: &str = "the server does not accept files this large";

impl From<strip::StripError> for UploadError {
    fn from(error: strip::StripError) -> Self {
        Self::NotSent(
            match error {
                strip::StripError::Unsupported => NOT_SENT_FORMAT,
                strip::StripError::Malformed(_) => NOT_SENT_DAMAGED,
            }
            .into(),
        )
    }
}

pub const NETWORK_TIMEOUT: &str = "the request timed out";
pub const NETWORK_HOST_NOT_FOUND: &str = "the server name could not be resolved";
pub const NETWORK_CONNECTION_FAILED: &str = "the connection failed";
pub const NETWORK_REPLY_TOO_LARGE: &str = "the reply was too large";
pub const NETWORK_OTHER: &str = "a communication error occurred";

impl fmt::Display for UploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authentication => f.write_str("the account credential was not accepted"),
            Self::Rejected(reason) => f.write_str(reason),
            Self::Network(reason) | Self::NotSent(reason) => f.write_str(reason),
            Self::TooLarge { limit } => write!(f, "the image is larger than {limit} bytes"),
        }
    }
}

impl std::error::Error for UploadError {}

/// Uploads an image to an external host. Calls block until the provider
/// answers, so callers run them off the UI thread.
pub trait ExternalUploader: Send + Sync {
    fn provider(&self) -> &'static ProviderInfo;
    fn upload(&self, attachment: &Attachment) -> Result<UploadedImage, UploadError>;

    /// Sends a file that is not an image as it is, streamed, stopping once
    /// `cancelled` is set. Only FILEHOST takes such files; image hosts send
    /// nothing.
    fn upload_file(
        &self,
        _file: &FileAttachment,
        _cancelled: &AtomicBool,
    ) -> Result<UploadedImage, UploadError> {
        Err(UploadError::NotSent(NOT_SENT_IMAGES_ONLY.into()))
    }
}

/// Accepts only an `https` URL without whitespace or control characters, as
/// the link is inserted into IRC text. The reply is untrusted, so the URL
/// must also pass the plain public-URL check: it parses, has no userinfo
/// or credential-like parameters, no non-default port, and a public host.
/// That check expands nothing, so the string checked is the string
/// inserted. Braces stay refused, as before, so no template syntax reaches
/// the chat.
pub(crate) fn checked_url(url: &str) -> Option<String> {
    let valid = url.starts_with("https://")
        && url.len() > "https://".len()
        && url.len() <= 2048
        && !url
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '{' || ch == '}')
        && publishable_url(url).is_ok();
    valid.then(|| url.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_resolves_known_providers_only() {
        assert_eq!(provider("imgbb").unwrap().name, "ImgBB");
        assert!(provider("gyazo").is_none());
        assert!(connect("imgbb", Secret::new("key")).is_some());
        assert!(connect("unknown", Secret::new("token")).is_none());
    }

    #[test]
    fn inserted_links_must_be_plain_https() {
        assert_eq!(
            checked_url("https://i.ibb.co/a.png").as_deref(),
            Some("https://i.ibb.co/a.png")
        );
        for bad in [
            "http://i.ibb.co/a.png",
            "file:///etc/passwd",
            "https://",
            "https://a b",
            "https://a\r\nPRIVMSG",
            "https://user@i.ibb.co/x.png",
            "https://i.ibb.co@evil.example/x.png",
            "https://127.0.0.1/x.png",
            "https://[::1]/x.png",
            "https://localhost/x.png",
            "https://i.ibb.co:8443/x.png",
            "https://[2001:4860:{size}::8888]/x.png",
            "https://i.ibb.co/{size}.png",
        ] {
            assert!(checked_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn checked_url_verdicts_do_not_depend_on_the_avatar_template_check() {
        let too_long = format!("https://i.ibb.co/{}", "a".repeat(2048));
        let at_limit = format!(
            "https://i.ibb.co/{}",
            "a".repeat(2048 - "https://i.ibb.co/".len())
        );
        for (url, accepted) in [
            ("https://i.ibb.co/a.png", true),
            (at_limit.as_str(), true),
            ("http://i.ibb.co/a.png", false),
            ("https://user:pw@i.ibb.co/a.png", false),
            ("https://i.ibb.co:8443/a.png", false),
            ("https://10.0.0.1/a.png", false),
            ("https://127.0.0.1/a.png", false),
            ("https://localhost/a.png", false),
            ("https://i.ibb.co/a.png?token=abc", false),
            ("https://i.ibb.co/a.png?API-KEY=x", false),
            ("https://i.ibb.co/a.png#access_token=x", false),
            ("https://i.ibb.co/{a}.png", false),
            ("https://i.ibb.co/{size}.png", false),
            ("https://i.ibb.co/a b.png", false),
            ("https://i.ibb.co/a\tb.png", false),
            ("https://i.ibb.co/a\u{0}.png", false),
            (too_long.as_str(), false),
        ] {
            let verdict = checked_url(url);
            if accepted {
                assert_eq!(verdict.as_deref(), Some(url), "{url}");
            } else {
                assert_eq!(verdict, None, "{url}");
            }
        }
    }
}
