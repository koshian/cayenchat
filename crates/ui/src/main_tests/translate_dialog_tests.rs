// SPDX-License-Identifier: GPL-3.0-only
use super::{ChatWindow, ShortcutPrefs, apply_shortcuts};
use crate::translate_dialog::{AUTO_UPDATE_DELAY, Progress};
use crate::translate_pair::{self, Side};
use cayenchat_storage::credentials::MemoryBackend;
use cayenchat_storage::{CredentialBackendKind, CredentialStore};
use cayenchat_storage::{NoticeKey, SendKey, Settings, TranslateSendKey};
use cayenchat_translate::daemon::KeyStatus;
use cayenchat_translate::{Error, Language, ModelId, Translator};
use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn settings(send_key: SendKey, notice_key: NoticeKey, translate: TranslateSendKey) -> Settings {
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    settings.send_key = send_key;
    settings.notice_key = notice_key;
    settings.translate_send_key = translate;
    settings.experimental.translation = true;
    settings
}

/// A chat window with a draft, a translator that answers `<target code>:<text>`
/// (`auto:` without a target) and counts its calls, and the translate key bound.
fn open_chat(
    cx: &mut TestAppContext,
    settings: Settings,
    calls: Arc<AtomicUsize>,
) -> (Entity<ChatWindow>, &mut VisualTestContext) {
    open_chat_recording(cx, settings, calls, Arc::default())
}

/// Like [`open_chat`], and every request's model is pushed to `models`.
fn open_chat_recording(
    cx: &mut TestAppContext,
    settings: Settings,
    calls: Arc<AtomicUsize>,
    models: Arc<Mutex<Vec<Option<ModelId>>>>,
) -> (Entity<ChatWindow>, &mut VisualTestContext) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
        apply_shortcuts(ShortcutPrefs::from(&settings), cx);
    });
    cx.executor().allow_parking();
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        chat.translation.force_ready();
        chat.translation
            .use_translator(Translator::from_fn(move |request, cancel| {
                calls.fetch_add(1, Ordering::SeqCst);
                models.lock().unwrap().push(request.model);
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                match request.text.as_str() {
                    "FAIL" => Err(Error::Engine("test failure".into())),
                    "SERVER_FAIL" => Err(Error::Server),
                    "BIDI" => Ok("invoice\u{202E}fdp.exe\u{202C} です".into()),
                    text => Ok(format!(
                        "{}:{text}",
                        request.target.map_or("auto", |language| language.code())
                    )),
                }
            }));
    });
    type_draft(&chat, cx, "今日のリリース");
    (chat, cx)
}

fn type_draft(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext, text: &str) {
    let input = chat.read_with(cx, |chat, cx| chat.draft_for(chat.state.selection(), cx));
    input.update(cx, |input, cx| input.set_text(text, cx));
    let handle = input.read_with(cx, |input, cx| input.focus_handle(cx));
    cx.update(|window, cx| window.focus(&handle, cx));
    cx.run_until_parked();
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    let keystroke = gpui::Keystroke::parse_with_os(keys, crate::shortcuts::HOST_OS).unwrap();
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.run_until_parked();
}

/// Lets the worker thread answer and the answer be applied.
fn settle(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) {
    for _ in 0..500 {
        cx.run_until_parked();
        let idle = chat.read_with(cx, |chat, _| {
            chat.translate_dialog.as_ref().is_none_or(|dialog| {
                matches!(dialog.progress(), Progress::Idle | Progress::Failed(_))
            })
        });
        if idle {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the translation did not finish");
}

fn text_of(input: &Entity<crate::input::TextInput>, cx: &mut VisualTestContext) -> String {
    input.read_with(cx, |input, _| input.text().to_owned())
}

fn dialog_inputs(
    chat: &Entity<ChatWindow>,
    cx: &mut VisualTestContext,
) -> (
    Entity<crate::input::TextInput>,
    Entity<crate::input::TextInput>,
) {
    chat.read_with(cx, |chat, _| {
        let dialog = chat.translate_dialog.as_ref().expect("the dialog is open");
        (dialog.source().clone(), dialog.translated().clone())
    })
}

fn draft(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> String {
    let input = chat.read_with(cx, |chat, cx| chat.draft_for(chat.state.selection(), cx));
    text_of(&input, cx)
}

fn dialog_is_open(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> bool {
    chat.read_with(cx, |chat, _| chat.translate_dialog.is_some())
}

fn open_dialog(
    cx: &mut TestAppContext,
) -> (Entity<ChatWindow>, &mut VisualTestContext, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::AltEnter),
        calls.clone(),
    );
    press(cx, "alt-enter");
    assert!(dialog_is_open(&chat, cx), "the key opens the dialog");
    settle(&chat, cx);
    (chat, cx, calls)
}

fn open_dialog_at_size(
    cx: &mut TestAppContext,
    size: gpui::Size<gpui::Pixels>,
) -> (Entity<ChatWindow>, &mut VisualTestContext) {
    let settings = settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::AltEnter);
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
        apply_shortcuts(ShortcutPrefs::from(&settings), cx);
    });
    cx.executor().allow_parking();
    let handle = cx.open_window(size, |window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let chat = handle.root(cx).unwrap();
    let cx = VisualTestContext::from_window(*handle, cx).into_mut();
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        chat.translation.force_ready();
        chat.translation
            .use_translator(Translator::from_fn(|request, _| {
                Ok(format!("en:{}", request.text))
            }));
    });
    type_draft(&chat, cx, "narrow dialog");
    press(cx, "alt-enter");
    settle(&chat, cx);
    (chat, cx)
}

fn assert_dialog_content_inside_box(cx: &mut VisualTestContext) {
    let frame = cx
        .debug_bounds("translate-dialog-box")
        .expect("dialog frame is drawn");
    for selector in [
        "translate-dialog-source",
        "translate-dialog-translated",
        "translate-dialog-actions",
    ] {
        let child = cx.debug_bounds(selector).expect("dialog content is drawn");
        assert!(
            child.right() <= frame.right(),
            "{selector} extends past the dialog frame"
        );
    }
}

#[gpui::test]
fn dialog_content_stays_inside_its_frame_at_regular_and_narrow_widths(cx: &mut TestAppContext) {
    for width in [px(1000.), px(530.)] {
        let (_chat, cx) = open_dialog_at_size(cx, size(width, px(700.)));
        assert_dialog_content_inside_box(cx);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }
}

#[gpui::test]
fn the_key_opens_the_dialog_with_the_draft_translated_and_sends_nothing(cx: &mut TestAppContext) {
    let (chat, cx, calls) = open_dialog(cx);
    let (source, translated) = dialog_inputs(&chat, cx);
    assert_eq!(text_of(&source, cx), "今日のリリース");
    assert_eq!(text_of(&translated, cx), "en:今日のリリース");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // The defaults: Japanese into English.
    chat.read_with(cx, |chat, _| {
        let (from, into) = chat.translate_dialog.as_ref().unwrap().languages();
        assert_eq!(from, Some(Language::Japanese));
        assert_eq!(into, Some(Language::English));
    });
    assert_eq!(draft(&chat, cx), "今日のリリース", "the draft is untouched");
}

#[gpui::test]
fn the_original_is_translated_again_half_a_second_after_the_last_key(cx: &mut TestAppContext) {
    let (chat, cx, calls) = open_dialog(cx);
    let (source, translated) = dialog_inputs(&chat, cx);
    source.update(cx, |input, cx| input.set_text("明日", cx));
    cx.run_until_parked();
    cx.executor()
        .advance_clock(AUTO_UPDATE_DELAY - Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "not yet");
    // Another key restarts the wait.
    source.update(cx, |input, cx| input.set_text("明日の会議", cx));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the wait started over");
    cx.executor().advance_clock(AUTO_UPDATE_DELAY);
    settle(&chat, cx);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(text_of(&translated, cx), "en:明日の会議");
}

#[gpui::test]
fn cancel_puts_the_edited_original_back_in_the_draft_and_sends_nothing(cx: &mut TestAppContext) {
    let (chat, cx, _) = open_dialog(cx);
    let (source, _) = dialog_inputs(&chat, cx);
    source.update(cx, |input, cx| input.set_text("直した原文", cx));
    cx.run_until_parked();
    press(cx, "escape");
    assert!(!dialog_is_open(&chat, cx));
    assert_eq!(draft(&chat, cx), "直した原文");
    assert!(!cx.has_pending_prompt(), "nothing was sent");
}

#[gpui::test]
fn the_button_cancels_like_escape(cx: &mut TestAppContext) {
    let (chat, cx, _) = open_dialog(cx);
    chat.update_in(cx, |chat, window, cx| {
        chat.cancel_translate_dialog(window, cx)
    });
    assert!(!dialog_is_open(&chat, cx));
    assert_eq!(draft(&chat, cx), "今日のリリース");
}

#[gpui::test]
fn a_translation_edited_by_hand_is_not_replaced_until_asked(cx: &mut TestAppContext) {
    let (chat, cx, calls) = open_dialog(cx);
    let (source, translated) = dialog_inputs(&chat, cx);
    translated.update(cx, |input, cx| input.set_text("my own words", cx));
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert!(chat.translate_dialog.as_ref().unwrap().manual())
    });
    source.update(cx, |input, cx| input.set_text("別の文", cx));
    cx.run_until_parked();
    cx.executor().advance_clock(AUTO_UPDATE_DELAY * 2);
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no automatic update");
    assert_eq!(text_of(&translated, cx), "my own words");
    chat.update(cx, |chat, cx| chat.translate_dialog_again(cx));
    settle(&chat, cx);
    assert_eq!(text_of(&translated, cx), "en:別の文");
    chat.read_with(cx, |chat, _| {
        assert!(!chat.translate_dialog.as_ref().unwrap().manual())
    });
}

#[gpui::test]
fn changing_a_language_translates_again_without_changing_the_default(cx: &mut TestAppContext) {
    let (chat, cx, calls) = open_dialog(cx);
    let (_, translated) = dialog_inputs(&chat, cx);
    // From Japanese to Japanese is the text itself: nothing to ask.
    chat.update(cx, |chat, cx| {
        translate_pair::set_language(chat, Side::Into, Some(Language::Japanese), cx)
    });
    settle(&chat, cx);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(text_of(&translated, cx), "今日のリリース");
    // From English into Japanese is a request.
    chat.update(cx, |chat, cx| {
        translate_pair::set_language(chat, Side::From, Some(Language::English), cx)
    });
    settle(&chat, cx);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(text_of(&translated, cx), "ja:今日のリリース");
    chat.read_with(cx, |chat, _| {
        let (from, into) = chat.translate_dialog.as_ref().unwrap().languages();
        assert_eq!(
            (from, into),
            (Some(Language::English), Some(Language::Japanese))
        );
        // The dialog's own change is not the default.
        let (from, into) = chat.translation.send_languages();
        assert_eq!((from.code(), into.code()), ("ja", "en"));
    });
}

#[gpui::test]
fn a_failed_send_keeps_the_dialog_open_with_the_reason(cx: &mut TestAppContext) {
    let (chat, cx, _) = open_dialog(cx);
    // Not connected: the same path as the draft refuses.
    chat.update_in(cx, |chat, window, cx| {
        chat.confirm_translate_dialog(window, cx)
    });
    cx.run_until_parked();
    assert!(dialog_is_open(&chat, cx));
    chat.read_with(cx, |chat, _| {
        assert!(chat.translate_dialog.as_ref().unwrap().error().is_some());
    });
    assert_eq!(draft(&chat, cx), "今日のリリース");
}

