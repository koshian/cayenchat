// SPDX-License-Identifier: GPL-3.0-only
//! Minimal browser entry that renders the shared conversation model with GPUI.

#[cfg(any(target_arch = "wasm32", test))]
use cayenchat_app::ConnectionStatus;
#[cfg(any(target_arch = "wasm32", test))]
use cayenchat_app::{AppState, Kind, MessageMeta, NetworkConfig, Unread};
#[cfg(any(target_arch = "wasm32", test))]
use cayenchat_model::{Conversation, ConversationId, Member, NetworkId, TimeOfDay, display};
#[cfg(any(target_arch = "wasm32", test))]
use serde::Deserialize;
#[cfg(any(target_arch = "wasm32", test))]
use std::collections::HashMap;
#[cfg(any(target_arch = "wasm32", test))]
use std::rc::Rc;

#[cfg(target_arch = "wasm32")]
use gpui::{
    App, Application, ApplicationHandle, Entity, IntoElement, ListAlignment, ListState,
    ParentElement, Render, StatefulInteractiveElement as _, Styled, Window, WindowOptions, div,
    list, prelude::*, px, rgb,
};
#[cfg(target_arch = "wasm32")]
use gpui_base::input::{Input, InputState};

#[cfg(target_arch = "wasm32")]
const MAX_VISIBLE_MEMBERS: usize = 100;
#[cfg(target_arch = "wasm32")]
const MIN_LOG_HEIGHT: f32 = 40.;

/// Owns the same application state and model instances used by the desktop.
#[cfg(any(target_arch = "wasm32", test))]
pub struct BrowserChat {
    state: AppState,
    selected_conversation: Option<ConversationId>,
    unavailable_details: std::collections::HashSet<ConversationId>,
    rendered_lines: HashMap<ConversationId, Rc<Vec<String>>>,
    omitted: SnapshotOmitted,
    #[cfg(target_arch = "wasm32")]
    load_error: bool,
    #[cfg(target_arch = "wasm32")]
    log: ListState,
    #[cfg(target_arch = "wasm32")]
    ime_input: Option<Entity<InputState>>,
}

#[cfg(any(target_arch = "wasm32", test))]
impl BrowserChat {
    fn select_conversation(&mut self, id: ConversationId) -> Option<usize> {
        let message_count = self.state.conversation(id)?.messages.len();
        self.selected_conversation = Some(id);
        Some(message_count)
    }

    fn from_snapshot(snapshot: Snapshot) -> Result<Self, ()> {
        let networks = snapshot
            .networks
            .iter()
            .map(|network| NetworkConfig {
                id: NetworkId(network.id),
                name: network.name.clone(),
                channels: snapshot
                    .conversations
                    .iter()
                    .filter(|conversation| {
                        conversation.network == network.id && conversation.kind == "channel"
                    })
                    .map(|conversation| conversation.name.clone())
                    .collect(),
                name_rule: Default::default(),
            })
            .collect();
        let channel_ids = snapshot
            .conversations
            .iter()
            .filter(|conversation| conversation.kind == "channel")
            .map(|conversation| {
                (
                    NetworkId(conversation.network),
                    conversation.name.clone(),
                    ConversationId(conversation.id),
                )
            })
            .collect();
        let mut state = AppState::with_networks_and_ids(networks, channel_ids);
        let mut message_times = HashMap::new();
        let mut unavailable_details = std::collections::HashSet::new();

        for network in &snapshot.networks {
            state.set_status(NetworkId(network.id), network.status.clone().into());
        }
        for conversation in &snapshot.conversations {
            let network = NetworkId(conversation.network);
            let id = ConversationId(conversation.id);
            if conversation.kind == "private" {
                state
                    .private_conversation_with_id(
                        network,
                        &conversation.name,
                        &conversation.name,
                        id,
                    )
                    .ok_or(())?;
            } else if conversation.kind != "channel" {
                return Err(());
            }
            if conversation.joined && conversation.kind == "channel" {
                state.joined_channel_with_id(network, id);
            }
            if conversation.members.is_none() || conversation.messages.is_none() {
                unavailable_details.insert(id);
            }
            state.set_topic_for(network, id, &conversation.topic);
            if let Some(members) = &conversation.members {
                state.set_members_for(network, id, members.iter().map(Member::plain).collect());
            }
            if let Some(messages) = &conversation.messages {
                for message in messages {
                    let time = parse_time_of_day(&message.time).ok_or(())?;
                    if message.activity {
                        state.append_conversation_activity(id, message.text.clone());
                        message_times.entry(id).or_insert_with(Vec::new).push(time);
                        continue;
                    }
                    let kind = if message.action {
                        Kind::Action
                    } else if message.notice {
                        Kind::Notice
                    } else {
                        Kind::Message
                    };
                    let text = if message.notice {
                        message
                            .text
                            .strip_prefix("[NOTICE] ")
                            .unwrap_or(&message.text)
                    } else {
                        &message.text
                    };
                    if !state.append_conversation_message(
                        id,
                        &message.sender,
                        text,
                        kind,
                        MessageMeta::live(),
                        Unread::Leave,
                    ) {
                        return Err(());
                    }
                    message_times.entry(id).or_insert_with(Vec::new).push(time);
                }
            }
        }
        let rendered_lines = state
            .conversations()
            .iter()
            .map(|conversation| {
                let times = message_times
                    .get(&conversation.id)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                (
                    conversation.id,
                    Rc::new(render_conversation_lines(conversation, times)),
                )
            })
            .collect();
        let selected_conversation = snapshot
            .conversations
            .first()
            .map(|conversation| ConversationId(conversation.id));
        #[cfg(target_arch = "wasm32")]
        let line_count = selected_conversation
            .and_then(|id| state.conversation(id))
            .map_or(0, |conversation| conversation.messages.len());
        Ok(Self {
            state,
            selected_conversation,
            unavailable_details,
            rendered_lines,
            omitted: snapshot.omitted,
            #[cfg(target_arch = "wasm32")]
            load_error: false,
            #[cfg(target_arch = "wasm32")]
            log: ListState::new(line_count, ListAlignment::Top, px(400.)),
            #[cfg(target_arch = "wasm32")]
            ime_input: None,
        })
    }

