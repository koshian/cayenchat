// SPDX-License-Identifier: MPL-2.0
//! Sending an image or a file from an IRC draft.
//!
//! Paste and drop both hand what was chosen to [`AttachmentFlow::offer`].
//! IRC cannot carry files, so a confirmed image goes to the user's external
//! hosting account, or a file to the connection's FILEHOST, and the returned
//! link is inserted into the draft that was selected when it arrived. The
//! flow never sends a message; the user reviews the draft and sends it.
//! Uploading itself happens outside this module, which only tracks the steps.
//!
//! The target is a type parameter: a chat draft ([`Selection`], the
//! default) or, for an avatar image, the server profile whose avatar URL
//! draft receives the link (which is then published only on request). So is
//! what is sent: an [`Attachment`] by default.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use cayenchat_model::attachment::Attachment;

use crate::Selection;

/// What the application knows about the configured image uploader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploaderReadiness {
    /// No provider is selected.
    NotConfigured,
    /// A provider is selected but no account credential is saved.
    NeedsAccount {
        provider: String,
    },
    Ready {
        provider: String,
    },
}

/// What the user must be shown after offering an attachment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Ask before the image or file leaves the computer.
    Confirm { provider: String },
    /// Guide the user to image upload settings.
    Configure,
    /// Guide the user to reconnect the provider account.
    Reconnect { provider: String },
    /// Another image is awaiting confirmation or uploading.
    Busy,
}

/// An upload the caller must start.
#[derive(Clone, Debug)]
pub struct UploadJob<A = Attachment> {
    pub id: u64,
    pub attachment: A,
    /// Set when this upload is cancelled, so a sender that checks it can stop
    /// sending.
    pub cancelled: Arc<AtomicBool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadFailure {
    Authentication,
    Rejected(String),
    Network(String),
    /// Nothing left the computer; the text says why.
    NotSent(String),
    /// Nothing left the computer: what would be sent is over the limit.
    TooLarge {
        limit: usize,
    },
}

/// The result of an upload the caller finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Completion<T = Selection> {
    /// Insert `url` into the draft of `target`.
    InsertLink { target: T, url: String },
    /// Report the failure; the draft stays as it is.
    Failed {
        provider: String,
        failure: UploadFailure,
    },
    /// The upload was cancelled or superseded; do nothing.
    Ignored,
}

#[derive(Clone, Debug)]
pub enum Phase<T = Selection, A = Attachment> {
    Idle,
    Confirming {
        attachment: A,
        target: T,
        provider: String,
    },
    Uploading {
        id: u64,
        target: T,
        provider: String,
        cancelled: Arc<AtomicBool>,
    },
}

#[derive(Debug)]
pub struct AttachmentFlow<T = Selection, A = Attachment> {
    phase: Phase<T, A>,
    next_id: u64,
}

impl<T, A> Default for AttachmentFlow<T, A> {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            next_id: 1,
        }
    }
}

impl<T: Clone, A> AttachmentFlow<T, A> {
    pub fn phase(&self) -> &Phase<T, A> {
        &self.phase
    }

    /// The provider being uploaded to, while an upload runs.
    pub fn uploading(&self) -> Option<&str> {
        match &self.phase {
            Phase::Uploading { provider, .. } => Some(provider),
            _ => None,
        }
    }

    /// Whether upload `id` is still wanted: running and not cancelled.
    pub fn is_uploading(&self, job: u64) -> bool {
        matches!(self.phase, Phase::Uploading { id, .. } if id == job)
    }

    /// Starts the flow for what is destined for the draft of `target`.
    pub fn offer(&mut self, attachment: A, target: T, readiness: UploaderReadiness) -> Offer {
        if !matches!(self.phase, Phase::Idle) {
            return Offer::Busy;
        }
        match readiness {
            UploaderReadiness::NotConfigured => Offer::Configure,
            UploaderReadiness::NeedsAccount { provider } => Offer::Reconnect { provider },
            UploaderReadiness::Ready { provider } => {
                let offer = Offer::Confirm {
                    provider: provider.clone(),
                };
                self.phase = Phase::Confirming {
                    attachment,
                    target,
                    provider,
                };
                offer
            }
        }
    }

    /// The user declined; nothing is uploaded.
    pub fn decline(&mut self) {
        if matches!(self.phase, Phase::Confirming { .. }) {
            self.phase = Phase::Idle;
        }
    }

    /// The user agreed. Returns the upload to start, once per offer.
    pub fn confirm(&mut self) -> Option<UploadJob<A>> {
        if !matches!(self.phase, Phase::Confirming { .. }) {
            return None;
        }
        let Phase::Confirming {
            attachment,
            target,
            provider,
        } = std::mem::replace(&mut self.phase, Phase::Idle)
        else {
            return None;
        };
        let id = self.next_id;
        self.next_id += 1;
        let cancelled = Arc::new(AtomicBool::new(false));
        self.phase = Phase::Uploading {
            id,
            target,
            provider,
            cancelled: cancelled.clone(),
        };
        Some(UploadJob {
            id,
            attachment,
            cancelled,
        })
    }

    /// Stops waiting for the running upload; its result will be ignored.
    /// Its job is told, but what was sent before it stopped may still reach
    /// the provider.
    pub fn cancel_upload(&mut self) -> bool {
        let Phase::Uploading { cancelled, .. } = &self.phase else {
            return false;
        };
        cancelled.store(true, Ordering::Relaxed);
        self.phase = Phase::Idle;
        true
    }

