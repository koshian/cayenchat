// SPDX-License-Identifier: GPL-3.0-only
//! The confirmation before an image leaves the computer, drawn in the chat
//! window (#1332).
//!
//! It starts from the saved longest side and JPEG quality; changing them here
//! is for this upload alone and writes no setting. The image is converted in
//! the background for the choices shown, and what that made is what the dialog
//! describes and what Upload sends: nothing is converted again, and Upload does
//! nothing until there is such a result. One conversion runs at a time: choices
//! made meanwhile are converted when it ends. Cancel (or Escape) sends nothing.
//!
//! A file that is not an image, which only a connection's FILEHOST takes, is
//! described and sent as it is: there is nothing to choose or convert.

use std::sync::Arc;

use cayenchat_app::attachments::UploadFailure;
use cayenchat_media::resize::Options;
use cayenchat_model::{
    attachment::{Outgoing, format_size},
    display,
};
use cayenchat_storage::{MIN_UPLOAD_JPEG_QUALITY, UPLOAD_JPEG_QUALITY_STEP, UPLOAD_LONG_EDGES};
use cayenchat_upload::{ExternalUploader, FileHostCredential, ImageMetadata};
use gpui::{prelude::*, *};
use gpui_component::select::{Select, SelectEvent, SelectState};

use crate::{
    ChatWindow, FindInLog, FocusNextField, FocusPreviousField, button_order, dialog, heic,
    image_upload::{self, FileHostUpload, Preview, Ready},
    localization::Key,
    settings_theme, theme,
};

const BOX_WIDTH: Pixels = px(460.);
const SELECT_WIDTH: Pixels = px(240.);
const LABEL_WIDTH: Pixels = px(140.);
/// Most characters of the file name shown.
const NAME_CHARS: usize = 80;

type Choices = Entity<SelectState<Vec<SharedString>>>;

pub(crate) struct UploadDialog {
    uploader: Arc<dyn ExternalUploader>,
    provider: String,
    attachment: Outgoing,
    /// The choices of this upload.
    pub(crate) options: Options,
    pub(crate) filehost: Option<FileHostUpload>,
    target: cayenchat_app::Selection,
    pub(crate) strip_metadata: bool,
    sizes: Choices,
    qualities: Choices,
    /// The size of the chosen image, once read.
    pub(crate) original: Option<(u32, u32)>,
    /// The dimensions and length of what was made for `options`.
    pub(crate) made: Option<(Option<(u32, u32)>, usize)>,
    /// What Upload sends, or why nothing can be; `None` while converting.
    pub(crate) ready: Option<Result<Ready, UploadFailure>>,
    /// The running conversion. Closing the dialog drops it with its result.
    converting: Option<Task<()>>,
    cancel: FocusHandle,
    confirm: FocusHandle,
    metadata_toggle: FocusHandle,
    previous: Option<FocusHandle>,
    focus_pending: bool,
    _subscriptions: [Subscription; 2],
}

/// The longest sides offered; the original size comes first.
fn long_edges() -> impl Iterator<Item = Option<u32>> {
    std::iter::once(None).chain(UPLOAD_LONG_EDGES.map(Some))
}

fn qualities() -> impl Iterator<Item = u8> {
    (MIN_UPLOAD_JPEG_QUALITY..=100).step_by(UPLOAD_JPEG_QUALITY_STEP.into())
}

