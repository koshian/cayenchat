// SPDX-License-Identifier: GPL-3.0-only
//! Minimal browser entry that renders the shared conversation model with GPUI.

#[cfg(any(target_arch = "wasm32", test))]
use cayenchat_app::{
    AppState, ConnectionStatus, Kind, MessageMeta, NetworkConfig, Unread,
    events::{Event, EventContext, Incoming, RoutedEvent},
    notifications::NotificationRules,
};
#[cfg(any(target_arch = "wasm32", test))]
use cayenchat_model::{ConversationId, NetworkId, display};

#[cfg(target_arch = "wasm32")]
use gpui::{
    App, Application, ApplicationHandle, Entity, IntoElement, ListAlignment, ListState,
    ParentElement, Render, Styled, Window, WindowOptions, div, list, prelude::*, px, rgb,
};
#[cfg(target_arch = "wasm32")]
use gpui_base::input::{Input, InputState};

#[cfg(any(target_arch = "wasm32", test))]
const DEMO_ID: ConversationId = ConversationId(42);
#[cfg(any(target_arch = "wasm32", test))]
const DEMO_NETWORK: NetworkId = NetworkId(1);
#[cfg(any(target_arch = "wasm32", test))]
const DEMO_CHANNEL: &str = "#web-demo";

/// Owns the same application state and model instances used by the desktop.
#[cfg(any(target_arch = "wasm32", test))]
pub struct BrowserChat {
    state: AppState,
    #[cfg(target_arch = "wasm32")]
    log: ListState,
    #[cfg(target_arch = "wasm32")]
    ime_input: Option<Entity<InputState>>,
}

#[cfg(any(target_arch = "wasm32", test))]
impl BrowserChat {
    fn demo() -> Self {
        let mut state = AppState::with_networks_and_ids(
            vec![NetworkConfig {
                id: DEMO_NETWORK,
                name: "CayenChat demo".into(),
                channels: vec![DEMO_CHANNEL.into()],
                name_rule: Default::default(),
            }],
            vec![(DEMO_NETWORK, DEMO_CHANNEL.into(), DEMO_ID)],
        );
        state.append_conversation_message(
            DEMO_ID,
            "alice",
            "初期状態: shared model を描画しています",
            Kind::Message,
            MessageMeta::live(),
            Unread::Leave,
        );
        Self {
            state,
            #[cfg(target_arch = "wasm32")]
            log: ListState::new(1, ListAlignment::Top, px(400.)),
            #[cfg(target_arch = "wasm32")]
            ime_input: None,
        }
    }

    fn add_demo_message(&mut self) {
        self.apply_event(
            None,
            Event::Online {
                nickname: "me".into(),
                line: "demo session connected".into(),
            },
        );
        self.apply_event(
            Some(DEMO_ID),
            Event::ChannelMessage {
                channel: DEMO_CHANNEL.into(),
                message: Incoming {
                    sender: "bob".into(),
                    text: "更新イベント: 同じログに追加されました".into(),
                    kind: Kind::Message,
                    meta: MessageMeta::live(),
                    mentioned: false,
                    keyword: false,
                },
            },
        );
        #[cfg(target_arch = "wasm32")]
        {
            self.log.splice(1..1, 1);
            self.log.scroll_to_end();
        }
    }

    fn apply_event(&mut self, conversation: Option<ConversationId>, event: Event) {
        let notifications = NotificationRules::default();
        self.state.apply(
            DEMO_NETWORK,
            RoutedEvent {
                conversation,
                event,
            },
            &EventContext {
                notifications: &notifications,
                window_active: true,
            },
        );
    }
}