#[gpui::test]
fn a_long_server_failure_status_stays_inside_the_dialog(cx: &mut TestAppContext) {
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::AltEnter),
        calls,
    );
    type_draft(&chat, cx, "SERVER_FAIL");
    press(cx, "alt-enter");
    settle(&chat, cx);

    let dialog = cx
        .debug_bounds("translate-dialog-box")
        .expect("dialog drawn");
    let status = cx
        .debug_bounds("translate-dialog-status")
        .expect("failure status drawn");
    assert!(status.left() >= dialog.left());
    assert!(status.right() <= dialog.right());
}

#[gpui::test]
fn a_translation_that_looks_like_a_command_is_not_sent(cx: &mut TestAppContext) {
    let (chat, cx, _) = open_dialog(cx);
    let (_, translated) = dialog_inputs(&chat, cx);
    translated.update(cx, |input, cx| input.set_text("/quit bye", cx));
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        chat.confirm_translate_dialog(window, cx)
    });
    chat.read_with(cx, |chat, _| {
        assert!(chat.translate_dialog.as_ref().unwrap().error().is_some());
    });
}

#[gpui::test]
fn the_translate_key_does_nothing_for_an_empty_draft_or_a_command(cx: &mut TestAppContext) {
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::AltEnter),
        calls,
    );
    for text in ["", "  ", "/join #x"] {
        type_draft(&chat, cx, text);
        press(cx, "alt-enter");
        assert!(!dialog_is_open(&chat, cx), "{text:?}");
    }
}

#[gpui::test]
fn the_send_key_and_the_notice_key_win_over_the_same_translate_key(cx: &mut TestAppContext) {
    for (send, notice, translate, keys) in [
        (
            SendKey::CtrlEnter,
            NoticeKey::Off,
            TranslateSendKey::CtrlEnter,
            "ctrl-enter",
        ),
        (
            SendKey::Enter,
            NoticeKey::AltEnter,
            TranslateSendKey::AltEnter,
            "alt-enter",
        ),
        (
            SendKey::Enter,
            NoticeKey::CtrlEnter,
            TranslateSendKey::CtrlEnter,
            "ctrl-enter",
        ),
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let (chat, cx) = open_chat(cx, settings(send, notice, translate), calls);
        assert_eq!(
            cx.update(|_, cx| cx.global::<ShortcutPrefs>().translate_key),
            TranslateSendKey::Off
        );
        press(cx, keys);
        assert!(
            !dialog_is_open(&chat, cx),
            "{keys} sends, it does not translate"
        );
        // The failed send (not connected) raised its dialog.
        if cx.has_pending_prompt() {
            cx.simulate_prompt_answer("Close");
        }
    }
}

#[gpui::test]
fn the_key_is_off_while_translation_is_off(cx: &mut TestAppContext) {
    let mut settings = settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::AltEnter);
    assert_eq!(
        ShortcutPrefs::from(&settings).translate_key,
        TranslateSendKey::AltEnter
    );
    settings.experimental.translation = false;
    assert_eq!(
        ShortcutPrefs::from(&settings).translate_key,
        TranslateSendKey::Off
    );
    let _ = cx;
}

#[gpui::test]
fn bidirectional_controls_in_the_answer_never_reach_the_translation_field(cx: &mut TestAppContext) {
    let (chat, cx, _) = open_dialog(cx);
    let (source, translated) = dialog_inputs(&chat, cx);
    source.update(cx, |input, cx| input.set_text("BIDI", cx));
    cx.run_until_parked();
    cx.executor().advance_clock(AUTO_UPDATE_DELAY);
    settle(&chat, cx);
    let shown = text_of(&translated, cx);
    assert!(shown.starts_with("invoice"), "{shown:?}");
    assert!(!shown.contains(['\u{202E}', '\u{202C}']), "{shown:?}");
}

#[gpui::test]
fn a_translation_of_an_older_original_is_not_sent_after_a_failed_retranslation(
    cx: &mut TestAppContext,
) {
    let (chat, cx, _) = open_dialog(cx);
    let (source, translated) = dialog_inputs(&chat, cx);
    assert_eq!(text_of(&translated, cx), "en:今日のリリース");
    source.update(cx, |input, cx| input.set_text("FAIL", cx));
    cx.run_until_parked();
    cx.executor().advance_clock(AUTO_UPDATE_DELAY);
    settle(&chat, cx);
    chat.read_with(cx, |chat, _| {
        assert!(matches!(
            chat.translate_dialog.as_ref().unwrap().progress(),
            Progress::Failed(_)
        ));
    });
    // The old translation is still in the field, but is not sent.
    assert_eq!(text_of(&translated, cx), "en:今日のリリース");
    chat.update_in(cx, |chat, window, cx| {
        chat.confirm_translate_dialog(window, cx)
    });
    cx.run_until_parked();
    assert!(dialog_is_open(&chat, cx));
    chat.read_with(cx, |chat, _| {
        // No send was tried (an unconnected send would leave a reason).
        assert!(chat.translate_dialog.as_ref().unwrap().error().is_none());
    });
    assert_eq!(draft(&chat, cx), "今日のリリース");
    // Typing a translation by hand makes it sendable again.
    translated.update(cx, |input, cx| input.set_text("Hello", cx));
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        chat.confirm_translate_dialog(window, cx)
    });
    chat.read_with(cx, |chat, _| {
        assert!(chat.translate_dialog.as_ref().unwrap().error().is_some());
    });
}

// ---- the translation window (#1171) ----

type Panel = gpui::WindowHandle<crate::translate_panel::TranslatePanel>;

fn open_panel(
    cx: &mut TestAppContext,
) -> (
    Entity<ChatWindow>,
    &mut VisualTestContext,
    Arc<AtomicUsize>,
    Panel,
) {
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls.clone(),
    );
    chat.update(cx, |chat, cx| chat.open_translate_panel(cx));
    cx.run_until_parked();
    let handle = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .expect("the window opens");
    (chat, cx, calls, handle)
}

#[gpui::test]
fn a_new_panel_focuses_its_original_field(cx: &mut TestAppContext) {
    let (_, cx, _, panel) = open_panel(cx);
    let (source, _) = panel_inputs(panel, cx);
    assert!(
        panel
            .update(cx, |_, window, cx| source
                .focus_handle(cx)
                .is_focused(window))
            .unwrap()
    );
}

fn panel_inputs(
    panel: Panel,
    cx: &mut VisualTestContext,
) -> (
    Entity<crate::input::TextInput>,
    Entity<crate::input::TextInput>,
) {
    panel
        .read_with(cx, |panel, _| {
            let pair = panel.pair_for_test();
            (pair.source.clone(), pair.translated.clone())
        })
        .unwrap()
}

fn settle_panel(panel: Panel, cx: &mut VisualTestContext) {
    for _ in 0..500 {
        cx.run_until_parked();
        let idle = panel
            .read_with(cx, |panel, _| {
                matches!(
                    panel.pair_for_test().progress,
                    Progress::Idle | Progress::Failed(_)
                )
            })
            .unwrap();
        if idle {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the translation did not finish");
}

#[gpui::test]
fn the_window_translates_several_lines_by_itself_and_starts_automatic(cx: &mut TestAppContext) {
    let (chat, cx, calls, panel) = open_panel(cx);
    drop(chat);
    let (source, translated) = panel_inputs(panel, cx);
    panel
        .read_with(cx, |panel, _| {
            let pair = panel.pair_for_test();
            // Detected source, into the locale (English in tests).
            assert_eq!((pair.from, pair.into), (None, Some(Language::English)));
        })
        .unwrap();
    // Opening the window translates nothing and reads no clipboard.
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    source.update(cx, |input, cx| input.set_text("one\n\ntwo", cx));
    cx.run_until_parked();
    cx.executor()
        .advance_clock(AUTO_UPDATE_DELAY - Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "typing waits half a second"
    );
    cx.executor().advance_clock(Duration::from_millis(200));
    settle_panel(panel, cx);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(text_of(&translated, cx), "en:one\n\ntwo");
}

#[gpui::test]
fn pasting_translates_the_whole_original_at_once(cx: &mut TestAppContext) {
    let (_chat, cx, calls, panel) = open_panel(cx);
    let (source, translated) = panel_inputs(panel, cx);
    // Typing started a wait; the paste ends it and is the one request.
    source.update(cx, |input, cx| input.set_text("typed ", cx));
    cx.run_until_parked();
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("pasted\nlines", window, cx)
    });
    settle_panel(panel, cx);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no wait for a paste");
    assert_eq!(text_of(&translated, cx), "en:typed pasted\nlines");
    cx.executor().advance_clock(AUTO_UPDATE_DELAY * 2);
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the old wait is gone");
}

#[gpui::test]
fn a_paste_does_not_replace_a_translation_edited_by_hand(cx: &mut TestAppContext) {
    let (_chat, cx, calls, panel) = open_panel(cx);
    let (source, translated) = panel_inputs(panel, cx);
    translated.update(cx, |input, cx| input.set_text("mine", cx));
    cx.run_until_parked();
    source.update_in(cx, |input, window, cx| input.insert_pasted("x", window, cx));
    cx.executor().advance_clock(AUTO_UPDATE_DELAY * 2);
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(text_of(&translated, cx), "mine");
}

fn languages_of(panel: Panel, cx: &mut VisualTestContext) -> (Option<Language>, Option<Language>) {
    panel
        .read_with(cx, |panel, _| {
            let pair = panel.pair_for_test();
            (pair.from, pair.into)
        })
        .unwrap()
}

fn choose(panel: Panel, cx: &mut VisualTestContext, from: Option<Language>, into: Language) {
    panel
        .update(cx, |panel, _, cx| {
            translate_pair::set_language(panel, Side::Into, Some(into), cx);
            translate_pair::set_language(panel, Side::From, from, cx);
        })
        .unwrap();
    settle_panel(panel, cx);
}

#[gpui::test]
fn swapping_names_no_language_the_user_did_not_choose(cx: &mut TestAppContext) {
    let (_chat, cx, calls, panel) = open_panel(cx);
    // A detected source cannot be swapped.
    panel
        .update(cx, |panel, _, cx| translate_pair::swap(panel, cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(languages_of(panel, cx), (None, Some(Language::English)));
    // Neither can a detected source into a language.
    choose(panel, cx, None, Language::German);
    panel
        .update(cx, |panel, _, cx| translate_pair::swap(panel, cx))
        .unwrap();
    assert_eq!(languages_of(panel, cx), (None, Some(Language::German)));
}

#[gpui::test]
fn swapping_changes_the_languages_and_keeps_the_original(cx: &mut TestAppContext) {
    let (_chat, cx, _, panel) = open_panel(cx);
    let (source, translated) = panel_inputs(panel, cx);
    choose(panel, cx, Some(Language::French), Language::German);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("bonjour", window, cx)
    });
    settle_panel(panel, cx);
    assert_eq!(text_of(&translated, cx), "de:bonjour");
    panel
        .update(cx, |panel, _, cx| translate_pair::swap(panel, cx))
        .unwrap();
    settle_panel(panel, cx);
    assert_eq!(
        languages_of(panel, cx),
        (Some(Language::German), Some(Language::French))
    );
    assert_eq!(text_of(&source, cx), "bonjour");
    assert_eq!(text_of(&translated, cx), "fr:bonjour");
}

#[gpui::test]
fn swapping_keeps_the_original_when_the_translation_was_edited(cx: &mut TestAppContext) {
    let (_chat, cx, _, panel) = open_panel(cx);
    let (source, translated) = panel_inputs(panel, cx);
    choose(panel, cx, Some(Language::French), Language::German);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("bonjour", window, cx)
    });
    settle_panel(panel, cx);
    translated.update(cx, |input, cx| input.set_text("My own rewrite", cx));
    cx.run_until_parked();
    panel
        .update(cx, |panel, _, cx| translate_pair::swap(panel, cx))
        .unwrap();
    settle_panel(panel, cx);
    assert_eq!(text_of(&source, cx), "bonjour");
    assert_eq!(text_of(&translated, cx), "fr:bonjour");
}