impl ChatWindow {
    /// Asks about `attachment`, which the attachment flow is holding.
    pub(crate) fn open_upload_dialog(
        &mut self,
        uploader: Arc<dyn ExternalUploader>,
        attachment: Outgoing,
        filehost: Option<FileHostUpload>,
        target: cayenchat_app::Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        settings_theme::ensure_kit(cx);
        let provider = uploader.provider().name.to_owned();
        let options = self.upload_options;
        let labels: Vec<SharedString> = long_edges()
            .map(|edge| match edge {
                Some(edge) => format!("{edge} px").into(),
                None => self.i18n.text(Key::ImageMaxLongEdgeOriginal).into(),
            })
            .collect();
        let at = long_edges().position(|edge| edge == options.max_long_edge);
        let sizes = cx.new(|cx| {
            let at = at.map(|row| gpui_component::IndexPath::default().row(row));
            SelectState::new(labels, at, window, cx)
        });
        let labels: Vec<SharedString> = qualities()
            .map(|quality| format!("{quality}%").into())
            .collect();
        let at = qualities().position(|quality| quality == options.jpeg_quality);
        let quality = cx.new(|cx| {
            let at = at.map(|row| gpui_component::IndexPath::default().row(row));
            SelectState::new(labels, at, window, cx)
        });
        let subscriptions = [
            cx.subscribe(&sizes, |this, sizes, _: &SelectEvent<_>, cx| {
                let row = sizes.read(cx).selected_index(cx).map(|at| at.row);
                if let Some(edge) = row.and_then(|row| long_edges().nth(row)) {
                    this.choose_upload(|options| options.max_long_edge = edge, cx);
                }
            }),
            cx.subscribe(&quality, |this, quality, _: &SelectEvent<_>, cx| {
                let row = quality.read(cx).selected_index(cx).map(|at| at.row);
                if let Some(quality) = row.and_then(|row| qualities().nth(row)) {
                    this.choose_upload(|options| options.jpeg_quality = quality, cx);
                }
            }),
        ];
        self.server_menu = None;
        self.close_member_menu(cx);
        self.channel_menu = None;
        self.log_menu = None;
        // A file goes as it is, so it is ready at once.
        let (made, ready) = match &attachment {
            Outgoing::File(file) => (
                Some((None, usize::try_from(file.len).unwrap_or(usize::MAX))),
                Some(Ok(Ready::File(file.clone()))),
            ),
            Outgoing::Image(_) => (None, None),
        };
        self.upload_dialog = Some(UploadDialog {
            uploader,
            provider,
            attachment,
            strip_metadata: filehost
                .as_ref()
                .is_none_or(|filehost| filehost.strip_metadata),
            filehost,
            target,
            options,
            sizes,
            qualities: quality,
            original: None,
            made,
            ready,
            converting: None,
            cancel: cx.focus_handle().tab_stop(true),
            confirm: cx.focus_handle().tab_stop(true),
            metadata_toggle: cx.focus_handle().tab_stop(true),
            previous: window.focused(cx),
            focus_pending: true,
            _subscriptions: subscriptions,
        });
        self.convert_upload(cx);
    }

    pub(crate) fn toggle_filehost_metadata(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.upload_dialog.as_mut() else {
            return;
        };
        if dialog.filehost.is_none() || !matches!(dialog.attachment, Outgoing::Image(_)) {
            return;
        }
        dialog.strip_metadata = !dialog.strip_metadata;
        dialog.made = None;
        dialog.ready = None;
        if dialog.converting.is_none() {
            self.convert_upload(cx);
        }
        cx.notify();
    }

    /// A choice made in the dialog, for this upload only.
    pub(crate) fn choose_upload(
        &mut self,
        change: impl FnOnce(&mut Options),
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.upload_dialog.as_mut() else {
            return;
        };
        let before = dialog.options;
        change(&mut dialog.options);
        if dialog.options != before {
            dialog.made = None;
            dialog.ready = None;
            if dialog.converting.is_none() {
                self.convert_upload(cx);
            }
            cx.notify();
        }
    }

    fn convert_upload(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.upload_dialog.as_mut() else {
            return;
        };
        let Outgoing::Image(attachment) = dialog.attachment.clone() else {
            return;
        };
        let uploader = dialog.uploader.clone();
        let options = dialog.options;
        let strip_metadata = dialog.strip_metadata;
        // FILEHOST takes the picture at its own size; only there is keeping
        // the metadata a choice.
        let resize = dialog.filehost.is_none().then_some(options);
        let metadata = if strip_metadata {
            ImageMetadata::Remove
        } else {
            ImageMetadata::Keep
        };
        let converted = cx.background_spawn(async move {
            image_upload::preview(&*uploader, attachment, resize, metadata, heic::to_jpeg)
        });
        dialog.converting = Some(cx.spawn(async move |this, cx| {
            let preview = converted.await;
            let _ = this.update(cx, |this, cx| {
                this.upload_converted(options, strip_metadata, preview, cx)
            });
        }));
        cx.notify();
    }

    pub(crate) fn upload_converted(
        &mut self,
        options: Options,
        strip_metadata: bool,
        preview: Preview,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.upload_dialog.as_mut() else {
            return;
        };
        dialog.converting = None;
        dialog.original = preview.original.or(dialog.original);
        if dialog.options != options || dialog.strip_metadata != strip_metadata {
            self.convert_upload(cx);
            return;
        }
        dialog.made = preview.made;
        dialog.ready = Some(preview.ready.map(Ready::Image));
        cx.notify();
    }

