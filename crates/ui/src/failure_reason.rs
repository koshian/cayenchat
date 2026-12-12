// SPDX-License-Identifier: GPL-3.0-only
//! The reason of a failed link or send in the user's language. The IRC core
//! and upload crates give a fixed English text for what they classify; the
//! catalog (`localization`) knows nothing of those crates.

use crate::localization::{Key, Localizer};
use cayenchat_irc_core as irc;
use cayenchat_upload as upload;

/// `reason` in the language of `i18n`. Any other reason (a server's own
/// wording) is returned as it is.
pub fn localized(i18n: &Localizer, reason: String) -> String {
    let key = match reason.as_str() {
        irc::REASON_LOST => Key::ReasonLost,
        irc::REASON_CERTIFICATE => Key::ReasonCertificate,
        irc::REASON_TIMEOUT => Key::ReasonTimeout,
        irc::REASON_GENERIC => Key::ReasonGeneric,
        irc::REASON_QUEUE_FULL => Key::ReasonQueueFull,
        upload::NETWORK_TIMEOUT => Key::UploadNetTimeout,
        upload::NETWORK_HOST_NOT_FOUND => Key::UploadNetHostNotFound,
        upload::NETWORK_CONNECTION_FAILED => Key::UploadNetConnectionFailed,
        upload::NETWORK_REPLY_TOO_LARGE => Key::UploadNetReplyTooLarge,
        upload::NETWORK_OTHER => Key::UploadNetOther,
        upload::NOT_SENT_FORMAT => Key::UploadNotSentFormat,
        upload::NOT_SENT_DAMAGED => Key::UploadNotSentDamaged,
        upload::NOT_SENT_UNREADABLE => Key::UploadNotSentUnreadable,
        upload::NOT_SENT_IMAGES_ONLY => Key::UploadNotSentImagesOnly,
        upload::REJECTED_TOO_LARGE => Key::UploadRejectedTooLarge,
        crate::heic::NOT_SENT_NEEDS_EXTENSIONS => Key::UploadNotSentHeicExtensions,
        crate::image_upload::NOT_SENT_ANIMATION => Key::UploadNotSentAnimation,
        crate::image_upload::NOT_SENT_GIF => Key::UploadNotSentGif,
        crate::image_upload::NOT_SENT_SEQUENCE => Key::UploadNotSentSequence,
        crate::image_upload::NOT_SENT_BRANDS => Key::UploadNotSentBrands,
        crate::image_upload::NOT_SENT_RESIZE => Key::UploadNotSentResize,
        _ => return reason,
    };
    i18n.text(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_storage::Language;

    #[test]
    fn classified_reasons_are_translated_and_other_reasons_kept() {
        let japanese = Localizer::bundled_only(Language::Japanese);
        let english = Localizer::bundled_only(Language::English);
        assert_eq!(
            localized(&japanese, irc::REASON_LOST.into()),
            "サーバーとの接続が切れました。"
        );
        assert_eq!(
            localized(&english, irc::REASON_LOST.into()),
            irc::REASON_LOST
        );
        for localizer in [&japanese, &english] {
            for reason in [
                irc::REASON_CERTIFICATE,
                irc::REASON_TIMEOUT,
                irc::REASON_GENERIC,
                irc::REASON_QUEUE_FULL,
                upload::NETWORK_TIMEOUT,
                upload::NETWORK_HOST_NOT_FOUND,
                upload::NETWORK_CONNECTION_FAILED,
                upload::NETWORK_REPLY_TOO_LARGE,
                upload::NETWORK_OTHER,
                upload::NOT_SENT_FORMAT,
                upload::NOT_SENT_DAMAGED,
                crate::heic::NOT_SENT_NEEDS_EXTENSIONS,
            ] {
                let shown = localized(localizer, reason.into());
                assert!(
                    !shown.is_empty() && !shown.starts_with("reason_"),
                    "{shown}"
                );
                assert!(!shown.starts_with("upload_n"), "{shown}");
            }
            assert_eq!(
                localized(localizer, "Nickname in use".into()),
                "Nickname in use"
            );
        }
    }
}