    #[cfg(target_arch = "wasm32")]
    fn failed_to_load() -> Self {
        Self {
            state: AppState::with_networks_and_ids(Vec::new(), Vec::new()),
            selected_conversation: None,
            unavailable_details: std::collections::HashSet::new(),
            rendered_lines: HashMap::new(),
            omitted: SnapshotOmitted::default(),
            load_error: true,
            #[cfg(target_arch = "wasm32")]
            log: ListState::new(0, ListAlignment::Top, px(400.)),
            #[cfg(target_arch = "wasm32")]
            ime_input: None,
        }
    }
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Deserialize)]
struct Snapshot {
    networks: Vec<SnapshotNetwork>,
    conversations: Vec<SnapshotConversation>,
    omitted: SnapshotOmitted,
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Default, Deserialize)]
struct SnapshotOmitted {
    networks: usize,
    conversations: usize,
    detail: usize,
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Deserialize)]
struct SnapshotNetwork {
    id: u32,
    name: String,
    status: SnapshotStatus,
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Clone, Deserialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
enum SnapshotStatus {
    Connecting,
    SigningIn,
    Online,
    Disconnected(String),
}

#[cfg(any(target_arch = "wasm32", test))]
impl From<SnapshotStatus> for ConnectionStatus {
    fn from(status: SnapshotStatus) -> Self {
        match status {
            SnapshotStatus::Connecting => Self::Connecting,
            SnapshotStatus::SigningIn => Self::SigningIn,
            SnapshotStatus::Online => Self::Online,
            SnapshotStatus::Disconnected(reason) => Self::Disconnected(reason),
        }
    }
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Deserialize)]
struct SnapshotConversation {
    id: u32,
    network: u32,
    kind: String,
    name: String,
    joined: bool,
    topic: String,
    members: Option<Vec<String>>,
    messages: Option<Vec<SnapshotMessage>>,
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Deserialize)]
struct SnapshotMessage {
    #[serde(default)]
    activity: bool,
    time: String,
    sender: String,
    text: String,
    #[serde(default)]
    notice: bool,
    #[serde(default)]
    action: bool,
}

#[cfg(any(target_arch = "wasm32", test))]
fn parse_time_of_day(value: &str) -> Option<TimeOfDay> {
    if value.len() != 5 || value.as_bytes().get(2) != Some(&b':') {
        return None;
    }
    let hour = value[..2].parse::<u8>().ok()?;
    let minute = value[3..].parse::<u8>().ok()?;
    (hour < 24 && minute < 60).then(|| TimeOfDay::new(hour, minute))
}