#[gpui::test]
fn swapping_keeps_an_original_the_answer_is_not_for(cx: &mut TestAppContext) {
    let (_chat, cx, _, panel) = open_panel(cx);
    let (source, translated) = panel_inputs(panel, cx);
    choose(panel, cx, Some(Language::French), Language::German);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("bonjour", window, cx)
    });
    settle_panel(panel, cx);
    // A new original, whose answer has not come: the old answer is stale.
    source.update(cx, |input, cx| input.set_text("au revoir", cx));
    cx.run_until_parked();
    panel
        .update(cx, |panel, _, cx| translate_pair::swap(panel, cx))
        .unwrap();
    settle_panel(panel, cx);
    assert_eq!(text_of(&source, cx), "au revoir");
    assert_eq!(text_of(&translated, cx), "fr:au revoir");
}

#[gpui::test]
fn an_automatic_target_leaves_the_source_to_detection(cx: &mut TestAppContext) {
    let (_chat, cx, _, panel) = open_panel(cx);
    choose(panel, cx, Some(Language::French), Language::German);
    panel
        .update(cx, |panel, _, cx| {
            translate_pair::set_language(panel, Side::Into, None, cx)
        })
        .unwrap();
    // The template takes no source language with Japanese/English switching.
    assert_eq!(languages_of(panel, cx), (None, None));
}

#[gpui::test]
fn the_input_limit_holds_for_the_same_language_too(cx: &mut TestAppContext) {
    use cayenchat_translate::MAX_INPUT_BYTES;
    let (_chat, cx, calls, panel) = open_panel(cx);
    let (source, translated) = panel_inputs(panel, cx);
    choose(panel, cx, Some(Language::German), Language::German);
    let edge = "a".repeat(MAX_INPUT_BYTES);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted(&edge, window, cx)
    });
    settle_panel(panel, cx);
    assert_eq!(text_of(&translated, cx).len(), MAX_INPUT_BYTES);
    source.update_in(cx, |input, window, cx| input.insert_pasted("b", window, cx));
    settle_panel(panel, cx);
    panel
        .read_with(cx, |panel, _| {
            assert!(matches!(
                panel.pair_for_test().progress,
                Progress::Failed(_)
            ));
        })
        .unwrap();
    // Not copied over: the answer is still the last good one.
    assert_eq!(text_of(&translated, cx).len(), MAX_INPUT_BYTES);
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no model call either way");
}

#[gpui::test]
fn a_paste_into_the_send_dialog_waits_like_typing(cx: &mut TestAppContext) {
    let (chat, cx, calls) = open_dialog(cx);
    let (source, _) = dialog_inputs(&chat, cx);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("追加", window, cx)
    });
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert!(matches!(
            chat.translate_dialog.as_ref().unwrap().progress(),
            Progress::Waiting
        ))
    });
    assert_eq!(calls.load(Ordering::SeqCst), 1, "not translated yet");
    // Enter right after the paste only brings the translation forward.
    chat.update_in(cx, |chat, window, cx| {
        assert!(chat.submit_translate_dialog(window, cx));
    });
    cx.run_until_parked();
    assert!(dialog_is_open(&chat, cx));
    chat.read_with(cx, |chat, _| {
        assert!(chat.translate_dialog.as_ref().unwrap().error().is_none())
    });
}

#[gpui::test]
fn turning_translation_off_closes_the_window(cx: &mut TestAppContext) {
    let (chat, cx, _, _) = open_panel(cx);
    chat.update(cx, |chat, cx| {
        chat.apply_translation_settings(&cayenchat_storage::Experimental::default(), cx)
    });
    cx.run_until_parked();
    assert!(chat.read_with(cx, |chat, _| chat.translate_panel.is_none()));
}

#[gpui::test]
fn the_view_menu_offers_translate_only_while_translation_is_on(cx: &mut TestAppContext) {
    let _ = cx;
    let i18n = crate::localization::Localizer::new(cayenchat_storage::Language::English);
    let has = |on| {
        super::app_menus(false, true, false, on, &i18n)
            .iter()
            .flat_map(|menu| &menu.items)
            .any(|item| matches!(item, gpui::MenuItem::Action { name, .. } if name == "Translation Panel"))
    };
    assert!(has(true));
    assert!(!has(false));
}

