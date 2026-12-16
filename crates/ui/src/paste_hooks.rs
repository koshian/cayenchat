// SPDX-License-Identifier: GPL-3.0-only
//! What the chat window hands to the text input for pasting: the clipboard
//! rules of attachments, the Amazon link shortening and the spacing of an
//! inserted link. The input itself knows none of them (`input::PasteHooks`).

use gpui::ClipboardItem;

/// The hooks of the chat window, installed once at start-up.
pub fn hooks() -> crate::input::PasteHooks {
    crate::input::PasteHooks {
        shorten_link,
        confirm_multiline,
        link_insertion: cayenchat_app::attachments::link_insertion,
        takes_attachment: |_, attachments, draft, item| {
            attachments && (pastes_as_image(item) || (draft && clipboard_file(item).is_some()))
        },
    }
}

fn shorten_link(cx: &gpui::App, text: &str) -> Option<String> {
    cx.try_global::<crate::input::ShortenPastedAmazon>()
        .is_some_and(|setting| setting.0)
        .then(|| cayenchat_app::amazon::shorten_pasted(text))
        .flatten()
}

fn confirm_multiline(cx: &gpui::App, _: &str) -> bool {
    cx.try_global::<crate::input::ConfirmMultilinePaste>()
        .is_some_and(|setting| setting.0)
}

/// The first image in a clipboard item, if any.
pub fn clipboard_image(item: &ClipboardItem) -> Option<&gpui::Image> {
    item.entries().iter().find_map(|entry| match entry {
        gpui::ClipboardEntry::Image(image) => Some(image),
        _ => None,
    })
}

/// The file list the system offered (not text that looks like a path) when
/// it is one local file named like an image. The content is still checked
/// when the file is read. A network path (UNC) is never taken.
pub fn clipboard_image_file(item: &ClipboardItem) -> Option<&gpui::ExternalPaths> {
    clipboard_file(item).filter(|files| files.paths().iter().all(|p| is_image_file_name(p)))
}

/// The file list the system offered when it is one local file, whatever its
/// name. A network path (UNC) is never taken.
pub fn clipboard_file(item: &ClipboardItem) -> Option<&gpui::ExternalPaths> {
    item.entries().iter().find_map(|entry| match entry {
        gpui::ClipboardEntry::ExternalPaths(files) => match files.paths() {
            [path] if !is_network_path(path) => Some(files),
            _ => None,
        },
        _ => None,
    })
}

fn is_image_file_name(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        cayenchat_model::attachment::ImageFormat::FILE_EXTENSIONS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(e))
    })
}

fn is_network_path(path: &std::path::Path) -> bool {
    let text = path.to_string_lossy();
    // Windows reads `/` as `\`, so the two leading characters may be mixed.
    let mut chars = text.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('\\' | '/'), Some('\\' | '/'))
    )
}

/// Whether Paste in an attachment-capable input takes the clipboard as an
/// image: image data first, else a single image file.
fn pastes_as_image(item: &ClipboardItem) -> bool {
    clipboard_image(item).is_some() || clipboard_image_file(item).is_some()
}

#[cfg(test)]
mod tests {
    /// The shared UI parts (catalog, text input, dialog pieces) name no IRC,
    /// upload, app or chat window code; what they need comes from the caller.
    #[test]
    fn shared_ui_parts_do_not_depend_on_chat_code() {
        for (name, source) in [
            ("localization.rs", include_str!("localization.rs")),
            ("input.rs", include_str!("input.rs")),
            ("dialog.rs", include_str!("dialog.rs")),
        ] {
            let code = source.split("#[cfg(test)]").next().unwrap();
            for forbidden in [
                "cayenchat_irc_core",
                "cayenchat_upload",
                "cayenchat_app",
                "ChatWindow",
                "model::attachment",
            ] {
                assert!(!code.contains(forbidden), "{name} names {forbidden}");
            }
        }
    }
}