#[cfg(target_arch = "wasm32")]
impl Render for BrowserChat {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let ime_input = self
            .ime_input
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx)))
            .clone();
        let compact = window.viewport_size().height < px(360.);
        let very_compact = window.viewport_size().height < px(140.);
        let status = match self.state.status(DEMO_NETWORK) {
            Some(ConnectionStatus::Connecting) => "Connecting",
            Some(ConnectionStatus::SigningIn) => "Signing in",
            Some(ConnectionStatus::Online) => "Connected",
            Some(ConnectionStatus::Disconnected(_)) => "Disconnected",
            None => "Unavailable",
        };
        let lines = self
            .state
            .selected_channel()
            .map(|conversation| {
                conversation
                    .messages
                    .iter()
                    .map(|message| {
                        format!(
                            "{}  <{}> {}",
                            message.time,
                            display::neutralize_bidi(&message.sender),
                            display::neutralize_bidi(&message.text),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let log = self.log.clone();
        let viewport = window.viewport_size();
        let horizontal_padding = if compact { px(16.) } else { px(48.) };
        let line_width = viewport.width - horizontal_padding;
        let heading = div()
            .flex_none()
            .when(very_compact, |view| {
                view.flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().text_lg().child("CayenChat WebUI"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(0x9ca3af))
                                    .child(DEMO_CHANNEL),
                            )
                            .child(div().text_sm().text_color(rgb(0x9ca3af)).child(status)),
                    )
            })
            .when(!very_compact, |view| {
                view.child(div().text_2xl().child("CayenChat WebUI"))
                    .child(div().text_color(rgb(0x9ca3af)).child(DEMO_CHANNEL))
                    .child(div().text_color(rgb(0x9ca3af)).child(status))
            });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_6()
            .size_full()
            .bg(rgb(0x17191f))
            .text_color(rgb(0xe5e7eb))
            .when(compact, |view| view.gap_1().p_2())
            .child(heading)
            .child(
                list(log, move |index, _, _| {
                    div()
                        .w(line_width)
                        .whitespace_normal()
                        .child(lines.get(index).cloned().unwrap_or_default())
                        .into_any_element()
                })
                .w_full()
                .flex_1()
                .min_h_0(),
            )
            .when(!compact, |view| {
                view.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(0x9ca3af))
                                .child("IME 確認欄（入力後に Enter を押して確定）"),
                        )
                        .child(
                            div()
                                .h(px(36.))
                                .border_1()
                                .border_color(rgb(0x4b5563))
                                .rounded_md()
                                .px_2()
                                .child(Input::new(&ime_input)),
                        ),
                )
            })
    }
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static APP_HANDLE: std::cell::RefCell<Option<ApplicationHandle>> = const { std::cell::RefCell::new(None) };
}

/// Starts the GPUI Web backend after the JavaScript loader initialized WASM.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn start() {
    use gpui_pre_web::{CanvasFontFallback, WebBackendPreference, WebPlatform};
    use std::{rc::Rc, time::Duration};

    gpui_platform::web_init();
    let platform = Rc::new(WebPlatform::new_with_backend_and_font_fallback(
        false,
        WebBackendPreference::Auto,
        CanvasFontFallback::EmojiAndCjk,
    ));
    let app = Application::with_platform(platform).with_assets(());
    let handle = app.run_embedded(|cx: &mut App| {
        gpui_base::init(cx);
        cx.text_system()
            .add_fonts(vec![std::borrow::Cow::Borrowed(include_bytes!(
                "../assets/IBMPlexSans.ttf"
            ))])
            .expect("load browser UI font");
        let chat = cx.new(|_| BrowserChat::demo());
        let timer_chat = chat.clone();
        cx.open_window(WindowOptions::default(), move |_, _| chat)
            .expect("open browser chat window");
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            timer_chat.update(cx, |chat, cx| {
                chat.add_demo_message();
                cx.notify();
            });
        })
        .detach();
    });
    APP_HANDLE.with(|slot| *slot.borrow_mut() = Some(handle));
}

#[cfg(not(target_arch = "wasm32"))]
pub fn start() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_and_live_messages_use_the_same_model_log() {
        let mut chat = BrowserChat::demo();
        assert!(matches!(
            chat.state.status(DEMO_NETWORK),
            Some(ConnectionStatus::Disconnected(_))
        ));
        let conversation = chat.state.selected_channel().unwrap();
        assert_eq!(conversation.messages.len(), 1);
        assert_eq!(conversation.messages[0].sender, "alice");

        chat.add_demo_message();
        let conversation = chat.state.selected_channel().unwrap();
        assert_eq!(conversation.messages.len(), 2);
        assert_eq!(conversation.messages[1].sender, "bob");
        assert_eq!(
            conversation.messages[1].text,
            "更新イベント: 同じログに追加されました"
        );
        assert_eq!(
            chat.state.status(DEMO_NETWORK),
            Some(&ConnectionStatus::Online)
        );
    }

    #[test]
    fn rendered_untrusted_strings_use_the_shared_display_gate() {
        assert_eq!(display::neutralize_bidi("alice\u{202e}"), "alice\u{200b}");
    }
}