#[gpui::test]
fn moving_focus_closes_an_open_language_list(cx: &mut TestAppContext) {
    let (_chat, cx, _, panel) = open_panel(cx);
    panel
        .update(cx, |panel, _, cx| {
            translate_pair::press_picker(panel, Side::Into, cx)
        })
        .unwrap();
    assert!(
        panel
            .read_with(cx, |p, _| p.pair_for_test().picker_open())
            .unwrap()
    );
    panel
        .update(cx, |_, window, cx| {
            window.dispatch_action(
                gpui::Action::boxed_clone(&cayenchat_translate_ui::PanelFocusNext),
                cx,
            );
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        !panel
            .read_with(cx, |p, _| p.pair_for_test().picker_open())
            .unwrap()
    );
}

// ---- other programs through the socket (#1179) ----

fn ipc_answer(
    chat: &Entity<ChatWindow>,
    command: cayenchat_translate::ipc::Command,
    cx: &mut VisualTestContext,
) -> Result<String, cayenchat_translate::ipc::Reason> {
    let (answer, wait) = std::sync::mpsc::channel();
    chat.update(cx, |chat, cx| {
        chat.answer_translate_ipc(
            crate::translate_ipc::Job {
                command,
                answer,
                cancel: cayenchat_translate::CancelToken::new(),
            },
            cx,
        )
    });
    for _ in 0..500 {
        cx.run_until_parked();
        if let Ok(result) = wait.try_recv() {
            return result;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no answer");
}

fn ipc_request(text: &str) -> cayenchat_translate::Request {
    cayenchat_translate::Request {
        text: text.into(),
        source: Some(Language::Japanese),
        target: Some(Language::English),
        model: None,
    }
}

#[gpui::test]
fn a_translate_command_is_answered_by_the_apps_translator(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::Command;
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls.clone(),
    );
    let answer = ipc_answer(&chat, Command::Translate(ipc_request("こんにちは")), cx);
    assert_eq!(answer.as_deref(), Ok("en:こんにちは"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // The limits of the translation are the same: nothing to translate.
    let answer = ipc_answer(&chat, Command::Translate(ipc_request("  ")), cx);
    assert_eq!(answer, Err(cayenchat_translate::ipc::Reason::BadInput));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn a_panel_command_opens_the_window_with_the_text_and_translates_it(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::Command;
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls.clone(),
    );
    let answer = ipc_answer(&chat, Command::Panel(ipc_request("一つ目")), cx);
    assert_eq!(answer.as_deref(), Ok(""));
    let panel = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .expect("the window opens");
    settle_panel(panel, cx);
    let (source, translated) = panel_inputs(panel, cx);
    assert_eq!(
        source.read_with(cx, |input, _| input.text().to_owned()),
        "一つ目"
    );
    assert_eq!(
        translated.read_with(cx, |input, _| input.text().to_owned()),
        "en:一つ目"
    );
    panel
        .read_with(cx, |panel, _| {
            let pair = panel.pair_for_test();
            assert_eq!(
                (pair.from, pair.into),
                (Some(Language::Japanese), Some(Language::English))
            );
        })
        .unwrap();
    // The open window takes the next text too.
    ipc_answer(&chat, Command::Panel(ipc_request("二つ目")), cx).unwrap();
    settle_panel(panel, cx);
    assert_eq!(
        source.read_with(cx, |input, _| input.text().to_owned()),
        "二つ目"
    );
    assert_eq!(
        translated.read_with(cx, |input, _| input.text().to_owned()),
        "en:二つ目"
    );
}

#[gpui::test]
fn a_text_from_outside_keeps_what_was_typed_undoable_and_is_made_safe(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::Command;
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls.clone(),
    );
    ipc_answer(&chat, Command::Panel(ipc_request("一つ目")), cx).unwrap();
    let panel = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .expect("the window opens");
    settle_panel(panel, cx);
    let (source, _) = panel_inputs(panel, cx);
    source.update(cx, |input, cx| {
        input.replace_text("Unfinished original", cx)
    });
    ipc_answer(&chat, Command::Panel(ipc_request("A\u{202E}BC")), cx).unwrap();
    settle_panel(panel, cx);
    let shown = source.read_with(cx, |input, _| input.text().to_owned());
    assert_eq!(shown, "A\u{200B}BC");
    // The text typed before is one undo away.
    assert!(source.read_with(cx, |input, _| input.can_undo()));
}

#[gpui::test]
fn a_text_from_outside_opens_another_window_while_a_translation_is_edited(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::Command;
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls.clone(),
    );
    ipc_answer(&chat, Command::Panel(ipc_request("一つ目")), cx).unwrap();
    let first = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .expect("the window opens");
    settle_panel(first, cx);
    let (_, translated) = panel_inputs(first, cx);
    translated.update(cx, |input, cx| input.set_text("Corrected translation", cx));
    cx.run_until_parked();

    ipc_answer(&chat, Command::Panel(ipc_request("二つ目")), cx).unwrap();
    let second = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .expect("the new window");
    settle_panel(second, cx);
    assert_ne!(first.window_id(), second.window_id());
    // The corrected translation is still there, not undone but untouched.
    assert_eq!(
        translated.read_with(cx, |input, _| input.text().to_owned()),
        "Corrected translation"
    );
    let (source, new_translated) = panel_inputs(second, cx);
    assert_eq!(
        source.read_with(cx, |input, _| input.text().to_owned()),
        "二つ目"
    );
    assert_eq!(
        new_translated.read_with(cx, |input, _| input.text().to_owned()),
        "en:二つ目"
    );
    // Switching the translation off closes both.
    let off = cayenchat_storage::Experimental {
        translation: false,
        ..Default::default()
    };
    chat.update(cx, |chat, cx| chat.apply_translation_settings(&off, cx));
    cx.run_until_parked();
    assert!(first.update(cx, |_, _, _| ()).is_err());
    assert!(second.update(cx, |_, _, _| ()).is_err());
}

#[gpui::test]
fn commands_are_refused_while_the_translation_is_off(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::{Command, Reason};
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls.clone(),
    );
    let off = cayenchat_storage::Experimental {
        translation: false,
        ..Default::default()
    };
    chat.update(cx, |chat, cx| chat.apply_translation_settings(&off, cx));
    chat.read_with(cx, |chat, _| assert!(chat.translate_ipc.is_none()));
    for command in [
        Command::Translate(ipc_request("a")),
        Command::Panel(ipc_request("a")),
    ] {
        assert_eq!(ipc_answer(&chat, command, cx), Err(Reason::Disabled));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    chat.read_with(cx, |chat, _| assert!(chat.translate_panel.is_none()));
}

#[cfg(unix)]
#[gpui::test]
fn a_program_translates_through_the_real_socket_and_closing_it_removes_it(cx: &mut TestAppContext) {
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls.clone(),
    );
    let directory = crate::support::tempdir().unwrap();
    let path = directory.path().join("ipc").join("translate.sock");
    chat.update(cx, |chat, cx| chat.listen_translate_ipc(&path, cx));
    // The door opens on its own thread.
    for _ in 0..1000 {
        if path.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let client = {
        let path = path.clone();
        std::thread::spawn(move || {
            cayenchat_translate::ipc::translate(&path, &ipc_request("こんにちは"))
        })
    };
    for _ in 0..500 {
        cx.run_until_parked();
        if client.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(client.join().unwrap().unwrap(), "en:こんにちは");
    // Turning the translation off closes the door.
    let off = cayenchat_storage::Experimental {
        translation: false,
        ..Default::default()
    };
    chat.update(cx, |chat, cx| chat.apply_translation_settings(&off, cx));
    // It closes on its own thread, too.
    for _ in 0..1000 {
        if !path.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!path.exists());
    assert!(matches!(
        cayenchat_translate::ipc::translate(&path, &ipc_request("x")),
        Err(cayenchat_translate::ipc::ClientError::NotRunning(_))
    ));
}

#[cfg(unix)]
#[gpui::test]
fn a_second_panel_request_through_the_socket_within_the_interval_is_refused(
    cx: &mut TestAppContext,
) {
    use cayenchat_translate::ipc::{ClientError, Reason};
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls.clone(),
    );
    let directory = crate::support::tempdir().unwrap();
    let path = directory.path().join("ipc").join("translate.sock");
    chat.update(cx, |chat, cx| chat.listen_translate_ipc(&path, cx));
    for _ in 0..1000 {
        if path.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // Both requests go back to back, well inside the interval.
    let client = {
        let path = path.clone();
        std::thread::spawn(move || {
            let first = cayenchat_translate::ipc::open_panel(&path, &ipc_request("一つ目"));
            let second = cayenchat_translate::ipc::open_panel(&path, &ipc_request("二つ目"));
            (first, second)
        })
    };
    for _ in 0..500 {
        cx.run_until_parked();
        if client.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let (first, second) = client.join().unwrap();
    first.unwrap();
    assert!(matches!(
        second,
        Err(ClientError::Refused(Reason::RateLimited))
    ));
    let panel = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .expect("the first request opened the window");
    settle_panel(panel, cx);
    let (source, _) = panel_inputs(panel, cx);
    assert_eq!(
        source.read_with(cx, |input, _| input.text().to_owned()),
        "一つ目"
    );
    // Only the first text was translated.
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn a_command_of_a_closed_door_is_not_carried_out(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::{Command, Reason};
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls.clone(),
    );
    // The translation is on (and ready) now, but the door the command came
    // through was closed meanwhile.
    let door = cayenchat_translate::CancelToken::new();
    door.cancel();
    let (answer, wait) = std::sync::mpsc::channel();
    chat.update(cx, |chat, cx| {
        chat.answer_translate_ipc(
            crate::translate_ipc::Job {
                command: Command::Translate(ipc_request("a")),
                answer,
                cancel: door,
            },
            cx,
        )
    });
    assert_eq!(wait.try_recv().unwrap(), Err(Reason::Disabled));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[gpui::test]
fn copy_and_close_takes_the_translation_and_closes_the_window(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::Command;
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls.clone(),
    );
    ipc_answer(&chat, Command::Panel(ipc_request("一つ目")), cx).unwrap();
    let panel = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .expect("the window opens");
    settle_panel(panel, cx);
    panel
        .update(cx, |panel, window, cx| panel.copy_and_close(window, cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("en:一つ目".to_owned())
    );
    assert!(
        panel.update(cx, |_, _, _| ()).is_err(),
        "the window is gone"
    );
}

#[gpui::test]
fn copy_and_close_with_nothing_to_copy_keeps_the_window(cx: &mut TestAppContext) {
    let (_chat, cx, _calls, panel) = open_panel(cx);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".to_owned()));
    // Nothing is translated yet: the translation is empty.
    panel
        .update(cx, |panel, window, cx| panel.copy_and_close(window, cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("before".to_owned())
    );
    assert!(panel.update(cx, |_, _, _| ()).is_ok(), "the window stays");
}

#[gpui::test]
fn copy_and_close_copies_the_translation_as_edited(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::Command;
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        calls,
    );
    ipc_answer(&chat, Command::Panel(ipc_request("一つ目")), cx).unwrap();
    let panel = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .expect("the window opens");
    settle_panel(panel, cx);
    // Edited by hand before the click: what is there at the click is copied.
    let (_source, translated) = panel_inputs(panel, cx);
    translated.update(cx, |input, cx| input.set_text("en:一つ目 NEW", cx));
    panel
        .update(cx, |panel, window, cx| panel.copy_and_close(window, cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("en:一つ目 NEW".to_owned())
    );
    assert!(panel.update(cx, |_, _, _| ()).is_err());
}

// ---- the update effects of the translation window (#1188) ----

fn overlay_of(
    input: &Entity<crate::input::TextInput>,
    cx: &mut VisualTestContext,
) -> Option<String> {
    input.update(cx, |input, _| input.overlay_text_for_test())
}

fn set_animation(chat: &Entity<ChatWindow>, ms: u32, cx: &mut VisualTestContext) {
    chat.update(cx, |chat, _| chat.translation.set_animation_ms(ms));
}

fn translate_again(panel: Panel, cx: &mut VisualTestContext) {
    panel
        .update(cx, |panel, _, cx| translate_pair::again(panel, cx))
        .unwrap();
}

#[gpui::test]
fn the_translation_is_masked_until_the_result_and_then_replaced(cx: &mut TestAppContext) {
    let (chat, cx, _, panel) = open_panel(cx);
    set_animation(&chat, 100, cx);
    let (source, translated) = panel_inputs(panel, cx);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("ab c\nde", window, cx)
    });
    // The request is on its way: the mask has the original's shape, and the
    // field's own text is not the mask.
    assert_eq!(overlay_of(&translated, cx).as_deref(), Some("** *\n**"));
    assert_eq!(text_of(&translated, cx), "");
    settle_panel(panel, cx);
    // The result is in the field at once; what is drawn is on its way to it.
    assert_eq!(text_of(&translated, cx), "en:ab c\nde");
    assert!(!translated.read_with(cx, |input, _| input.copy_locked()));
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(overlay_of(&translated, cx), None);
    assert_eq!(text_of(&translated, cx), "en:ab c\nde");
}

#[gpui::test]
fn the_mask_does_not_let_the_old_translation_be_copied(cx: &mut TestAppContext) {
    let (chat, cx, _, panel) = open_panel(cx);
    set_animation(&chat, 100, cx);
    let (source, translated) = panel_inputs(panel, cx);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("one", window, cx)
    });
    settle_panel(panel, cx);
    std::thread::sleep(Duration::from_millis(250));
    overlay_of(&translated, cx);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    source.update(cx, |input, cx| input.set_text("two", cx));
    cx.run_until_parked();
    translate_again(panel, cx);
    assert!(translated.read_with(cx, |input, _| input.copy_locked()));
    panel
        .update(cx, |panel, _, cx| panel.copy_translation(cx))
        .unwrap();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("before".to_owned()),
        "the old translation is not taken for the new one"
    );
    settle_panel(panel, cx);
    // While it is replaced the whole translation can be taken.
    panel
        .update(cx, |panel, _, cx| panel.copy_translation(cx))
        .unwrap();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("en:two".to_owned())
    );
}

fn model_settings(
    default: cayenchat_storage::TranslationModel,
    send: Option<cayenchat_storage::TranslationModel>,
    panel: Option<cayenchat_storage::TranslationModel>,
) -> Settings {
    let mut settings = settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::AltEnter);
    settings.experimental.translation_model = default;
    settings.experimental.translate_send_model = send;
    settings.experimental.translate_panel_model = panel;
    settings
}

fn recorded(models: &Arc<Mutex<Vec<Option<ModelId>>>>) -> Vec<Option<ModelId>> {
    models.lock().unwrap().clone()
}

#[gpui::test]
fn unnamed_use_settings_leave_the_model_to_daemon_and_named_settings_override(
    cx: &mut TestAppContext,
) {
    use cayenchat_storage::TranslationModel as M;
    use cayenchat_translate::ipc::Command;
    let models = Arc::default();
    let settings = model_settings(M::Plamo0_8b, None, Some(M::Plamo8b));
    let experimental = settings.experimental.clone();
    let (chat, cx) = open_chat_recording(cx, settings, Arc::default(), Arc::clone(&models));
    chat.update(cx, |chat, _| {
        chat.translation.force_ready();
        chat.translation.set_models(
            crate::translation::model_id(experimental.translation_model),
            experimental
                .translate_send_model
                .map(crate::translation::model_id),
            experimental
                .translate_panel_model
                .map(crate::translation::model_id),
        );
    });
    // An unnamed translate-and-send setting leaves the choice to the daemon.
    press(cx, "alt-enter");
    settle(&chat, cx);
    assert_eq!(recorded(&models), [None]);
    // The window follows its own setting: the 8B, also for a text from
    // another program that names no model (the copy helper's, cayenslate
    // --panel).
    ipc_answer(&chat, Command::Panel(ipc_request("外から")), cx).unwrap();
    let panel = chat.read_with(cx, |chat, _| chat.translate_panel).unwrap();
    settle_panel(panel, cx);
    assert_eq!(recorded(&models), [None, Some(ModelId::Plamo8b)]);
    // A command that names a model gets it, whatever the settings say.
    let mut named = ipc_request("named");
    named.model = Some(ModelId::Plamo2b);
    assert_eq!(
        ipc_answer(&chat, Command::Translate(named), cx).as_deref(),
        Ok("en:named")
    );
    // An unnamed command also leaves the default to the daemon.
    ipc_answer(&chat, Command::Translate(ipc_request("plain")), cx).unwrap();
    assert_eq!(recorded(&models)[2..], [Some(ModelId::Plamo2b), None]);
}

#[gpui::test]
fn without_effects_the_old_translation_is_not_copied_while_a_new_one_is_awaited(
    cx: &mut TestAppContext,
) {
    for (ms, reduce_motion) in [(0, false), (600, true)] {
        let (chat, cx, _, panel) = open_panel(cx);
        set_animation(&chat, ms, cx);
        cx.update(|_, cx| cx.set_reduce_motion(reduce_motion));
        let (source, translated) = panel_inputs(panel, cx);
        source.update_in(cx, |input, window, cx| {
            input.insert_pasted("one", window, cx)
        });
        settle_panel(panel, cx);
        assert_eq!(overlay_of(&translated, cx), None);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        source.update(cx, |input, cx| input.set_text("two", cx));
        cx.run_until_parked();
        // Waiting for the delay, then running: the field holds "en:one".
        panel
            .update(cx, |panel, _, cx| panel.copy_translation(cx))
            .unwrap();
        translate_again(panel, cx);
        assert_eq!(text_of(&translated, cx), "en:one");
        panel
            .update(cx, |panel, _, cx| panel.copy_translation(cx))
            .unwrap();
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("before".to_owned()),
            "the old translation is not taken for the new one"
        );
        // The field's own Copy and Cut take nothing either.
        field_copy_and_cut(&translated, Some(panel), cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("before".to_owned()),
            "the field's Copy and Cut take nothing while the answer is awaited"
        );
        assert_eq!(text_of(&translated, cx), "en:one");
        settle_panel(panel, cx);
        panel
            .update(cx, |panel, _, cx| panel.copy_translation(cx))
            .unwrap();
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("en:two".to_owned())
        );
        // And so can the field itself, also while the effect still runs.
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        field_copy_and_cut(&translated, Some(panel), cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("en:two".to_owned()),
            "the field's Copy and Cut work once the answer is there"
        );
    }
}

