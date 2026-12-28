// SPDX-License-Identifier: GPL-3.0-only
use super::{ChatWindow, ShortcutPrefs, apply_shortcuts};
use crate::translate_dialog::{AUTO_UPDATE_DELAY, Progress};
use crate::translate_pair::{self, Side};
use cayenchat_storage::{NoticeKey, SendKey, Settings, TranslateSendKey};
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
    let input = chat.read_with(cx, |chat, cx| {
        chat.draft_for(chat.state.read(cx).selection(), cx)
    });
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

fn translate_request(
    chat: &Entity<ChatWindow>,
    text: &str,
    cx: &mut VisualTestContext,
) -> Result<String, crate::translation::Failure> {
    let key = receive(chat, text, cx);
    translate_received(chat, key, cx)
}

fn field_copy_and_cut(field: &Entity<crate::input::TextInput>, cx: &mut VisualTestContext) {
    let handle = field.read_with(cx, |input, cx| input.focus_handle(cx));
    cx.update(|window, cx| window.focus(&handle, cx));
    let actions: [fn() -> Box<dyn gpui::Action>; 3] = [
        || Box::new(crate::input::SelectAll),
        || Box::new(crate::input::Copy),
        || Box::new(crate::input::Cut),
    ];
    for action in actions {
        cx.update(|window, cx| window.dispatch_action(action(), cx));
    }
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
    let input = chat.read_with(cx, |chat, cx| {
        chat.draft_for(chat.state.read(cx).selection(), cx)
    });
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

// ---- an external server (#1390) ----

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

/// Keeps the translation service of a test as long as its app.
struct Service(#[allow(dead_code)] crate::support::FakeDaemon);

impl gpui::Global for Service {}

fn start_server_service(cx: &mut TestAppContext, settings: &Settings, key: Option<&str>) {
    use cayenchat_storage::{CredentialBackendKind, CredentialStore, credentials::MemoryBackend};

    let credentials = std::sync::Arc::new(MemoryBackend::new(CredentialBackendKind::System));
    let service = crate::support::daemon_with_credentials(
        |_, _| Err(Error::NoModel),
        std::sync::Arc::new(move |_| CredentialStore::with_backend(credentials.clone())),
    );
    let client = crate::translate_daemon::daemon().unwrap().0;
    let url = settings.experimental.translation_server_url.trim();
    let model = settings.experimental.translation_server_model.trim();
    let shown = client.server().unwrap().server.key_revision;
    let applied = client.apply_server(url, model, key.map(|key| (key, shown)));
    assert!(applied.is_ok() || key.is_none());
    cx.update(|cx| cx.set_global(Service(service)));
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
    chat.update(cx, |chat, cx| {
        let cayenchat_app::Selection::Channel(id) = chat.state.read(cx).selection() else {
            panic!("a channel is selected");
        };
        let channel = chat.state.read(cx).conversation(id).unwrap();
        let (network, name) = (channel.network, channel.name.clone());
        chat.state.as_mut(cx).append_channel_message(
            network,
            &name,
            "bob",
            text,
            cayenchat_app::Kind::Message,
            cayenchat_model::Provenance::Live,
        );
        (id, chat.state.read(cx).latest_sequence())
    })
}

/// Presses the translation button of a received message and waits for its row.
fn translate_received(
    chat: &Entity<ChatWindow>,
    key: (super::ConversationId, u64),
    cx: &mut VisualTestContext,
) -> Result<String, crate::translation::Failure> {
    chat.update(cx, |chat, cx| chat.press_translation(key.0, key.1, cx));
    wait_for_translation(chat, key, cx)
}

fn wait_for_translation(
    chat: &Entity<ChatWindow>,
    key: (super::ConversationId, u64),
    cx: &mut VisualTestContext,
) -> Result<String, crate::translation::Failure> {
    for _ in 0..1000 {
        cx.run_until_parked();
        let row = chat.read_with(cx, |chat, cx| {
            match chat.channel_log.read(cx).translations.view(key) {
                Some(crate::translation::View::Text(text)) => Some(Ok(text.to_owned())),
                Some(crate::translation::View::Failed(failure)) => Some(Err(failure)),
                _ => None,
            }
        });
        if let Some(row) = row {
            return row;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the translation did not finish");
}

#[gpui::test]
fn log_translation_clicks_target_the_drawn_message(cx: &mut TestAppContext) {
    let calls = Arc::new(AtomicUsize::new(0));
    let (chat, cx) = open_chat(
        cx,
        settings(SendKey::Enter, NoticeKey::Off, TranslateSendKey::AltEnter),
        calls.clone(),
    );
    let first = receive(&chat, "Hello", cx);
    let second = receive(&chat, "Hello", cx);
    chat.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let line = cx.debug_bounds("message-text-1").expect("second message");
    cx.simulate_mouse_move(line.center(), None, gpui::Modifiers::none());
    cx.run_until_parked();
    let button = cx
        .debug_bounds("translate-button-1")
        .expect("translation button");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    wait_for_translation(&chat, second, cx).unwrap();
    assert!(chat.read_with(cx, |chat, cx| {
        chat.channel_log.read(cx).translations.view(first).is_none()
    }));
    let close = cx
        .debug_bounds("translation-close-1")
        .expect("close button");
    cx.simulate_click(close.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(chat.read_with(cx, |chat, cx| {
        chat.channel_log
            .read(cx)
            .translations
            .view(second)
            .is_none()
    }));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn every_use_translates_with_the_external_server_without_a_model(cx: &mut TestAppContext) {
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

    assert_eq!(server.count(), 2, "received messages and the send dialog");
}

#[gpui::test]
fn the_dialogs_translation_field_can_be_copied_and_cut_while_it_awaits_an_answer(
    cx: &mut TestAppContext,
) {
    let (chat, cx, _) = open_dialog(cx);
    let (source, translated) = dialog_inputs(&chat, cx);
    source.update(cx, |input, cx| input.set_text("明日", cx));
    cx.run_until_parked();
    assert!(!translated.read_with(cx, |input, _| input.copy_locked()));
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    field_copy_and_cut(&translated, cx);
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("en:今日のリリース".to_owned())
    );
    assert_eq!(text_of(&translated, cx), "", "cut took it out");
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
    // Coming to the translation settings reads the service's server.
    form.update(cx, |form, _, cx| form.sync_translation_models(cx))
        .unwrap();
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
    let server = FakeServer::start();
    let settings = server_settings(&server.url);
    let _file = crate::settings_file::TestFile::with(&settings);
    let (chat, cx) = open_server_chat(cx, settings.clone(), None);
    translate_request(&chat, "一", cx).unwrap();
    assert!(
        !server.last().0.contains("Authorization"),
        "no key, no header"
    );
    // The first key, saved in the settings window: used at once, without
    // a restart.
    let form = open_server_settings(&settings, cx);
    save_key_in_settings(form, &server.url, "sk-first", cx);
    translate_request(&chat, "二", cx).unwrap();
    assert!(server.last().0.contains("Bearer sk-first"));
    // And a new one from the next request.
    save_key_in_settings(form, &server.url, "sk-new", cx);
    translate_request(&chat, "三", cx).unwrap();
    assert!(server.last().0.contains("Bearer sk-new"));
    // Deleted: no header any more.
    form.update(cx, |form, _, cx| form.delete_server_key(cx))
        .unwrap();
    cx.run_until_parked();
    translate_request(&chat, "四", cx).unwrap();
    assert!(!server.last().0.contains("Authorization"));
}

/// The service alone says where its key is kept (#2016): this app's own
/// credential choice does not move it, and the plain file is asked about.
#[gpui::test]
fn the_keys_place_is_the_services_and_the_plain_file_is_asked_about(cx: &mut TestAppContext) {
    use cayenchat_storage::{
        CredentialBackendKind, CredentialStore, SecretKey, credentials::MemoryBackend,
    };
    use std::sync::Arc;

    let mut settings = server_settings("http://127.0.0.1:9");
    settings.credential_backend = CredentialBackendKind::LocalFile;
    let _file = crate::settings_file::TestFile::with(&settings);
    let system = Arc::new(MemoryBackend::new(CredentialBackendKind::System));
    let file = Arc::new(MemoryBackend::new(CredentialBackendKind::LocalFile));
    let (one, two) = (system.clone(), file.clone());
    let (_chat, cx) = crate::support::window(&settings, cx);
    cx.executor().allow_parking();
    let service = crate::support::daemon_with_credentials(
        |_, _| Err(Error::NoModel),
        Arc::new(move |kind| {
            CredentialStore::with_backend(match kind {
                CredentialBackendKind::System => one.clone(),
                CredentialBackendKind::LocalFile => two.clone(),
            })
        }),
    );
    cx.update(|_, cx| cx.set_global(Service(service)));
    let holds = |backend: &Arc<MemoryBackend>| {
        CredentialStore::with_backend(backend.clone())
            .contains(&SecretKey::TranslationServiceKey)
            .unwrap()
    };

    let form = open_server_settings(&settings, cx);
    save_key_in_settings(form, "http://127.0.0.1:9", "sk-kept", cx);
    assert!(holds(&system) && !holds(&file));

    let choose = |to, cx: &mut VisualTestContext| {
        form.update(cx, |form, _, cx| form.choose_key_store(to, cx))
            .unwrap();
        cx.run_until_parked();
    };
    let answer = |yes, cx: &mut VisualTestContext| {
        form.update(cx, |form, _, cx| form.answer_key_store(yes, cx))
            .unwrap();
        cx.run_until_parked();
    };
    choose(CredentialBackendKind::LocalFile, cx);
    assert!(holds(&system) && !holds(&file), "asked first");
    answer(false, cx);
    answer(true, cx);
    assert!(holds(&system) && !holds(&file), "declined");
    choose(CredentialBackendKind::LocalFile, cx);
    answer(true, cx);
    assert!(!holds(&system) && holds(&file));
    choose(CredentialBackendKind::System, cx);
    assert!(holds(&system) && !holds(&file));
}

/// A failed save says why, and the whole of it can be copied to report it
/// (#2016); the typed key is not part of it.
#[gpui::test]
fn a_failed_key_save_says_why_and_can_be_copied(cx: &mut TestAppContext) {
    let server = FakeServer::start();
    let settings = server_settings(&server.url);
    let _file = crate::settings_file::TestFile::with(&settings);
    let (_chat, cx) = open_server_chat(cx, settings.clone(), Some("sk-first"));
    let form = open_server_settings(&settings, cx);
    // The other product saves a key after this window read the server.
    let client = crate::translate_daemon::daemon().unwrap().0;
    let shown = client.server().unwrap().server.key_revision;
    client
        .apply_server(&server.url, "m", Some(("sk-other", shown)))
        .unwrap();

    let said = save_key_in_settings(form, &server.url, "sk-typed", cx).unwrap();
    let i18n = form.update(cx, |form, _, _| form.i18n.clone()).unwrap();
    for part in [
        "translation_server_apply_failed",
        "translation_server_failure_changed",
    ] {
        assert!(said.contains(&i18n.text_named(part)), "{said}");
    }
    assert!(!said.contains("sk-typed"));

    let mut window = VisualTestContext::from_window(form.into(), cx);
    window.run_until_parked();
    let button = window.debug_bounds("copy-error").expect("a copy button");
    window.simulate_click(button.center(), gpui::Modifiers::default());
    let copied = window.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(said));
}

/// A window that never read the server sends no key and says that the service
/// could not be reached, not that the key changed.
#[cfg(unix)]
#[gpui::test]
fn a_key_save_without_the_service_is_not_called_a_change(cx: &mut TestAppContext) {
    let settings = server_settings("http://127.0.0.1:9");
    let _file = crate::settings_file::TestFile::with(&settings);
    let (_chat, cx) = crate::support::window(&settings, cx);
    cx.executor().allow_parking();
    let directory = tempfile::tempdir().unwrap();
    let client = cayenchat_translate::daemon::Client::new(
        directory.path().join("s.sock"),
        "/nonexistent/cayenslated",
        "/nonexistent",
    );
    crate::translate_daemon::set_daemon(Some((
        std::sync::Arc::new(client),
        directory.path().to_owned(),
    )));
    let form = open_server_settings(&settings, cx);

    let said = save_key_in_settings(form, "http://127.0.0.1:9", "sk-typed", cx).unwrap();
    let i18n = form.update(cx, |form, _, _| form.i18n.clone()).unwrap();
    assert!(
        said.contains(&i18n.text_named("translation_server_failure_service")),
        "{said}"
    );
    assert!(!said.contains(&i18n.text_named("translation_server_failure_changed")));
    assert!(!said.contains("sk-typed"));

    let mut window = VisualTestContext::from_window(form.into(), cx);
    window.run_until_parked();
    let button = window.debug_bounds("copy-error").expect("a copy button");
    window.simulate_click(button.center(), gpui::Modifiers::default());
    let copied = window.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(said));
    crate::translate_daemon::set_daemon(None);
}

#[gpui::test]
fn a_key_is_only_saved_for_an_address_that_can_be_used_and_only_sent_there(
    cx: &mut TestAppContext,
) {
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
    translate_request(&chat, "一", cx).unwrap();
    let headers = two.last().0;
    assert!(headers.contains("Bearer sk-two"), "{headers}");
    assert!(!headers.contains("sk-new"));

    // Saved for a usable address: the address is saved with it and the
    // chat window translates there with that key.
    save_key_in_settings(form, &one.url, "sk-one", cx);
    let file = crate::settings_file::load().unwrap().unwrap();
    assert_eq!(file.experimental.translation_server_url, one.url);
    translate_request(&chat, "二", cx).unwrap();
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
        translate_request(&chat, "三", cx),
        Err(crate::translation::Failure::Server)
    );
    assert_eq!(two.count(), asked);
}

#[gpui::test]
fn a_key_stored_for_another_address_is_not_sent(cx: &mut TestAppContext) {
    // The note in the settings says a key is saved for this address, but
    // the store holds one saved with another: the store decides.
    let server = FakeServer::start();
    let mut settings = server_settings(&server.url);
    settings.experimental.translation_server_key_saved = true;
    settings.experimental.translation_server_key_url = server.url.clone();
    let (chat, cx) = open_server_chat(cx, settings, None);
    cx.update(|_, cx| {
        crate::secrets::store(cx)
            .set(
                &cayenchat_storage::SecretKey::TranslationServerKey,
                &cayenchat_storage::bind_translation_key(
                    "https://elsewhere.example/v1",
                    "sk-other",
                ),
            )
            .unwrap();
    });
    translate_request(&chat, "一", cx).unwrap();
    assert!(!server.last().0.contains("Authorization"));
}

#[gpui::test]
fn a_server_that_cannot_be_reached_is_said_so(cx: &mut TestAppContext) {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let (chat, cx) = open_server_chat(cx, server_settings(&url), None);
    let message = receive(&chat, "Hello", cx);
    assert_eq!(
        translate_received(&chat, message, cx),
        Err(crate::translation::Failure::Server)
    );
}

#[gpui::test]
fn switching_back_to_this_computer_uses_the_local_model_again(cx: &mut TestAppContext) {
    let server = FakeServer::start();
    let settings = server_settings(&server.url);
    let (chat, cx) = open_server_chat(cx, settings.clone(), None);
    translate_request(&chat, "一", cx).unwrap();
    let mut local = settings.experimental.clone();
    local.translation_backend = cayenchat_storage::TranslationBackend::Local;
    chat.update(cx, |chat, cx| chat.apply_translation_settings(&local, cx));
    // The default model is not downloaded here, and no daemon is available.
    assert_eq!(
        translate_request(&chat, "二", cx),
        Err(crate::translation::Failure::NoModel)
    );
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
    let daemon = crate::support::daemon(|_, _| Ok("&amp;amp; done".into()));
    daemon.install(ModelId::default());
    let (chat, cx) = open_local_chat(cx);
    assert_eq!(
        translate_request(&chat, "x", cx).as_deref(),
        Ok("&amp; done")
    );
    // Character references become text once, in the daemon (#1175).
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.translation.device_status(), DeviceStatus::Cpu);
    });
}

#[gpui::test]
fn a_daemon_that_cannot_be_started_is_a_failed_translation(cx: &mut TestAppContext) {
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
        assert_eq!(
            translate_request(&chat, "x", cx),
            Err(crate::translation::Failure::Engine)
        );
    }
    crate::translate_daemon::set_daemon(None);
}

#[gpui::test]
fn the_device_of_the_settings_reaches_the_one_translator_every_use_shares(cx: &mut TestAppContext) {
    use crate::translation::DeviceStatus;
    use cayenchat_storage::TranslationDevice;
    use cayenchat_translate::Device;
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
        translate_request(&chat, "こんにちは", cx).unwrap();
        let status = device(&chat, cx).1;
        match wanted {
            Device::Cpu => assert_eq!(status, DeviceStatus::Cpu),
            Device::Gpu => assert_eq!(status, DeviceStatus::Gpu),
        }
    }
}
