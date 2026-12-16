// SPDX-License-Identifier: GPL-3.0-only
//! CayenChat adapters around the shared text input.

pub use cayenchat_ui_common::input::*;
use cayenchat_ui_common::input::{Edit, platform_edit_keys};
use gpui::{App, KeyBinding};

/// Start of the IRC nickname token before the caret.
pub fn completion_start(text: &str, cursor: usize) -> usize {
    text[..cursor]
        .char_indices()
        .rev()
        .find(|(_, ch)| !ch.is_alphanumeric() && !"_-[]\\`^{}|".contains(*ch))
        .map(|(index, ch)| index + ch.len_utf8())
        .unwrap_or(0)
}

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
    use gpui::{AppContext as _, ClipboardItem, Focusable as _, prelude::*};

    #[cfg(any(target_os = "macos", unix_desktop))]
    fn focused_kit_input(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::Entity<gpui_component::input::InputState>,
        &mut gpui::VisualTestContext,
    ) {
        use gpui_component::input::{Input, InputState};

        struct Host(gpui::Entity<InputState>);
        impl gpui::Render for Host {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                gpui::div().w(gpui::px(300.)).child(Input::new(&self.0))
            }
        }

        cx.update(|cx| {
            cx.set_global(crate::theme::Theme::new(
                cayenchat_storage::ThemeMode::Light,
                gpui::WindowAppearance::Light,
                &cayenchat_storage::Appearance::default(),
            ));
            cx.set_global(crate::ShortcutPrefs {
                text_keys: crate::TextKeyTheme::Emacs,
                ..Default::default()
            });
            crate::settings_theme::sync_kit(cx);
            crate::rebind_shortcuts(cx);
        });
        let (host, cx) = cx.add_window_view(|window, cx| {
            let state = cx.new(|cx| InputState::new(window, cx));
            state.update(cx, |state, cx| state.set_value("abcdef", window, cx));
            Host(state)
        });
        let state = host.read_with(cx, |host, _| host.0.clone());
        state.update_in(cx, |state, window, cx| state.focus(window, cx));
        cx.run_until_parked();
        (state, cx)
    }

    #[test]
    fn nickname_completion_starts_at_the_current_irc_token() {
        assert_eq!(completion_start("hi, alice", 9), 4);
        assert_eq!(completion_start("日本語 alice", 14), 10);
    }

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

    #[cfg(any(target_os = "macos", unix_desktop))]
    #[gpui::test]
    fn kit_editing_keys_survive_a_full_shortcut_rebind(cx: &mut gpui::TestAppContext) {
        let (state, cx) = focused_kit_input(cx);
        cx.update(|_, cx| crate::rebind_shortcuts(cx));
        cx.simulate_keystrokes("backspace");
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "abcde"
        );
        cx.simulate_keystrokes("ctrl-a ctrl-d");
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "bcde"
        );
    }

    const LONG_AMAZON: &str = "https://www.amazon.co.jp/SomeProduct/dp/B012345678/ref=sr_1_1?keywords=example&qid=1234567890123&sr=8-1";
    const SHORT_AMAZON: &str = "https://www.amazon.co.jp/dp/B012345678";

    #[gpui::test]
    fn shortening_a_pasted_amazon_link_takes_one_undo_to_restore_it(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(crate::theme::Theme::new(
                cayenchat_storage::ThemeMode::Light,
                gpui::WindowAppearance::Light,
                &cayenchat_storage::Appearance::default(),
            ));
            cx.set_global(crate::paste_hooks::hooks());
            cx.set_global(ShortenPastedAmazon(true));
            crate::input::bind_keys(false, cx);
        });
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new_live("", cx));
        cx.write_to_clipboard(ClipboardItem::new_string(LONG_AMAZON.into()));
        input.update_in(cx, |input, window, cx| {
            window.focus(&input.focus_handle(cx), cx);
            input.paste_clipboard(window, cx);
        });
        cx.run_until_parked();
        input.update_in(cx, |input, window, cx| {
            assert_eq!(input.text(), SHORT_AMAZON);
            assert!(input.can_undo());
            window.focus(&input.focus_handle(cx), cx);
            window.dispatch_action(Box::new(Undo), cx);
        });
        cx.run_until_parked();
        input.read_with(cx, |input, _| assert_eq!(input.text(), LONG_AMAZON));
    }
}