    /// Sends what the dialog describes; nothing while there is no such thing.
    pub(crate) fn confirm_upload_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready = self
            .upload_dialog
            .as_ref()
            .is_some_and(|dialog| matches!(dialog.ready, Some(Ok(_))));
        if !ready {
            return;
        }
        let Some(dialog) = self.upload_dialog.take() else {
            return;
        };
        if let Some(handle) = &dialog.previous {
            window.focus(handle, cx);
        }
        self.open_next_notice(window, cx);
        let Some(Ok(prepared)) = dialog.ready else {
            return;
        };
        let Some(filehost) = dialog.filehost else {
            self.start_upload(dialog.uploader, prepared, window, cx);
            return;
        };
        // The credential is read now, so one removed while the dialog was
        // open is not sent; the destination is checked again once it is read.
        let reading = if self.filehost_upload_is_current(&filehost) {
            Some(image_upload::filehost_credential(
                &filehost.plan,
                &self.i18n,
                cx,
            ))
        } else {
            None
        };
        let attachment = dialog.attachment;
        let target = dialog.target;
        cx.spawn_in(window, async move |this, cx| {
            let credential = match reading {
                Some(reading) => Some(reading.await),
                None => None,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.send_confirmed_filehost(
                    filehost, credential, prepared, attachment, target, window, cx,
                )
            });
        })
        .detach();
    }

    /// Sends a confirmed FILEHOST upload with the credential just read, when
    /// the confirmation still holds; otherwise the image is offered again for
    /// the destination there is now, and nothing is approved or sent.
    #[allow(clippy::too_many_arguments)]
    fn send_confirmed_filehost(
        &mut self,
        filehost: FileHostUpload,
        credential: Option<Result<Option<FileHostCredential>, String>>,
        prepared: Ready,
        attachment: Outgoing,
        target: cayenchat_app::Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let credential = match credential {
            Some(credential) if self.filehost_upload_is_current(&filehost) => credential,
            _ => {
                self.attachments.decline();
                self.accept_attachment(Ok(attachment), target, window, cx);
                return;
            }
        };
        let credential = match credential {
            Ok(credential) => credential,
            Err(error) => {
                self.attachments.decline();
                self.show_upload_notice(Key::UploadProblemTitle, &error, window, cx);
                return;
            }
        };
        // Another client may have moved the server, or moved it and back,
        // before this window heard of it: the file says what still holds
        // (D119).
        if filehost.plan.announced {
            let file = crate::settings_file::load().ok().flatten();
            let now = file
                .as_ref()
                .and_then(|file| file.profile(&filehost.profile_id))
                .filter(|now| !now.host_differs(&filehost.plan.irc_host));
            let Some(now) = now else {
                self.attachments.decline();
                let notice = self.i18n.text(Key::CredentialDestinationChanged);
                self.show_upload_notice(Key::UploadProblemTitle, &notice, window, cx);
                return;
            };
            // A confirmation that relied on an earlier approval needs it to
            // be there still; one that asks for approval gives it.
            if !filehost.needs_approval && !now.filehost_approved(&filehost.plan) {
                if let Some(profile) = self.saved.profile_mut(&filehost.profile_id) {
                    profile.filehost.approval = None;
                }
                self.attachments.decline();
                self.accept_attachment(Ok(attachment), target, window, cx);
                return;
            }
        }
        if filehost.needs_approval {
            let approve = |settings: &mut cayenchat_storage::Settings| {
                if let Some(profile) = settings.profile_mut(&filehost.profile_id) {
                    profile.approve_filehost(&filehost.plan);
                }
            };
            // Only the approval is taken over: what else the file holds has
            // not been applied to this window.
            approve(&mut self.saved);
            let written = crate::settings_file::update(|settings| {
                approve(settings);
                Ok(())
            });
            if let Err(error) = written {
                self.report(Some(error), cx);
            }
        }
        let uploader = match &self.filehost_override {
            Some(uploader) => uploader.clone(),
            None => cayenchat_upload::connect_filehost(filehost.plan.endpoint, credential),
        };
        self.start_upload(uploader, prepared, window, cx);
    }

    /// Whether `filehost` is still what the server's settings and the same
    /// connection, in the same state, give.
    pub(crate) fn filehost_upload_is_current(&self, filehost: &FileHostUpload) -> bool {
        self.filehost_upload(filehost.network, filehost.image)
            .is_some_and(|(profile, now)| {
                profile.id == filehost.profile_id
                    && now.generation == filehost.generation
                    && now.connected == filehost.connected
                    && now.plan == filehost.plan
            })
    }

    /// Closes the dialog; nothing is uploaded and the draft stays as it is.
    pub(crate) fn cancel_upload_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.upload_dialog.take() {
            self.attachments.decline();
            if let Some(handle) = dialog.previous {
                window.focus(&handle, cx);
            }
            self.open_next_notice(window, cx);
        }
        cx.notify();
    }

    /// Tab / Shift+Tab through the choices and the buttons.
    fn step_upload_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.upload_dialog.as_ref() else {
            return;
        };
        let mut order = Vec::with_capacity(5);
        if dialog.filehost.is_none() {
            order.push(dialog.sizes.focus_handle(cx));
            order.push(dialog.qualities.focus_handle(cx));
        } else if matches!(dialog.attachment, Outgoing::Image(_)) {
            order.push(dialog.metadata_toggle.clone());
        }
        order.push(dialog.cancel.clone());
        order.push(dialog.confirm.clone());
        dialog::step_focus(&order, forward, window, cx);
    }

    /// "5712 × 4284 px, 3.2 MB", or the length alone.
    fn image_description(dimensions: Option<(u32, u32)>, length: usize) -> String {
        match dimensions {
            Some((width, height)) => {
                format!("{width} × {height} px, {}", format_size(length))
            }
            None => format_size(length),
        }
    }

    /// The dialog's title and what it says the upload means. For FILEHOST it
    /// also names the size and the conversation whose draft gets the link.
    pub(crate) fn upload_dialog_question(&self, cx: &App) -> Option<[String; 2]> {
        let dialog = self.upload_dialog.as_ref()?;
        let name = display::shown_line(dialog.attachment.name(), Some(NAME_CHARS));
        let provider = dialog.provider.as_str();
        let title = match dialog.attachment {
            Outgoing::Image(_) => self.i18n.upload_confirm_title(provider),
            Outgoing::File(_) => self
                .i18n
                .format(Key::UploadConfirmFileTitle, &[("provider", provider)]),
        };
        let detail = match dialog.filehost {
            Some(_) => self.i18n.format(
                Key::UploadFilehostDetail,
                &[
                    ("name", &name),
                    ("size", &dialog.attachment.size_text()),
                    ("provider", provider),
                    ("target", &self.upload_target_label(dialog.target, cx)),
                ],
            ),
            None => self.i18n.upload_confirm_detail(&name, provider),
        };
        Some([title, detail])
    }

    /// The conversation a draft belongs to, as the dialog names it:
    /// `#channel (server)`, or the server for its own draft.
    fn upload_target_label(&self, target: cayenchat_app::Selection, cx: &App) -> String {
        let label = match target {
            cayenchat_app::Selection::Channel(channel) => self
                .state
                .read(cx)
                .conversation(channel)
                .map(|conversation| {
                    let server = self.prompt_server_label(conversation.network, cx);
                    format!("{} ({server})", conversation.name)
                }),
            cayenchat_app::Selection::Server(network) => {
                Some(self.prompt_server_label(network, cx))
            }
            cayenchat_app::Selection::None => None,
        };
        display::shown_line(&label.unwrap_or_default(), Some(NAME_CHARS))
    }

    /// The lines saying what was chosen and what would be sent.
    pub(crate) fn upload_dialog_lines(&self) -> Option<[String; 2]> {
        let dialog = self.upload_dialog.as_ref()?;
        let length = match &dialog.attachment {
            Outgoing::Image(image) => image.bytes.len(),
            Outgoing::File(file) => usize::try_from(file.len).unwrap_or(usize::MAX),
        };
        let original = Self::image_description(dialog.original, length);
        let result = match (&dialog.ready, dialog.made) {
            (None, _) => self.i18n.text(Key::UploadDialogProcessing),
            (_, Some((dimensions, length))) => Self::image_description(dimensions, length),
            (_, None) => self.i18n.text(Key::UploadDialogNothing),
        };
        Some([
            self.i18n.upload_dialog_original(&original),
            self.i18n.upload_dialog_result(&result),
        ])
    }

    /// Why nothing can be sent as chosen.
    pub(crate) fn upload_dialog_error(&self) -> Option<String> {
        let dialog = self.upload_dialog.as_ref()?;
        let failure = dialog.ready.as_ref()?.as_ref().err()?.clone();
        Some(image_upload::upload_failure_text(
            &dialog.provider,
            failure,
            &self.i18n,
        ))
    }

    pub(crate) fn render_upload_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.upload_dialog.as_mut()?;
        if dialog.focus_pending {
            dialog.focus_pending = false;
            window.focus(&dialog.confirm, cx);
        }
        let theme = theme::current(cx);
        let [original, result] = self.upload_dialog_lines()?;
        let error = self.upload_dialog_error();
        let [title, detail] = self.upload_dialog_question(cx)?;
        let dialog = self.upload_dialog.as_ref()?;
        let ready = matches!(dialog.ready, Some(Ok(_)));
        let confirm = dialog::confirm_button(
            "upload-dialog-confirm",
            self.i18n.text(Key::UploadConfirm),
            &dialog.confirm,
            &theme,
            |this, window, cx| this.confirm_upload_dialog(window, cx),
            cx,
        )
        .when(!ready, |button| button.opacity(0.5).cursor_default());
        let cancel = dialog::cancel_button(
            "upload-dialog-cancel",
            self.i18n.text(Key::Cancel),
            &dialog.cancel,
            &theme,
            |this, window, cx| this.cancel_upload_dialog(window, cx),
            cx,
        );
        let choice = |label: Key, select: &Choices| {
            let label = self.i18n.text(label);
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(LABEL_WIDTH).child(label.clone()))
                .child(
                    div().w(SELECT_WIDTH).child(
                        Select::new(select)
                            .accessibility_label(label)
                            .w(SELECT_WIDTH),
                    ),
                )
        };
        let destination = dialog
            .filehost
            .as_ref()
            .map(|filehost| &filehost.plan)
            .map(|plan| {
                let endpoint = display::shown_line(&plan.endpoint, None);
                self.i18n
                    .format(Key::UploadFilehostDestination, &[("endpoint", &endpoint)])
            });
        let authentication = dialog
            .filehost
            .as_ref()
            .map(|filehost| &filehost.plan)
            .map(|plan| {
                self.i18n
                    .text(if plan.auth == cayenchat_storage::FileHostAuth::None {
                        Key::UploadFilehostNoAuth
                    } else {
                        Key::UploadFilehostAuthSent
                    })
            });
        let approval_notice = dialog
            .filehost
            .as_ref()
            .filter(|filehost| filehost.needs_approval)
            .map(|_| self.i18n.text(Key::UploadFilehostFirstUse));
        let image = matches!(dialog.attachment, Outgoing::Image(_));
        let metadata_note = (dialog.filehost.is_some() && !image)
            .then(|| self.i18n.text(Key::UploadDialogMetadataNotApplied));
        let metadata_button = dialog.filehost.as_ref().filter(|_| image).map(|_| {
            let state = self.i18n.text(if dialog.strip_metadata {
                Key::On
            } else {
                Key::Off
            });
            let label = self
                .i18n
                .format(Key::UploadDialogStripMetadata, &[("state", &state)]);
            settings_theme::button("upload-dialog-strip-metadata", false, cx)
                .track_focus(&dialog.metadata_toggle)
                .child(label)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_filehost_metadata(cx)))
        });
        let height = (window.viewport_size().height - px(32.)).max(px(0.));
        Some(
            dialog::overlay("upload-dialog", &theme)
                .key_context("UploadDialog")
                .on_action(cx.listener(|this, _: &FocusNextField, window, cx| {
                    this.step_upload_focus(true, window, cx);
                }))
                .on_action(cx.listener(|this, _: &FocusPreviousField, window, cx| {
                    this.step_upload_focus(false, window, cx);
                }))
                .on_action(|_: &FindInLog, _, cx| cx.stop_propagation())
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.cancel_upload_dialog(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    dialog::dialog_box(&theme)
                        .id("upload-dialog-box")
                        .debug_selector(|| "upload-dialog-box".into())
                        .w(dialog::box_width(BOX_WIDTH, window))
                        .max_h(height)
                        .overflow_y_scroll()
                        .child(div().font_weight(FontWeight::BOLD).child(title))
                        .child(div().child(detail))
                        .when_some(destination, |d, destination| {
                            d.child(div().child(destination))
                        })
                        .when_some(authentication, |d, authentication| {
                            d.child(div().child(authentication))
                        })
                        .when_some(approval_notice, |d, notice| d.child(div().child(notice)))
                        .child(div().child(original))
                        .when(dialog.filehost.is_none(), |d| {
                            d.child(choice(Key::ImageMaxLongEdge, &dialog.sizes))
                                .child(choice(Key::ImageJpegQuality, &dialog.qualities))
                        })
                        .when_some(metadata_button, |d, button| d.child(button))
                        .when_some(metadata_note, |d, note| d.child(div().child(note)))
                        .when(image, |d| {
                            d.child(div().child(self.i18n.text(Key::UploadDialogOnce)))
                        })
                        .child(div().child(result))
                        .when_some(error, |d, error| {
                            d.child(div().text_color(theme.warning).child(error))
                        })
                        .child(
                            button_order::row(div().flex().gap_2())
                                .child(confirm)
                                .child(cancel),
                        ),
                )
                .into_any_element(),
        )
    }
}