/// Select all, copy and cut in `field`, as the keys do. `panel` is the window
/// the field is in when it is not the chat window.
fn field_copy_and_cut(
    field: &Entity<crate::input::TextInput>,
    panel: Option<Panel>,
    cx: &mut VisualTestContext,
) {
    let handle = field.read_with(cx, |input, cx| input.focus_handle(cx));
    let in_window =
        |cx: &mut VisualTestContext, f: &dyn Fn(&mut gpui::Window, &mut gpui::App)| match panel {
            Some(panel) => {
                panel.update(cx, |_, window, cx| f(window, cx)).unwrap();
            }
            None => cx.update(|window, cx| f(window, cx)),
        };
    in_window(cx, &|window, cx| window.focus(&handle, cx));
    let actions: [fn() -> Box<dyn gpui::Action>; 3] = [
        || Box::new(crate::input::SelectAll),
        || Box::new(crate::input::Copy),
        || Box::new(crate::input::Cut),
    ];
    for action in actions {
        in_window(cx, &|window, cx| window.dispatch_action(action(), cx));
    }
}

#[gpui::test]
fn the_dialogs_translation_field_can_be_copied_and_cut_while_it_awaits_an_answer(
    cx: &mut TestAppContext,
) {
    let (chat, cx, _) = open_dialog(cx);
    let (source, translated) = dialog_inputs(&chat, cx);
    // The original changed: the field still holds the older translation and
    // the next one waits for the delay. As before #1188 the dialog lets the
    // field's text be taken (the send button has its own guard).
    source.update(cx, |input, cx| input.set_text("明日", cx));
    cx.run_until_parked();
    assert!(!translated.read_with(cx, |input, _| input.copy_locked()));
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    field_copy_and_cut(&translated, None, cx);
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("en:今日のリリース".to_owned())
    );
    assert_eq!(text_of(&translated, cx), "", "cut took it out");
}

#[gpui::test]
fn a_paste_does_not_light_up_the_original(cx: &mut TestAppContext) {
    let (chat, cx, _, panel) = open_panel(cx);
    set_animation(&chat, 600, cx);
    let (source, translated) = panel_inputs(panel, cx);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("one", window, cx)
    });
    settle_panel(panel, cx);
    translated.update(cx, |input, cx| input.set_text("Manual draft", cx));
    cx.run_until_parked();
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("two", window, cx)
    });
    settle_panel(panel, cx);
    panel
        .read_with(cx, |panel, _| {
            assert!(panel.pair_for_test().highlight.is_none())
        })
        .unwrap();
    assert_eq!(text_of(&translated, cx), "Manual draft", "still protected");
}

#[gpui::test]
fn a_failure_or_a_cancel_leaves_no_mask(cx: &mut TestAppContext) {
    let (chat, cx, _, panel) = open_panel(cx);
    set_animation(&chat, 600, cx);
    let (source, translated) = panel_inputs(panel, cx);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("FAIL", window, cx)
    });
    assert!(overlay_of(&translated, cx).is_some());
    settle_panel(panel, cx);
    assert_eq!(overlay_of(&translated, cx), None);
    panel
        .read_with(cx, |panel, _| {
            assert!(matches!(
                panel.pair_for_test().progress,
                Progress::Failed(_)
            ));
        })
        .unwrap();
    // Stopped (the model went away): nothing waits for the mask to go.
    source.update_in(cx, |input, window, cx| input.insert_pasted("x", window, cx));
    assert!(overlay_of(&translated, cx).is_some());
    panel
        .update(cx, |panel, _, cx| panel.stop(&[ModelId::default()], cx))
        .unwrap();
    assert_eq!(overlay_of(&translated, cx), None);
}

#[gpui::test]
fn zero_milliseconds_shows_everything_at_once(cx: &mut TestAppContext) {
    let (chat, cx, _, panel) = open_panel(cx);
    set_animation(&chat, 0, cx);
    let (source, translated) = panel_inputs(panel, cx);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("abc", window, cx)
    });
    assert_eq!(overlay_of(&translated, cx), None);
    settle_panel(panel, cx);
    assert_eq!(overlay_of(&translated, cx), None);
    assert_eq!(text_of(&translated, cx), "en:abc");
    panel
        .read_with(cx, |panel, _| {
            assert!(panel.pair_for_test().highlight.is_none())
        })
        .unwrap();
}

#[gpui::test]
fn editing_the_translation_ends_the_effect_and_keeps_the_text(cx: &mut TestAppContext) {
    let (chat, cx, _, panel) = open_panel(cx);
    set_animation(&chat, 2000, cx);
    let (source, translated) = panel_inputs(panel, cx);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted(&"long text ".repeat(50), window, cx)
    });
    settle_panel(panel, cx);
    assert!(
        overlay_of(&translated, cx).is_some(),
        "still being replaced"
    );
    translated.update(cx, |input, cx| input.set_text("mine", cx));
    cx.run_until_parked();
    assert_eq!(overlay_of(&translated, cx), None);
    assert_eq!(text_of(&translated, cx), "mine");
}

#[gpui::test]
fn only_a_text_from_outside_lights_up_the_original(cx: &mut TestAppContext) {
    let (chat, cx, _, panel) = open_panel(cx);
    set_animation(&chat, 600, cx);
    let (source, _) = panel_inputs(panel, cx);
    let highlight = |panel: Panel, cx: &mut VisualTestContext| {
        panel
            .read_with(cx, |panel, _| {
                panel.pair_for_test().highlight.map(|h| h.serial)
            })
            .unwrap()
    };
    // Typing does not.
    source.update(cx, |input, cx| input.set_text("typed", cx));
    cx.executor().advance_clock(AUTO_UPDATE_DELAY * 2);
    settle_panel(panel, cx);
    assert_eq!(highlight(panel, cx), None);
    // A paste does not.
    source.update_in(cx, |input, window, cx| input.insert_pasted("p", window, cx));
    settle_panel(panel, cx);
    assert_eq!(highlight(panel, cx), None);
    let first = None;
    // A text from outside does, and again as a new one.
    let request = cayenchat_translate::Request {
        text: "same".into(),
        source: None,
        target: Some(Language::English),
        model: None,
    };
    for _ in 0..2 {
        panel
            .update(cx, |panel, _, cx| {
                translate_pair::load(
                    panel,
                    &request.text,
                    None,
                    Some(Language::English),
                    None,
                    cx,
                )
            })
            .unwrap();
        settle_panel(panel, cx);
    }
    assert!(highlight(panel, cx) > first);
}

/// The color the panel draws the original's highlight with (#1202): the one
/// kept when it started, whatever the accent is later.
#[cfg(unix_desktop)]
#[gpui::test]
fn a_highlight_keeps_the_accent_it_started_with(cx: &mut TestAppContext) {
    let (chat, cx, _, panel) = open_panel(cx);
    set_animation(&chat, 600, cx);
    let accent = |rgb: [u8; 3], cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            cx.set_global(crate::desktop::DesktopSettings {
                accent: Some(rgb),
                ..Default::default()
            })
        })
    };
    let drawn = |cx: &mut VisualTestContext| {
        panel
            .read_with(cx, |panel, _| {
                panel.pair_for_test().highlight.map(|h| h.color)
            })
            .unwrap()
            .expect("the original is lit")
    };
    let from_outside = |cx: &mut VisualTestContext| {
        panel
            .update(cx, |panel, _, cx| {
                translate_pair::load(panel, "same", None, Some(Language::English), None, cx)
            })
            .unwrap();
    };
    let color = |r, g, b| -> gpui::Hsla {
        crate::settings_theme::color(native_theme_gpui::Rgba::rgb(r, g, b)).into()
    };
    accent([200, 30, 30], cx);
    from_outside(cx);
    assert_eq!(drawn(cx), color(200, 30, 30));
    // The accent turns green while it is lit: the same highlight stays red.
    accent([30, 200, 30], cx);
    cx.run_until_parked();
    assert_eq!(drawn(cx), color(200, 30, 30));
    // The next one is green.
    from_outside(cx);
    assert_eq!(drawn(cx), color(30, 200, 30));
}

#[gpui::test]
fn the_systems_reduced_motion_setting_skips_the_effects(cx: &mut TestAppContext) {
    let (chat, cx, _, panel) = open_panel(cx);
    set_animation(&chat, 600, cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let (source, translated) = panel_inputs(panel, cx);
    source.update_in(cx, |input, window, cx| {
        input.insert_pasted("abc", window, cx)
    });
    assert_eq!(overlay_of(&translated, cx), None);
    settle_panel(panel, cx);
    assert_eq!(overlay_of(&translated, cx), None);
    assert_eq!(text_of(&translated, cx), "en:abc");
    panel
        .read_with(cx, |panel, _| {
            assert!(panel.pair_for_test().highlight.is_none())
        })
        .unwrap();
}

#[gpui::test]
fn the_window_changes_its_model_alone_and_translates_again(cx: &mut TestAppContext) {
    use cayenchat_storage::TranslationModel as M;
    use cayenchat_translate::ipc::Command;
    let models = Arc::default();
    let settings = model_settings(M::Plamo0_8b, None, Some(M::Plamo2b));
    let experimental = settings.experimental.clone();
    let (chat, cx) = open_chat_recording(cx, settings, Arc::default(), Arc::clone(&models));
    chat.update(cx, |chat, _| {
        chat.translation.force_ready();
        chat.translation.set_models(
            crate::translation::model_id(experimental.translation_model),
            experimental
                .translate_send_model
                .map(crate::translation::model_id),
            experimental
                .translate_panel_model
                .map(crate::translation::model_id),
        );
    });
    ipc_answer(&chat, Command::Panel(ipc_request("本文")), cx).unwrap();
    let panel = chat.read_with(cx, |chat, _| chat.translate_panel).unwrap();
    settle_panel(panel, cx);
    panel
        .update(cx, |panel, _, cx| {
            // A hand-edited translation is replaced by an explicit change,
            // like a change of language.
            panel.set_model_for_test(ModelId::Plamo8b, cx)
        })
        .unwrap();
    settle_panel(panel, cx);
    assert_eq!(
        recorded(&models),
        [Some(ModelId::Plamo2b), Some(ModelId::Plamo8b)]
    );
    // The settings and the other uses keep theirs.
    chat.read_with(cx, |chat, _| {
        use crate::translation::Use;
        assert_eq!(chat.translation.model_for(Use::Panel), ModelId::Plamo2b);
        assert_eq!(chat.translation.model_for(Use::Send), ModelId::Plamo0_8b);
        assert_eq!(
            chat.translation.model_for(Use::Received),
            ModelId::Plamo0_8b
        );
    });
    // Texts from outside that name no model keep the window's selection
    // (#1235).
    for text in ["次", "その次"] {
        ipc_answer(&chat, Command::Panel(ipc_request(text)), cx).unwrap();
        settle_panel(panel, cx);
        assert_eq!(recorded(&models).last(), Some(&Some(ModelId::Plamo8b)));
    }
    // One that names a model gets it, and it is then the window's selection.
    let mut named = ipc_request("指定");
    named.model = Some(ModelId::Plamo0_8b);
    for request in [named, ipc_request("指定の後")] {
        ipc_answer(&chat, Command::Panel(request), cx).unwrap();
        settle_panel(panel, cx);
        assert_eq!(recorded(&models).last(), Some(&Some(ModelId::Plamo0_8b)));
    }
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.translate_panel, Some(panel));
        assert_eq!(
            chat.translation.model_for(crate::translation::Use::Panel),
            ModelId::Plamo2b
        );
    });
}

