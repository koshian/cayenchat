// SPDX-License-Identifier: GPL-3.0-only
use super::ChatWindow;
use crate::support::{click_checkbox_box, press_and_release};
use gpui::{ClipboardItem, Context, TestAppContext, Window};

fn install_globals(cx: &mut TestAppContext, confirm: bool) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
        cx.set_global(crate::input::ConfirmMultilinePaste(confirm));
    });
}

fn lines_shown(chat: &ChatWindow, cx: &gpui::App) -> Vec<String> {
    let prompt = chat.paste_prompt.as_ref().unwrap();
    prompt
        .body()
        .read(cx)
        .text()
        .split('\n')
        .map(str::to_owned)
        .collect()
}

/// Pastes three lines (CRLF, an empty one, a trailing break) into the draft
/// of the only channel.
fn paste_lines(chat: &mut ChatWindow, window: &mut Window, cx: &mut Context<ChatWindow>) {
    cx.write_to_clipboard(ClipboardItem::new_string("one\r\ntwo\n\nthree\n".into()));
    let id = chat.state.read(cx).conversations()[0].id;
    chat.state
        .as_mut(cx)
        .dispatch(cayenchat_app::Command::SelectChannel(id));
    let input = chat.draft_for(chat.state.read(cx).selection(), cx);
    input.update(cx, |input, cx| input.paste_clipboard(window, cx));
}

#[gpui::test]
fn a_multiline_paste_is_joined_with_spaces_when_switched_off(cx: &mut TestAppContext) {
    install_globals(cx, false);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update_in(cx, |chat, window, cx| {
        paste_lines(chat, window, cx);
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, _, cx| {
        let input = chat.draft_for(chat.state.read(cx).selection(), cx);
        // One space per line break, an empty line included.
        assert_eq!(input.read(cx).text(), "one two  three ");
        assert!(chat.paste_prompt.is_none());
    });
}

fn drive_dialog(chat: &mut ChatWindow, window: &mut Window, cx: &mut Context<ChatWindow>) {
    let input = chat.draft_for(chat.state.read(cx).selection(), cx);
    assert_eq!(input.read(cx).text(), "", "nothing inserted");
    assert_eq!(lines_shown(chat, cx), ["one", "two", "", "three"]);
    let quote = chat.paste_prompt.as_ref().unwrap().quote.clone();
    assert_eq!(quote.read(cx).text(), ">");
    // One button: it adds a level, then removes it again.
    chat.toggle_paste_quote(cx);
    assert_eq!(lines_shown(chat, cx), ["> one", "> two", "", "> three"]);
    chat.toggle_paste_quote(cx);
    assert_eq!(lines_shown(chat, cx), ["one", "two", "", "three"]);
    chat.remove_empty_paste_lines(cx);
    assert_eq!(lines_shown(chat, cx), ["one", "two", "three"]);
    // Not connected: the question stays open with the reason.
    chat.confirm_paste_prompt(window, cx);
    assert!(chat.paste_prompt.as_ref().unwrap().error().is_some());
    chat.close_paste_prompt(window, cx);
    assert!(chat.paste_prompt.is_none());
}

#[gpui::test]
fn a_multiline_paste_opens_the_dialog_when_switched_on(cx: &mut TestAppContext) {
    install_globals(cx, true);
    let mut settings = crate::settings_with_channels("#a");
    // The window sets the global from the saved settings.
    settings.confirm_multiline_paste = true;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update_in(cx, paste_lines);
    cx.run_until_parked();
    chat.update_in(cx, drive_dialog);
}

#[gpui::test]
fn a_multiline_paste_keeps_its_target_before_the_next_frame(cx: &mut TestAppContext) {
    install_globals(cx, true);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.confirm_multiline_paste = true;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update_in(cx, |chat, window, cx| {
        let channels = chat.state.read(cx).conversations();
        let (a, b) = (channels[0].id, channels[1].id);
        chat.dispatch(cayenchat_app::Command::SelectChannel(a), window, cx);
        let input = chat.draft_for(chat.state.read(cx).selection(), cx);
        chat.draft_input.update(cx, |_, cx| {
            cx.emit(crate::draft_input::DraftInputEvent::MultilinePaste(
                input,
                "one\ntwo".into(),
            ));
        });
        chat.dispatch(cayenchat_app::Command::SelectChannel(b), window, cx);
        // GPUI drains events and deferred callbacks before drawing dirty windows.
        let renders = chat.window_renders;
        let view = cx.entity();
        cx.defer(move |cx| {
            let chat = view.read(cx);
            assert_eq!(chat.window_renders, renders);
            assert_eq!(chat.paste_prompt.as_ref().unwrap().conversation(), a);
        });
    });
}

#[gpui::test]
fn a_clipboard_file_fallback_cannot_reach_a_different_draft(cx: &mut TestAppContext) {
    install_globals(cx, false);
    let settings = crate::settings_with_channels("#a,#b");
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let paste = |chat: &ChatWindow, cx: &mut Context<ChatWindow>| {
        let input = chat.draft_for(chat.state.read(cx).selection(), cx);
        input.update(cx, |_, cx| {
            cx.emit(crate::input::ClipboardImagePaste(
                ClipboardItem::new_string("fallback".into()),
            ));
        });
    };
    chat.update_in(cx, |chat, window, cx| {
        let channels = chat.state.read(cx).conversations();
        let (a, b) = (channels[0].id, channels[1].id);
        chat.dispatch(cayenchat_app::Command::SelectChannel(a), window, cx);
        paste(chat, cx);
        chat.dispatch(cayenchat_app::Command::SelectChannel(b), window, cx);
    });
    cx.run_until_parked();
    let second = chat.update_in(cx, |chat, _, cx| {
        let input = chat.draft_for(chat.state.read(cx).selection(), cx);
        assert!(input.read(cx).text().is_empty());
        paste(chat, cx);
        input
    });
    second.read_with(cx, |input, _| assert_eq!(input.text(), "fallback"));
}

/// Lines added in the editor after the dialog opened are checked again when
/// sending, before any connection is asked.
#[gpui::test]
fn too_many_lines_cannot_be_sent(cx: &mut TestAppContext) {
    install_globals(cx, true);
    let mut settings = crate::settings_with_channels("#a");
    settings.confirm_multiline_paste = true;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update_in(cx, paste_lines);
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        let many = vec!["x"; super::paste_dialog::MAX_LINES + 1].join("\n");
        chat.paste_prompt
            .as_ref()
            .unwrap()
            .body()
            .update(cx, |body, cx| body.replace_text(&many, cx));
        chat.confirm_paste_prompt(window, cx);
        let error = chat.paste_prompt.as_ref().unwrap().error().unwrap();
        assert!(error.contains("100") && error.contains("101"), "{error}");
    });
}

