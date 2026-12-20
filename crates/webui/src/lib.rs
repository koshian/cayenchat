// SPDX-License-Identifier: GPL-3.0-only
//! The browser's read-only chat screen: the desktop's four panes (log, input,
//! members, channel tree) drawn with GPUI from the shared conversation model.

use cayenchat_app::{AppState, ConnectionStatus, Kind, MessageMeta, NetworkConfig, Unread};
use cayenchat_model::{Conversation, ConversationId, Member, NetworkId, TimeOfDay, display};
use cayenchat_ui_common::splitter;
use gpui::{
    Context, IntoElement, ListAlignment, ListState, ParentElement, Render,
    StatefulInteractiveElement as _, Styled, Window, div, list, prelude::*, px, rgb, uniform_list,
};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const BACKGROUND: u32 = 0x17191f;
const TEXT: u32 = 0xe5e7eb;
const MUTED: u32 = 0x9ca3af;
const LINE: u32 = 0x374151;
const SELECTED: u32 = 0x374151;
/// The narrowest the right column and the smallest a pane in it can be made.
const RIGHT_WIDTH_MIN: f32 = 80.;
const RIGHT_WIDTH: f32 = 200.;
const PANE_HEIGHT_MIN: f32 = 40.;

/// Owns the same application state and model instances used by the desktop.
/// What is selected, how far each pane is scrolled and how large it is belong
/// to this browser alone; the host is only ever read.
pub struct BrowserChat {
    state: AppState,
    selected_conversation: Option<ConversationId>,
    unavailable_details: HashSet<ConversationId>,
    rendered_lines: HashMap<ConversationId, Rc<Vec<String>>>,
    omitted: SnapshotOmitted,
    load_error: bool,
    /// The live update stream is connected (it reconnects by itself).
    live: bool,
    log: ListState,
    /// The dragged sizes of the right column and of the member list in it.
    right_width: Option<f32>,
    members_height: Option<f32>,
}

/// How many of the oldest lines of `old` are gone from `new`, when `new`
/// continues the same log: what is left of `old` agrees with the start of
/// `new` (lines may have been added at the end). `None` when nothing of the
/// two lines up.
fn lines_dropped_from_front(old: &[String], new: &[String]) -> Option<usize> {
    let first = new.first()?;
    (0..old.len()).find(|&dropped| {
        let kept = &old[dropped..];
        let overlap = kept.len().min(new.len());
        kept[0] == *first && kept[..overlap] == new[..overlap]
    })
}

fn log_state(line_count: usize) -> ListState {
    ListState::new(line_count, ListAlignment::Top, px(400.))
}

impl BrowserChat {
    /// The view of one `/api/snapshot` body, or of a failed load when it
    /// cannot be read.
    pub fn from_json(json: &str) -> Self {
        serde_json::from_str(json)
            .ok()
            .and_then(|snapshot| Self::from_snapshot(snapshot).ok())
            .unwrap_or_else(Self::failed_to_load)
    }

    /// Applies a newer snapshot body, as one event of the live stream carries
    /// it. A body that cannot be read changes nothing: the next event
    /// replaces all values anyway.
    pub fn update_from_json(&mut self, json: &str) {
        if let Ok(snapshot) = serde_json::from_str(json) {
            let _ = self.replace_snapshot(snapshot);
        }
    }

    fn line_count(&self, id: Option<ConversationId>) -> usize {
        id.and_then(|id| self.state.conversation(id))
            .map_or(0, |conversation| conversation.messages.len())
    }

    fn select_conversation(&mut self, id: ConversationId) -> bool {
        if self.state.conversation(id).is_none() {
            return false;
        }
        if self.selected_conversation != Some(id) {
            self.selected_conversation = Some(id);
            // A different log starts at its top, as on the first load.
            self.log.reset(self.line_count(Some(id)));
        }
        true
    }