#[gpui::test]
fn the_window_uses_the_latest_default_until_its_user_picks_a_model(cx: &mut TestAppContext) {
    use cayenchat_storage::TranslationModel as M;
    use cayenchat_translate::ipc::Command;
    let models = Arc::default();
    let settings = model_settings(M::Plamo0_8b, None, None);
    let (chat, cx) = open_chat_recording(cx, settings, Arc::default(), Arc::clone(&models));

    // The panel's displayed starting model is only a copy; an unnamed
    // translation lets the daemon choose the model at submission time.
    ipc_answer(&chat, Command::Panel(ipc_request("最初")), cx).unwrap();
    let panel = chat.read_with(cx, |chat, _| chat.translate_panel).unwrap();
    settle_panel(panel, cx);
    assert_eq!(recorded(&models), [None]);

    // A daemon answer updates the open panel without translating the text or
    // naming that model on its next request.
    panel
        .update(cx, |panel, _, cx| panel.follow_model(ModelId::Plamo2b, cx))
        .unwrap();
    ipc_answer(&chat, Command::Panel(ipc_request("次")), cx).unwrap();
    settle_panel(panel, cx);
    assert_eq!(recorded(&models), [None, None]);
    panel
        .read_with(cx, |panel, _| {
            assert_eq!(panel.pair_for_test().model, ModelId::Plamo2b);
            assert!(!panel.pair_for_test().chosen);
        })
        .unwrap();

    // An explicit pick remains the panel's choice after later default
    // changes, and subsequent requests name that choice.
    panel
        .update(cx, |panel, _, cx| {
            panel.set_model_for_test(ModelId::Plamo8b, cx)
        })
        .unwrap();
    settle_panel(panel, cx);
    panel
        .update(cx, |panel, _, cx| {
            panel.follow_model(ModelId::Plamo0_8b, cx)
        })
        .unwrap();
    ipc_answer(&chat, Command::Panel(ipc_request("明示選択")), cx).unwrap();
    settle_panel(panel, cx);
    assert_eq!(
        recorded(&models),
        [None, None, Some(ModelId::Plamo8b), Some(ModelId::Plamo8b)]
    );
    panel
        .read_with(cx, |panel, _| {
            assert_eq!(panel.pair_for_test().model, ModelId::Plamo8b);
            assert!(panel.pair_for_test().chosen);
        })
        .unwrap();
}

#[gpui::test]
fn a_text_from_outside_is_checked_against_the_model_it_is_translated_with(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::{Command, Reason};
    let models = Arc::default();
    let (chat, cx) = open_chat_recording(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        Arc::default(),
        Arc::clone(&models),
    );
    chat.update(cx, |chat, _| {
        chat.translation
            .set_models(ModelId::Plamo0_8b, None, Some(ModelId::Plamo2b));
    });
    let missing = Reason::NoModel;
    ipc_answer(&chat, Command::Panel(ipc_request("一つ目")), cx).unwrap();
    let panel = chat.read_with(cx, |chat, _| chat.translate_panel).unwrap();
    settle_panel(panel, cx);
    panel
        .update(cx, |panel, _, cx| {
            panel.set_model_for_test(ModelId::Plamo8b, cx)
        })
        .unwrap();
    settle_panel(panel, cx);

    // The settings' model is not there, the window's is: accepted.
    chat.update(cx, |chat, _| {
        chat.translation
            .force_installed([ModelId::Plamo8b].into_iter().collect());
    });
    ipc_answer(&chat, Command::Panel(ipc_request("二つ目")), cx).unwrap();
    settle_panel(panel, cx);
    assert_eq!(recorded(&models).last(), Some(&Some(ModelId::Plamo8b)));

    // An edited translation sends the next text to a new window, which would
    // start with the settings' model: refused, and nothing changes.
    let (source, translated) = panel_inputs(panel, cx);
    translated.update(cx, |input, cx| input.set_text("Corrected", cx));
    cx.run_until_parked();
    let asked = recorded(&models).len();
    assert_eq!(
        ipc_answer(&chat, Command::Panel(ipc_request("三つ目")), cx),
        Err(missing)
    );
    chat.read_with(cx, |chat, _| assert_eq!(chat.translate_panel, Some(panel)));
    assert_eq!(recorded(&models).len(), asked);

    // With it there, the new window takes it; the edited one keeps its own.
    chat.update(cx, |chat, _| {
        chat.translation
            .force_installed([ModelId::Plamo2b, ModelId::Plamo8b].into_iter().collect());
    });
    ipc_answer(&chat, Command::Panel(ipc_request("四つ目")), cx).unwrap();
    let second = chat.read_with(cx, |chat, _| chat.translate_panel).unwrap();
    assert_ne!(second, panel);
    settle_panel(second, cx);
    assert_eq!(recorded(&models).last(), Some(&Some(ModelId::Plamo2b)));
    assert_eq!(text_of(&source, cx), "二つ目");
    assert_eq!(text_of(&translated, cx), "Corrected");
    panel
        .read_with(cx, |panel, _| {
            assert_eq!(panel.pair_for_test().model, ModelId::Plamo8b)
        })
        .unwrap();

    // The window's selection is gone: refused, never another model.
    second
        .update(cx, |panel, _, cx| {
            panel.set_model_for_test(ModelId::Plamo8b, cx)
        })
        .unwrap();
    settle_panel(second, cx);
    chat.update(cx, |chat, _| {
        chat.translation
            .force_installed([ModelId::Plamo2b].into_iter().collect());
    });
    let asked = recorded(&models).len();
    assert_eq!(
        ipc_answer(&chat, Command::Panel(ipc_request("五つ目")), cx),
        Err(missing)
    );
    let (source, _) = panel_inputs(second, cx);
    assert_eq!(text_of(&source, cx), "四つ目");
    assert_eq!(recorded(&models).len(), asked);
    second
        .read_with(cx, |panel, _| {
            assert_eq!(panel.pair_for_test().model, ModelId::Plamo8b)
        })
        .unwrap();
}

#[gpui::test]
fn a_model_that_is_not_downloaded_is_refused_not_replaced(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::{Command, Reason};
    let models = Arc::default();
    let (chat, cx) = open_chat_recording(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        Arc::default(),
        Arc::clone(&models),
    );
    // Only the 0.8B is there.
    chat.update(cx, |chat, _| {
        chat.translation
            .force_installed([ModelId::Plamo0_8b].into_iter().collect());
    });
    let mut asked = ipc_request("x");
    asked.model = Some(ModelId::Plamo31b);
    for command in [
        Command::Translate(asked.clone()),
        Command::Panel(asked.clone()),
    ] {
        assert_eq!(ipc_answer(&chat, command, cx), Err(Reason::NoModel));
    }
    assert!(recorded(&models).is_empty());
    assert_eq!(
        ipc_answer(&chat, Command::Translate(ipc_request("ok")), cx).as_deref(),
        Ok("en:ok")
    );
}

/// Cayenslate changed the shared default from the 8B to the 2B while this
/// window was in the background: its copy still says 8B, which is not
/// downloaded. A request that names no model goes to the daemon as it is; one
/// that names the 8B is still refused (D131).
#[gpui::test]
fn a_stale_default_does_not_refuse_a_request_that_names_no_model(cx: &mut TestAppContext) {
    use cayenchat_storage::TranslationModel as M;
    use cayenchat_translate::ipc::{Command, Reason};
    let models = Arc::default();
    let (chat, cx) = open_chat_recording(
        cx,
        model_settings(M::Plamo8b, None, None),
        Arc::default(),
        Arc::clone(&models),
    );
    chat.update(cx, |chat, _| {
        chat.translation
            .force_installed([ModelId::Plamo2b].into_iter().collect());
        assert!(chat.translation.ready());
    });
    for command in [
        Command::Translate(ipc_request("a")),
        Command::Panel(ipc_request("b")),
    ] {
        ipc_answer(&chat, command, cx).unwrap();
    }
    let panel = chat.read_with(cx, |chat, _| chat.translate_panel).unwrap();
    settle_panel(panel, cx);
    assert_eq!(recorded(&models), [None, None]);

    let mut asked = ipc_request("c");
    asked.model = Some(ModelId::Plamo8b);
    for command in [Command::Translate(asked.clone()), Command::Panel(asked)] {
        assert_eq!(ipc_answer(&chat, command, cx), Err(Reason::NoModel));
    }
    assert_eq!(recorded(&models), [None, None]);

    // The panel does not say the model is missing, and an open "translate
    // and send" dialog is not closed for the copy's sake.
    panel
        .read_with(cx, |panel, _| {
            assert!(!panel.pair_for_test().chosen);
        })
        .unwrap();
    chat.update(cx, |chat, cx| {
        chat.translation_model_changed(cx);
        assert!(chat.translation.usable(None));
        assert!(!chat.translation.usable(Some(ModelId::Plamo8b)));
    });
}

#[gpui::test]
fn a_model_deleted_by_the_other_product_is_refused(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::{Command, Reason};
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        Arc::default(),
    );
    chat.update(cx, |chat, _| chat.translation.force_ready());
    // Cayenslate deletes the file behind this app's back.
    crate::translation::put_test_model(ModelId::Plamo0_8b, false);
    let mut asked = ipc_request("x");
    asked.model = Some(ModelId::Plamo0_8b);
    assert_eq!(
        ipc_answer(&chat, Command::Panel(asked), cx),
        Err(Reason::NoModel)
    );
}

#[gpui::test]
fn losing_a_model_ends_only_the_requests_that_use_it(cx: &mut TestAppContext) {
    use cayenchat_translate::{CancelToken, Error, Request, Translator};
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
        Arc::default(),
    );
    chat.update(cx, |chat, _| {
        // A 2B request runs (until it is cancelled) and a 0.8B one waits.
        chat.translation
            .use_translator(Translator::from_fn(|request, cancel| {
                while request.model == Some(ModelId::Plamo2b) && !cancel.is_cancelled() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                Ok(format!("done:{}", request.text))
            }));
        let translator = chat.translation.translator(|_| None).expect("set above");
        let ask = |text: &str, model| {
            let (tx, rx) = std::sync::mpsc::channel();
            let request = Request {
                text: text.into(),
                source: None,
                target: Some(Language::English),
                model: Some(model),
            };
            let door = CancelToken::new();
            translator
                .submit(request, door.child(), move |result| {
                    let _ = tx.send(result);
                })
                .unwrap();
            (rx, door)
        };
        let (running, door) = ask("a", ModelId::Plamo2b);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (waiting, _) = ask("b", ModelId::Plamo0_8b);
        let (waiting_2b, _) = ask("c", ModelId::Plamo2b);
        assert!(chat.translation.ready());
        // The 2B goes while the default is still there: its requests end,
        // the one of the 0.8B is answered, the translator stays, and the
        // connection door the running one came through is not closed.
        let mut left: std::collections::HashSet<_> = ModelId::ALL.into_iter().collect();
        left.remove(&ModelId::Plamo2b);
        assert_eq!(chat.translation.set_installed(left), [ModelId::Plamo2b]);
        assert_eq!(running.recv().unwrap(), Err(Error::Cancelled));
        assert_eq!(waiting_2b.recv().unwrap(), Err(Error::Cancelled));
        assert_eq!(waiting.recv().unwrap(), Ok("done:b".into()));
        assert!(!door.is_cancelled());
        assert!(chat.translation.has_translator());
        assert!(chat.translation.ready());
        assert!(!chat.translation.usable(Some(ModelId::Plamo2b)));
    });
}

