// SPDX-License-Identifier: GPL-3.0-only
//! IRC image sharing through the configured external host. Clipboard
//! images, dropped files and (for avatars) files picked in the system dialog
//! enter one attachment flow (`cayenchat_app::attachments`), which asks for
//! confirmation, uploads and inserts the link: into the chat draft in the
//! chat window, or into a server's avatar URL draft in the settings window
//! (`ircv3_settings`). Nothing here sends an IRC message or publishes an
//! avatar.

use crate::{file_dialog, localization::Key};
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

use cayenchat_app::Selection;
use cayenchat_app::attachments::{Completion, Offer, UploadFailure, UploadJob, UploaderReadiness};
use cayenchat_media::resize::{self, Options, ResizeError};
use cayenchat_model::attachment::{
    Attachment, AttachmentError, AttachmentSource, FileAttachment, ImageFormat,
    MAX_ATTACHMENT_BYTES, Outgoing, SNIFF_BYTES, format_size,
};
use cayenchat_storage::{FileHostAuth, FileHostPlan, SecretKey, ServerProfile};
use cayenchat_upload::{ExternalUploader, ImageMetadata, Prepared, ProviderInfo, UploadError};
use gpui::{prelude::*, *};

use crate::{
    ChatWindow, SettingsTab, heic,
    localization::Localizer,
    notices::{Notice, Origin},
    secrets, settings_file,
};

/// The uploader for `provider` (a provider ID from settings) and what the
/// attachment flow should know about it; `replacement` (tests) wins.
/// Credential failures become user-visible text.
pub(crate) fn configured_uploader(
    provider: Option<&str>,
    replacement: Option<&Arc<dyn ExternalUploader>>,
    i18n: &Localizer,
    cx: &App,
) -> impl Future<Output = Result<ConfiguredUploader, String>> + use<> {
    let i18n = i18n.clone();
    let replacement = replacement.cloned();
    let info = provider.and_then(cayenchat_upload::provider);
    // The store is read on the store thread and only when there is a
    // provider to hold a token for.
    let reading = match (&replacement, info) {
        (None, Some(info)) => Some(secrets::run(cx, move |store| {
            store.get(&SecretKey::uploader_token(info.id))
        })),
        _ => None,
    };
    async move {
        if let Some(uploader) = replacement {
            let provider = uploader.provider().name.to_owned();
            return Ok(ConfiguredUploader {
                readiness: UploaderReadiness::Ready { provider },
                uploader: Some(uploader),
                filehost: None,
            });
        }
        let (Some(info), Some(reading)) = (info, reading) else {
            return Ok(ConfiguredUploader {
                readiness: UploaderReadiness::NotConfigured,
                uploader: None,
                filehost: None,
            });
        };
        let provider = info.name.to_owned();
        // The store decides here; the settings' note of a saved token follows
        // it (#642). A note that cannot be written is corrected at the next
        // upload.
        match reading.await.unwrap_or_else(|| Err(secrets::stopped())) {
            // An empty value is no token: it would only fail at the upload.
            Ok(Some(token)) if !token.is_empty() => {
                let _ = settings_file::note_upload_token(info.id, true);
                Ok(ConfiguredUploader {
                    readiness: UploaderReadiness::Ready { provider },
                    uploader: cayenchat_upload::connect(info.id, token),
                    filehost: None,
                })
            }
            Ok(Some(_) | None) => {
                let _ = settings_file::note_upload_token(info.id, false);
                Ok(ConfiguredUploader {
                    readiness: UploaderReadiness::NeedsAccount { provider },
                    uploader: None,
                    filehost: None,
                })
            }
            Err(error) => Err(secrets::error_text(&i18n, &error)),
        }
    }
}

/// The saved size and quality as the conversion takes them.
pub(crate) fn saved_options(saved: &cayenchat_storage::ImageUpload) -> Options {
    Options {
        max_long_edge: saved.max_long_edge,
        jpeg_quality: saved.jpeg_quality,
    }
}

/// A FILEHOST upload being confirmed, and the connection it was chosen for.
/// The confirmation holds when that connection is still the session's own,
/// in the same state (`generation`, `connected`), and the server's settings
/// still give the same `plan`.
#[derive(Clone)]
pub(crate) struct FileHostUpload {
    pub profile_id: String,
    pub network: cayenchat_model::NetworkId,
    pub generation: u64,
    /// Whether the session had an IRC connection when the upload was
    /// offered; one that ends by itself keeps the generation.
    pub connected: bool,
    pub plan: FileHostPlan,
    pub strip_metadata: bool,
    pub needs_approval: bool,
    /// Chosen for an image because the server's images prefer FILEHOST, so
    /// it holds only while they still do. A file that is not an image goes
    /// to FILEHOST whenever there is one.
    pub image: bool,
}

/// What the upload service is ready for, and the uploader when it can be used.
pub(crate) struct ConfiguredUploader {
    pub readiness: UploaderReadiness,
    pub uploader: Option<Arc<dyn ExternalUploader>>,
    pub filehost: Option<FileHostUpload>,
}

/// The FILEHOST offer for a confirmation. Its uploader holds no credential:
/// that is read from the store only when the upload is confirmed
/// ([`filehost_credential`]), so one removed meanwhile is never sent.
fn configured_filehost(profile: &ServerProfile, filehost: FileHostUpload) -> ConfiguredUploader {
    let uploader = cayenchat_upload::connect_filehost(filehost.plan.endpoint.clone(), None);
    let filehost = FileHostUpload {
        needs_approval: !profile.filehost_approved(&filehost.plan),
        ..filehost
    };
    ConfiguredUploader {
        readiness: UploaderReadiness::Ready {
            provider: uploader.provider().name.to_owned(),
        },
        uploader: Some(uploader),
        filehost: Some(filehost),
    }
}

/// The credential `plan` sends, read from the store now.
pub(crate) fn filehost_credential(
    plan: &FileHostPlan,
    i18n: &Localizer,
    cx: &App,
) -> impl Future<Output = Result<Option<cayenchat_upload::FileHostCredential>, String>> + use<> {
    let i18n = i18n.clone();
    let auth = plan.auth;
    let username = plan.username.clone();
    let reading = plan
        .secret
        .clone()
        .map(|key| secrets::run(cx, move |store| store.get(&key)));
    async move {
        let secret = match reading {
            Some(reading) => reading
                .await
                .unwrap_or_else(|| Err(secrets::stopped()))
                .map_err(|error| secrets::error_text(&i18n, &error))?
                .filter(|secret| !secret.is_empty()),
            None => None,
        };
        let missing = || i18n.text(Key::FilehostCredentialMissing);
        Ok(match auth {
            FileHostAuth::None => None,
            FileHostAuth::Basic => Some(cayenchat_upload::FileHostCredential::Basic {
                username,
                password: secret.ok_or_else(missing)?,
            }),
            FileHostAuth::Bearer => Some(cayenchat_upload::FileHostCredential::Bearer(
                secret.ok_or_else(missing)?,
            )),
        })
    }
}

/// What a file dialog offers when an image is wanted: the extensions of the
/// formats the attachment check accepts. Where a dialog cannot filter, that
/// check refuses the other files.
pub(crate) fn image_file_filter(i18n: &Localizer) -> PathPromptFilter {
    PathPromptFilter {
        name: i18n.text(Key::UploadImageFiles).into(),
        extensions: ImageFormat::FILE_EXTENSIONS
            .iter()
            .map(|extension| SharedString::from(*extension))
            .collect(),
    }
}

/// An image from a paste or a single file, or the text explaining why not.
pub(crate) fn clipboard_attachment(
    item: &gpui::ClipboardItem,
) -> Option<Result<Attachment, AttachmentError>> {
    let image = crate::paste_hooks::clipboard_image(item)?;
    Some(Attachment::image(
        None,
        image.bytes().to_vec(),
        AttachmentSource::Clipboard,
    ))
}

/// Why the file(s) offered could not be read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileReadError {
    /// A file promise (Photos, Mail) was not fulfilled.
    NoFile,
    TooMany,
    Io(String),
}

impl FileReadError {
    pub(crate) fn text(&self, i18n: &Localizer) -> String {
        match self {
            Self::NoFile => i18n.upload_read_failed("no file was received"),
            Self::TooMany => i18n.text(Key::UploadOneFile),
            Self::Io(error) => i18n.upload_read_failed(error),
        }
    }
}

/// Reads the one file in `paths` as an image attachment. This blocks on
/// the file system, so run it off the UI thread.
pub(crate) fn file_attachment(
    paths: &[PathBuf],
    source: AttachmentSource,
) -> Result<Result<Attachment, AttachmentError>, FileReadError> {
    let [path] = paths else {
        return Err(if paths.is_empty() {
            FileReadError::NoFile
        } else {
            FileReadError::TooMany
        });
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    read_limited(path)
        .map(|bytes| Attachment::image(name.as_deref(), bytes, source))
        .map_err(FileReadError::Io)
}

/// What a background file read produces.
pub(crate) type FileRead = Result<Result<Attachment, AttachmentError>, FileReadError>;

/// Reads the file off the UI thread. Dropping the returned task discards
/// the result, so a later drop supersedes an earlier one. `keep` holds
/// files the platform deletes once it is dropped (macOS file promises)
/// until they are read.
pub(crate) fn read_in_background(
    paths: Vec<PathBuf>,
    keep: Option<Arc<PromisedFiles>>,
    source: AttachmentSource,
    cx: &App,
) -> Task<FileRead> {
    read_with(file_attachment, paths, keep, source, cx)
}

fn read_with<R: Send + 'static>(
    read: fn(&[PathBuf], AttachmentSource) -> R,
    paths: Vec<PathBuf>,
    keep: Option<Arc<PromisedFiles>>,
    source: AttachmentSource,
    cx: &App,
) -> Task<R> {
    cx.background_spawn(async move {
        let read = read(&paths, source);
        drop(keep);
        read
    })
}

/// The attachment if it is an image the uploader accepts, or why not.
pub(crate) fn acceptable_attachment(
    attachment: Result<Attachment, AttachmentError>,
    uploader: Option<&Arc<dyn ExternalUploader>>,
    i18n: &Localizer,
) -> Result<Attachment, String> {
    let attachment = attachment.map_err(|error| match error {
        AttachmentError::NotAnImage => i18n.text(Key::UploadNotImage),
        AttachmentError::TooLarge { limit } => i18n.upload_failed_too_large(&format_size(limit)),
    })?;
    if let Some(uploader) = uploader
        && attachment.bytes.len() > uploader.provider().max_bytes
    {
        let limit = format_size(uploader.provider().max_bytes);
        return Err(i18n.upload_failed_too_large(&limit));
    }
    Ok(attachment)
}

/// Runs a confirmed upload off the UI thread. A conversion takes a while, so
/// `wanted` asks the view after it: a job cancelled meanwhile is not sent and
/// gives `None`.
pub(crate) fn upload_in_background<V: 'static>(
    uploader: Arc<dyn ExternalUploader>,
    job: UploadJob,
    options: Options,
    to_jpeg: impl FnOnce(&[u8], Options) -> Option<Vec<u8>> + Send + 'static,
    wanted: impl FnOnce(&V) -> bool + 'static,
    cx: &mut Context<V>,
) -> Task<Option<Result<String, UploadFailure>>> {
    let host = uploader.clone();
    let prepared = cx.background_spawn(async move {
        prepare(
            &*host,
            job.attachment,
            Some(options),
            ImageMetadata::Remove,
            to_jpeg,
        )
    });
    cx.spawn(async move |view, cx| {
        let prepared = prepared.await;
        if !view.read_with(cx, |view, _| wanted(view)).unwrap_or(false) {
            return None;
        }
        Some(match prepared {
            Ok(image) => {
                cx.background_spawn(async move { send(&*uploader, &image) })
                    .await
            }
            Err(failure) => Err(failure),
        })
    })
}

/// The reasons for an image that was not converted as asked, and so not sent.
pub(crate) const NOT_SENT_ANIMATION: &str =
    "resizing would lose the animation; send it at the original size";
pub(crate) const NOT_SENT_GIF: &str = "GIF images cannot be resized; send it at the original size";
pub(crate) const NOT_SENT_SEQUENCE: &str =
    "converting this HEIF would lose its animation; convert it to GIF or another format";
pub(crate) const NOT_SENT_BRANDS: &str = "this HEIF lists too many brands to tell whether \
    it is an animation; convert it to JPEG, PNG or GIF";
pub(crate) const NOT_SENT_RESIZE: &str = "the image could not be resized; \
    send it at the original size or convert it to JPEG or PNG";

/// What `uploader` gets for `attachment`, blocking: shrunk as `resize` says
/// (#1331), and a HEIC/HEIF picture bound for a public image host converted to
/// JPEG at that size (D109); without `resize` (FILEHOST) neither happens. A
/// picture that cannot be shrunk is an error, never sent at its own size
/// instead. A HEIC/HEIF that cannot be converted, and an AVIF, go on as they
/// are to `upload::prepare`, which refuses them for a public host with the
/// advice to convert; what is converted here passes through it too.
fn prepare(
    uploader: &dyn ExternalUploader,
    mut attachment: Attachment,
    resize: Option<Options>,
    metadata: ImageMetadata,
    to_jpeg: impl FnOnce(&[u8], Options) -> Option<Vec<u8>>,
) -> Result<Prepared, UploadFailure> {
    if let Some(options) = resize {
        convert(uploader.provider(), &mut attachment, options, to_jpeg)?;
    }
    let format = attachment.format;
    cayenchat_upload::prepare(uploader.provider(), attachment, metadata)
        .map_err(|error| failure(format, error))
}