    /// Replaces every value with the ones of a newer snapshot, as each event
    /// of the live stream carries them. The selected conversation stays
    /// selected while it exists; the log keeps its place, or keeps following
    /// the end if it was there.
    fn replace_snapshot(&mut self, snapshot: Snapshot) -> Result<(), ()> {
        let next = Self::from_snapshot(snapshot)?;
        let selected = self
            .selected_conversation
            .filter(|id| next.state.conversation(*id).is_some())
            .or(next.selected_conversation);
        let changed_selection = selected != self.selected_conversation;
        let dropped_front = selected.filter(|_| !changed_selection).and_then(|id| {
            lines_dropped_from_front(self.rendered_lines.get(&id)?, next.rendered_lines.get(&id)?)
        });
        let old_count = self.log.item_count();
        self.state = next.state;
        self.unavailable_details = next.unavailable_details;
        self.rendered_lines = next.rendered_lines;
        self.omitted = next.omitted;
        self.selected_conversation = selected;
        self.load_error = false;
        let count = self.line_count(selected);
        // At the end (a log that fits has nothing behind it) the view keeps
        // following it; otherwise the line being read stays put.
        let max = f32::from(self.log.max_offset_for_scrollbar().y);
        let offset = f32::from(-self.log.scroll_px_offset_for_scrollbar().y);
        let following_end = offset >= max - 1.0;
        let top = self.log.logical_scroll_top();
        match dropped_front.filter(|dropped| *dropped <= old_count) {
            // The same log, older lines gone and newer ones added: the lines
            // kept keep their measured heights.
            Some(dropped) => {
                let kept = (old_count - dropped).min(count);
                self.log.splice(0..dropped, 0);
                self.log.splice(kept..old_count - dropped, count - kept);
            }
            None => self.log.reset(count),
        }
        if changed_selection {
            // A different log starts at its top, as on the first load.
        } else if following_end {
            self.log.scroll_to_end();
        } else if let Some(dropped) = dropped_front {
            self.log.scroll_to(gpui::ListOffset {
                item_ix: top
                    .item_ix
                    .saturating_sub(dropped)
                    .min(count.saturating_sub(1)),
                offset_in_item: if top.item_ix < dropped {
                    px(0.)
                } else {
                    top.offset_in_item
                },
            });
        } else {
            self.log.scroll_to(gpui::ListOffset {
                item_ix: top.item_ix.min(count.saturating_sub(1)),
                offset_in_item: top.offset_in_item,
            });
        }
        Ok(())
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
        let mut unavailable_details = HashSet::new();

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
                let members = members.iter().map(|member| Member {
                    nickname: member.nickname.clone(),
                    symbol: member.symbol,
                    operator: member.operator,
                });
                state.set_members_for(network, id, members.collect());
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
        let line_count = selected_conversation
            .and_then(|id| state.conversation(id))
            .map_or(0, |conversation| conversation.messages.len());
        Ok(Self {
            state,
            selected_conversation,
            unavailable_details,
            rendered_lines,
            omitted: snapshot.omitted,
            load_error: false,
            live: true,
            log: log_state(line_count),
            right_width: None,
            members_height: None,
        })
    }

    fn failed_to_load() -> Self {
        Self {
            state: AppState::with_networks_and_ids(Vec::new(), Vec::new()),
            selected_conversation: None,
            unavailable_details: HashSet::new(),
            rendered_lines: HashMap::new(),
            omitted: SnapshotOmitted::default(),
            load_error: true,
            live: true,
            log: log_state(0),
            right_width: None,
            members_height: None,
        }
    }

    fn network_name(&self, id: NetworkId) -> &str {
        self.state
            .networks()
            .iter()
            .find(|network| network.id == id)
            .map_or("Network", |network| network.name.as_str())
    }

