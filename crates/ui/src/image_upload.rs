// SPDX-License-Identifier: GPL-3.0-only
//! IRC image sharing through the configured external host. Clipboard
//! images, dropped files and (for avatars) files picked in the system dialog
//! enter one attachment flow (`cayenchat_app::attachments`), which asks for
//! confirmation, uploads and inserts the link: into the chat draft in the
//! chat window, or into a server's avatar URL draft in the settings window
//! (`ircv3_settings`). Nothing here sends an IRC message or publishes an
//! avatar.

use crate::localization::Key;
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
};

use cayenchat_app::Selection;
use cayenchat_app::attachments::{Completion, Offer, UploadFailure, UploadJob, UploaderReadiness};
use cayenchat_media::resize::{self, Options, ResizeError};
use cayenchat_model::attachment::{
    Attachment, AttachmentError, AttachmentSource, ImageFormat, MAX_ATTACHMENT_BYTES, format_size,
};
use cayenchat_storage::SecretKey;
use cayenchat_upload::{ExternalUploader, UploadError};
use gpui::{prelude::*, *};

use crate::{
    ChatWindow, SettingsTab, heic, input,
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
            return Ok((UploaderReadiness::Ready { provider }, Some(uploader)));
        }
        let (Some(info), Some(reading)) = (info, reading) else {
            return Ok((UploaderReadiness::NotConfigured, None));
        };
        let provider = info.name.to_owned();
        // The store decides here; the settings' note of a saved token follows
        // it (#642). A note that cannot be written is corrected at the next
        // upload.
        match reading.await.unwrap_or_else(|| Err(secrets::stopped())) {
            // An empty value is no token: it would only fail at the upload.
            Ok(Some(token)) if !token.is_empty() => {
                let _ = settings_file::note_upload_token(info.id, true);
                Ok((
                    UploaderReadiness::Ready { provider },
                    cayenchat_upload::connect(info.id, token),
                ))
            }
            Ok(Some(_) | None) => {
                let _ = settings_file::note_upload_token(info.id, false);
                Ok((UploaderReadiness::NeedsAccount { provider }, None))
            }
            Err(error) => Err(secrets::error_text(&i18n, &error)),
        }
    }
}