/// A text from outside that opens the window for the first time shows its
/// effects when the system and the setting allow them, without waiting for
/// anything (#1218): only `App::reduce_motion` and the longest time decide.
#[gpui::test]
fn the_first_window_of_a_text_from_outside_shows_effects_unless_off(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::Command;
    for (ms, reduce_motion, shown) in [(600, false, true), (600, true, false), (0, false, false)] {
        let (chat, cx) = open_chat(
            cx,
            settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off),
            Arc::new(AtomicUsize::new(0)),
        );
        set_animation(&chat, ms, cx);
        cx.update(|_, cx| cx.set_reduce_motion(reduce_motion));
        assert!(chat.read_with(cx, |chat, _| chat.translate_panel.is_none()));
        ipc_answer(&chat, Command::Panel(ipc_request("first")), cx).unwrap();
        let panel = chat
            .read_with(cx, |chat, _| chat.translate_panel)
            .expect("the window opens");
        let (_, translated) = panel_inputs(panel, cx);
        let lit = panel
            .read_with(cx, |panel, _| panel.pair_for_test().highlight.is_some())
            .unwrap();
        assert_eq!(lit, shown, "highlight (ms {ms}, reduce {reduce_motion})");
        assert_eq!(
            overlay_of(&translated, cx).is_some(),
            shown,
            "mask (ms {ms}, reduce {reduce_motion})"
        );
        settle_panel(panel, cx);
        assert_eq!(text_of(&translated, cx), "en:first");
    }
}

// ---- an external server (#1390) ----

/// Keeps the translation service of a test as long as its app.
struct Service(#[allow(dead_code)] crate::support::FakeDaemon);

impl gpui::Global for Service {}

/// Starts a translation service holding the server of `settings` and `key`,
/// so these tests go the way the app's translations go.
fn start_server_service(cx: &mut TestAppContext, settings: &Settings, key: Option<&str>) {
    let credentials = Arc::new(MemoryBackend::new(CredentialBackendKind::System));
    let service = crate::support::daemon_with_credentials(
        |_, _| Err(Error::NoModel),
        Arc::new(move |_| CredentialStore::with_backend(credentials.clone())),
    );
    let client = crate::translate_daemon::daemon().unwrap().0;
    let url = settings.experimental.translation_server_url.trim();
    let model = settings.experimental.translation_server_model.trim();
    // A server the settings cannot use is one the service does not take.
    let applied = client.apply_server(
        url,
        model,
        key.map(|key| (key, CredentialBackendKind::System)),
    );
    assert!(applied.is_ok() || key.is_none());
    cx.update(|cx| cx.set_global(Service(service)));
}

/// A stand-in for an OpenAI-compatible server on this computer: it answers
/// every chat completion with `server-<target>:<text>` for the model it was
/// asked, and keeps the header and body of each request.
struct FakeServer {
    url: String,
    requests: Arc<Mutex<Vec<(String, serde_json::Value)>>>,
}

impl FakeServer {
    fn start() -> Self {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
        let seen = requests.clone();
        // Ends with the test process; it only waits in `accept`.
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut bytes = Vec::new();
                let mut buffer = [0; 4096];
                let (headers, body) = loop {
                    let Ok(count) = stream.read(&mut buffer) else {
                        break (None, None);
                    };
                    if count == 0 {
                        break (None, None);
                    }
                    bytes.extend_from_slice(&buffer[..count]);
                    let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
                        continue;
                    };
                    let headers = String::from_utf8_lossy(&bytes[..end]).to_string();
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if bytes.len() >= end + 4 + length {
                        break (
                            Some(headers),
                            Some(bytes[end + 4..end + 4 + length].to_vec()),
                        );
                    }
                };
                let (Some(headers), Some(body)) = (headers, body) else {
                    continue;
                };
                let body: serde_json::Value =
                    serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
                let text = body["messages"][0]["content"].as_str().unwrap_or("");
                let target = body["chat_template_kwargs"]["target_lang"]
                    .as_str()
                    .unwrap_or("auto");
                let reply = serde_json::json!({
                    "model": body["model"],
                    "choices": [{
                        "message": {"role": "assistant", "content": format!("server-{target}:{text}")},
                        "finish_reason": "stop"
                    }]
                })
                .to_string();
                seen.lock().unwrap().push((headers, body));
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        Self { url, requests }
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    /// The last request: its headers and the text it asked to translate.
    fn last(&self) -> (String, String) {
        let requests = self.requests.lock().unwrap();
        let (headers, body) = requests.last().expect("a request reached the server");
        assert_eq!(body["model"], "plamo-translate");
        (
            headers.clone(),
            body["messages"][0]["content"].as_str().unwrap().to_owned(),
        )
    }
}

fn server_settings(url: &str) -> Settings {
    let mut settings = settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::AltEnter);
    settings.experimental.translation_backend = cayenchat_storage::TranslationBackend::External;
    settings.experimental.translation_server_url = url.into();
    settings.experimental.translation_server_allowed_url = url.into();
    settings.experimental.translation_server_model = " plamo-translate ".into();
    settings
}

/// A chat window that translates with the server of `settings`, with no
/// model file on this computer and `key` in the credential store.
fn open_server_chat<'a>(
    cx: &'a mut TestAppContext,
    settings: Settings,
    key: Option<&str>,
) -> (Entity<ChatWindow>, &'a mut VisualTestContext) {
    start_server_service(cx, &settings, key);
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
        apply_shortcuts(ShortcutPrefs::from(&settings), cx);
    });
    cx.executor().allow_parking();
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    type_draft(&chat, cx, "今日のリリース");
    (chat, cx)
}

/// Adds a received message to the selected channel and returns its key.
fn receive(
    chat: &Entity<ChatWindow>,
    text: &str,
    cx: &mut VisualTestContext,
) -> (super::ConversationId, u64) {
    chat.update(cx, |chat, _| {
        let cayenchat_app::Selection::Channel(id) = chat.state.selection() else {
            panic!("a channel is selected");
        };
        let channel = chat.state.conversation(id).unwrap();
        let (network, name) = (channel.network, channel.name.clone());
        chat.state.append_channel_message(
            network,
            &name,
            "bob",
            text,
            cayenchat_app::Kind::Message,
            cayenchat_model::Provenance::Live,
        );
        (id, chat.state.latest_sequence())
    })
}