    fn status_text(&self, id: NetworkId) -> &'static str {
        match self.state.status(id) {
            Some(ConnectionStatus::Connecting) => "Connecting",
            Some(ConnectionStatus::SigningIn) => "Signing in",
            Some(ConnectionStatus::Online) => "Connected",
            Some(ConnectionStatus::Disconnected(_)) => "Disconnected",
            None => "Unavailable",
        }
    }

    /// The selected conversation's server, name, connection status and topic,
    /// with the notices about the whole view.
    fn header(&self, max_height: f32) -> impl IntoElement + use<> {
        let selected = self
            .selected_conversation
            .and_then(|id| self.state.conversation(id));
        let network = selected
            .map(|conversation| conversation.network)
            .or_else(|| self.state.networks().first().map(|network| network.id));
        let name = selected.map_or_else(
            || "No conversation".to_owned(),
            |conversation| {
                format!(
                    "{} / {}",
                    display::shown_line(self.network_name(conversation.network), Some(1024)),
                    display::shown_line(&conversation.name, Some(1024))
                )
            },
        );
        let status = network.map_or("Unavailable", |id| self.status_text(id));
        let topic = selected
            .filter(|conversation| !conversation.topic.is_empty())
            .map(|conversation| {
                display::shown_line(&display::strip_formatting(&conversation.topic), Some(1024))
            });
        let omitted = &self.omitted;
        let has_omitted_data =
            omitted.networks > 0 || omitted.conversations > 0 || omitted.detail > 0;
        div()
            .id("header")
            .flex_none()
            .max_h(px(max_height))
            .overflow_y_scroll()
            .px_2()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(name)
            .child(div().text_sm().text_color(rgb(MUTED)).child(status))
            .when_some(topic, |view, topic| {
                view.child(div().text_sm().whitespace_normal().child(topic))
            })
            .when(!self.live, |view| {
                view.child(
                    div()
                        .text_sm()
                        .child("Live updates are disconnected. Reconnecting…"),
                )
            })
            .when(self.load_error, |view| {
                view.child(div().child("スナップショットを読み込めませんでした。"))
            })
            .when(has_omitted_data, |view| {
                view.child(div().text_sm().whitespace_normal().child(format!(
                    "Initial snapshot omitted data ({} networks, {} conversations, {} details).",
                    omitted.networks, omitted.conversations, omitted.detail
                )))
            })
    }

    fn log_pane(&self, width: f32) -> impl IntoElement + use<> {
        let selected = self.selected_conversation;
        let unavailable = selected.is_some_and(|id| self.unavailable_details.contains(&id));
        let lines = selected
            .filter(|_| !unavailable)
            .and_then(|id| self.rendered_lines.get(&id))
            .cloned();
        // The list lays its items out without a width of its own to wrap at.
        let line_width = px((width - 16.).max(0.));
        div()
            .debug_selector(|| "pane-log".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .px_2()
            .when(unavailable, |view| {
                view.child(
                    div().text_sm().text_color(rgb(MUTED)).child(
                        "Members and log details were not included in the initial snapshot.",
                    ),
                )
            })
            .child(
                list(self.log.clone(), move |index, _, _| {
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
                .min_h_0(),
            )
    }

    /// Where the desktop has its input field. Nothing can be typed or sent.
    fn input_pane(&self) -> impl IntoElement + use<> {
        div()
            .debug_selector(|| "pane-input".into())
            .flex_none()
            .m_1()
            .px_2()
            .py_1()
            .border_1()
            .border_color(rgb(LINE))
            .rounded_md()
            .text_sm()
            .text_color(rgb(MUTED))
            .truncate()
            .child("Read-only: messages cannot be sent from this page.")
    }

    /// The member list's heading. It has no count when the members are not
    /// known, which is not the same as there being none.
    fn members_heading(&self) -> String {
        self.selected_conversation
            .filter(|id| !self.unavailable_details.contains(id))
            .and_then(|id| self.state.conversation(id))
            .map(|conversation| format!("Members: {}", conversation.members.len()))
            .unwrap_or_else(|| "Members".to_owned())
    }

    fn members_pane(&self, height: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = self
            .selected_conversation
            .filter(|id| !self.unavailable_details.contains(id))
            .and_then(|id| self.state.conversation(id));
        let id = selected.map_or(0, |conversation| conversation.id.0);
        let count = selected.map_or(0, |conversation| conversation.members.len());
        div()
            .debug_selector(|| "pane-members".into())
            .flex()
            .flex_col()
            .flex_none()
            .h(px(height))
            .px_2()
            .child(
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(self.members_heading()),
            )
            .child(
                // Each conversation keeps a scroll position of its own.
                uniform_list(
                    ("members", id as usize),
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _, _| {
                        let members = this
                            .selected_conversation
                            .and_then(|id| this.state.conversation(id))
                            .map(|conversation| conversation.members.as_slice())
                            .unwrap_or_default();
                        range
                            .filter_map(|index| members.get(index))
                            .map(|member| {
                                div()
                                    .truncate()
                                    .child(display::shown_line(&member.label(), Some(256)))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0(),
            )
    }

    /// Servers with their connection status, each with its conversations, in
    /// the desktop's tree order.
    fn tree_pane(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut rows = Vec::new();
        let by_id: HashMap<_, _> = self
            .state
            .conversations()
            .iter()
            .map(|conversation| (conversation.id, conversation))
            .collect();
        for (network, conversations) in self.state.display_tree().servers {
            rows.push(
                div()
                    .flex_none()
                    .px_2()
                    .truncate()
                    .child(display::shown_line(self.network_name(network), Some(1024)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(self.status_text(network)),
                    )
                    .into_any_element(),
            );
            for id in conversations {
                let Some(conversation) = by_id.get(&id) else {
                    continue;
                };
                rows.push(
                    div()
                        .id(("conversation", id.0 as usize))
                        .debug_selector(move || format!("conversation-{}", id.0))
                        .flex_none()
                        .pl_4()
                        .pr_2()
                        .truncate()
                        .cursor_pointer()
                        .when(self.selected_conversation == Some(id), |row| {
                            row.bg(rgb(SELECTED))
                        })
                        .child(display::shown_line(&conversation.name, Some(1024)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.select_conversation(id) {
                                cx.notify();
                            }
                        }))
                        .into_any_element(),
                );
            }
        }
        div()
            .id("tree")
            .debug_selector(|| "pane-tree".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children(rows)
    }
}

#[derive(Deserialize)]
struct Snapshot {
    networks: Vec<SnapshotNetwork>,
    conversations: Vec<SnapshotConversation>,
    omitted: SnapshotOmitted,
}

#[derive(Default, Deserialize)]
struct SnapshotOmitted {
    networks: usize,
    conversations: usize,
    detail: usize,
}

#[derive(Deserialize)]
struct SnapshotNetwork {
    id: u32,
    name: String,
    status: SnapshotStatus,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
enum SnapshotStatus {
    Connecting,
    SigningIn,
    Online,
    Disconnected(String),
}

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

#[derive(Deserialize)]
struct SnapshotConversation {
    id: u32,
    network: u32,
    kind: String,
    name: String,
    joined: bool,
    topic: String,
    members: Option<Vec<SnapshotMember>>,
    messages: Option<Vec<SnapshotMessage>>,
}

#[derive(Deserialize)]
struct SnapshotMember {
    nickname: String,
    symbol: Option<char>,
    operator: bool,
}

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

fn parse_time_of_day(value: &str) -> Option<TimeOfDay> {
    if value.len() != 5 || value.as_bytes().get(2) != Some(&b':') {
        return None;
    }
    let hour = value[..2].parse::<u8>().ok()?;
    let minute = value[3..].parse::<u8>().ok()?;
    (hour < 24 && minute < 60).then(|| TimeOfDay::new(hour, minute))
}

fn render_conversation_lines(conversation: &Conversation, times: &[TimeOfDay]) -> Vec<String> {
    conversation
        .messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            let time = times.get(index).unwrap_or(&message.time);
            let text = display::strip_formatting(&message.text);
            let text = display::shown_line(&text, Some(1024));
            // A join or a topic change has no sender to name.
            if message.activity {
                format!("{time}  {text}")
            } else {
                let sender = display::shown_line(&message.sender, Some(256));
                format!("{time}  <{sender}> {text}")
            }
        })
        .collect()
}

impl Render for BrowserChat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        // The right column never takes more than half, and the member list
        // leaves room for the tree.
        let right_max = (width / 2.).max(RIGHT_WIDTH_MIN);
        let right_width = self
            .right_width
            .unwrap_or(RIGHT_WIDTH.min(width * 0.35))
            .clamp(RIGHT_WIDTH_MIN, right_max);
        let members_max = (height - PANE_HEIGHT_MIN).max(PANE_HEIGHT_MIN);
        let members_height = self
            .members_height
            .unwrap_or(height / 2.)
            .clamp(PANE_HEIGHT_MIN, members_max);
        let left_width = width - right_width - splitter::HANDLE_THICKNESS;

        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            // The log keeps the rest of a low window.
            .child(self.header(height / 3.))
            .child(self.log_pane(left_width))
            .child(self.input_pane());
        let right_split = splitter::splitter(
            "right-split",
            splitter::Axis::Horizontal,
            splitter::Anchor::After,
            right_width,
            RIGHT_WIDTH_MIN..=right_max,
            rgb(LINE),
            cx,
            |this: &mut Self, width, _, _| this.right_width = Some(width),
        );
        let members_split = splitter::splitter(
            "members-split",
            splitter::Axis::Vertical,
            splitter::Anchor::Before,
            members_height,
            PANE_HEIGHT_MIN..=members_max,
            rgb(LINE),
            cx,
            |this: &mut Self, height, _, _| this.members_height = Some(height),
        );
        let right = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(right_width))
            .h_full()
            .child(self.members_pane(members_height, cx))
            .child(members_split)
            .child(self.tree_pane(cx));
        div()
            .flex()
            .size_full()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .child(left)
            .child(right_split)
            .child(right)
    }
}

/// Starts the GPUI Web backend after the JavaScript loader initialized WASM.
#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use gpui::{App, Application, ApplicationHandle, WindowOptions};
    use wasm_bindgen::prelude::wasm_bindgen;

    thread_local! {
        static APP_HANDLE: std::cell::RefCell<Option<ApplicationHandle>> =
            const { std::cell::RefCell::new(None) };
        static CHAT: std::cell::RefCell<Option<gpui::Entity<BrowserChat>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Runs `f` on the chat view, from the loader's JavaScript callbacks.
    fn with_chat(f: impl FnOnce(&mut BrowserChat, &mut Context<BrowserChat>)) {
        let Some(chat) = CHAT.with(|slot| slot.borrow().clone()) else {
            return;
        };
        APP_HANDLE.with(|slot| {
            if let Some(handle) = slot.borrow().as_ref() {
                handle.update(|cx| {
                    chat.update(cx, |chat, cx| {
                        f(chat, cx);
                        cx.notify();
                    })
                });
            }
        });
    }

    /// Applies one `snapshot` event of `/api/events`.
    #[wasm_bindgen]
    pub fn update(snapshot_json: String) {
        with_chat(|chat, _| chat.update_from_json(&snapshot_json));
    }

    /// Whether the live update stream is connected.
    #[wasm_bindgen]
    pub fn set_live(live: bool) {
        with_chat(|chat, _| chat.live = live);
    }

    #[wasm_bindgen]
    pub fn start(snapshot_json: String) {
        use gpui_pre_web::{CanvasFontFallback, WebBackendPreference, WebPlatform};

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
            let chat = cx.new(|_| BrowserChat::from_json(&snapshot_json));
            CHAT.with(|slot| *slot.borrow_mut() = Some(chat.clone()));
            cx.open_window(WindowOptions::default(), move |_, _| chat)
                .expect("open browser chat window");
        });
        APP_HANDLE.with(|slot| *slot.borrow_mut() = Some(handle));
    }
}

#[cfg(test)]
mod screen_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_snapshot_values_populate_the_shared_model() {
        let snapshot = serde_json::from_str(
            r##"{
                "networks":[{"id":7,"name":"Example","status":{"state":"online"}}],
                "conversations":[{"id":42,"network":7,"kind":"channel","name":"#cayenchat","joined":true,"topic":"Topic","members":[{"nickname":"alice","symbol":"@","operator":true},{"nickname":"bob","symbol":null,"operator":false}],"messages":[{"time":"12:34","sender":"alice\u202e","text":"hello\u000304 world","activity":false,"notice":false,"action":false},{"time":"12:35","sender":"bob","text":"[NOTICE] hello notice","activity":false,"notice":true,"action":false}]}],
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
        assert!(chat.select_conversation(ConversationId(43)));
        assert_eq!(chat.selected_conversation, Some(ConversationId(43)));
        assert_eq!(
            chat.state
                .conversation(ConversationId(43))
                .unwrap()
                .messages[0]
                .text,
            "beta log"
        );
        assert!(!chat.select_conversation(ConversationId(999)));

        let snapshot = serde_json::from_str(
            r##"{
                "networks":[{"id":7,"name":"Example","status":{"state":"online"}}],
                "conversations":[{"id":44,"network":7,"kind":"private","name":"alice","joined":false,"topic":"","members":[{"nickname":"alice","symbol":null,"operator":false}],"messages":[{"time":"12:36","sender":"alice","text":"private log","activity":false}]}],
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

    fn live_snapshot(status: &str, lines: &[&str], topic: &str) -> Snapshot {
        let messages = lines
            .iter()
            .map(|text| {
                format!(r#"{{"time":"12:34","sender":"alice","text":"{text}","activity":false}}"#)
            })
            .collect::<Vec<_>>()
            .join(",");
        serde_json::from_str(&format!(
            r##"{{
                "networks":[{{"id":7,"name":"Example","status":{{"state":"{status}"}}}}],
                "conversations":[
                    {{"id":42,"network":7,"kind":"channel","name":"#alpha","joined":true,"topic":"{topic}","members":[{{"nickname":"alice","symbol":null,"operator":false}}],"messages":[{messages}]}},
                    {{"id":43,"network":7,"kind":"channel","name":"#beta","joined":true,"topic":"","members":[],"messages":[]}}
                ],
                "omitted":{{"networks":0,"conversations":0,"detail":0}}
            }}"##
        ))
        .unwrap()
    }

    #[test]
    fn a_live_event_replaces_status_topic_members_and_log() {
        let mut chat =
            BrowserChat::from_snapshot(live_snapshot("connecting", &["one"], "old")).unwrap();
        chat.replace_snapshot(live_snapshot("online", &["one", "two"], "new"))
            .unwrap();
        assert_eq!(
            chat.state.status(NetworkId(7)),
            Some(&ConnectionStatus::Online)
        );
        let conversation = chat.state.conversation(ConversationId(42)).unwrap();
        assert_eq!(conversation.topic, "new");
        // Each event holds the whole log: nothing is added twice.
        assert_eq!(conversation.messages.len(), 2);
        assert_eq!(
            chat.rendered_lines.get(&ConversationId(42)).unwrap().len(),
            2
        );
        assert_eq!(
            chat.rendered_lines.get(&ConversationId(42)).unwrap()[1],
            "12:34  <alice> two"
        );
    }

    #[test]
    fn a_live_event_keeps_the_selection_while_it_exists() {
        let mut chat = BrowserChat::from_snapshot(live_snapshot("online", &["one"], "")).unwrap();
        chat.select_conversation(ConversationId(43));
        chat.replace_snapshot(live_snapshot("online", &["one", "two"], ""))
            .unwrap();
        assert_eq!(chat.selected_conversation, Some(ConversationId(43)));

        let only_alpha = serde_json::from_str(
            r##"{"networks":[{"id":7,"name":"Example","status":{"state":"online"}}],"conversations":[{"id":42,"network":7,"kind":"channel","name":"#alpha","joined":true,"topic":"","members":[],"messages":[]}],"omitted":{"networks":0,"conversations":0,"detail":0}}"##,
        )
        .unwrap();
        chat.replace_snapshot(only_alpha).unwrap();
        assert_eq!(chat.selected_conversation, Some(ConversationId(42)));
        assert!(chat.state.conversation(ConversationId(43)).is_none());
    }

    #[test]
    fn trimmed_lines_are_found_by_what_the_new_log_still_shares() {
        let lines = |range: std::ops::Range<u32>| -> Vec<String> {
            range.map(|n| format!("line {n}")).collect()
        };
        assert_eq!(
            lines_dropped_from_front(&lines(0..5), &lines(0..7)),
            Some(0)
        );
        assert_eq!(
            lines_dropped_from_front(&lines(0..5), &lines(2..7)),
            Some(2)
        );
        assert_eq!(
            lines_dropped_from_front(&lines(0..5), &lines(4..5)),
            Some(4)
        );
        assert_eq!(lines_dropped_from_front(&lines(0..5), &lines(5..8)), None);
        assert_eq!(lines_dropped_from_front(&[], &lines(0..2)), None);
        // Repeated lines: the smallest shift that agrees.
        let same = vec!["a".to_owned(); 3];
        assert_eq!(lines_dropped_from_front(&same, &same), Some(0));
    }

    #[test]
    fn an_unreadable_live_event_leaves_the_view_as_it_was() {
        let mut chat = BrowserChat::from_snapshot(live_snapshot("online", &["one"], "")).unwrap();
        let bad_time = serde_json::from_str(
            r##"{"networks":[{"id":7,"name":"Example","status":{"state":"online"}}],"conversations":[{"id":42,"network":7,"kind":"channel","name":"#alpha","joined":true,"topic":"","members":[],"messages":[{"time":"bad","sender":"a","text":"x"}]}],"omitted":{"networks":0,"conversations":0,"detail":0}}"##,
        )
        .unwrap();
        assert!(chat.replace_snapshot(bad_time).is_err());
        assert_eq!(
            chat.state
                .conversation(ConversationId(42))
                .unwrap()
                .messages
                .len(),
            1
        );
    }
}