/// What the upload service is ready for, and the uploader when it can be used.
pub(crate) type ConfiguredUploader = (UploaderReadiness, Option<Arc<dyn ExternalUploader>>);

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
    let image = input::clipboard_image(item)?;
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
    cx.background_spawn(async move {
        let read = file_attachment(&paths, source);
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
    let prepared =
        cx.background_spawn(async move { prepare(&*host, job.attachment, options, to_jpeg) });
    cx.spawn(async move |view, cx| {
        let prepared = prepared.await;
        if !view.read_with(cx, |view, _| wanted(view)).unwrap_or(false) {
            return None;
        }
        Some(match prepared {
            Ok(attachment) => {
                cx.background_spawn(async move { send(&*uploader, &attachment) })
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
pub(crate) const NOT_SENT_RESIZE: &str = "the image could not be resized; \
    send it at the original size or convert it to JPEG or PNG";

/// What `uploader` gets for `attachment`, blocking: shrunk as `options` say
/// (#1331), and a HEIC/HEIF picture bound for a public image host converted to
/// JPEG at that size (D109). A picture that cannot be shrunk is an error, never
/// sent at its own size instead. A HEIC/HEIF that cannot be converted, and an
/// AVIF, go on as they are to a public host, whose gate refuses them with the
/// advice to convert; what is converted here passes the same gate.
fn prepare(
    uploader: &dyn ExternalUploader,
    mut attachment: Attachment,
    options: Options,
    to_jpeg: impl FnOnce(&[u8], Options) -> Option<Vec<u8>>,
) -> Result<Attachment, UploadFailure> {
    let not_sent = |reason: &str| UploadFailure::NotSent(reason.into());
    let public = uploader.provider().public_image_host;
    let converted = match attachment.format {
        ImageFormat::Heic | ImageFormat::Heif if public => {
            // Converting a sequence would leave a still picture.
            if ImageFormat::is_heif_sequence(&attachment.bytes) {
                return Err(not_sent(NOT_SENT_SEQUENCE));
            }
            to_jpeg(&attachment.bytes, options)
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
    Ok(attachment)
}

/// Uploads `attachment`, blocking.
fn send(uploader: &dyn ExternalUploader, attachment: &Attachment) -> Result<String, UploadFailure> {
    uploader
        .upload(attachment)
        .map(|image| image.url)
        .map_err(|error| match error {
            UploadError::Authentication => UploadFailure::Authentication,
            UploadError::Rejected(reason) => UploadFailure::Rejected(reason),
            UploadError::Network(reason) => UploadFailure::Network(reason),
            UploadError::NotSent(reason) => {
                UploadFailure::NotSent(heic::not_sent_reason(attachment.format, reason))
            }
            UploadError::TooLarge { limit } => UploadFailure::TooLarge { limit },
        })
}

/// Text for a failed upload other than a rejected credential.
pub(crate) fn upload_failure_text(
    provider: &str,
    failure: UploadFailure,
    i18n: &Localizer,
) -> String {
    match failure {
        UploadFailure::Network(error) => i18n.upload_failed_network(provider, &i18n.reason(error)),
        UploadFailure::Rejected(error) => {
            i18n.upload_failed_rejected(provider, &i18n.reason(error))
        }
        UploadFailure::Authentication => i18n.upload_reconnect_title(provider),
        UploadFailure::NotSent(error) => i18n.upload_failed_not_sent(provider, &i18n.reason(error)),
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

    /// Paste in a draft whose clipboard has an image, or one image file in
    /// the system's file list. Any text with it is not inserted.
    pub(crate) fn paste_image(
        &mut self,
        item: &gpui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(attachment) = clipboard_attachment(item) {
            let target = self.state.selection();
            self.accept_attachment(attachment, target, window, cx);
        } else if let Some(files) = input::clipboard_image_file(item) {
            self.read_paths(
                files.paths(),
                files.keep_alive(),
                AttachmentSource::Clipboard,
                window,
                cx,
            );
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
        let target = self.state.selection();
        let read = read_in_background(paths.to_vec(), keep, source, cx);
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

    fn accept_attachment(
        &mut self,
        attachment: Result<Attachment, AttachmentError>,
        target: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let attachment = match acceptable_attachment(attachment, None, &self.i18n) {
            Ok(attachment) => attachment,
            Err(error) => {
                self.show_upload_notice(Key::UploadProblemTitle, &error, window, cx);
                return;
            }
        };
        let configured = self.uploader(cx);
        cx.spawn_in(window, async move |this, cx| {
            let configured = configured.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.offer_attachment(attachment, configured, target, window, cx)
            });
        })
        .detach();
    }

    /// The attachment is checked against the uploader the store thread
    /// found, and offered.
    fn offer_attachment(
        &mut self,
        attachment: Attachment,
        configured: Result<ConfiguredUploader, String>,
        target: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let checked = configured.and_then(|(readiness, uploader)| {
            let attachment = acceptable_attachment(Ok(attachment), uploader.as_ref(), &self.i18n)?;
            Ok((attachment, readiness, uploader))
        });
        let (attachment, readiness, uploader) = match checked {
            Ok(checked) => checked,
            Err(error) => {
                self.show_upload_notice(Key::UploadProblemTitle, &error, window, cx);
                return;
            }
        };
        match self.attachments.offer(attachment, target, readiness) {
            Offer::Confirm {
                provider,
                name,
                size,
            } => {
                let answer = self.chat_prompt(
                    PromptLevel::Info,
                    &self.i18n.upload_confirm_title(&provider),
                    Some(&self.i18n.upload_confirm_detail(&name, &size, &provider)),
                    &[
                        PromptButton::ok(self.i18n.text(Key::UploadConfirm)),
                        PromptButton::cancel(self.i18n.text(Key::Cancel)),
                    ],
                    window,
                    cx,
                );
                cx.spawn_in(window, async move |this, cx| {
                    let accepted = answer.await == Ok(0);
                    let _ = this.update_in(cx, |this, window, cx| {
                        if accepted && let Some(uploader) = uploader {
                            // The original size: the confirmation does not
                            // offer another yet (#1329).
                            let options = Options::default();
                            this.start_upload(uploader, options, heic::to_jpeg, window, cx);
                        } else {
                            // Cancel uploads nothing and leaves the draft alone.
                            this.attachments.decline();
                        }
                    });
                })
                .detach();
            }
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
    pub(crate) fn toolbar_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let configured = self.uploader(cx);
        cx.spawn_in(window, async move |this, cx| {
            let configured = configured.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.toolbar_upload_ready(configured, window, cx)
            });
        })
        .detach();
    }

    /// The toolbar's upload button once the upload service's state is known.
    fn toolbar_upload_ready(
        &mut self,
        configured: Result<ConfiguredUploader, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match configured {
            Err(error) => {
                self.show_upload_notice(Key::UploadProblemTitle, &error, window, cx);
                return;
            }
            Ok((UploaderReadiness::NotConfigured, _)) => {
                return self.prompt_configure_upload(window, cx);
            }
            Ok((UploaderReadiness::NeedsAccount { provider }, _)) => {
                return self.prompt_reconnect_upload(&provider, window, cx);
            }
            Ok((UploaderReadiness::Ready { .. }, _)) => {}
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
            filter: Some(image_file_filter(&self.i18n)),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.drop_paths(&paths, None, window, cx)
                });
            }
        })
        .detach();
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

    fn start_upload(
        &mut self,
        uploader: Arc<dyn ExternalUploader>,
        options: Options,
        to_jpeg: impl FnOnce(&[u8], Options) -> Option<Vec<u8>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self.attachments.confirm() else {
            return;
        };
        cx.notify();
        let id = job.id;
        let wanted = move |this: &Self| this.attachments.is_uploading(id);
        let upload = upload_in_background(uploader, job, options, to_jpeg, wanted, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(result) = upload.await else {
                return;
            };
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
                if let Some(input) = self.inputs.get(&target) {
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
    fn show_upload_notice(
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

/// Reads at most the attachment size guard, so a huge or endless file (a
/// FIFO or device) cannot exhaust memory.
fn read_limited(path: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    // Opening a FIFO blocks until a writer appears, so refuse anything but
    // a regular file before opening it.
    if !std::fs::metadata(path)
        .map_err(|error| error.kind().to_string())?
        .is_file()
    {
        return Err(std::io::ErrorKind::InvalidInput.to_string());
    }
    let file = std::fs::File::open(path).map_err(|error| error.kind().to_string())?;
    // The path may have been replaced since the check above.
    if !file
        .metadata()
        .map_err(|error| error.kind().to_string())?
        .is_file()
    {
        return Err(std::io::ErrorKind::InvalidInput.to_string());
    }
    let mut bytes = Vec::new();
    file.take(MAX_ATTACHMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.kind().to_string())?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cayenchat_app::{Selection, attachments::UploadFailure};
    use cayenchat_media::resize::Options;
    use cayenchat_storage::{
        CredentialBackendKind, CredentialStore, Secret, SecretKey, credentials::MemoryBackend,
    };
    use cayenchat_upload::{UploadError, testing::FakeUploader};
    use gpui::{
        ClipboardItem, Entity, Focusable, Image, ImageFormat, TestAppContext, VisualTestContext,
    };

    use crate::{ChatWindow, input::TextInput, secrets};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-test-image-";
    const URL: &str = "https://img.example/abc.png";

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
        let mut settings = crate::settings_with_channels("#a");
        settings.language = cayenchat_storage::Language::English;
        settings.image_upload.provider = provider.map(str::to_owned);
        let (chat, cx) =
            cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
        let input = chat.update(cx, |chat, _| {
            if let Some(uploader) = uploader {
                chat.uploader_override = Some(uploader);
            }
            let channel = chat.state.conversations()[0].id;
            chat.state
                .dispatch(cayenchat_app::Command::SelectChannel(channel));
            chat.inputs[&Selection::Channel(channel)].clone()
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
        let (_, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        let mut item = image_clipboard();
        item.entries.push(gpui::ClipboardEntry::String(
            "C:\\shot.png".to_owned().into(),
        ));
        cx.write_to_clipboard(item);
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        assert!(cx.pending_prompt().is_some(), "the image is offered");
        assert_eq!(draft(&input, cx), "", "the path is not inserted");
        cx.simulate_prompt_answer("Upload");
        cx.run_until_parked();
        assert_eq!(draft(&input, cx), URL.to_owned());
    }

    #[gpui::test]
    fn a_single_image_file_in_the_file_list_is_attached(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("copied.png");
        std::fs::write(&image, PNG).unwrap();
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (_, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.write_to_clipboard(files_clipboard(std::slice::from_ref(&image)));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let (_, detail) = cx.pending_prompt().expect("the file is offered");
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

    #[test]
    fn a_network_path_is_not_an_image_file() {
        for unc in [
            r"\\host\share\a.png",
            "//host/share/a.png",
            r"/\host\share\a.png",
            r"\/host/share/a.png",
        ] {
            let item = files_clipboard(&[std::path::PathBuf::from(unc)]);
            assert!(crate::input::clipboard_image_file(&item).is_none(), "{unc}");
        }
        let local = files_clipboard(&[std::path::PathBuf::from("/home/u/a.png")]);
        assert!(crate::input::clipboard_image_file(&local).is_some());
    }

    #[gpui::test]
    fn confirmed_image_paste_inserts_link_without_sending(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.simulate_input("look:");
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let (title, detail) = cx.pending_prompt().expect("confirmation first");
        assert!(title.contains("Fake Host"), "{title}");
        assert!(detail.contains("Fake Host"));
        assert_eq!(fake.calls(), 0, "nothing leaves before confirmation");
        cx.simulate_prompt_answer("Upload");
        cx.run_until_parked();
        assert_eq!(fake.calls(), 1);
        assert_eq!(draft(&input, cx), format!("look: {URL}"));
        // The draft is only edited; it is not sent or cleared.
        let messages = chat.read_with(cx, |chat, _| chat.state.conversations()[0].messages.len());
        assert_eq!(messages, 0);
        assert!(!cx.has_pending_prompt());
    }

    #[gpui::test]
    fn cancelled_confirmation_uploads_nothing(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (_, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.simulate_input("keep me");
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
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
        cx.simulate_prompt_answer("Upload");
        cx.run_until_parked();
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
        cx.simulate_prompt_answer("Upload");
        cx.run_until_parked();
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
        cx.simulate_prompt_answer("Upload");
        cx.run_until_parked();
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
        let (title, detail) = cx.pending_prompt().expect("confirmation");
        assert!(title.starts_with("Upload this image to ImgBB"), "{title}");
        assert!(detail.contains("outside this channel"));
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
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
        let (_, _, store, cx) = open_chat(cx, None, Some("imgbb"));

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
        let (title, _) = cx.pending_prompt().expect("confirmation");
        assert!(title.starts_with("Upload this image to ImgBB"), "{title}");
        cx.simulate_prompt_answer("Cancel");
        assert!(noted());
        drop(file);
    }

    #[gpui::test]
    fn an_image_that_cannot_be_cleaned_is_reported_and_not_sent(cx: &mut TestAppContext) {
        // The real ImgBB uploader: it refuses before any request is made.
        let file = crate::settings_file::TestFile::with(&crate::settings_with_channels("#a"));
        let (_, input, store, cx) = open_chat(cx, None, Some("imgbb"));
        store
            .set(&SecretKey::uploader_token("imgbb"), &Secret::new("token"))
            .unwrap();
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Tiff,
            b"II*\0\x08\0\0\0".to_vec(),
        )));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Upload");
        cx.run_until_parked();
        let (_, detail) = cx.pending_prompt().expect("failure dialog");
        assert!(detail.contains("not sent to ImgBB"), "{detail}");
        assert!(detail.contains("convert it to JPEG or PNG"), "{detail}");
        assert_eq!(draft(&input, cx), "");
        cx.simulate_prompt_answer("Close");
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
        let attachment = super::prepare(uploader, heic_attachment(), Options::default(), to_jpeg)?;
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
        let attachment = super::prepare(&fake, original, to_edge(20), |_, _| None).unwrap();
        // The width and height in IHDR.
        assert_eq!(attachment.bytes[16..24], *b"\0\0\0\x14\0\0\0\x0a");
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
            super::prepare(&fake, broken, to_edge(20), |_, _| None),
            Err(UploadFailure::NotSent(super::NOT_SENT_RESIZE.into()))
        );
        assert!(fake.sent_bodies().is_empty());
    }

    #[test]
    fn a_heic_is_converted_at_the_asked_size_and_quality() {
        let fake = FakeUploader::public_image_host(URL);
        let attachment = super::prepare(&fake, heic_attachment(), to_edge(800), |_, options| {
            assert_eq!(options, to_edge(800));
            Some(b"\xff\xd8\xff\xda\x00\x02\x01\xff\xd9".to_vec())
        })
        .unwrap();
        assert_eq!(attachment.name, "IMG_0001.jpg");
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
            let result = super::prepare(&fake, sequence, Options::default(), |_, _| {
                panic!("not converted")
            });
            assert_eq!(
                result,
                Err(UploadFailure::NotSent(super::NOT_SENT_SEQUENCE.into()))
            );
        }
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
                let target = chat.state.selection();
                let readiness = cayenchat_app::attachments::UploaderReadiness::Ready {
                    provider: "Fake Host".into(),
                };
                chat.attachments.offer(heic_attachment(), target, readiness);
                let to_jpeg = move |_: &[u8], _| {
                    converted.store(true, Ordering::SeqCst);
                    Some(jpeg.to_vec())
                };
                chat.start_upload(uploader, Options::default(), to_jpeg, window, cx);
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
        cx.simulate_prompt_answer("Upload");
        cx.run_until_parked();
        let (_, detail) = cx.pending_prompt().expect("failure dialog");
        assert!(detail.contains("not sent to ImgBB"), "{detail}");
        assert!(detail.contains("convert it to JPEG or PNG"), "{detail}");
        assert_eq!(draft(&input, cx), "");
        cx.simulate_prompt_answer("Close");
        drop(file);
    }

    #[gpui::test]
    fn images_over_the_provider_limit_are_refused_before_confirmation(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, _, _, cx) = open_chat(cx, Some(fake.clone()), None);
        let mut big = PNG.to_vec();
        big.resize(100, 0);
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Png,
            big,
        )));
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        let (_, detail) = cx.pending_prompt().expect("size dialog");
        assert!(detail.contains("64 B"), "{detail}");
        assert_eq!(fake.calls(), 0);
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        let feedback = chat.read_with(cx, |chat, _| chat.prompt_feedback.clone());
        assert!(feedback.is_none(), "{feedback:?}");
    }

    #[gpui::test]
    fn cancelling_an_upload_is_reported_in_a_dialog(cx: &mut TestAppContext) {
        let fake = Arc::new(FakeUploader::succeeding(URL));
        let (chat, input, _, cx) = open_chat(cx, Some(fake.clone()), None);
        cx.simulate_input("draft");
        cx.write_to_clipboard(image_clipboard());
        cx.dispatch_action(crate::input::Paste);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Upload");
        // Background work runs inline in tests, so a real upload would end
        // at once. Enter the uploading phase by hand instead and cancel in it;
        // the answered confirmation then finds nothing left to start.
        let job = chat.update(cx, |chat, _| chat.attachments.confirm());
        assert!(job.is_some(), "the confirmed upload must be running");
        assert!(chat.read_with(cx, |chat, _| chat.attachments.uploading().is_some()));
        chat.update_in(cx, |chat, window, cx| chat.cancel_upload(window, cx));
        // The notice waits for the answered confirmation to be handled.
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
                .dispatch(cayenchat_app::Command::SelectServerAt(0));
        });
        cx.run_until_parked();
        cx.simulate_prompt_answer("Upload");
        cx.run_until_parked();
        assert_eq!(draft(&input, cx), URL.to_owned());
        let server_inputs = chat.read_with(cx, |chat, _| {
            chat.inputs
                .iter()
                .filter(|(key, _)| matches!(key, Selection::Server(_)))
                .map(|(_, input)| input.clone())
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
        let (_, detail) = cx.pending_prompt().unwrap();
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
        let (_, detail) = cx.pending_prompt().unwrap();
        assert!(detail.contains("dropped.png"), "{detail}");
        cx.simulate_prompt_answer("Upload");
        cx.run_until_parked();
        assert_eq!(fake.uploaded_names(), ["dropped.png"]);
        assert_eq!(draft(&input, cx), URL.to_owned());
    }
}