/// Presses the translation button of a received message and waits for its row.
fn translate_received(
    chat: &Entity<ChatWindow>,
    key: (super::ConversationId, u64),
    cx: &mut VisualTestContext,
) -> Result<String, crate::translation::Failure> {
    chat.update(cx, |chat, cx| chat.press_translation(key.0, key.1, cx));
    for _ in 0..1000 {
        cx.run_until_parked();
        let row = chat.read_with(cx, |chat, _| match chat.translation.view(key) {
            Some(crate::translation::View::Text(text)) => Some(Ok(text.to_owned())),
            Some(crate::translation::View::Failed(failure)) => Some(Err(failure)),
            _ => None,
        });
        if let Some(row) = row {
            return row;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the translation did not finish");
}

#[gpui::test]
fn every_use_translates_with_the_external_server_without_a_model(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::Command;
    let server = FakeServer::start();
    let (chat, cx) = open_server_chat(cx, server_settings(&server.url), Some("sk-test-key"));
    // No model is downloaded, and the uses are offered all the same.
    assert!(crate::translation::models_on_disk().is_empty());
    assert!(chat.read_with(cx, |chat, _| chat.translation.ready()));

    // Received messages.
    let message = receive(&chat, "Hello", cx);
    assert_eq!(
        translate_received(&chat, message, cx).as_deref(),
        Ok("server-ja:Hello")
    );
    let (headers, text) = server.last();
    assert_eq!(text, "Hello");
    assert!(headers.contains("Bearer sk-test-key"), "{headers}");

    // Translate and send.
    press(cx, "alt-enter");
    assert!(dialog_is_open(&chat, cx));
    settle(&chat, cx);
    let (_, translated) = dialog_inputs(&chat, cx);
    assert_eq!(text_of(&translated, cx), "server-en:今日のリリース");
    press(cx, "escape");

    // `cayenslate` and the copy helper: a translation, and the window.
    let answer = ipc_answer(&chat, Command::Translate(ipc_request("こんにちは")), cx);
    assert_eq!(answer.as_deref(), Ok("server-en:こんにちは"));
    ipc_answer(&chat, Command::Panel(ipc_request("窓")), cx).unwrap();
    let panel = chat
        .read_with(cx, |chat, _| chat.translate_panel)
        .expect("the window opens");
    settle_panel(panel, cx);
    let (_, translated) = panel_inputs(panel, cx);
    assert_eq!(text_of(&translated, cx), "server-en:窓");
    assert_eq!(server.count(), 4, "one request for each use");
}

/// The settings window of `chat`, opened on `settings`.
fn open_server_settings(
    settings: &Settings,
    cx: &mut VisualTestContext,
) -> gpui::WindowHandle<crate::SettingsWindow> {
    let owner = cx.update(|window, _| window.window_handle().downcast::<ChatWindow>().unwrap());
    let settings = settings.clone();
    let form =
        cx.add_window(move |window, cx| crate::SettingsWindow::new(owner, settings, window, cx));
    cx.run_until_parked();
    form
}

/// Types `url` into the address field and `key` into the key field and
/// presses "Save Key", as a person does; returns what the window says.
fn save_key_in_settings(
    form: gpui::WindowHandle<crate::SettingsWindow>,
    url: &str,
    key: &str,
    cx: &mut VisualTestContext,
) -> Option<String> {
    form.update(cx, |form, _, cx| {
        form.settings
            .item_field("translation-server-url")
            .unwrap()
            .update(cx, |field, cx| field.set_text(url, cx));
        form.translation_key
            .update(cx, |field, cx| field.set_text(key, cx));
        form.save_server_key(cx);
    })
    .unwrap();
    cx.run_until_parked();
    form.update(cx, |form, _, _| form.feedback.clone()).unwrap()
}

#[gpui::test]
fn a_key_saved_in_the_settings_is_used_from_the_next_request(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::Command;
    let server = FakeServer::start();
    let settings = server_settings(&server.url);
    let _file = crate::settings_file::TestFile::with(&settings);
    let (chat, cx) = open_server_chat(cx, settings.clone(), None);
    ipc_answer(&chat, Command::Translate(ipc_request("一")), cx).unwrap();
    assert!(
        !server.last().0.contains("Authorization"),
        "no key, no header"
    );
    // The first key, saved in the settings window: used at once, without
    // a restart.
    let form = open_server_settings(&settings, cx);
    save_key_in_settings(form, &server.url, "sk-first", cx);
    ipc_answer(&chat, Command::Translate(ipc_request("二")), cx).unwrap();
    assert!(server.last().0.contains("Bearer sk-first"));
    // The key went to the service only, not to this app's store or file.
    let kept = cx.update(|_, cx| crate::secrets::store(cx));
    assert!(
        !kept
            .contains(&cayenchat_storage::SecretKey::TranslationServerKey)
            .unwrap()
    );
    let file = crate::settings_file::load().unwrap().unwrap();
    assert!(!serde_json::to_string(&file).unwrap().contains("sk-first"));
    // And a new one from the next request.
    save_key_in_settings(form, &server.url, "sk-new", cx);
    ipc_answer(&chat, Command::Translate(ipc_request("三")), cx).unwrap();
    assert!(server.last().0.contains("Bearer sk-new"));
    // Deleted: no header any more.
    form.update(cx, |form, _, cx| form.delete_server_key(cx))
        .unwrap();
    cx.run_until_parked();
    ipc_answer(&chat, Command::Translate(ipc_request("四")), cx).unwrap();
    assert!(!server.last().0.contains("Authorization"));
}

#[gpui::test]
fn a_key_is_only_saved_for_an_address_that_can_be_used_and_only_sent_there(
    cx: &mut TestAppContext,
) {
    use cayenchat_translate::ipc::Command;
    let (one, two) = (FakeServer::start(), FakeServer::start());
    let settings = server_settings(&two.url);
    let _file = crate::settings_file::TestFile::with(&settings);
    let (chat, cx) = open_server_chat(cx, settings.clone(), Some("sk-two"));
    let form = open_server_settings(&settings, cx);
    let client = crate::translate_daemon::daemon().unwrap().0;
    let before = client.server().unwrap();
    // An address the settings refuse: neither the key nor the address is
    // saved.
    let rejected = format!("{}?api_key=x", one.url);
    let said = save_key_in_settings(form, &rejected, "sk-new", cx);
    assert!(said.is_some_and(|said| !said.contains("sk-new")));
    assert_eq!(client.server().unwrap(), before);
    let file = crate::settings_file::load().unwrap().unwrap();
    assert_eq!(file.experimental.translation_server_url, two.url);
    // Back at the address the old key was saved for: that key goes there,
    // never the one typed for the rejected address.
    ipc_answer(&chat, Command::Translate(ipc_request("一")), cx).unwrap();
    let headers = two.last().0;
    assert!(headers.contains("Bearer sk-two"), "{headers}");
    assert!(!headers.contains("sk-new"));

    // Saved for a usable address: the address is saved with it and the
    // chat window translates there with that key.
    save_key_in_settings(form, &one.url, "sk-one", cx);
    let file = crate::settings_file::load().unwrap().unwrap();
    assert_eq!(file.experimental.translation_server_url, one.url);
    ipc_answer(&chat, Command::Translate(ipc_request("二")), cx).unwrap();
    assert!(one.last().0.contains("Bearer sk-one"));
    // Moved to the other address afterwards: no key goes there.
    let mut moved = settings.clone();
    moved.experimental = file.experimental.clone();
    moved.experimental.translation_server_allowed_url = two.url.clone();
    chat.update(cx, |chat, cx| {
        chat.apply_translation_settings(&moved.experimental, cx)
    });
    let asked = two.count();
    assert_eq!(
        ipc_answer(&chat, Command::Translate(ipc_request("三")), cx),
        Err(cayenchat_translate::ipc::Reason::Server)
    );
    assert_eq!(two.count(), asked);
}

#[gpui::test]
fn an_address_is_allowed_by_applying_it_not_by_typing_it(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::{Command, Reason};
    let (one, two) = (FakeServer::start(), FakeServer::start());
    let settings = server_settings(&one.url);
    let _file = crate::settings_file::TestFile::with(&settings);
    let (chat, cx) = open_server_chat(cx, settings.clone(), None);
    // The other product points the shared service elsewhere.
    let client = crate::translate_daemon::daemon().unwrap().0;
    client
        .apply_server(&two.url, "plamo-translate", None)
        .unwrap();
    let form = open_server_settings(&settings, cx);
    let type_into = |id: &'static str, text: &str, cx: &mut VisualTestContext| {
        form.update(cx, |form, _, cx| {
            form.settings
                .item_field(id)
                .unwrap()
                .update(cx, |field, cx| field.set_text(text, cx));
            form.autosave_now(None, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    // The same address typed in, and saved as the settings are while typing.
    type_into("translation-server-url", &two.url, cx);
    let file = crate::settings_file::load().unwrap().unwrap();
    assert_eq!(file.experimental.translation_server_url, two.url);
    assert_eq!(file.experimental.translation_server_allowed_url, one.url);
    assert_eq!(
        ipc_answer(&chat, Command::Translate(ipc_request("一")), cx),
        Err(Reason::Server)
    );
    // An apply that is refused, here for its empty model, allows nothing and
    // leaves the other product's server.
    type_into("translation-server-model", "  ", cx);
    let before = client.server().unwrap();
    let said = save_key_in_settings(form, &two.url, "sk-new", cx);
    assert!(said.is_some());
    assert_eq!(client.server().unwrap(), before);
    let file = crate::settings_file::load().unwrap().unwrap();
    assert_eq!(file.experimental.translation_server_allowed_url, one.url);
    assert_eq!(two.count(), 0);
    // Applied: now it is allowed.
    type_into("translation-server-model", "plamo-translate", cx);
    save_key_in_settings(form, &two.url, "sk-new", cx);
    ipc_answer(&chat, Command::Translate(ipc_request("二")), cx).unwrap();
    assert_eq!(two.count(), 1);
    assert_eq!(one.count(), 0);
}

#[gpui::test]
fn a_key_stored_for_another_address_is_not_sent(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::Command;
    // The note in the settings says a key is saved for this address, but
    // the store holds one saved with another: the store decides.
    let server = FakeServer::start();
    let mut settings = server_settings(&server.url);
    settings.experimental.translation_server_key_saved = true;
    settings.experimental.translation_server_key_url = server.url.clone();
    let (chat, cx) = open_server_chat(cx, settings.clone(), None);
    let client = crate::translate_daemon::daemon().unwrap().0;
    client
        .apply_server(
            "https://elsewhere.example/v1",
            "plamo-translate",
            Some(("sk-other", CredentialBackendKind::System)),
        )
        .unwrap();
    client
        .apply_server(&server.url, "plamo-translate", None)
        .unwrap();
    assert_eq!(client.server().unwrap().key, KeyStatus::ForOtherUrl);
    ipc_answer(&chat, Command::Translate(ipc_request("一")), cx).unwrap();
    assert!(!server.last().0.contains("Authorization"));
}

#[gpui::test]
fn a_server_that_cannot_be_reached_is_said_so(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::{Command, Reason};
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let (chat, cx) = open_server_chat(cx, server_settings(&url), None);
    let message = receive(&chat, "Hello", cx);
    assert_eq!(
        translate_received(&chat, message, cx),
        Err(crate::translation::Failure::Server)
    );
    let answer = ipc_answer(&chat, Command::Translate(ipc_request("こんにちは")), cx);
    assert_eq!(answer, Err(Reason::Server));
}

#[gpui::test]
fn a_server_that_is_not_set_up_is_never_asked(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::{Command, Reason};
    let server = FakeServer::start();
    // Plain http to another computer, no address applied, and a field with
    // an address that was never applied.
    for (typed, allowed) in [
        ("http://192.0.2.1:8080", "http://192.0.2.1:8080"),
        ("", ""),
        (server.url.as_str(), ""),
    ] {
        let mut settings = server_settings(typed);
        settings.experimental.translation_server_allowed_url = allowed.into();
        let (chat, cx) = open_server_chat(cx, settings, None);
        assert!(!chat.read_with(cx, |chat, _| chat.translation.ready()));
        let answer = ipc_answer(&chat, Command::Translate(ipc_request("こんにちは")), cx);
        assert_eq!(answer, Err(Reason::Server), "{typed} {allowed}");
    }
    assert_eq!(server.count(), 0);
}

#[gpui::test]
fn switching_back_to_this_computer_uses_the_local_model_again(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::{Command, Reason};
    let server = FakeServer::start();
    let settings = server_settings(&server.url);
    let (chat, cx) = open_server_chat(cx, settings.clone(), None);
    ipc_answer(&chat, Command::Translate(ipc_request("一")), cx).unwrap();
    let mut local = settings.experimental.clone();
    local.translation_backend = cayenchat_storage::TranslationBackend::Local;
    chat.update(cx, |chat, cx| chat.apply_translation_settings(&local, cx));
    // The default model is not downloaded here: the local path says so
    // instead of asking the server.
    let answer = ipc_answer(&chat, Command::Translate(ipc_request("二")), cx);
    // Without a daemon here there is no translator at all.
    assert_eq!(answer, Err(Reason::NoModel));
    assert_eq!(server.count(), 1);
}

/// A chat window with the translation on and the local model, which only a
/// daemon can run.
fn open_local_chat(cx: &mut TestAppContext) -> (Entity<ChatWindow>, &mut VisualTestContext) {
    let mut settings = settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off);
    settings.experimental.translation = true;
    // The translator's thread tells the window when the device changes.
    cx.executor().allow_parking();
    let (chat, cx) = crate::support::window(&settings, cx);
    chat.update(cx, |chat, _| chat.translation.force_ready());
    (chat, cx)
}

#[gpui::test]
fn the_local_model_is_asked_of_the_daemon_and_says_where_it_ran(cx: &mut TestAppContext) {
    use crate::translation::DeviceStatus;
    use cayenchat_translate::ipc::Command;
    let daemon = crate::support::daemon(|_, _| Ok("&amp;amp; done".into()));
    daemon.install(ModelId::default());
    let (chat, cx) = open_local_chat(cx);
    let answer = ipc_answer(&chat, Command::Translate(ipc_request("x")), cx);
    // Character references become text once, in the daemon (#1175).
    assert_eq!(answer.as_deref(), Ok("&amp; done"));
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.translation.device_status(), DeviceStatus::Cpu);
    });
}

#[gpui::test]
fn a_daemon_that_cannot_be_started_is_a_failed_translation(cx: &mut TestAppContext) {
    use cayenchat_translate::ipc::{Command, Reason};
    let directory = crate::support::tempdir().unwrap();
    #[cfg(unix)]
    let endpoint = directory.path().join("d").join("daemon.sock");
    #[cfg(windows)]
    let endpoint = std::path::PathBuf::from(r"\\.\pipe\cayenslated-ui-test-nobody");
    let program = directory.path().join("no-such-daemon");
    let client = cayenchat_translate::daemon::Client::new(endpoint, program, directory.path());
    crate::translate_daemon::set_daemon(Some((Arc::new(client), directory.path().to_owned())));
    crate::support::put_model(directory.path(), ModelId::default());
    let (chat, cx) = open_local_chat(cx);
    for _ in 0..2 {
        let answer = ipc_answer(&chat, Command::Translate(ipc_request("x")), cx);
        assert_eq!(answer, Err(Reason::Engine));
    }
    crate::translate_daemon::set_daemon(None);
}

#[gpui::test]
fn the_device_of_the_settings_reaches_the_one_translator_every_use_shares(cx: &mut TestAppContext) {
    use crate::translation::DeviceStatus;
    use cayenchat_storage::TranslationDevice;
    use cayenchat_translate::Device;
    use cayenchat_translate::ipc::Command;
    let calls = Arc::new(AtomicUsize::new(0));
    let settings = settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::Off);
    let (chat, cx) = open_chat(cx, settings.clone(), calls);
    let device = |chat: &Entity<ChatWindow>, cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| {
            let translator = chat.shared_translator(cx).unwrap();
            (translator.device(), chat.translation.device_status())
        })
    };
    // The CPU until the settings say otherwise, also for a translator made
    // before any change.
    assert_eq!(device(&chat, cx), (Device::Cpu, DeviceStatus::NotLoaded));
    for (choice, wanted) in [
        (TranslationDevice::Gpu, Device::Gpu),
        (TranslationDevice::Auto, Device::Gpu),
        (TranslationDevice::Cpu, Device::Cpu),
    ] {
        let mut experimental = settings.experimental.clone();
        experimental.translation_device = choice;
        chat.update(cx, |chat, cx| {
            chat.apply_translation_settings(&experimental, cx);
            // This test has no model files: put the "ready" state back.
            chat.translation.force_ready();
        });
        assert_eq!(device(&chat, cx).0, wanted, "{choice:?}");
        // A use that is not the window's own (here `cayenslate`) loads on the
        // device the settings name, and the settings can read it.
        ipc_answer(&chat, Command::Translate(ipc_request("こんにちは")), cx).unwrap();
        let status = device(&chat, cx).1;
        match wanted {
            Device::Cpu => assert_eq!(status, DeviceStatus::Cpu),
            Device::Gpu => assert_eq!(status, DeviceStatus::Gpu),
        }
    }
}