/// A paste keeps the conversation ID it was opened in. If that ID becomes
/// history-only while the dialog is open, confirming must not resolve the
/// row's old display name to the renamed peer's current route.
#[gpui::test]
fn a_paste_from_a_history_only_dm_is_not_sent_to_its_replacement(cx: &mut TestAppContext) {
    install_globals(cx, true);
    let mut settings = crate::settings_with_channels("#a");
    settings.confirm_multiline_paste = true;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update_in(cx, |chat, window, cx| {
        let network = chat.state.read(cx).networks()[0].id;
        let old_bob = chat
            .conversation_ids
            .peer(&mut chat.state.as_mut(cx), network, "bob")
            .unwrap();
        let carol = chat
            .conversation_ids
            .peer(&mut chat.state.as_mut(cx), network, "carol")
            .unwrap();
        chat.ensure_inputs(cx);
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(old_bob));
        let input = chat.draft_for(chat.state.read(cx).selection(), cx);
        chat.open_paste_prompt(&input, "one\ntwo", window, cx);

        chat.conversation_ids
            .renamed_peer(chat.state.read(cx), network, "carol", "bob");
        let from = chat.state.read(cx).name_rule(network).fold("carol");
        let to = chat.state.read(cx).name_rule(network).fold("bob");
        chat.state
            .as_mut(cx)
            .rename_private(network, &from, &to, "bob");

        chat.confirm_paste_prompt(window, cx);
        let prompt = chat.paste_prompt.as_ref().unwrap();
        assert!(prompt.error().is_some());
        assert_eq!(chat.conversation_ids.peer_name(network, old_bob), None);
        assert_eq!(chat.conversation_ids.peer_name(network, carol), Some("bob"));
    });
}

/// The question opens on Send. After a press on the checkbox's own box, Space
/// is the box's row's, drawn natively or as the fallback: it sends nothing.
#[gpui::test]
fn space_after_a_click_on_the_box_toggles_it_and_sends_nothing(cx: &mut TestAppContext) {
    for native in [false, true] {
        install_globals(cx, true);
        if native {
            cx.update(crate::settings_theme::tests::use_native_preset);
        }
        let mut settings = crate::settings_with_channels("#a");
        settings.confirm_multiline_paste = true;
        let (chat, cx) =
            cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
        chat.update_in(cx, paste_lines);
        cx.run_until_parked();
        let state = |cx: &mut gpui::VisualTestContext| {
            chat.read_with(cx, |chat, _| {
                let prompt = chat.paste_prompt.as_ref().expect("the question stays");
                // Sending while offline would leave the reason here.
                assert_eq!(prompt.error(), None);
                prompt.notice()
            })
        };
        click_checkbox_box(cx, "paste-dialog-notice");
        assert!(state(cx), "native={native}");
        press_and_release(cx, "space");
        assert!(!state(cx), "native={native}");
        assert_eq!(cx.debug_bounds("native-checkbox-row").is_some(), native);
    }
}