/// Shrinks or converts `attachment` as [`prepare`] says.
fn convert(
    provider: &ProviderInfo,
    attachment: &mut Attachment,
    options: Options,
    to_jpeg: impl FnOnce(&[u8], Options) -> Option<Vec<u8>>,
) -> Result<(), UploadFailure> {
    let not_sent = |reason: &str| UploadFailure::NotSent(reason.into());
    let public = provider.public_image_host;
    let converted = match attachment.format {
        ImageFormat::Heic | ImageFormat::Heif if public => {
            // Converting a sequence would leave a still picture, so only a
            // HEIF known not to be one is converted.
            match ImageFormat::is_heif_sequence(&attachment.bytes) {
                Some(false) => to_jpeg(&attachment.bytes, options),
                Some(true) => return Err(not_sent(NOT_SENT_SEQUENCE)),
                None => return Err(not_sent(NOT_SENT_BRANDS)),
            }
        }
        ImageFormat::Avif if public => None,
        _ => resize::shrink(&attachment.bytes, options).map_err(|error| {
            not_sent(match error {
                ResizeError::Animated => NOT_SENT_ANIMATION,
                ResizeError::Gif => NOT_SENT_GIF,
                ResizeError::Failed(_) => NOT_SENT_RESIZE,
            })
        })?,
    };
    if let Some(bytes) = converted
        && let Some(format) = ImageFormat::sniff(&bytes)
    {
        if format != attachment.format {
            // Only a host that is not public is told the name.
            attachment.name = Path::new(&attachment.name)
                .with_extension(format.extension())
                .to_string_lossy()
                .into_owned();
        }
        attachment.format = format;
        attachment.bytes = bytes.into();
    }
    Ok(())
}

/// What the confirmation shows for one choice of options.
pub(crate) struct Preview {
    /// The size of the chosen image, where it can be read.
    pub original: Option<(u32, u32)>,
    /// The dimensions and length of the bytes that would leave the computer,
    /// when they could be made.
    pub made: Option<(Option<(u32, u32)>, usize)>,
    /// What to give the uploader, or why nothing can be sent.
    pub ready: Result<Prepared, UploadFailure>,
}

/// [`prepare`] and then the host's size limit, without sending, blocking.
pub(crate) fn preview(
    uploader: &dyn ExternalUploader,
    attachment: Attachment,
    resize: Option<Options>,
    metadata: ImageMetadata,
    to_jpeg: impl FnOnce(&[u8], Options) -> Option<heic::Converted>,
) -> Preview {
    // The system's converter also tells the size of a HEIC/HEIF.
    let mut original = resize::dimensions(&attachment.bytes);
    let prepared = prepare(uploader, attachment, resize, metadata, |bytes, options| {
        let (jpeg, size) = to_jpeg(bytes, options)?;
        original = Some(size);
        Some(jpeg)
    });
    let mut made = None;
    let ready = prepared.and_then(|image| {
        let bytes = image.bytes();
        made = Some((resize::dimensions(bytes), bytes.len()));
        let limit = uploader.provider().max_bytes;
        if bytes.len() > limit {
            return Err(UploadFailure::TooLarge { limit });
        }
        Ok(image)
    });
    Preview {
        original,
        made,
        ready,
    }
}

/// What a confirmed upload sends.
pub(crate) enum Ready {
    Image(Prepared),
    File(FileAttachment),
}

/// Uploads `image`, blocking.
fn send(uploader: &dyn ExternalUploader, image: &Prepared) -> Result<String, UploadFailure> {
    uploader
        .upload(image)
        .map(|uploaded| uploaded.url)
        .map_err(|error| failure(image.format(), error))
}

/// Uploads an image or a file, blocking; a file stops being sent once
/// `cancelled` is set.
fn send_ready(
    uploader: &dyn ExternalUploader,
    ready: &Ready,
    cancelled: &AtomicBool,
) -> Result<String, UploadFailure> {
    match ready {
        Ready::Image(image) => send(uploader, image),
        Ready::File(file) => uploader
            .upload_file(file, cancelled)
            .map(|uploaded| uploaded.url)
            .map_err(file_failure),
    }
}

/// The failure of an upload, its reason as the uploader gave it.
fn file_failure(error: UploadError) -> UploadFailure {
    match error {
        UploadError::Authentication => UploadFailure::Authentication,
        UploadError::Rejected(reason) => UploadFailure::Rejected(reason),
        UploadError::Network(reason) => UploadFailure::Network(reason),
        UploadError::NotSent(reason) => UploadFailure::NotSent(reason),
        UploadError::TooLarge { limit } => UploadFailure::TooLarge { limit },
    }
}

fn failure(format: ImageFormat, error: UploadError) -> UploadFailure {
    match error {
        UploadError::NotSent(reason) => {
            UploadFailure::NotSent(heic::not_sent_reason(format, reason))
        }
        error => file_failure(error),
    }
}

/// Text for a failed upload other than a rejected credential.
pub(crate) fn upload_failure_text(
    provider: &str,
    failure: UploadFailure,
    i18n: &Localizer,
) -> String {
    match failure {
        UploadFailure::Network(error) => {
            i18n.upload_failed_network(provider, &crate::failure_reason::localized(i18n, error))
        }
        UploadFailure::Rejected(error) => {
            i18n.upload_failed_rejected(provider, &crate::failure_reason::localized(i18n, error))
        }
        UploadFailure::Authentication => i18n.upload_reconnect_title(provider),
        UploadFailure::NotSent(error) => {
            i18n.upload_failed_not_sent(provider, &crate::failure_reason::localized(i18n, error))
        }
        UploadFailure::TooLarge { limit } => i18n.upload_failed_too_large(&format_size(limit)),
    }
}

impl ChatWindow {
    /// The upload service's state, read on the store thread when it needs
    /// the token.
    fn uploader(
        &self,
        cx: &App,
    ) -> impl Future<Output = Result<ConfiguredUploader, String>> + use<> {
        configured_uploader(
            self.image_provider.as_deref(),
            self.uploader_override.as_ref(),
            &self.i18n,
            cx,
        )
    }

    fn uploader_for(
        &self,
        target: Selection,
        cx: &App,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<ConfiguredUploader, String>>>> {
        match self.target_filehost(target, true, cx) {
            Some((profile, filehost)) => Box::pin(std::future::ready(Ok(configured_filehost(
                profile, filehost,
            )))),
            None => Box::pin(self.uploader(cx)),
        }
    }

    /// The FILEHOST upload of the connection `target`'s draft belongs to;
    /// for an `image`, only when its images prefer FILEHOST.
    fn target_filehost(
        &self,
        target: Selection,
        image: bool,
        cx: &App,
    ) -> Option<(&ServerProfile, FileHostUpload)> {
        let network = match target {
            Selection::Server(network) => Some(network),
            Selection::Channel(channel) => self
                .state
                .read(cx)
                .conversation(channel)
                .map(|conversation| conversation.network),
            Selection::None => None,
        };
        self.filehost_upload(network?, image)
    }

    /// The FILEHOST upload the server's settings and its connection give now;
    /// for an `image`, only when images are to prefer it.
    pub(crate) fn filehost_upload(
        &self,
        network: cayenchat_model::NetworkId,
        image: bool,
    ) -> Option<(&ServerProfile, FileHostUpload)> {
        let session = self.sessions.get(&network)?;
        let profile = self.saved.profile(&session.profile_id)?;
        if image && !profile.filehost.prefer_for_images {
            return None;
        }
        let plan = profile.filehost_plan(session.announced_filehost(profile))?;
        let filehost = FileHostUpload {
            profile_id: profile.id.clone(),
            network,
            generation: session.lifecycle.generation(),
            connected: session.irc.is_some(),
            plan,
            strip_metadata: profile.filehost.strip_image_metadata,
            needs_approval: false,
            image,
        };
        Some((profile, filehost))
    }

    /// Paste in a draft whose clipboard has an image, or one file in the
    /// system's file list. Any text with it is not inserted, unless the file
    /// is not an image by its name and the draft's connection has no
    /// FILEHOST to take it: then its text is pasted as usual.
    pub(crate) fn paste_image(
        &mut self,
        item: &gpui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.state.read(cx).selection();
        if let Some(attachment) = clipboard_attachment(item) {
            self.accept_attachment(attachment.map(Outgoing::Image), target, window, cx);
        } else if let Some(files) = crate::paste_hooks::clipboard_image_file(item).or_else(|| {
            crate::paste_hooks::clipboard_file(item)
                .filter(|_| self.target_filehost(target, false, cx).is_some())
        }) {
            self.read_paths(
                files.paths(),
                files.keep_alive(),
                AttachmentSource::Clipboard,
                window,
                cx,
            );
        } else if let Some(text) = item.text()
            && let Some(input) = self.draft_input.read(cx).input(target)
        {
            input.update(cx, |input, cx| input.paste_text(text, window, cx));
        }
    }

    /// Files dropped on the draft row. The draft they were dropped on is
    /// fixed now, so switching conversations while the file is read does not
    /// move the link into another draft.
    pub(crate) fn drop_paths(
        &mut self,
        paths: &[PathBuf],
        keep: Option<Arc<PromisedFiles>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.read_paths(paths, keep, AttachmentSource::Drop, window, cx);
    }

    fn read_paths(
        &mut self,
        paths: &[PathBuf],
        keep: Option<Arc<PromisedFiles>>,
        source: AttachmentSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.state.read(cx).selection();
        self.read_paths_for(paths, keep, source, target, window, cx);
    }

    fn read_paths_for(
        &mut self,
        paths: &[PathBuf],
        keep: Option<Arc<PromisedFiles>>,
        source: AttachmentSource,
        target: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = read_with(file_outgoing, paths.to_vec(), keep, source, cx);
        // Replacing the task drops an earlier read that is still running.
        self.file_read = Some(cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |this, window, cx| match read {
                Ok(attachment) => this.accept_attachment(attachment, target, window, cx),
                Err(error) => {
                    let detail = error.text(&this.i18n);
                    this.show_upload_notice(Key::UploadProblemTitle, &detail, window, cx);
                }
            });
        }));
    }

    /// Offers an image to the uploader its draft's connection chooses, or a
    /// file to that connection's FILEHOST, which is the only place a file
    /// that is not an image can go.
    pub(crate) fn accept_attachment(
        &mut self,
        attachment: Result<Outgoing, AttachmentError>,
        target: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let image = match attachment {
            Ok(Outgoing::Image(image)) => Ok(image),
            Ok(Outgoing::File(file)) => {
                let Some((profile, filehost)) = self.target_filehost(target, false, cx) else {
                    let detail = self.i18n.text(Key::UploadNotImage);
                    self.show_upload_notice(Key::UploadProblemTitle, &detail, window, cx);
                    return;
                };
                let configured = configured_filehost(profile, filehost);
                self.offer_attachment(Outgoing::File(file), Ok(configured), target, window, cx);
                return;
            }
            Err(error) => Err(error),
        };
        let attachment = match acceptable_attachment(image, None, &self.i18n) {
            Ok(attachment) => Outgoing::Image(attachment),
            Err(error) => {
                self.show_upload_notice(Key::UploadProblemTitle, &error, window, cx);
                return;
            }
        };
        let configured = self.uploader_for(target, cx);
        cx.spawn_in(window, async move |this, cx| {
            let configured = configured.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.offer_attachment(attachment, configured, target, window, cx)
            });
        })
        .detach();
    }

    /// The attachment is offered with the uploader the store thread found.
    /// The host's size limit is judged on what the chosen size makes of it.
    fn offer_attachment(
        &mut self,
        attachment: Outgoing,
        configured: Result<ConfiguredUploader, String>,
        target: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let configured = match configured {
            Ok(configured) => configured,
            Err(error) => {
                self.show_upload_notice(Key::UploadProblemTitle, &error, window, cx);
                return;
            }
        };
        match self
            .attachments
            .offer(attachment.clone(), target, configured.readiness)
        {
            Offer::Confirm { .. } => match configured.uploader {
                Some(uploader) => self.open_upload_dialog(
                    uploader,
                    attachment,
                    configured.filehost,
                    target,
                    window,
                    cx,
                ),
                None => self.attachments.decline(),
            },
            Offer::Configure => self.prompt_configure_upload(window, cx),
            Offer::Reconnect { provider } => self.prompt_reconnect_upload(&provider, window, cx),
            Offer::Busy => {
                let detail = self.i18n.text(Key::UploadBusy);
                self.show_upload_notice(Key::UploadProblemTitle, &detail, window, cx);
            }
        }
    }

    /// The toolbar's upload button: an image is asked for only once the
    /// upload service is ready; otherwise the user is told first, with the way
    /// to the settings. The chosen file then goes the way a dropped one does.
    /// Where the draft's connection has a FILEHOST, any file is asked for at
    /// once: an image then goes the way of images, another file to FILEHOST.
    pub(crate) fn toolbar_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.state.read(cx).selection();
        if self.target_filehost(target, false, cx).is_some() {
            return self.choose_upload_file(None, target, window, cx);
        }
        let configured = self.uploader_for(target, cx);
        cx.spawn_in(window, async move |this, cx| {
            let configured = configured.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.toolbar_upload_ready(configured, target, window, cx)
            });
        })
        .detach();
    }

    /// The toolbar's upload button once the upload service's state is known.
    fn toolbar_upload_ready(
        &mut self,
        configured: Result<ConfiguredUploader, String>,
        target: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match configured {
            Err(error) => {
                self.show_upload_notice(Key::UploadProblemTitle, &error, window, cx);
                return;
            }
            Ok(ConfiguredUploader {
                readiness: UploaderReadiness::NotConfigured,
                ..
            }) => {
                return self.prompt_configure_upload(window, cx);
            }
            Ok(ConfiguredUploader {
                readiness: UploaderReadiness::NeedsAccount { provider },
                ..
            }) => {
                return self.prompt_reconnect_upload(&provider, window, cx);
            }
            Ok(ConfiguredUploader {
                readiness: UploaderReadiness::Ready { .. },
                ..
            }) => {}
        }
        self.choose_upload_file(Some(image_file_filter(&self.i18n)), target, window, cx);
    }

    /// The system's file dialog, offering the files `filter` names (any file
    /// without one).
    fn choose_upload_file(
        &mut self,
        filter: Option<PathPromptFilter>,
        target: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
            filter,
        };
        file_dialog::choose_paths(
            window.window_handle(),
            options,
            cx,
            move |this, paths, window, cx| this.upload_paths_chosen(paths, target, window, cx),
        );
    }

    fn upload_paths_chosen(
        &mut self,
        paths: Option<Vec<PathBuf>>,
        target: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(paths) = paths {
            self.read_paths_for(&paths, None, AttachmentSource::Drop, target, window, cx);
        }
    }

    fn prompt_configure_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_upload_setup(
            self.i18n.text(Key::UploadNotConfiguredTitle),
            self.i18n.text(Key::UploadNotConfiguredDetail),
            self.i18n.text(Key::UploadConfigure),
            window,
            cx,
        );
    }

    fn prompt_reconnect_upload(
        &mut self,
        provider: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt_upload_setup(
            self.i18n.upload_reconnect_title(provider),
            self.i18n.upload_reconnect_detail(provider),
            self.i18n.text(Key::UploadReconnect),
            window,
            cx,
        );
    }

    /// Asks whether to open image upload settings.
    fn prompt_upload_setup(
        &mut self,
        title: String,
        detail: String,
        action: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = self.chat_prompt(
            PromptLevel::Info,
            &title,
            Some(&detail),
            &[
                PromptButton::ok(action),
                PromptButton::cancel(self.i18n.text(Key::Cancel)),
            ],
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.open_settings_tab(SettingsTab::ImageUpload, None, window, cx)
                });
            }
        })
        .detach();
    }

    /// Sends `prepared`, the conversion the confirmation described, in place
    /// of the image the flow holds.
    pub(crate) fn start_upload(
        &mut self,
        uploader: Arc<dyn ExternalUploader>,
        prepared: Ready,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self.attachments.confirm() else {
            return;
        };
        cx.notify();
        let id = job.id;
        let upload =
            cx.background_spawn(async move { send_ready(&*uploader, &prepared, &job.cancelled) });
        cx.spawn_in(window, async move |this, cx| {
            let result = upload.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let completion = this.attachments.finish(id, result);
                this.complete_upload(completion, window, cx);
            });
        })
        .detach();
    }

    fn complete_upload(
        &mut self,
        completion: Completion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match completion {
            Completion::InsertLink { target, url } => {
                // The draft may have been edited meanwhile; insert at its cursor.
                if let Some(input) = self.draft_input.read(cx).input(target) {
                    input.update(cx, |input, cx| input.insert_link(&url, cx));
                }
            }
            Completion::Failed {
                provider,
                failure: UploadFailure::Authentication,
            } => {
                // An expired or revoked credential: offer to reconnect.
                self.prompt_upload_setup(
                    self.i18n.upload_reconnect_title(&provider),
                    self.i18n.upload_reconnect_detail(&provider),
                    self.i18n.text(Key::UploadReconnect),
                    window,
                    cx,
                );
            }
            Completion::Failed { provider, failure } => {
                let detail = upload_failure_text(&provider, failure, &self.i18n);
                self.show_upload_notice(Key::UploadFailedTitle, &detail, window, cx);
            }
            Completion::Ignored => {}
        }
        cx.notify();
    }

    pub(crate) fn cancel_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(provider) = self.attachments.uploading().map(str::to_owned)
            && self.attachments.cancel_upload()
        {
            let detail = self.i18n.upload_cancelled(&provider);
            self.show_upload_notice(Key::UploadCancelledTitle, &detail, window, cx);
        }
    }

    /// Reports an upload problem in a dialog. It stays until the user closes
    /// it and takes no room from the draft row; closing it changes nothing.
    /// It queues behind any other dialog of the window.
    pub(crate) fn show_upload_notice(
        &mut self,
        title: Key,
        detail: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let notice = Notice {
            title: self.i18n.text(title),
            detail: detail.to_owned(),
        };
        self.post_notice(notice, Origin::User, cx);
        self.open_next_notice(window, cx);
        cx.notify();
    }

    /// Progress text while an upload runs.
    pub(crate) fn upload_status(&self) -> Option<String> {
        self.attachments
            .uploading()
            .map(|provider| self.i18n.upload_uploading(provider))
    }
}

