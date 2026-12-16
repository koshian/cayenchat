// SPDX-License-Identifier: GPL-3.0-only
//! CayenChat adapters around the shared text input.

pub use cayenchat_ui_common::input::*;
use cayenchat_ui_common::input::{Edit, platform_edit_keys};
use gpui::{App, KeyBinding};

/// CayenChat's preference for shortening pasted Amazon links.
pub struct ShortenPastedAmazon(pub bool);
impl gpui::Global for ShortenPastedAmazon {}

/// CayenChat's preference for confirming multiline draft pastes.
pub struct ConfirmMultilinePaste(pub bool);
impl gpui::Global for ConfirmMultilinePaste {}

pub fn menu_labels(i18n: &crate::localization::Localizer) -> MenuLabels {
    use crate::localization::Key;
    MenuLabels::new([
        i18n.text(Key::MenuUndo),
        i18n.text(Key::MenuRedo),
        i18n.text(Key::MenuCut),
        i18n.text(Key::MenuCopy),
        i18n.text(Key::MenuPaste),
        i18n.text(Key::InputMenuDelete),
        i18n.text(Key::MenuSelectAll),
        i18n.text(Key::ToolbarUpload),
        i18n.text(Key::InputMenuClear),
    ])
}

pub fn settings_field(
    placeholder: &str,
    value: &str,
    secret: bool,
    cx: &mut gpui::Context<TextInput>,
) -> TextInput {
    let mut input = TextInput::new_settings_field(placeholder, value, secret, cx);
    input.set_palette_resolver(crate::settings_theme::input_palette_shared);
    input.set_settings_appearance(crate::settings_theme::input_appearance);
    input
}

/// Adds the platform's Emacs editing bindings to the settings Kit input.
pub fn bind_kit_keys(emacs: bool, cx: &mut App) {
    let predicate = std::rc::Rc::new(
        gpui::KeyBindingContextPredicate::parse("Input").expect("a valid key context"),
    );
    let bindings: Vec<KeyBinding> = platform_edit_keys(emacs)
        .iter()
        .filter_map(|&(keys, edit)| {
            let action = kit_action(edit)?;
            KeyBinding::load(keys, action, Some(predicate.clone()), false, None, cx).ok()
        })
        .collect();
    cx.bind_keys(bindings);
}

fn kit_action(edit: Edit) -> Option<Box<dyn gpui::Action>> {
    use gpui_component::input as kit;
    Some(match edit {
        Edit::Home => Box::new(kit::MoveHome),
        Edit::End => Box::new(kit::MoveEnd),
        Edit::Left => Box::new(kit::MoveLeft),
        Edit::Right => Box::new(kit::MoveRight),
        Edit::SelectHome => Box::new(kit::SelectToStartOfLine),
        Edit::SelectEnd => Box::new(kit::SelectToEndOfLine),
        Edit::WordLeft => Box::new(kit::MoveToPreviousWord),
        Edit::WordRight => Box::new(kit::MoveToNextWord),
        Edit::SelectWordLeft => Box::new(kit::SelectToPreviousWordStart),
        Edit::SelectWordRight => Box::new(kit::SelectToNextWordEnd),
        Edit::Backspace => Box::new(kit::Backspace),
        Edit::Delete => Box::new(kit::Delete),
        Edit::DeleteToEnd => Box::new(kit::DeleteToEndOfLine),
        Edit::DeleteToBeginning => Box::new(kit::DeleteToBeginningOfLine),
        Edit::DeleteWordBackward => Box::new(kit::DeleteToPreviousWordStart),
        Edit::DeleteWordForward => Box::new(kit::DeleteToNextWordEnd),
        Edit::Cut => Box::new(kit::Cut),
        Edit::Paste => Box::new(kit::Paste),
        Edit::SelectAll => Box::new(kit::SelectAll),
        Edit::SelectLeft
        | Edit::SelectRight
        | Edit::DeleteLine
        | Edit::DeleteWhitespace
        | Edit::CollapseWhitespace => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kit_key_table_has_an_action_or_an_explicit_gap() {
        let missing: Vec<_> = platform_edit_keys(true)
            .iter()
            .filter(|(_, edit)| kit_action(*edit).is_none())
            .map(|(keys, edit)| (*keys, *edit))
            .collect();
        assert!(missing.iter().all(|(_, edit)| matches!(
            edit,
            Edit::SelectLeft
                | Edit::SelectRight
                | Edit::DeleteLine
                | Edit::DeleteWhitespace
                | Edit::CollapseWhitespace
        )));
    }
}