#[cfg(any(target_arch = "wasm32", test))]
fn render_conversation_lines(conversation: &Conversation, times: &[TimeOfDay]) -> Vec<String> {
    conversation
        .messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            format!(
                "{}  <{}> {}",
                times.get(index).unwrap_or(&message.time),
                display::shown_line(&message.sender, Some(256)),
                display::shown_line(&display::strip_formatting(&message.text), Some(1024)),
            )
        })
        .collect()
}

#[cfg(target_arch = "wasm32")]
impl Render for BrowserChat {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let ime_input = self
            .ime_input
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx)))
            .clone();
        let compact = window.viewport_size().height < px(360.);
        let very_compact = window.viewport_size().height < px(220.);
        let selected = self
            .selected_conversation
            .and_then(|id| self.state.conversation(id));
        let status_network = selected
            .map(|conversation| conversation.network)
            .or_else(|| self.state.networks().first().map(|network| network.id));
        let status = match status_network.and_then(|network| self.state.status(network)) {
            Some(ConnectionStatus::Connecting) => "Connecting",
            Some(ConnectionStatus::SigningIn) => "Signing in",
            Some(ConnectionStatus::Online) => "Connected",
            Some(ConnectionStatus::Disconnected(_)) => "Disconnected",
            None => "Unavailable",
        };
        let channel_name = selected.map_or_else(
            || "No conversation".to_owned(),
            |conversation| {
                let network = self
                    .state
                    .networks()
                    .iter()
                    .find(|network| network.id == conversation.network)
                    .map_or("Network", |network| network.name.as_str());
                format!(
                    "{} / {}",
                    display::shown_line(network, Some(1024)),
                    display::shown_line(&conversation.name, Some(1024))
                )
            },
        );
        let selected_id = selected.map(|conversation| conversation.id);
        let detail_unavailable =
            selected_id.is_some_and(|id| self.unavailable_details.contains(&id));
        let members = selected
            .filter(|_| !detail_unavailable)
            .map(|conversation| {
                let mut shown = conversation
                    .members
                    .iter()
                    .take(MAX_VISIBLE_MEMBERS)
                    .map(|member| display::shown_line(&member.label(), Some(256)))
                    .collect::<Vec<_>>();
                let remaining = conversation.members.len().saturating_sub(shown.len());
                if remaining > 0 {
                    shown.push(format!("+ {remaining} more"));
                }
                shown.join(" · ")
            })
            .unwrap_or_default();
        let lines = selected_id
            .filter(|_| !detail_unavailable)
            .and_then(|id| self.rendered_lines.get(&id))
            .cloned();
        let log = self.log.clone();
        let viewport = window.viewport_size();
        let member_max_height = (viewport.height / 4.).min(px(96.));
        let has_omitted_data =
            self.omitted.networks > 0 || self.omitted.conversations > 0 || self.omitted.detail > 0;
        let ime_gap_count = if has_omitted_data { 5. } else { 4. };
        let ime_reserved_height = px(48. + 72. + 32. + 64. + MIN_LOG_HEIGHT + ime_gap_count * 8.)
            + member_max_height
            + if has_omitted_data { px(24.) } else { px(0.) };
        let show_ime_input = !compact && viewport.height >= ime_reserved_height;
        let horizontal_padding = if compact { px(16.) } else { px(48.) };
        let line_width = viewport.width - horizontal_padding;
        let conversation_choices = self
            .state
            .conversations()
            .iter()
            .map(|conversation| {
                let id = conversation.id;
                let active = Some(id) == selected_id;
                let network = self
                    .state
                    .networks()
                    .iter()
                    .find(|network| network.id == conversation.network)
                    .map_or("Network", |network| network.name.as_str());
                let label = format!("{} / {}", network, conversation.name);
                div()
                    .id(format!("conversation-{}", id.0))
                    .flex_none()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(if active { 0x374151 } else { 0x22252d }))
                    .child(display::shown_line(&label, Some(1024)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(count) = this.select_conversation(id) {
                            this.log.reset(count);
                            cx.notify();
                        }
                    }))
            })
            .collect::<Vec<_>>();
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
                                    .child(channel_name.clone()),
                            )
                            .child(div().text_sm().text_color(rgb(0x9ca3af)).child(status)),
                    )
            })
            .when(!very_compact, |view| {
                view.child(div().text_2xl().child("CayenChat WebUI"))
                    .child(div().text_color(rgb(0x9ca3af)).child(channel_name.clone()))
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
            .when(self.load_error, |view| {
                view.child(div().child("スナップショットを読み込めませんでした。"))
            })
            .when(!self.load_error, |view| {
                view.child(
                    div()
                        .id("conversation-choices")
                        .flex_none()
                        .flex()
                        .gap_1()
                        .overflow_x_scroll()
                        .children(conversation_choices),
                )
                .child(
                    div()
                        .id("members")
                        .flex_none()
                        .text_sm()
                        .text_color(rgb(0x9ca3af))
                        .whitespace_normal()
                        .max_h(member_max_height)
                        .overflow_y_scroll()
                        .child(if detail_unavailable {
                            "Members and log details were not included in the initial snapshot."
                                .to_owned()
                        } else {
                            format!("Members: {members}")
                        }),
                )
                .when(
                    has_omitted_data,
                    |view| {
                        view.child(
                            div().flex_none().text_sm().child(format!(
                                "Initial snapshot omitted data ({} networks, {} conversations, {} details).",
                                self.omitted.networks,
                                self.omitted.conversations,
                                self.omitted.detail
                            )),
                        )
                    },
                )
            })
            .child(
                list(log, move |index, _, _| {
                    div()
                        .w(line_width)
                        .whitespace_normal()
                        .child(
                            lines
                                .as_ref()
                                .and_then(|lines| lines.get(index))
                                .cloned()
                                .unwrap_or_default(),
                        )
                        .into_any_element()
                })
                .w_full()
                .flex_1()
                .min_h(px(MIN_LOG_HEIGHT)),
            )
            .when(show_ime_input, |view| {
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
pub fn start(snapshot_json: String) {
    use gpui_pre_web::{CanvasFontFallback, WebBackendPreference, WebPlatform};
    use std::rc::Rc;

    gpui_platform::web_init();
    let platform = Rc::new(WebPlatform::new_with_backend_and_font_fallback(
        false,
        WebBackendPreference::Auto,
        CanvasFontFallback::EmojiAndCjk,
    ));
    let app = Application::with_platform(platform).with_assets(());
    let handle = app.run_embedded(move |cx: &mut App| {
        gpui_base::init(cx);
        cx.text_system()
            .add_fonts(vec![std::borrow::Cow::Borrowed(include_bytes!(
                "../assets/IBMPlexSans.ttf"
            ))])
            .expect("load browser UI font");
        let chat = cx.new(|_| {
            serde_json::from_str(&snapshot_json)
                .ok()
                .and_then(|snapshot| BrowserChat::from_snapshot(snapshot).ok())
                .unwrap_or_else(BrowserChat::failed_to_load)
        });
        cx.open_window(WindowOptions::default(), move |_, _| chat)
            .expect("open browser chat window");
    });
    APP_HANDLE.with(|slot| *slot.borrow_mut() = Some(handle));
}

#[cfg(not(target_arch = "wasm32"))]
pub fn start() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_snapshot_values_populate_the_shared_model() {
        let snapshot = serde_json::from_str(
            r##"{
                "networks":[{"id":7,"name":"Example","status":{"state":"online"}}],
                "conversations":[{"id":42,"network":7,"kind":"channel","name":"#cayenchat","joined":true,"topic":"Topic","members":["@alice","bob"],"messages":[{"time":"12:34","sender":"alice\u202e","text":"hello\u000304 world","activity":false,"notice":false,"action":false},{"time":"12:35","sender":"bob","text":"[NOTICE] hello notice","activity":false,"notice":true,"action":false}]}],
                "omitted":{"networks":0,"conversations":0,"detail":0}
            }"##,
        )
        .unwrap();
        let chat = BrowserChat::from_snapshot(snapshot).unwrap();
        assert!(matches!(
            chat.state.status(NetworkId(7)),
            Some(ConnectionStatus::Online)
        ));
        let conversation = chat.state.selected_channel().unwrap();
        assert_eq!(conversation.id, ConversationId(42));
        assert_eq!(conversation.name, "#cayenchat");
        assert_eq!(conversation.topic, "Topic");
        assert_eq!(conversation.members.len(), 2);
        assert_eq!(conversation.members[0].label(), "@alice");
        assert_eq!(conversation.messages.len(), 2);
        assert_eq!(conversation.messages[0].sender, "alice\u{202e}");
        assert_eq!(conversation.messages[0].text, "hello\u{0003}04 world");
        assert_eq!(conversation.messages[1].text, "[NOTICE] hello notice");
        assert!(conversation.messages[1].notice);
        assert_eq!(
            chat.rendered_lines.get(&ConversationId(42)).unwrap()[0],
            "12:34  <alice\u{200b}> hello world"
        );
        assert_eq!(
            chat.rendered_lines.get(&ConversationId(42)).unwrap()[1],
            "12:35  <bob> [NOTICE] hello notice"
        );
    }

    #[test]
    fn network_status_is_available_without_a_conversation() {
        let snapshot = serde_json::from_str(
            r#"{"networks":[{"id":7,"name":"Example","status":{"state":"online"}}],"conversations":[],"omitted":{"networks":0,"conversations":0,"detail":0}}"#,
        )
        .unwrap();
        let chat = BrowserChat::from_snapshot(snapshot).unwrap();
        assert!(chat.state.selected_channel().is_none());
        assert_eq!(
            chat.state.status(NetworkId(7)),
            Some(&ConnectionStatus::Online)
        );
    }

    #[test]
    fn snapshot_keeps_all_conversations_and_selects_a_private_only_snapshot() {
        let snapshot = serde_json::from_str(
            r##"{
                "networks":[{"id":7,"name":"Example","status":{"state":"online"}}],
                "conversations":[
                    {"id":42,"network":7,"kind":"channel","name":"#alpha","joined":true,"topic":"","members":[],"messages":[{"time":"12:34","sender":"alice","text":"alpha log","activity":false}]},
                    {"id":43,"network":7,"kind":"channel","name":"#beta","joined":true,"topic":"","members":[],"messages":[{"time":"12:35","sender":"bob","text":"beta log","activity":false}]}
                ],
                "omitted":{"networks":0,"conversations":0,"detail":0}
            }"##,
        )
        .unwrap();
        let mut chat = BrowserChat::from_snapshot(snapshot).unwrap();
        assert_eq!(chat.selected_conversation, Some(ConversationId(42)));
        assert_eq!(chat.state.conversations().len(), 2);
        assert_eq!(chat.select_conversation(ConversationId(43)), Some(1));
        assert_eq!(chat.selected_conversation, Some(ConversationId(43)));
        assert_eq!(
            chat.state
                .conversation(ConversationId(43))
                .unwrap()
                .messages[0]
                .text,
            "beta log"
        );
        assert_eq!(chat.select_conversation(ConversationId(999)), None);

        let snapshot = serde_json::from_str(
            r##"{
                "networks":[{"id":7,"name":"Example","status":{"state":"online"}}],
                "conversations":[{"id":44,"network":7,"kind":"private","name":"alice","joined":false,"topic":"","members":["alice"],"messages":[{"time":"12:36","sender":"alice","text":"private log","activity":false}]}],
                "omitted":{"networks":0,"conversations":0,"detail":0}
            }"##,
        )
        .unwrap();
        let chat = BrowserChat::from_snapshot(snapshot).unwrap();
        assert_eq!(chat.selected_conversation, Some(ConversationId(44)));
        assert_eq!(
            chat.state
                .conversation(ConversationId(44))
                .unwrap()
                .messages[0]
                .text,
            "private log"
        );
    }

    #[test]
    fn omitted_conversation_details_are_not_presented_as_empty() {
        let snapshot = serde_json::from_str(
            r##"{
                "networks":[{"id":7,"name":"Example","status":{"state":"online"}}],
                "conversations":[{"id":42,"network":7,"kind":"channel","name":"#alpha","joined":true,"topic":"","members":null,"messages":null}],
                "omitted":{"networks":0,"conversations":0,"detail":1}
            }"##,
        )
        .unwrap();
        let chat = BrowserChat::from_snapshot(snapshot).unwrap();
        assert!(chat.unavailable_details.contains(&ConversationId(42)));
        assert_eq!(chat.omitted.networks, 0);
        assert_eq!(chat.omitted.conversations, 0);
        assert_eq!(chat.omitted.detail, 1);
    }
}