/// Opens `path` when it is a regular file, with its length then.
fn open_regular(path: &std::path::Path) -> Result<(std::fs::File, u64), String> {
    // Refuse anything but a regular file early, so a device is not opened.
    if !std::fs::metadata(path)
        .map_err(|error| error.kind().to_string())?
        .is_file()
    {
        return Err(std::io::ErrorKind::InvalidInput.to_string());
    }
    // The path may be swapped after that check. `file_dialog::open_regular`
    // judges the opened handle and never waits for a FIFO's writer (#1450).
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    let file =
        file_dialog::open_regular(options, path).map_err(|error| error.kind().to_string())?;
    let len = file
        .metadata()
        .map_err(|error| error.kind().to_string())?
        .len();
    Ok((file, len))
}

/// Reads at most the attachment size guard, so a huge or endless file (a
/// FIFO or device) cannot exhaust memory.
fn read_limited(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let (mut file, _) = open_regular(path)?;
    let mut bytes = Vec::new();
    read_more(&mut file, MAX_ATTACHMENT_BYTES + 1, &mut bytes)?;
    Ok(bytes)
}

/// Appends to `bytes` from `file` until it holds `limit` bytes or the file
/// ends.
fn read_more(file: &mut std::fs::File, limit: usize, bytes: &mut Vec<u8>) -> Result<(), String> {
    use std::io::Read;
    let more = limit.saturating_sub(bytes.len()) as u64;
    file.take(more)
        .read_to_end(bytes)
        .map(drop)
        .map_err(|error| error.kind().to_string())
}

/// Copies exactly the length recorded at open time. A shorter read means the
/// source changed during the snapshot and must not produce a sendable file.
fn snapshot_file(source: &mut impl std::io::Read, len: u64) -> Result<std::fs::File, String> {
    use std::io::{Read, Seek};

    let mut snapshot = tempfile::tempfile().map_err(|error| error.kind().to_string())?;
    let copied = std::io::copy(&mut (&mut *source).take(len), &mut snapshot)
        .map_err(|error| error.kind().to_string())?;
    if copied != len {
        return Err("unexpected end of file".into());
    }
    snapshot
        .rewind()
        .map_err(|error| error.kind().to_string())?;
    Ok(snapshot)
}