    pub fn finish(&mut self, id: u64, result: Result<String, UploadFailure>) -> Completion<T> {
        let Phase::Uploading {
            id: current,
            target,
            provider,
            ..
        } = &self.phase
        else {
            return Completion::Ignored;
        };
        if *current != id {
            return Completion::Ignored;
        }
        let completion = match result {
            Ok(url) => Completion::InsertLink {
                target: target.clone(),
                url,
            },
            Err(failure) => Completion::Failed {
                provider: provider.clone(),
                failure,
            },
        };
        self.phase = Phase::Idle;
        completion
    }
}

/// Text to insert at a cursor between `before` and `after` so the link is
/// separated from neighbouring words by single spaces. Nothing is added at the
/// start or end of the text.
pub fn link_insertion(before: Option<char>, after: Option<char>, url: &str) -> String {
    let mut text = String::new();
    if before.is_some_and(|ch| !ch.is_whitespace()) {
        text.push(' ');
    }
    text.push_str(url);
    if after.is_some_and(|ch| !ch.is_whitespace()) {
        text.push(' ');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_model::{
        ConversationId,
        attachment::{Attachment, AttachmentSource},
    };

    fn image() -> Attachment {
        Attachment::image(
            Some("shot.png"),
            b"\x89PNG\r\n\x1a\nxx".to_vec(),
            AttachmentSource::Clipboard,
        )
        .unwrap()
    }

    fn ready() -> UploaderReadiness {
        UploaderReadiness::Ready {
            provider: "ImgBB".into(),
        }
    }

    const TARGET: Selection = Selection::Channel(ConversationId(7));

    #[test]
    fn other_targets_such_as_an_avatar_draft_use_the_same_steps() {
        let mut flow: AttachmentFlow<String> = AttachmentFlow::default();
        assert!(matches!(
            flow.offer(image(), "server-a".into(), ready()),
            Offer::Confirm { .. }
        ));
        assert_eq!(flow.offer(image(), "server-b".into(), ready()), Offer::Busy);
        let job = flow.confirm().unwrap();
        assert_eq!(
            flow.finish(job.id, Ok("https://i.ibb.co/x/a.png".into())),
            Completion::InsertLink {
                target: "server-a".to_owned(),
                url: "https://i.ibb.co/x/a.png".into()
            }
        );
    }

    #[test]
    fn missing_configuration_or_account_guides_the_user() {
        let mut flow = AttachmentFlow::default();
        assert_eq!(
            flow.offer(image(), TARGET, UploaderReadiness::NotConfigured),
            Offer::Configure
        );
        assert_eq!(
            flow.offer(
                image(),
                TARGET,
                UploaderReadiness::NeedsAccount {
                    provider: "ImgBB".into()
                }
            ),
            Offer::Reconnect {
                provider: "ImgBB".into()
            }
        );
        assert!(matches!(flow.phase(), Phase::Idle));
        assert!(flow.confirm().is_none(), "nothing to upload");
    }

    #[test]
    fn declining_uploads_nothing() {
        let mut flow = AttachmentFlow::default();
        assert!(matches!(
            flow.offer(image(), TARGET, ready()),
            Offer::Confirm { .. }
        ));
        flow.decline();
        assert!(flow.confirm().is_none());
        assert!(matches!(flow.phase(), Phase::Idle));
    }

    #[test]
    fn confirmed_upload_inserts_link_into_the_original_draft_once() {
        let mut flow = AttachmentFlow::default();
        flow.offer(image(), TARGET, ready());
        let job = flow.confirm().unwrap();
        assert_eq!(job.attachment.name, "shot.png");
        assert!(flow.confirm().is_none(), "one upload per offer");
        assert_eq!(flow.uploading(), Some("ImgBB"));
        // A second paste during the upload does not start another one.
        assert_eq!(flow.offer(image(), TARGET, ready()), Offer::Busy);
        assert_eq!(
            flow.finish(job.id, Ok("https://i.example/x.png".into())),
            Completion::InsertLink {
                target: TARGET,
                url: "https://i.example/x.png".into()
            }
        );
        assert_eq!(
            flow.finish(job.id, Ok("https://i.example/x.png".into())),
            Completion::Ignored
        );
    }

    #[test]
    fn failures_and_cancellation_leave_the_draft_alone() {
        let mut flow = AttachmentFlow::default();
        flow.offer(image(), TARGET, ready());
        let job = flow.confirm().unwrap();
        assert_eq!(
            flow.finish(job.id, Err(UploadFailure::Authentication)),
            Completion::Failed {
                provider: "ImgBB".into(),
                failure: UploadFailure::Authentication
            }
        );
        flow.offer(image(), TARGET, ready());
        let job = flow.confirm().unwrap();
        assert!(!job.cancelled.load(Ordering::Relaxed));
        assert!(flow.cancel_upload());
        assert!(job.cancelled.load(Ordering::Relaxed), "the job is told");
        assert_eq!(
            flow.finish(job.id, Ok("https://late".into())),
            Completion::Ignored
        );
        assert!(!flow.cancel_upload());
    }

    #[test]
    fn links_are_spaced_from_surrounding_text() {
        assert_eq!(link_insertion(None, None, "u"), "u");
        assert_eq!(link_insertion(Some('a'), None, "u"), " u");
        assert_eq!(link_insertion(None, Some('b'), "u"), "u ");
        assert_eq!(link_insertion(Some(' '), Some(' '), "u"), "u");
        assert_eq!(link_insertion(Some('a'), Some('b'), "u"), " u ");
    }
}