/// Reads the one file in `paths` for a chat draft: an image into memory, as
/// [`file_attachment`] does, and any other file only opened, to be streamed
/// when it is sent. Whether it is an image is told by its content, read no
/// further than that needs. This blocks on the file system, so run it off the
/// UI thread.
pub(crate) fn file_outgoing(
    paths: &[PathBuf],
    source: AttachmentSource,
) -> Result<Result<Outgoing, AttachmentError>, FileReadError> {
    use std::io::Seek;
    let [path] = paths else {
        return Err(if paths.is_empty() {
            FileReadError::NoFile
        } else {
            FileReadError::TooMany
        });
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let (mut source_file, len) = open_regular(path).map_err(FileReadError::Io)?;
    let mut bytes = Vec::new();
    read_more(&mut source_file, SNIFF_BYTES, &mut bytes).map_err(FileReadError::Io)?;
    if ImageFormat::sniff(&bytes).is_some() {
        read_more(&mut source_file, MAX_ATTACHMENT_BYTES + 1, &mut bytes)
            .map_err(FileReadError::Io)?;
        return Ok(Attachment::image(name.as_deref(), bytes, source).map(Outgoing::Image));
    }
    if len > cayenchat_model::attachment::MAX_FILE_BYTES {
        return Ok(
            FileAttachment::new(name.as_deref(), source_file, len, source).map(Outgoing::File),
        );
    }
    source_file
        .rewind()
        .map_err(|error| FileReadError::Io(error.kind().to_string()))?;
    // Work from a private snapshot so the preview/classification and the
    // bytes sent after confirmation cannot diverge if the original changes.
    let mut file = snapshot_file(&mut source_file, len).map_err(FileReadError::Io)?;
    bytes.clear();
    read_more(&mut file, SNIFF_BYTES, &mut bytes).map_err(FileReadError::Io)?;
    if ImageFormat::sniff(&bytes).is_some() {
        read_more(&mut file, MAX_ATTACHMENT_BYTES + 1, &mut bytes).map_err(FileReadError::Io)?;
        return Ok(Attachment::image(name.as_deref(), bytes, source).map(Outgoing::Image));
    }
    Ok(FileAttachment::new(name.as_deref(), file, len, source).map(Outgoing::File))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cayenchat_app::{Selection, attachments::UploadFailure};
    use cayenchat_media::resize::Options;

    use super::FileHostUpload;
    use cayenchat_model::attachment::AttachmentSource;
    use cayenchat_storage::{
        CredentialBackendKind, CredentialStore, Secret, SecretKey, credentials::MemoryBackend,
    };
    use cayenchat_upload::{ExternalUploader, ImageMetadata, UploadError, testing::FakeUploader};
    use gpui::{
        ClipboardItem, Entity, Focusable, Image, ImageFormat, TestAppContext, VisualTestContext,
    };

    use crate::{ChatWindow, input::TextInput, secrets};

    /// The chunks a PNG needs (IHDR of one grey pixel and IEND, CRCs zero),
    /// enough to be walked for metadata.
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\
        \0\0\0\x0dIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0\0\0\0\0\
        \0\0\0\0IEND\0\0\0\0";
    const URL: &str = "https://img.example/abc.png";

    /// An image ready to send, as a confirmation holds it.
    fn prepared_png() -> cayenchat_upload::Prepared {
        cayenchat_upload::prepare(
            &cayenchat_upload::testing::FAKE_PROVIDER,
            png_attachment(1, 1),
            ImageMetadata::Keep,
        )
        .unwrap()
    }

    fn jpeg_with_exif() -> Vec<u8> {
        use image::{ImageFormat as RasterFormat, RgbImage};

        let mut cursor = std::io::Cursor::new(Vec::new());
        RgbImage::new(2, 2)
            .write_to(&mut cursor, RasterFormat::Jpeg)
            .unwrap();
        let jpeg = cursor.into_inner();
        let payload = b"Exif\0\0private GPS coordinates";
        let mut marked = jpeg[..2].to_vec();
        marked.extend_from_slice(&[0xff, 0xe1]);
        marked.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        marked.extend_from_slice(payload);
        marked.extend_from_slice(&jpeg[2..]);
        marked
    }

    /// The confirmation's metadata switch decides what is measured and sent.
    #[gpui::test]
    fn the_filehost_metadata_switch_decides_what_is_sent(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, _, _, cx) = open_chat(cx, None, None);
        manual_filehost(&chat, fake.clone(), cx);
        chat.update(cx, |chat, _| {
            let session = chat.sessions.get(&cayenchat_model::NetworkId(1)).unwrap();
            let profile = chat.saved.profile_mut(&session.profile_id.clone()).unwrap();
            profile.filehost.prefer_for_images = true;
        });
        let original = jpeg_with_exif();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("photo.jpg");
        std::fs::write(&path, &original).unwrap();
        for (number, keep) in [false, true].into_iter().enumerate() {
            chat.update_in(cx, |chat, window, cx| {
                chat.drop_paths(std::slice::from_ref(&path), None, window, cx)
            });
            cx.run_until_parked();
            if keep {
                chat.update(cx, |chat, cx| chat.toggle_filehost_metadata(cx));
                cx.run_until_parked();
            }
            let described = chat.read_with(cx, |chat, _| {
                chat.upload_dialog.as_ref().unwrap().made.unwrap().1
            });
            accept(cx);
            let sent = &fake.uploaded_bytes()[number];
            assert_eq!(sent.len(), described);
            assert_eq!(sent[..] == original, keep);
            assert_eq!(sent.windows(11).any(|part| part == b"private GPS"), keep);
        }
        assert_eq!(fake.uploaded_names(), ["photo.jpg", "photo.jpg"]);
    }

    fn open_chat<'a>(
        cx: &'a mut TestAppContext,
        uploader: Option<Arc<FakeUploader>>,
        provider: Option<&str>,
    ) -> (
        Entity<ChatWindow>,
        Entity<TextInput>,
        CredentialStore,
        &'a mut VisualTestContext,
    ) {
        open_chat_with_channels(cx, uploader, provider, "#a")
    }

    fn open_chat_with_channels<'a>(
        cx: &'a mut TestAppContext,
        uploader: Option<Arc<FakeUploader>>,
        provider: Option<&str>,
        channels: &str,
    ) -> (
        Entity<ChatWindow>,
        Entity<TextInput>,
        CredentialStore,
        &'a mut VisualTestContext,
    ) {
        open_chat_with(cx, uploader, provider, channels, |_| {})
    }

    /// [`open_chat_with_channels`] with `edit` applied to the settings.
    fn open_chat_with<'a>(
        cx: &'a mut TestAppContext,
        uploader: Option<Arc<FakeUploader>>,
        provider: Option<&str>,
        channels: &str,
        edit: impl FnOnce(&mut crate::Settings),
    ) -> (
        Entity<ChatWindow>,
        Entity<TextInput>,
        CredentialStore,
        &'a mut VisualTestContext,
    ) {
        let store = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        let global = store.clone();
        cx.update(|cx| {
            crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
            cx.set_global(secrets::Credentials(global));
            cx.set_global(crate::theme::Theme::new(
                cayenchat_storage::ThemeMode::Light,
                gpui::WindowAppearance::Light,
                &cayenchat_storage::Appearance::default(),
            ))
        });
        let mut settings = crate::settings_with_channels(channels);
        settings.language = cayenchat_storage::Language::English;
        settings.image_upload.provider = provider.map(str::to_owned);
        // The test images are not whole pictures, so they are not resized.
        settings.image_upload.max_long_edge = None;
        edit(&mut settings);
        let (chat, cx) =
            cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
        let input = chat.update(cx, |chat, cx| {
            if let Some(uploader) = uploader {
                chat.uploader_override = Some(uploader);
            }
            let channel = chat.state.read(cx).conversations()[0].id;
            chat.state
                .as_mut(cx)
                .dispatch(cayenchat_app::Command::SelectChannel(channel));
            chat.draft_for(Selection::Channel(channel), cx)
        });
        cx.update(|window, cx| {
            window.focus(&input.focus_handle(cx), cx);
            window.refresh();
        });
        cx.run_until_parked();
        (chat, input, store, cx)
    }

    fn image_clipboard() -> ClipboardItem {
        ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, PNG.to_vec()))
    }

    fn draft(input: &Entity<TextInput>, cx: &mut VisualTestContext) -> String {
        input.read_with(cx, |input, _| input.text().to_owned())
    }

    /// The title and text of the upload confirmation, when it is open.
    fn asked(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> Option<[String; 2]> {
        chat.read_with(cx, |chat, cx| chat.upload_dialog_question(cx))
    }

    /// Why the confirmation can send nothing.
    fn refusal(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> String {
        chat.read_with(cx, |chat, _| chat.upload_dialog_error())
            .expect("the confirmation says why")
    }

    /// Clicks a button of the upload confirmation.
    fn press(button: &'static str, cx: &mut VisualTestContext) {
        let bounds = cx.debug_bounds(button).expect(button);
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        cx.run_until_parked();
    }

    fn accept(cx: &mut VisualTestContext) {
        press("upload-dialog-confirm", cx);
    }

    fn dismiss(cx: &mut VisualTestContext) {
        press("upload-dialog-cancel", cx);
    }

    #[gpui::test]
    fn text_paste_stays_a_normal_paste(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (_, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.write_to_clipboard(ClipboardItem::new_string("hello\nthere".into()));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        assert_eq!(draft(&input, cx), "hello there");
        assert!(!cx.has_pending_prompt());
        assert_eq!(fake.calls(), 0);
    }

    fn files_clipboard(paths: &[std::path::PathBuf]) -> ClipboardItem {
        ClipboardItem {
            entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                paths.iter().cloned().collect(),
                None,
            ))],
        }
    }

    #[gpui::test]
    fn image_wins_over_the_text_that_comes_with_it(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        let mut item = image_clipboard();
        item.entries.push(gpui::ClipboardEntry::String(
            "C:\\shot.png".to_owned().into(),
        ));
        cx.write_to_clipboard(item);
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        assert!(asked(&chat, cx).is_some(), "the image is offered");
        assert_eq!(draft(&input, cx), "", "the path is not inserted");
        accept(cx);
        assert_eq!(draft(&input, cx), URL.to_owned());
    }

    #[gpui::test]
    fn a_single_image_file_in_the_file_list_is_attached(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("copied.png");
        std::fs::write(&image, PNG).unwrap();
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.write_to_clipboard(files_clipboard(std::slice::from_ref(&image)));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let [_, detail] = asked(&chat, cx).expect("the file is offered");
        assert!(detail.contains("copied.png"), "{detail}");
        assert_eq!(fake.calls(), 0);
        assert_eq!(draft(&input, cx), "");
    }

    #[gpui::test]
    fn an_unreadable_image_file_shows_the_error_not_its_path(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("gone.png");
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (_, input, _, cx) = open_chat(cx, Some(fake), None);
        cx.write_to_clipboard(files_clipboard(std::slice::from_ref(&missing)));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        assert!(cx.pending_prompt().is_some(), "the failure is shown");
        assert_eq!(draft(&input, cx), "");
    }

    #[gpui::test]
    fn a_non_image_file_pastes_as_text(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (_, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.write_to_clipboard(files_clipboard(&["notes.txt".into()]));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert_eq!(draft(&input, cx), "notes.txt");
        assert_eq!(fake.calls(), 0);
    }

    #[gpui::test]
    fn several_files_paste_as_text(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (_, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.write_to_clipboard(files_clipboard(&["a.png".into(), "b.png".into()]));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert!(draft(&input, cx).contains("a.png"));
        assert_eq!(fake.calls(), 0);
    }

    #[gpui::test]
    fn a_file_list_with_multiline_text_keeps_the_paste_confirmation(cx: &mut TestAppContext) {
        let (chat, draft_input, _, cx) = open_chat(cx, None, None);
        cx.set_global(crate::input::ConfirmMultilinePaste(true));
        let mut item = files_clipboard(&["notes.txt".into()]);
        item.entries.push(gpui::ClipboardEntry::String(
            "first\nsecond".to_owned().into(),
        ));
        chat.update_in(cx, |chat, window, cx| chat.paste_image(&item, window, cx));
        cx.run_until_parked();
        assert!(chat.read_with(cx, |chat, _| chat.paste_prompt.is_some()));
        assert_eq!(draft(&draft_input, cx), "");
    }

    #[test]
    fn a_network_path_is_not_an_image_file() {
        for unc in [
            r"\\host\share\a.png",
            "//host/share/a.png",
            r"/\host\share\a.png",
            r"\/host/share/a.png",
        ] {
            let item = files_clipboard(&[std::path::PathBuf::from(unc)]);
            assert!(
                crate::paste_hooks::clipboard_image_file(&item).is_none(),
                "{unc}"
            );
        }
        let local = files_clipboard(&[std::path::PathBuf::from("/home/u/a.png")]);
        assert!(crate::paste_hooks::clipboard_image_file(&local).is_some());
    }

    #[gpui::test]
    fn confirmed_image_paste_inserts_link_without_sending(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.simulate_input("look:");
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let [title, detail] = asked(&chat, cx).expect("confirmation first");
        assert!(title.contains("Fake Host"), "{title}");
        assert!(detail.contains("Fake Host"));
        assert_eq!(fake.calls(), 0, "nothing leaves before confirmation");
        accept(cx);
        assert!(asked(&chat, cx).is_none());
        assert_eq!(fake.calls(), 1);
        assert_eq!(draft(&input, cx), format!("look: {URL}"));
        // The draft is only edited; it is not sent or cleared.
        let messages = chat.read_with(cx, |chat, cx| {
            chat.state.read(cx).conversations()[0].messages.len()
        });
        assert_eq!(messages, 0);
        assert!(!cx.has_pending_prompt());
    }

    #[gpui::test]
    fn a_preferred_unannounced_filehost_uses_the_existing_image_provider(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, _, _, cx) = open_chat(cx, Some(fake), None);
        chat.update(cx, |chat, _| {
            let session = chat.sessions.values().next().unwrap();
            let profile = chat.saved.profile_mut(&session.profile_id).unwrap();
            profile.filehost.prefer_for_images = true;
        });
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let [title, _] = asked(&chat, cx).expect("existing provider confirmation");
        assert!(title.contains("Fake Host"), "{title}");
        dismiss(cx);
    }

    #[gpui::test]
    fn an_announced_preferred_filehost_names_the_endpoint_before_approval(cx: &mut TestAppContext) {
        let (chat, _, _, cx) = open_chat(cx, None, None);
        chat.update(cx, |chat, _| {
            announce(chat);
            chat.saved.servers[0].filehost.prefer_for_images = true;
        });
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let [title, _] = asked(&chat, cx).expect("FILEHOST confirmation");
        assert!(title.contains("FILEHOST"), "{title}");
        let (endpoint, needs_approval) = chat.read_with(cx, |chat, _| {
            let filehost = chat
                .upload_dialog
                .as_ref()
                .unwrap()
                .filehost
                .as_ref()
                .unwrap();
            (filehost.plan.endpoint.clone(), filehost.needs_approval)
        });
        assert_eq!(endpoint, "https://files.example/upload");
        assert!(needs_approval);
        let stripping = chat.read_with(cx, |chat, _| {
            chat.upload_dialog.as_ref().unwrap().strip_metadata
        });
        assert!(stripping, "metadata removal defaults on");
        chat.update(cx, |chat, cx| chat.toggle_filehost_metadata(cx));
        assert!(!chat.read_with(cx, |chat, _| {
            chat.upload_dialog.as_ref().unwrap().strip_metadata
        }));
        let options = chat.read_with(cx, |chat, _| chat.upload_dialog.as_ref().unwrap().options);
        chat.update(cx, |chat, cx| {
            chat.upload_converted(
                options,
                true,
                super::Preview {
                    original: None,
                    made: Some((None, 1)),
                    ready: Ok(prepared_png()),
                },
                cx,
            )
        });
        assert!(
            chat.read_with(cx, |chat, _| {
                chat.upload_dialog.as_ref().unwrap().ready.is_none()
            }),
            "a result for the earlier metadata choice must be discarded"
        );
        dismiss(cx);
    }

    #[gpui::test]
    fn withdrawing_filehost_during_confirmation_reoffers_for_the_current_host(
        cx: &mut TestAppContext,
    ) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, _, _, cx) = open_chat(cx, Some(fake.clone()), None);
        chat.update(cx, |chat, _| {
            announce(chat);
            chat.saved.servers[0].filehost.prefer_for_images = true;
        });
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let [title, _] = asked(&chat, cx).expect("FILEHOST confirmation");
        assert!(title.contains("FILEHOST"), "{title}");
        let options = chat.read_with(cx, |chat, _| chat.upload_dialog.as_ref().unwrap().options);
        chat.update(cx, |chat, cx| {
            chat.upload_converted(
                options,
                true,
                super::Preview {
                    original: None,
                    made: Some((None, 1)),
                    ready: Ok(prepared_png()),
                },
                cx,
            )
        });

        chat.update(cx, |chat, _| {
            chat.sessions.values_mut().next().unwrap().filehost = None;
        });
        accept(cx);
        let [title, _] = asked(&chat, cx).expect("confirmation for current provider");
        assert!(title.contains("Fake Host"), "{title}");
        assert_eq!(fake.calls(), 0, "re-offering does not upload");
        dismiss(cx);
    }

    /// Has the first server's connection, to the host its settings name,
    /// announce a FILEHOST.
    fn announce(chat: &mut ChatWindow) {
        let session = chat
            .sessions
            .get_mut(&cayenchat_model::NetworkId(1))
            .unwrap();
        let host = chat
            .saved
            .profile(&session.profile_id)
            .unwrap()
            .host
            .clone();
        session.active_config = Some(cayenchat_irc_core::ConnectionConfig::tls(
            host,
            "me".into(),
            Vec::new(),
        ));
        session.filehost = Some("https://files.example/upload".into());
    }

    /// Pastes an image and makes its confirmation ready to send.
    fn confirm_paste(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) {
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let options = chat.read_with(cx, |chat, _| chat.upload_dialog.as_ref().unwrap().options);
        chat.update(cx, |chat, cx| {
            chat.upload_converted(
                options,
                true,
                super::Preview {
                    original: None,
                    made: Some((None, 1)),
                    ready: Ok(prepared_png()),
                },
                cx,
            )
        });
    }

    /// An approval holds on the IRC host it was given on: after the host is
    /// changed, the same announced destination is asked again, and no
    /// password goes out before it is.
    #[gpui::test]
    fn an_announced_filehost_is_approved_per_irc_host(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, _, store, cx) = open_chat_with(cx, None, None, "#a", |settings| {
            let server = &mut settings.servers[0];
            server.sasl_enabled = true;
            server.sasl_mechanism = cayenchat_storage::SaslMechanism::Plain;
            server.sasl_username = "acct".into();
            server.filehost.prefer_for_images = true;
        });
        let saved = chat.read_with(cx, |chat, _| chat.saved.clone());
        let _file = crate::settings_file::TestFile::with(&saved);
        store
            .set(
                &saved.servers[0].sasl_password_key(),
                &Secret::new("password"),
            )
            .unwrap();
        chat.update(cx, |chat, _| {
            chat.filehost_override = Some(fake.clone());
            announce(chat);
        });
        let file_approval = || {
            let file = crate::settings_file::load().unwrap().unwrap();
            file.servers[0].filehost.approval.clone()
        };

        // Declined: nothing is sent or approved.
        confirm_paste(&chat, cx);
        assert!(dialog_filehost(&chat, cx).needs_approval);
        dismiss(cx);
        assert_eq!((fake.calls(), file_approval()), (0, None));

        // Another client moves the server before this window hears of it.
        let mut moved = saved.clone();
        moved.servers[0].host = "irc.moved.example".into();
        crate::settings_file::save(&moved).unwrap();
        confirm_paste(&chat, cx);
        accept(cx);
        cx.run_until_parked();
        assert_eq!((fake.calls(), file_approval()), (0, None));
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Approved on the host, and not asked again for a reconnect to it.
        crate::settings_file::save(&saved).unwrap();
        confirm_paste(&chat, cx);
        accept(cx);
        cx.run_until_parked();
        assert_eq!(fake.calls(), 1);
        assert_eq!(file_approval().unwrap().irc_host, saved.servers[0].host);
        chat.update(cx, |chat, _| {
            chat.sessions
                .get_mut(&cayenchat_model::NetworkId(1))
                .unwrap()
                .lifecycle
                .connecting();
            announce(chat);
        });
        confirm_paste(&chat, cx);
        assert!(!dialog_filehost(&chat, cx).needs_approval);

        // While that confirmation is open, another client moves the server
        // and back: the approval it relied on is gone, so nothing is sent
        // until it is given again.
        let mut moved = saved.clone();
        moved.servers[0].host = "irc.moved.example".into();
        crate::settings_file::save(&moved).unwrap();
        crate::settings_file::save(&saved).unwrap();
        accept(cx);
        cx.run_until_parked();
        assert_eq!((fake.calls(), file_approval()), (1, None));
        assert!(dialog_filehost(&chat, cx).needs_approval);
        dismiss(cx);
        assert_eq!((fake.calls(), file_approval()), (1, None));
        confirm_paste(&chat, cx);
        accept(cx);
        cx.run_until_parked();
        assert_eq!(fake.calls(), 2);
        assert!(file_approval().is_some());

        // The host is changed: the old host's announcement is not used, and
        // the new host's same announcement is asked again.
        chat.update(cx, |chat, _| {
            chat.saved.servers[0].host = "irc.other.example".into();
            let network = cayenchat_model::NetworkId(1);
            assert!(chat.filehost_upload(network, false).is_none());
            announce(chat);
            let (_, offer) = chat.filehost_upload(network, false).unwrap();
            assert!(!chat.saved.servers[0].filehost_approved(&offer.plan));
        });
    }

    /// Pastes an image for the first server, set to a manual FILEHOST with
    /// `auth`, and makes the confirmation ready to send.
    fn confirm_manual_filehost(
        chat: &Entity<ChatWindow>,
        auth: cayenchat_storage::FileHostAuth,
        cx: &mut VisualTestContext,
    ) {
        chat.update(cx, |chat, _| {
            let session = chat.sessions.get(&cayenchat_model::NetworkId(1)).unwrap();
            let profile = chat.saved.profile_mut(&session.profile_id.clone()).unwrap();
            profile.filehost.mode = cayenchat_storage::FileHostMode::Manual;
            profile.filehost.url = "https://files.example/upload".into();
            profile.filehost.auth = auth;
            profile.filehost.prefer_for_images = true;
        });
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let [title, _] = asked(chat, cx).expect("FILEHOST confirmation");
        assert!(title.contains("FILEHOST"), "{title}");
        let options = chat.read_with(cx, |chat, _| chat.upload_dialog.as_ref().unwrap().options);
        chat.update(cx, |chat, cx| {
            chat.upload_converted(
                options,
                true,
                super::Preview {
                    original: None,
                    made: Some((None, 1)),
                    ready: Ok(prepared_png()),
                },
                cx,
            )
        });
    }

    fn dialog_filehost(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> FileHostUpload {
        chat.read_with(cx, |chat, _| {
            chat.upload_dialog
                .as_ref()
                .unwrap()
                .filehost
                .clone()
                .unwrap()
        })
    }

    /// The approval is the only thing taken over: what another client saved
    /// stays in the file and is not taken for applied here.
    #[gpui::test]
    fn an_approval_does_not_mark_another_clients_change_as_applied(cx: &mut TestAppContext) {
        let (chat, _, _, cx) = open_chat(cx, None, None);
        confirm_manual_filehost(&chat, cayenchat_storage::FileHostAuth::None, cx);
        let plan = dialog_filehost(&chat, cx).plan;
        let mut theirs = chat.read_with(cx, |chat, _| chat.saved.clone());
        theirs.notifications.mentions = !theirs.notifications.mentions;
        let _file = crate::settings_file::TestFile::with(&theirs);

        accept(cx);
        cx.run_until_parked();
        let file = crate::settings_file::load().unwrap().unwrap();
        assert_eq!(file.notifications, theirs.notifications);
        assert!(file.servers[0].filehost_approved(&plan));
        chat.read_with(cx, |chat, _| {
            assert_ne!(chat.saved.notifications, theirs.notifications);
            assert!(chat.saved.servers[0].filehost_approved(&plan));
        });
    }

    #[gpui::test]
    fn a_connection_ending_by_itself_reoffers_a_manual_filehost(cx: &mut TestAppContext) {
        let (chat, _, _, cx) = open_chat(cx, None, None);
        // A connection to a local listener that never answers.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut config =
            cayenchat_irc_core::ConnectionConfig::tls("127.0.0.1".into(), "me".into(), Vec::new());
        config.port = listener.local_addr().unwrap().port();
        config.use_tls = false;
        let connection = cayenchat_irc_core::Connection::connect(config).unwrap();
        chat.update(cx, |chat, _| {
            chat.sessions
                .get_mut(&cayenchat_model::NetworkId(1))
                .unwrap()
                .irc = Some(connection);
        });
        confirm_manual_filehost(&chat, cayenchat_storage::FileHostAuth::None, cx);
        assert!(dialog_filehost(&chat, cx).connected);

        // What the disconnect handling does when the server closes: the
        // connection goes, the generation stays.
        chat.update(cx, |chat, _| {
            let session = chat.sessions.get_mut(&cayenchat_model::NetworkId(1));
            let _ = session.unwrap().irc.take().unwrap().disconnect();
        });
        accept(cx);
        let [title, _] = asked(&chat, cx).expect("confirmation asked again");
        assert!(title.contains("FILEHOST"), "{title}");
        assert!(
            !dialog_filehost(&chat, cx).connected,
            "the new confirmation is for the state there is now"
        );
        dismiss(cx);
    }

    #[gpui::test]
    fn a_credential_removed_during_confirmation_is_not_sent(cx: &mut TestAppContext) {
        let (chat, _, store, cx) = open_chat(cx, None, None);
        let key = chat.read_with(cx, |chat, _| {
            let session = &chat.sessions[&cayenchat_model::NetworkId(1)];
            chat.saved
                .profile(&session.profile_id)
                .unwrap()
                .filehost_bearer_key()
        });
        store.set(&key, &Secret::new("token")).unwrap();
        confirm_manual_filehost(&chat, cayenchat_storage::FileHostAuth::Bearer, cx);

        store.delete(&key).unwrap();
        accept(cx);
        assert!(asked(&chat, cx).is_none());
        let (_, detail) = cx
            .pending_prompt()
            .expect("the missing credential is shown");
        assert!(detail.contains("FILEHOST credential"), "{detail}");
        let idle = chat.read_with(cx, |chat, _| {
            matches!(
                chat.attachments.phase(),
                cayenchat_app::attachments::Phase::Idle
            )
        });
        assert!(idle, "nothing is sent and the flow is free again");
    }

    #[gpui::test]
    fn another_connection_changing_keeps_the_confirmation(cx: &mut TestAppContext) {
        let (chat, _, _, cx) = open_chat_with(cx, None, None, "#a", |settings| {
            settings.add_server(cayenchat_storage::PRESETS[1].host);
        });
        confirm_manual_filehost(&chat, cayenchat_storage::FileHostAuth::None, cx);
        let filehost = dialog_filehost(&chat, cx);
        assert_eq!(filehost.network, cayenchat_model::NetworkId(1));
        chat.update(cx, |chat, _| {
            let other = chat
                .sessions
                .get_mut(&cayenchat_model::NetworkId(2))
                .unwrap();
            other.lifecycle.connecting();
            other.filehost = Some("https://other.example/upload".into());
        });
        assert!(chat.read_with(cx, |chat, _| chat.filehost_upload_is_current(&filehost)));
        chat.update(cx, |chat, _| {
            chat.sessions
                .get_mut(&cayenchat_model::NetworkId(1))
                .unwrap()
                .lifecycle
                .connecting();
        });
        assert!(!chat.read_with(cx, |chat, _| chat.filehost_upload_is_current(&filehost)));
        dismiss(cx);
    }

    /// Sets the first server to a manual FILEHOST without credentials, its
    /// images still going to the image host, and puts `fake` in for it.
    fn manual_filehost(
        chat: &Entity<ChatWindow>,
        fake: Arc<FakeUploader>,
        cx: &mut VisualTestContext,
    ) {
        chat.update(cx, |chat, _| {
            let session = chat.sessions.get(&cayenchat_model::NetworkId(1)).unwrap();
            let profile = chat.saved.profile_mut(&session.profile_id.clone()).unwrap();
            profile.filehost.mode = cayenchat_storage::FileHostMode::Manual;
            profile.filehost.url = "https://files.example/upload".into();
            chat.filehost_override = Some(fake);
        });
    }

    /// A file that is not an image, named with characters a file system
    /// allows.
    fn write_file(directory: &tempfile::TempDir) -> (std::path::PathBuf, String, Vec<u8>) {
        let name = if cfg!(windows) {
            "議事録 'v2'.tar.gz"
        } else {
            "議事録\t\"v2\".tar.gz"
        };
        let content: Vec<u8> = (0..70_000u32).map(|n| (n % 251) as u8).collect();
        let path = directory.path().join(name);
        std::fs::write(&path, &content).unwrap();
        (path, name.to_owned(), content)
    }

    #[gpui::test]
    fn a_file_goes_to_filehost_as_it_is_and_its_link_to_the_draft_it_came_from(
        cx: &mut TestAppContext,
    ) {
        use sha2::{Digest, Sha256};

        let images = Arc::new(FakeUploader::succeeding(URL));
        let (chat, input, _, cx) = open_chat_with_channels(cx, Some(images.clone()), None, "#a,#b");
        let files = Arc::new(FakeUploader::succeeding("https://files.example/f/1"));
        manual_filehost(&chat, files.clone(), cx);
        let directory = tempfile::tempdir().unwrap();
        let (path, name, content) = write_file(&directory);
        cx.simulate_input("notes:");
        chat.update_in(cx, |chat, window, cx| {
            chat.drop_paths(&[path], None, window, cx)
        });
        cx.run_until_parked();

        let [title, detail] = asked(&chat, cx).expect("FILEHOST confirmation");
        assert!(
            title.contains("file") && title.contains("FILEHOST"),
            "{title}"
        );
        let shown_name = crate::display::shown_line(&name, Some(80));
        assert!(detail.contains(&shown_name), "{detail}");
        assert!(detail.contains("68.4 KB"), "{detail}");
        assert!(detail.contains("#a"), "the draft it goes to: {detail}");
        assert!(detail.contains("Anyone who knows the link"), "{detail}");
        let (filehost, ready) = chat.read_with(cx, |chat, _| {
            let dialog = chat.upload_dialog.as_ref().unwrap();
            (
                dialog.filehost.clone().unwrap(),
                matches!(dialog.ready, Some(Ok(_))),
            )
        });
        assert!(
            !filehost.image,
            "files go to FILEHOST without the image preference"
        );
        assert!(ready, "a file is sent as it is, with nothing to convert");

        // Confirm, then switch to the other channel before the upload ends.
        let (a, b) = chat.read_with(cx, |chat, cx| {
            let conversations = chat.state.read(cx).conversations();
            (conversations[0].id, conversations[1].id)
        });
        chat.update_in(cx, |chat, window, cx| {
            chat.confirm_upload_dialog(window, cx);
            chat.state
                .as_mut(cx)
                .dispatch(cayenchat_app::Command::SelectChannel(b));
        });
        cx.run_until_parked();

        let uploaded = files.uploaded_files();
        let [(sent_name, sent)] = &uploaded[..] else {
            panic!("{uploaded:?}")
        };
        assert_eq!(sent_name, &name, "the original name");
        assert_eq!(Sha256::digest(sent), Sha256::digest(&content));
        assert_eq!(images.calls(), 0, "never the image host");
        assert_eq!(
            draft(&input, cx),
            "notes: https://files.example/f/1",
            "the draft of #a, not sent"
        );
        let (other, messages) = chat.read_with(cx, |chat, cx| {
            let other = chat
                .draft_for(Selection::Channel(b), cx)
                .read(cx)
                .text()
                .to_owned();
            let messages = chat.state.read(cx).conversation(a).unwrap().messages.len();
            (other, messages)
        });
        assert_eq!(other, "", "the draft selected meanwhile stays empty");
        assert_eq!(messages, 0);
    }

    #[gpui::test]
    fn a_pasted_file_goes_to_filehost(cx: &mut TestAppContext) {
        let (chat, input, _, cx) = open_chat(cx, None, None);
        let files = Arc::new(FakeUploader::succeeding("https://files.example/f/1"));
        manual_filehost(&chat, files.clone(), cx);
        let directory = tempfile::tempdir().unwrap();
        let (path, name, _) = write_file(&directory);
        cx.write_to_clipboard(files_clipboard(&[path]));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        assert!(asked(&chat, cx).is_some(), "the file is offered");
        assert_eq!(draft(&input, cx), "", "its path is not pasted");
        accept(cx);
        assert_eq!(files.uploaded_files()[0].0, name);
        assert_eq!(draft(&input, cx), "https://files.example/f/1");
    }

    #[gpui::test]
    fn a_file_without_filehost_is_refused(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        let directory = tempfile::tempdir().unwrap();
        let (path, _, _) = write_file(&directory);
        chat.update_in(cx, |chat, window, cx| {
            chat.drop_paths(&[path], None, window, cx)
        });
        cx.run_until_parked();
        assert!(asked(&chat, cx).is_none());
        let (_, detail) = cx.pending_prompt().expect("the refusal is shown");
        assert!(detail.contains("FILEHOST"), "{detail}");
        assert_eq!(fake.calls(), 0);
        assert_eq!(draft(&input, cx), "");
    }

    #[gpui::test]
    fn a_failed_file_upload_says_why_and_keeps_the_draft(cx: &mut TestAppContext) {
        let (chat, input, _, cx) = open_chat(cx, None, None);
        let files = Arc::new(FakeUploader::failing(UploadError::Rejected(
            cayenchat_upload::REJECTED_TOO_LARGE.into(),
        )));
        manual_filehost(&chat, files.clone(), cx);
        let directory = tempfile::tempdir().unwrap();
        let (path, _, _) = write_file(&directory);
        cx.simulate_input("keep me");
        chat.update_in(cx, |chat, window, cx| {
            chat.drop_paths(&[path], None, window, cx)
        });
        cx.run_until_parked();
        accept(cx);
        let (_, detail) = cx.pending_prompt().expect("the failure is shown");
        assert!(
            detail.contains("does not accept files this large"),
            "{detail}"
        );
        assert_eq!(draft(&input, cx), "keep me");
    }

    #[gpui::test]
    fn a_cancelled_file_upload_tells_the_sender_and_leaves_the_draft(cx: &mut TestAppContext) {
        let (chat, input, _, cx) = open_chat(cx, None, None);
        let files = Arc::new(FakeUploader::succeeding("https://files.example/f/1"));
        let directory = tempfile::tempdir().unwrap();
        let (path, _, _) = write_file(&directory);
        let file = match super::file_outgoing(&[path], AttachmentSource::Drop) {
            Ok(Ok(file @ cayenchat_model::attachment::Outgoing::File(_))) => file,
            other => panic!("{other:?}"),
        };
        chat.update_in(cx, |chat, window, cx| {
            let target = chat.state.read(cx).selection();
            let readiness = cayenchat_app::attachments::UploaderReadiness::Ready {
                provider: "FILEHOST".into(),
            };
            chat.attachments.offer(file.clone(), target, readiness);
            let cayenchat_model::attachment::Outgoing::File(file) = file else {
                unreachable!("a file was offered")
            };
            chat.start_upload(files.clone(), super::Ready::File(file), window, cx);
            chat.cancel_upload(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(files.cancelled_calls(), 1, "the sender is told to stop");
        assert!(files.uploaded_files().is_empty());
        assert_eq!(draft(&input, cx), "");
        let (_, detail) = cx.pending_prompt().expect("the cancellation is shown");
        assert!(detail.contains("cancelled"), "{detail}");
    }

    #[test]
    fn files_are_told_from_images_by_content_without_reading_them_whole() {
        let directory = tempfile::tempdir().unwrap();
        let named_like_an_image = directory.path().join("not-really.png");
        std::fs::write(&named_like_an_image, b"plain text").unwrap();
        assert!(matches!(
            super::file_outgoing(&[named_like_an_image], AttachmentSource::Drop),
            Ok(Ok(cayenchat_model::attachment::Outgoing::File(_)))
        ));
        let image = directory.path().join("shot.bin");
        std::fs::write(&image, PNG).unwrap();
        assert!(matches!(
            super::file_outgoing(&[image], AttachmentSource::Drop),
            Ok(Ok(cayenchat_model::attachment::Outgoing::Image(_)))
        ));
        // An image over the in-memory limit is refused, never sent as a file
        // that would skip the metadata removal.
        let big = directory.path().join("big.png");
        let mut bytes = PNG.to_vec();
        bytes.resize(cayenchat_model::attachment::MAX_ATTACHMENT_BYTES + 1, 0);
        std::fs::write(&big, bytes).unwrap();
        assert!(matches!(
            super::file_outgoing(&[big], AttachmentSource::Drop),
            Ok(Err(
                cayenchat_model::attachment::AttachmentError::TooLarge { .. }
            ))
        ));
    }

    #[test]
    fn file_classification_and_upload_use_the_same_private_snapshot() {
        use std::io::Read;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("document.bin");
        let original = b"not an image".to_vec();
        std::fs::write(&path, &original).unwrap();
        let outgoing =
            super::file_outgoing(std::slice::from_ref(&path), AttachmentSource::Drop).unwrap();
        let Ok(cayenchat_model::attachment::Outgoing::File(file)) = outgoing else {
            panic!("non-image file should use FILEHOST");
        };
        std::fs::write(&path, PNG).unwrap();
        let mut sent = Vec::new();
        file.reader().unwrap().read_to_end(&mut sent).unwrap();
        assert_eq!(sent, original);
        assert_eq!(sent.len() as u64, file.len);
    }

    #[test]
    fn a_short_file_cannot_become_a_sendable_snapshot() {
        let mut source = std::io::Cursor::new(b"short".as_slice());
        let error = super::snapshot_file(&mut source, 10).unwrap_err();
        assert_eq!(error, "unexpected end of file");
    }

    #[gpui::test]
    fn a_chosen_file_keeps_the_conversation_that_opened_the_chooser(cx: &mut TestAppContext) {
        let (chat, _, _, cx) = open_chat_with_channels(cx, None, None, "#a,#b");
        let files = Arc::new(FakeUploader::succeeding("https://files.example/f/1"));
        manual_filehost(&chat, files, cx);
        let directory = tempfile::tempdir().unwrap();
        let (path, _, _) = write_file(&directory);
        let target = chat.read_with(cx, |chat, cx| chat.state.read(cx).selection());
        chat.update_in(cx, |chat, window, cx| {
            chat.state
                .as_mut(cx)
                .dispatch(cayenchat_app::Command::SelectChannelAt(1));
            chat.upload_paths_chosen(Some(vec![path]), target, window, cx);
        });
        cx.run_until_parked();
        let [_, detail] = asked(&chat, cx).expect("FILEHOST confirmation");
        assert!(
            detail.contains("#a"),
            "the chooser's original channel: {detail}"
        );
        assert!(
            !detail.contains("#b"),
            "the newly selected channel: {detail}"
        );
    }

    #[gpui::test]
    fn a_chosen_file_keeps_its_channel_when_the_server_is_selected_meanwhile(
        cx: &mut TestAppContext,
    ) {
        let (chat, input, _, cx) = open_chat_with_channels(cx, None, None, "#a");
        let files = Arc::new(FakeUploader::succeeding("https://files.example/f/1"));
        manual_filehost(&chat, files, cx);
        let directory = tempfile::tempdir().unwrap();
        let (path, _, _) = write_file(&directory);
        let target = chat.read_with(cx, |chat, cx| chat.state.read(cx).selection());
        chat.update_in(cx, |chat, window, cx| {
            chat.state
                .as_mut(cx)
                .dispatch(cayenchat_app::Command::SelectServerAt(0));
            chat.upload_paths_chosen(Some(vec![path]), target, window, cx);
        });
        cx.run_until_parked();
        let [_, detail] = asked(&chat, cx).expect("FILEHOST confirmation");
        assert!(detail.contains("#a"), "the chooser's channel: {detail}");
        accept(cx);
        assert_eq!(draft(&input, cx), "https://files.example/f/1");
        let server_inputs = chat.read_with(cx, |chat, cx| {
            chat.draft_input
                .read(cx)
                .inputs()
                .into_iter()
                .filter(|(key, _)| matches!(key, Selection::Server(_)))
                .map(|(_, input)| input)
                .collect::<Vec<_>>()
        });
        for server_input in server_inputs {
            assert_eq!(draft(&server_input, cx), "", "the server draft stays empty");
        }
    }

    #[gpui::test]
    fn cancelled_confirmation_uploads_nothing(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (_, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.simulate_input("keep me");
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        dismiss(cx);
        assert_eq!(fake.calls(), 0);
        assert_eq!(draft(&input, cx), "keep me");
    }

    #[gpui::test]
    fn failed_upload_preserves_the_draft(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::failing(UploadError::Network(
            "offline".into(),
        )));
        let (chat, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.simulate_input("draft");
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        accept(cx);
        assert_eq!(fake.calls(), 1);
        assert_eq!(draft(&input, cx), "draft");
        let (title, detail) = cx.pending_prompt().expect("failure dialog");
        assert!(title.contains("failed"), "{title}");
        assert!(detail.contains("offline"), "{detail}");
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
        assert!(cx.pending_prompt().is_none());
        assert_eq!(draft(&input, cx), "draft");
        let feedback = chat.read_with(cx, |chat, _| chat.prompt_feedback.clone());
        assert!(feedback.is_none(), "{feedback:?}");
    }

    #[gpui::test]
    fn an_upload_over_the_limit_when_sent_gets_the_size_message(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::failing(UploadError::TooLarge {
            limit: 32_000_000,
        }));
        let (_, _, _, cx) = open_chat(cx, Some(fake), None);
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        accept(cx);
        let (_, detail) = cx.pending_prompt().expect("failure dialog");
        assert!(detail.contains("upload limit"), "{detail}");
        cx.simulate_prompt_answer("Close");
    }

    #[gpui::test]
    fn expired_credential_offers_to_reconnect(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::failing(UploadError::Authentication));
        let (_, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        accept(cx);
        let (title, _) = cx.pending_prompt().expect("reconnect guidance");
        assert!(title.contains("Reconnect"), "{title}");
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(draft(&input, cx), "");
    }

    #[gpui::test]
    fn missing_provider_guides_to_configuration(cx: &mut TestAppContext) {
        let (_, _, _, cx) = open_chat(cx, None, None);
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let (title, _) = cx.pending_prompt().expect("configuration guidance");
        assert!(title.contains("not configured"), "{title}");
        cx.simulate_prompt_answer("Cancel");
    }

    #[gpui::test]
    fn provider_without_account_guides_to_reconnect(cx: &mut TestAppContext) {
        let (chat, _, store, cx) = open_chat(cx, None, Some("imgbb"));
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let (title, _) = cx.pending_prompt().expect("account guidance");
        assert!(title.contains("ImgBB"), "{title}");
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        // With a saved token the same paste asks for upload confirmation.
        store
            .set(&SecretKey::uploader_token("imgbb"), &Secret::new("token"))
            .unwrap();
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let [title, detail] = asked(&chat, cx).expect("confirmation");
        assert!(title.starts_with("Upload this image to ImgBB"), "{title}");
        assert!(detail.contains("outside this channel"));
        dismiss(cx);
        assert!(chat.read_with(cx, |chat, _| chat.attachments.uploading().is_none()));
    }

    #[gpui::test]
    fn an_upload_corrects_the_note_of_a_saved_token(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        settings.image_upload.provider = Some("imgbb".into());
        settings.image_upload.note_token("imgbb", true);
        let file = crate::settings_file::TestFile::with(&settings);
        let noted = || {
            crate::settings_file::load()
                .unwrap()
                .unwrap()
                .image_upload
                .token_noted("imgbb")
        };
        let (chat, _, store, cx) = open_chat(cx, None, Some("imgbb"));

        // Noted as saved, but the store has no token: the guidance appears
        // and the note goes.
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        assert!(cx.pending_prompt().is_some());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(!noted());

        // Noted as not saved, but the store has one: the upload goes on and
        // the note comes back.
        store
            .set(&SecretKey::uploader_token("imgbb"), &Secret::new("token"))
            .unwrap();
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let [title, _] = asked(&chat, cx).expect("confirmation");
        assert!(title.starts_with("Upload this image to ImgBB"), "{title}");
        dismiss(cx);
        assert!(noted());
        drop(file);
    }

    #[gpui::test]
    fn an_image_that_cannot_be_cleaned_is_reported_and_not_sent(cx: &mut TestAppContext) {
        // The real ImgBB uploader: it refuses before any request is made.
        let file = crate::settings_file::TestFile::with(&crate::settings_with_channels("#a"));
        let (chat, input, store, cx) = open_chat(cx, None, Some("imgbb"));
        store
            .set(&SecretKey::uploader_token("imgbb"), &Secret::new("token"))
            .unwrap();
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Tiff,
            b"II*\0\x08\0\0\0".to_vec(),
        )));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let detail = refusal(&chat, cx);
        assert!(detail.contains("not sent to ImgBB"), "{detail}");
        assert!(detail.contains("convert it to JPEG or PNG"), "{detail}");
        accept(cx);
        assert!(asked(&chat, cx).is_some(), "Upload does nothing");
        assert!(chat.read_with(cx, |chat, _| chat.attachments.uploading().is_none()));
        dismiss(cx);
        assert_eq!(draft(&input, cx), "");
        drop(file);
    }

    /// Not a readable picture: only the brand that makes it a HEIC.
    const HEIC: &[u8] = b"\0\0\0\x14ftypheic\0\0\0\0mif1";

    fn heic_attachment() -> cayenchat_model::attachment::Attachment {
        cayenchat_model::attachment::Attachment::image(
            Some("IMG_0001.HEIC"),
            HEIC.to_vec(),
            cayenchat_model::attachment::AttachmentSource::Drop,
        )
        .unwrap()
    }

    fn upload(
        uploader: &FakeUploader,
        to_jpeg: impl FnOnce(&[u8]) -> Option<Vec<u8>>,
    ) -> Result<String, UploadFailure> {
        let to_jpeg = |bytes: &[u8], _| to_jpeg(bytes);
        // A public image host removes the metadata whatever is asked.
        let attachment = super::prepare(
            uploader,
            heic_attachment(),
            Some(Options::default()),
            ImageMetadata::Keep,
            to_jpeg,
        )?;
        super::send(uploader, &attachment)
    }

    fn png_attachment(width: u32, height: u32) -> cayenchat_model::attachment::Attachment {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(width, height)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        cayenchat_model::attachment::Attachment::image(
            Some("holiday at home.png"),
            png.into_inner(),
            cayenchat_model::attachment::AttachmentSource::Drop,
        )
        .unwrap()
    }

    fn to_edge(edge: u32) -> Options {
        Options {
            max_long_edge: Some(edge),
            jpeg_quality: 70,
        }
    }

    #[test]
    fn a_shrunk_image_still_meets_the_public_hosts_gate() {
        let fake = FakeUploader::public_image_host(URL);
        let original = png_attachment(80, 40);
        let attachment = super::prepare(
            &fake,
            original,
            Some(to_edge(20)),
            ImageMetadata::Remove,
            |_, _| None,
        )
        .unwrap();
        // The width and height in IHDR.
        assert_eq!(attachment.bytes()[16..24], *b"\0\0\0\x14\0\0\0\x0a");
        // The fake host takes 64 bytes: shrinking does not get past the limit.
        let limit = 64;
        assert_eq!(
            super::send(&fake, &attachment),
            Err(UploadFailure::TooLarge { limit })
        );
        assert!(fake.sent_bodies().is_empty());
    }

    #[test]
    fn what_cannot_be_shrunk_is_not_sent_at_its_own_size() {
        let fake = FakeUploader::public_image_host(URL);
        let mut broken = png_attachment(80, 40);
        broken.bytes = broken.bytes[..40].into();
        assert_eq!(
            super::prepare(
                &fake,
                broken,
                Some(to_edge(20)),
                ImageMetadata::Remove,
                |_, _| None
            ),
            Err(UploadFailure::NotSent(super::NOT_SENT_RESIZE.into()))
        );
        assert!(fake.sent_bodies().is_empty());
    }

    #[test]
    fn a_heic_is_converted_at_the_asked_size_and_quality() {
        let fake = FakeUploader::public_image_host(URL);
        let attachment = super::prepare(
            &fake,
            heic_attachment(),
            Some(to_edge(800)),
            ImageMetadata::Remove,
            |_, options| {
                assert_eq!(options, to_edge(800));
                Some(b"\xff\xd8\xff\xda\x00\x02\x01\xff\xd9".to_vec())
            },
        )
        .unwrap();
        assert_eq!(attachment.name(), "IMG_0001.jpg");
    }

    #[test]
    fn an_animated_heif_is_not_made_a_still_picture() {
        let fake = FakeUploader::public_image_host(URL);
        // The sequence brand past the first 256 bytes of the `ftyp` box.
        let mut late = b"\0\0\x01\x14ftypmif1\0\0\0\0".to_vec();
        late.extend_from_slice(&b"mif1".repeat(64));
        late.extend_from_slice(b"msf1");
        for bytes in [
            &b"\0\0\0\x14ftyphevc\0\0\0\0msf1"[..],
            b"\0\0\0\x1cftypmif1\0\0\0\0mif1msf1hevc",
            &late,
        ] {
            let mut sequence = heic_attachment();
            sequence.bytes = bytes.into();
            let result = super::prepare(
                &fake,
                sequence,
                Some(Options::default()),
                ImageMetadata::Remove,
                |_, _| panic!("not converted"),
            );
            assert_eq!(
                result,
                Err(UploadFailure::NotSent(super::NOT_SENT_SEQUENCE.into()))
            );
        }
    }

    #[test]
    fn a_heif_whose_brands_run_past_the_scan_limit_is_not_converted() {
        let fake = FakeUploader::public_image_host(URL);
        // The sequence brands only past the first 4 KiB the brands are read
        // from, in a box of 4,104 bytes.
        let mut long = b"\0\0\x10\x08ftypmif1\0\0\0\0".to_vec();
        long.extend_from_slice(&b"mif1".repeat(1020));
        long.extend_from_slice(b"msf1hevc");
        assert_eq!(long.len(), 4104);
        let mut sequence = heic_attachment();
        sequence.bytes = long.into();
        let result = super::prepare(
            &fake,
            sequence,
            Some(Options::default()),
            ImageMetadata::Remove,
            |_, _| panic!("not converted"),
        );
        assert_eq!(
            result,
            Err(UploadFailure::NotSent(super::NOT_SENT_BRANDS.into()))
        );
    }

    #[gpui::test]
    fn a_heic_cancelled_during_conversion_is_not_sent(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicBool, Ordering};
        let jpeg = b"\xff\xd8\xff\xda\x00\x02\x01\xff\xd9";
        let fake = Arc::new(FakeUploader::public_image_host(URL));
        let (chat, input, _, cx) = open_chat(cx, None, None);
        let converted = Arc::new(AtomicBool::new(false));
        let start = |converted: Arc<AtomicBool>, cx: &mut VisualTestContext| {
            let uploader = fake.clone();
            chat.update_in(cx, |chat, window, cx| {
                let target = chat.state.read(cx).selection();
                let readiness = cayenchat_app::attachments::UploaderReadiness::Ready {
                    provider: "Fake Host".into(),
                };
                let heic = cayenchat_model::attachment::Outgoing::Image(heic_attachment());
                chat.attachments.offer(heic, target, readiness);
                let to_jpeg = move |_: &[u8], _| {
                    converted.store(true, Ordering::SeqCst);
                    Some(jpeg.to_vec())
                };
                // The avatar upload's way, which converts after its confirmation.
                let job = chat.attachments.confirm().unwrap();
                let cayenchat_model::attachment::Outgoing::Image(attachment) = job.attachment
                else {
                    unreachable!("an image was offered")
                };
                let job = cayenchat_app::attachments::UploadJob {
                    attachment,
                    id: job.id,
                    cancelled: job.cancelled,
                };
                let id = job.id;
                let wanted = move |chat: &ChatWindow| chat.attachments.is_uploading(id);
                let options = Options::default();
                let upload =
                    super::upload_in_background(uploader, job, options, to_jpeg, wanted, cx);
                cx.spawn_in(window, async move |chat, cx| {
                    let Some(result) = upload.await else {
                        return;
                    };
                    let _ = chat.update_in(cx, |chat, window, cx| {
                        let completion = chat.attachments.finish(id, result);
                        chat.complete_upload(completion, window, cx);
                    });
                })
                .detach();
            });
        };
        start(converted.clone(), cx);
        // Stop between the conversion and what follows it.
        while !converted.load(Ordering::SeqCst) {
            assert!(cx.executor().tick(), "the conversion must run");
        }
        assert_eq!(fake.calls(), 0);
        chat.update_in(cx, |chat, window, cx| chat.cancel_upload(window, cx));
        // The next job starts before the cancelled one has ended.
        start(Arc::default(), cx);
        cx.run_until_parked();
        assert_eq!(fake.calls(), 1, "only the second job is sent");
        assert_eq!(draft(&input, cx), URL);
        cx.simulate_prompt_answer("Close");
    }

    #[test]
    fn a_converted_heic_goes_through_the_public_hosts_gate() {
        // SOI, Exif, a scan and EOI.
        let converted = b"\xff\xd8\xff\xe1\x00\x0bExif\0\0GPS\xff\xda\x00\x02\x01\xff\xd9";
        let fake = FakeUploader::public_image_host(URL);
        let result = upload(&fake, |bytes| {
            assert_eq!(bytes, HEIC);
            Some(converted.to_vec())
        });
        assert_eq!(result.as_deref(), Ok(URL));
        let [body] = &fake.sent_bodies()[..] else {
            panic!("one request");
        };
        let sent = b"filename=\"image.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n\
            \xff\xd8\xff\xda\x00\x02\x01\xff\xd9\r\n--";
        assert!(body.windows(sent.len()).any(|window| window == sent));
    }

    #[test]
    fn a_heic_that_cannot_be_converted_is_not_sent() {
        let fake = FakeUploader::public_image_host(URL);
        let result = upload(&fake, |_| None);
        // Windows also says what converting needs.
        let reason = if cfg!(target_os = "windows") {
            crate::heic::NOT_SENT_NEEDS_EXTENSIONS
        } else {
            cayenchat_upload::NOT_SENT_FORMAT
        };
        assert_eq!(result, Err(UploadFailure::NotSent(reason.into())));
        assert!(fake.sent_bodies().is_empty());
    }

    #[test]
    fn other_destinations_get_the_heic_itself() {
        let fake = FakeUploader::succeeding(URL);
        let result = upload(&fake, |_| panic!("not converted"));
        assert_eq!(result.as_deref(), Ok(URL));
        assert_eq!(fake.uploaded_names(), ["IMG_0001.HEIC"]);
        assert_eq!(fake.uploaded_bytes(), [Arc::from(HEIC)]);
    }

    #[gpui::test]
    fn an_unreadable_heic_gets_the_advice_to_convert_it(cx: &mut TestAppContext) {
        // The real converter and the real ImgBB uploader, which refuses
        // before any request is made.
        let file = crate::settings_file::TestFile::with(&crate::settings_with_channels("#a"));
        let directory = tempfile::tempdir().unwrap();
        let photo = directory.path().join("photo.heic");
        std::fs::write(&photo, HEIC).unwrap();
        let (chat, input, store, cx) = open_chat(cx, None, Some("imgbb"));
        store
            .set(&SecretKey::uploader_token("imgbb"), &Secret::new("token"))
            .unwrap();
        chat.update_in(cx, |chat, window, cx| {
            chat.drop_paths(std::slice::from_ref(&photo), None, window, cx)
        });
        cx.run_until_parked();
        let detail = refusal(&chat, cx);
        assert!(detail.contains("not sent to ImgBB"), "{detail}");
        assert!(detail.contains("convert it to JPEG or PNG"), "{detail}");
        dismiss(cx);
        assert_eq!(draft(&input, cx), "");
        drop(file);
    }

    #[gpui::test]
    fn an_image_over_the_provider_limit_cannot_be_confirmed(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, _, _, cx) = open_chat(cx, Some(fake.clone()), None);
        // 100 bytes, the padding in a chunk that is kept.
        let end = PNG.len() - 12;
        let data = 100 - PNG.len() - 12;
        let mut big = PNG[..end].to_vec();
        big.extend_from_slice(&u32::try_from(data).unwrap().to_be_bytes());
        big.extend_from_slice(b"paDd");
        big.resize(big.len() + data + 4, 0);
        big.extend_from_slice(&PNG[end..]);
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Png,
            big,
        )));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let detail = refusal(&chat, cx);
        assert!(detail.contains("64 B"), "{detail}");
        // The size of what was made is shown all the same.
        let [_, result] = chat
            .read_with(cx, |chat, _| chat.upload_dialog_lines())
            .unwrap();
        assert!(result.contains("100 B"), "{result}");
        accept(cx);
        assert_eq!(fake.calls(), 0);
        dismiss(cx);
        assert!(asked(&chat, cx).is_none());
        let feedback = chat.read_with(cx, |chat, _| chat.prompt_feedback.clone());
        assert!(feedback.is_none(), "{feedback:?}");
    }

    #[gpui::test]
    fn a_notice_waits_for_the_upload_confirmation_to_close(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, _, _, cx) = open_chat(cx, Some(fake), None);
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let selected = chat.read_with(cx, |chat, cx| chat.state.read(cx).selection());
        chat.update_in(cx, |chat, window, cx| {
            chat.dispatch_keeping_focus(cayenchat_app::Command::SelectServerAt(0), window, cx);
        });
        assert_eq!(
            chat.read_with(cx, |chat, cx| chat.state.read(cx).selection()),
            selected,
            "commands do not change the conversation behind the dialog"
        );
        chat.update_in(cx, |chat, _, cx| {
            assert!(
                !chat.prompt_open,
                "the upload dialog is not a native prompt"
            );
            chat.post_notice(
                crate::notices::Notice {
                    title: "Delayed notice".into(),
                    detail: "A notice received during confirmation".into(),
                },
                crate::notices::Origin::Background,
                cx,
            );
        });
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt(), "notice waits behind the dialog");
        dismiss(cx);
        cx.run_until_parked();
        assert!(cx.has_pending_prompt(), "notice opens after cancellation");
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
        assert_eq!(asked(&chat, cx), None);
    }

    #[gpui::test]
    fn upload_confirmation_consumes_search_and_channel_shortcuts(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, _, _, cx) = open_chat_with_channels(cx, Some(fake.clone()), None, "#a #b");
        let original = chat.read_with(cx, |chat, cx| chat.state.read(cx).selection());

        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-f escape");
        cx.run_until_parked();
        assert_eq!(asked(&chat, cx), None, "Escape closes the upload dialog");
        assert_eq!(
            chat.read_with(cx, |chat, cx| chat.state.read(cx).selection()),
            original
        );

        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-2");
        assert_eq!(
            chat.read_with(cx, |chat, cx| chat.state.read(cx).selection()),
            original
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(asked(&chat, cx), None, "Escape closes without uploading");
        assert_eq!(fake.calls(), 0);
    }

    #[gpui::test]
    fn cancelling_an_upload_is_reported_in_a_dialog(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.simulate_input("draft");
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        // Background work runs inline in tests, so a real upload would end
        // at once. Enter the uploading phase by hand instead and cancel in it.
        let job = chat.update(cx, |chat, _| {
            chat.upload_dialog = None;
            chat.attachments.confirm()
        });
        assert!(job.is_some(), "the confirmed upload must be running");
        assert!(chat.read_with(cx, |chat, _| chat.attachments.uploading().is_some()));
        chat.update_in(cx, |chat, window, cx| chat.cancel_upload(window, cx));
        cx.run_until_parked();
        let (title, detail) = cx.pending_prompt().expect("cancellation dialog");
        assert!(title.contains("cancelled"), "{title}");
        assert!(detail.contains("Fake Host"), "{detail}");
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert_eq!(fake.calls(), 0);
        assert!(chat.read_with(cx, |chat, _| chat.attachments.uploading().is_none()));
        assert_eq!(draft(&input, cx), "draft");
        let feedback = chat.read_with(cx, |chat, _| chat.prompt_feedback.clone());
        assert!(feedback.is_none(), "{feedback:?}");
    }

    #[test]
    fn directories_are_refused_and_images_are_read() {
        use super::{FileReadError, file_attachment};
        use cayenchat_model::attachment::AttachmentSource;
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("a.png");
        std::fs::write(&image, PNG).unwrap();
        let read = file_attachment(&[image], AttachmentSource::Drop).unwrap();
        assert!(read.is_ok());
        let error = file_attachment(&[directory.path().to_owned()], AttachmentSource::Drop);
        assert!(matches!(error, Err(FileReadError::Io(_))));
    }

    /// Opening a FIFO without a writer would block forever.
    #[cfg(unix)]
    #[test]
    fn fifos_are_refused_without_being_opened() {
        use super::{FileReadError, file_attachment};
        use cayenchat_model::attachment::AttachmentSource;
        let directory = tempfile::tempdir().unwrap();
        let fifo = directory.path().join("pipe");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(file_attachment(&[fifo], AttachmentSource::Drop));
        });
        let result = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the FIFO must not be opened");
        assert!(matches!(result, Err(FileReadError::Io(_))));
    }

    #[gpui::test]
    fn dropped_image_goes_to_the_draft_it_was_dropped_on(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("slow.png");
        std::fs::write(&image, PNG).unwrap();
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, input, _, cx) = open_chat(cx, Some(fake), None);
        chat.update_in(cx, |chat, window, cx| {
            chat.drop_paths(std::slice::from_ref(&image), None, window, cx);
            // The read has not finished; the user moves to the server.
            chat.state
                .as_mut(cx)
                .dispatch(cayenchat_app::Command::SelectServerAt(0));
        });
        cx.run_until_parked();
        accept(cx);
        assert_eq!(draft(&input, cx), URL.to_owned());
        let server_inputs = chat.read_with(cx, |chat, cx| {
            chat.draft_input
                .read(cx)
                .inputs()
                .into_iter()
                .filter(|(key, _)| matches!(key, Selection::Server(_)))
                .map(|(_, input)| input)
                .collect::<Vec<_>>()
        });
        for server_input in server_inputs {
            assert_eq!(draft(&server_input, cx), "", "the server draft stays empty");
        }
    }

    #[gpui::test]
    fn promised_files_stay_until_the_read_ends(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let promised = directory.path().join("promised");
        std::fs::create_dir(&promised).unwrap();
        let image = promised.join("shot.png");
        std::fs::write(&image, PNG).unwrap();
        let keep = Arc::new(gpui::PromisedFiles::new(promised.clone()));
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, _, _, cx) = open_chat(cx, Some(fake), None);
        chat.update_in(cx, |chat, window, cx| {
            chat.drop_paths(std::slice::from_ref(&image), Some(keep), window, cx)
        });
        // The drop handler returned and the platform holds no handle: the
        // file is still there for the background read.
        assert!(image.exists());
        cx.run_until_parked();
        assert!(!promised.exists(), "removed once the read is done");
        let [_, detail] = asked(&chat, cx).unwrap();
        assert!(detail.contains("shot.png"), "{detail}");
    }

    #[gpui::test]
    fn dropped_image_uses_the_same_flow(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("dropped.png");
        let text = directory.path().join("notes.txt");
        std::fs::write(&image, PNG).unwrap();
        std::fs::write(&text, "plain").unwrap();
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        chat.update_in(cx, |chat, window, cx| {
            chat.drop_paths(std::slice::from_ref(&text), None, window, cx)
        });
        cx.run_until_parked();
        let (_, detail) = cx.pending_prompt().expect("non-images are refused");
        assert!(detail.contains("Only PNG"), "{detail}");
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
        chat.update_in(cx, |chat, window, cx| {
            chat.drop_paths(std::slice::from_ref(&image), None, window, cx)
        });
        cx.run_until_parked();
        let [_, detail] = asked(&chat, cx).unwrap();
        assert!(detail.contains("dropped.png"), "{detail}");
        accept(cx);
        assert_eq!(fake.uploaded_names(), ["dropped.png"]);
        assert_eq!(draft(&input, cx), URL.to_owned());
    }

    /// A chat with a confirmation open for a real `width` × `height` PNG, for
    /// a public host, starting from the saved `edge`.
    fn offer_picture(
        cx: &mut TestAppContext,
        edge: Option<u32>,
        width: u32,
        height: u32,
    ) -> (
        Arc<FakeUploader>,
        Entity<ChatWindow>,
        Entity<TextInput>,
        &mut VisualTestContext,
    ) {
        let fake = Arc::new(FakeUploader::roomy_public_image_host(URL));
        let (chat, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        chat.update(cx, |chat, _| chat.upload_options.max_long_edge = edge);
        let png = png_attachment(width, height).bytes.to_vec();
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Png,
            png,
        )));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        (fake, chat, input, cx)
    }

    fn lines(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> [String; 2] {
        chat.read_with(cx, |chat, _| chat.upload_dialog_lines())
            .expect("confirmation")
    }

    /// The width and height in the IHDR of the one PNG that was uploaded.
    fn sent_dimensions(fake: &FakeUploader) -> (u32, u32) {
        let [bytes] = &fake.uploaded_bytes()[..] else {
            panic!("one upload");
        };
        let side = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
        (side(16), side(20))
    }

    #[gpui::test]
    fn the_confirmation_starts_from_the_saved_size_and_sends_what_it_shows(
        cx: &mut TestAppContext,
    ) {
        let (fake, chat, input, cx) = offer_picture(cx, Some(800), 1600, 400);
        let [original, result] = lines(&chat, cx);
        assert!(
            original.starts_with("Original: 1600 × 400 px"),
            "{original}"
        );
        assert!(result.starts_with("To be sent: 800 × 200 px"), "{result}");
        accept(cx);
        assert_eq!(sent_dimensions(&fake), (800, 200));
        assert_eq!(draft(&input, cx), URL);
    }

    #[gpui::test]
    fn a_choice_in_the_confirmation_is_for_this_upload_only(cx: &mut TestAppContext) {
        let (fake, chat, _, cx) = offer_picture(cx, Some(800), 1600, 400);
        chat.update(cx, |chat, cx| {
            chat.choose_upload(|options| options.max_long_edge = Some(1280), cx)
        });
        // Until the new size is made there is no length and nothing to send.
        let [_, result] = lines(&chat, cx);
        assert!(result.contains("not known yet"), "{result}");
        chat.update_in(cx, |chat, window, cx| {
            chat.confirm_upload_dialog(window, cx)
        });
        assert!(asked(&chat, cx).is_some());
        // A choice made while converting is the one that is shown and sent.
        chat.update(cx, |chat, cx| {
            chat.choose_upload(|options| options.max_long_edge = None, cx)
        });
        cx.run_until_parked();
        let [_, result] = lines(&chat, cx);
        assert!(result.starts_with("To be sent: 1600 × 400 px"), "{result}");
        let saved = chat.read_with(cx, |chat, _| chat.upload_options);
        assert_eq!(saved.max_long_edge, Some(800));
        accept(cx);
        assert_eq!(sent_dimensions(&fake), (1600, 400));
        // The next confirmation starts from the settings again.
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let [_, result] = lines(&chat, cx);
        assert!(result.starts_with("To be sent: 800 × 200 px"), "{result}");
    }

    #[gpui::test]
    fn cancelling_while_converting_sends_nothing(cx: &mut TestAppContext) {
        let (fake, chat, input, cx) = offer_picture(cx, Some(800), 1600, 400);
        chat.update_in(cx, |chat, window, cx| {
            chat.choose_upload(|options| options.max_long_edge = Some(1280), cx);
            chat.cancel_upload_dialog(window, cx);
        });
        cx.run_until_parked();
        assert!(asked(&chat, cx).is_none());
        assert_eq!(fake.calls(), 0);
        assert_eq!(draft(&input, cx), "");
        assert!(chat.read_with(cx, |chat, _| chat.attachments.uploading().is_none()));
    }

    #[gpui::test]
    fn the_dropdowns_convert_again_and_write_no_setting(cx: &mut TestAppContext) {
        let mut settings = crate::settings_with_channels("#a");
        settings.image_upload.max_long_edge = Some(800);
        let file = crate::settings_file::TestFile::with(&settings);
        let (_, chat, _, cx) = offer_picture(cx, Some(800), 1600, 400);
        // Tab goes from Upload round to the size; its list opens on Enter and
        // 1280 px is above 800 px.
        cx.simulate_keystrokes("tab enter up enter");
        cx.run_until_parked();
        let [_, result] = lines(&chat, cx);
        assert!(result.starts_with("To be sent: 1280 × 320 px"), "{result}");
        // The quality's list: 90% is chosen, 85% is above it.
        cx.simulate_keystrokes("tab enter up enter");
        cx.run_until_parked();
        let chosen = chat.read_with(cx, |chat, _| chat.upload_dialog.as_ref().unwrap().options);
        assert_eq!(
            (chosen.max_long_edge, chosen.jpeg_quality),
            (Some(1280), 85)
        );
        let saved = crate::settings_file::load().unwrap().unwrap().image_upload;
        assert_eq!((saved.max_long_edge, saved.jpeg_quality), (Some(800), 90));
        drop(file);
    }

    #[gpui::test]
    fn a_large_png_with_a_comment_shows_its_original_size(cx: &mut TestAppContext) {
        use image::codecs::png::{CompressionType, FilterType, PngEncoder};

        let fake = Arc::new(FakeUploader::roomy_public_image_host(URL));
        let (chat, _, _, cx) = open_chat(cx, Some(fake), None);
        chat.update(cx, |chat, _| chat.upload_options.max_long_edge = None);
        // Stored uncompressed, so that the file is large (over 16 MiB).
        let mut png = Vec::new();
        let encoder =
            PngEncoder::new_with_quality(&mut png, CompressionType::Uncompressed, FilterType::Sub);
        image::RgbImage::new(2800, 2300)
            .write_with_encoder(encoder)
            .unwrap();
        assert!(png.len() > 16 * 1024 * 1024);
        // A short tEXt after IHDR; its checksum is not read, as it is
        // stripped before anything decodes the file.
        let text = b"\0\0\0\x0ftEXtComment\0holiday\0\0\0\0";
        png.splice(33..33, text.iter().copied());
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Png,
            png,
        )));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let [original, result] = lines(&chat, cx);
        assert!(
            original.starts_with("Original: 2800 × 2300 px"),
            "{original}"
        );
        assert!(result.starts_with("To be sent: 2800 × 2300 px"), "{result}");
    }

    #[gpui::test]
    fn escape_cancels_the_confirmation(cx: &mut TestAppContext) {
        let (fake, chat, input, cx) = offer_picture(cx, None, 40, 20);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(asked(&chat, cx).is_none());
        assert_eq!(fake.calls(), 0);
        // The draft has the keyboard again.
        cx.simulate_input("back");
        assert_eq!(draft(&input, cx), "back");
    }

    #[gpui::test]
    fn an_image_that_cannot_be_resized_waits_for_another_choice(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::roomy_public_image_host(URL));
        let (chat, _, _, cx) = open_chat(cx, Some(fake.clone()), None);
        chat.update(cx, |chat, _| chat.upload_options.max_long_edge = Some(800));
        let mut gif = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(1000, 10)
            .write_to(&mut gif, image::ImageFormat::Gif)
            .unwrap();
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Gif,
            gif.into_inner(),
        )));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let reason = refusal(&chat, cx);
        assert!(reason.contains("GIF images cannot be resized"), "{reason}");
        let [original, result] = lines(&chat, cx);
        assert!(original.starts_with("Original: 1000 × 10 px"), "{original}");
        assert_eq!(result, "To be sent: nothing");
        accept(cx);
        assert_eq!(fake.calls(), 0, "not sent at its own size instead");
        chat.update(cx, |chat, cx| {
            chat.choose_upload(|options| options.max_long_edge = None, cx)
        });
        cx.run_until_parked();
        accept(cx);
        assert_eq!(fake.calls(), 1);
    }

    #[test]
    fn a_heics_size_comes_from_its_converter() {
        let fake = FakeUploader::roomy_public_image_host(URL);
        let jpeg = b"\xff\xd8\xff\xda\x00\x02\x01\xff\xd9";
        let preview_heic = |to_jpeg: Option<(Vec<u8>, (u32, u32))>| {
            super::preview(
                &fake,
                heic_attachment(),
                Some(to_edge(800)),
                ImageMetadata::Remove,
                |_, _| to_jpeg,
            )
        };
        let preview = preview_heic(Some((jpeg.to_vec(), (4032, 3024))));
        assert_eq!(preview.original, Some((4032, 3024)));
        assert_eq!(preview.made.map(|(_, length)| length), Some(jpeg.len()));
        assert!(preview.ready.is_ok());
        let failed = preview_heic(None);
        assert_eq!((failed.original, failed.made), (None, None));
        assert!(matches!(failed.ready, Err(UploadFailure::NotSent(_))));
        assert_eq!(fake.calls(), 0, "a preview sends nothing");
    }

    #[test]
    fn a_tiff_preview_is_the_png_payload_the_host_receives() {
        use cayenchat_model::attachment::{Attachment, AttachmentSource, ImageFormat};
        use image::ImageEncoder;

        let mut tiff = std::io::Cursor::new(Vec::new());
        image::codecs::tiff::TiffEncoder::new(&mut tiff)
            .write_image(&[7], 1, 1, image::ExtendedColorType::L8)
            .unwrap();
        let attachment = Attachment::image(
            Some("photo.tiff"),
            tiff.into_inner(),
            AttachmentSource::Drop,
        )
        .unwrap();
        let fake = FakeUploader::roomy_public_image_host(URL);
        let preview = super::preview(
            &fake,
            attachment,
            Some(Options::default()),
            ImageMetadata::Remove,
            |_, _| None,
        );
        let ready = preview.ready.unwrap();
        assert_eq!(ready.format(), ImageFormat::Png);
        fake.upload(&ready).unwrap();
        let [body] = &fake.sent_bodies()[..] else {
            panic!("one public-host request");
        };
        assert!(
            body.windows(ready.bytes().len())
                .any(|part| part == ready.bytes())
        );
    }
}
