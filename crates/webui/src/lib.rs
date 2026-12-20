// SPDX-License-Identifier: GPL-3.0-only
//! The browser's read-only chat screen: the desktop's four panes (log, input,
//! members, channel tree) drawn with GPUI from the shared conversation model.

use cayenchat_app::{ChatState, ConnectionStatus};
use cayenchat_model::{ConversationId, Member, Message, NetworkId, display};
use cayenchat_ui_common::splitter;
use gpui::{
    Context, IntoElement, ListAlignment, ListOffset, ListState, ParentElement, Render,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, list, prelude::*, px, rgb,
    uniform_list,
};
use std::collections::HashMap;
use std::rc::Rc;

mod snapshot;

const BACKGROUND: u32 = 0x17191f;
const TEXT: u32 = 0xe5e7eb;
const MUTED: u32 = 0x9ca3af;
const LINE: u32 = 0x374151;
const SELECTED: u32 = 0x374151;
/// The narrowest the right column and the smallest a pane in it can be made.
const RIGHT_WIDTH_MIN: f32 = 80.;
const RIGHT_WIDTH: f32 = 200.;
const PANE_HEIGHT_MIN: f32 = 40.;

/// The values of the host's last snapshot. What is selected, how far each
/// pane is scrolled and how large it is belong to this browser alone; the
/// host is only ever read.
pub struct BrowserChat {
    chat: Rc<ChatState>,
    /// The scope of the IDs in `chat`: in another one, such as after a host
    /// restart, the same number names something else.
    id_space: String,
    selected_conversation: Option<ConversationId>,
    omitted: snapshot::Omitted,
    load_error: bool,
    /// The live update stream is connected (it reconnects by itself).
    live: bool,
    log: ListState,
    /// The dragged sizes of the right column and of the member list in it.
    right_width: Option<f32>,
    members_height: Option<f32>,
}

fn log_state(line_count: usize) -> ListState {
    ListState::new(line_count, ListAlignment::Top, px(400.))
}

/// The sync left this conversation's members or lines out; neither is shown
/// then.
fn details_unavailable(chat: &ChatState, id: ConversationId) -> bool {
    chat.members(id).is_none() || chat.lines(id).is_none()
}

/// The lines the log shows.
fn lines_of(chat: &ChatState, id: ConversationId) -> &[Message] {
    chat.lines(id)
        .filter(|_| !details_unavailable(chat, id))
        .unwrap_or_default()
}

/// Whether the two are the same line drawn the same way.
fn drawn_alike(a: &Message, b: &Message) -> bool {
    a.sequence == b.sequence
        && a.time == b.time
        && a.activity == b.activity
        && a.sender == b.sender
        && a.text == b.text
}

/// Turns the list over `old` into one over `new`. Both are in sequence order;
/// rows that did not change keep their measured heights.
fn splice_changed(log: &ListState, old: &[Message], new: &[Message]) {
    let (mut i, mut j) = (0, 0);
    // Where the run of rows that differ began in `old` and in `new`.
    let (mut from_i, mut from_j) = (0, 0);
    loop {
        let (a, b) = (old.get(i), new.get(j));
        let same = a.zip(b).is_some_and(|(a, b)| drawn_alike(a, b));
        if same || (a.is_none() && b.is_none()) {
            if i > from_i || j > from_j {
                // Everything before `from_j` already is as in `new`.
                log.splice(from_j..from_j + (i - from_i), j - from_j);
            }
            if !same {
                break;
            }
            (i, j) = (i + 1, j + 1);
            (from_i, from_j) = (i, j);
            continue;
        }
        match (a, b) {
            (Some(a), Some(b)) if a.sequence < b.sequence => i += 1,
            (Some(a), Some(b)) if a.sequence > b.sequence => j += 1,
            _ => {
                i += usize::from(a.is_some());
                j += usize::from(b.is_some());
            }
        }
    }
}

/// Where a reader whose top row was `top` of `old` is in `new`. Lines are
/// told apart by their sequence only. When the line being read is gone, the
/// view goes to the next one that stayed, else the last one before it, and
/// never to whatever took its place.
fn kept_position(old: &[Message], new: &[Message], top: ListOffset) -> ListOffset {
    let find = |line: &Message| {
        new.binary_search_by_key(&line.sequence, |new| new.sequence)
            .ok()
    };
    if let Some(item_ix) = old.get(top.item_ix).and_then(find) {
        return ListOffset {
            item_ix,
            offset_in_item: top.offset_in_item,
        };
    }
    let (before, after) = old.split_at(top.item_ix.min(old.len()));
    let item_ix = after
        .iter()
        .find_map(find)
        .or_else(|| before.iter().rev().find_map(find))
        .unwrap_or(0);
    ListOffset {
        item_ix,
        offset_in_item: px(0.),
    }
}

fn render_line(message: &Message) -> String {
    let text = display::strip_formatting(&message.text);
    let text = display::shown_line(&text, Some(1024));
    let time = message.time;
    // A join or a topic change has no sender to name.
    if message.activity {
        format!("{time}  {text}")
    } else {
        let sender = display::shown_line(&message.sender, Some(256));
        format!("{time}  <{sender}> {text}")
    }
}

impl BrowserChat {
    /// The view of one `/api/snapshot` body, or of a failed load when it
    /// cannot be read.
    pub fn from_json(json: &str) -> Self {
        let mut view = Self {
            chat: Rc::default(),
            id_space: String::new(),
            selected_conversation: None,
            omitted: snapshot::Omitted::default(),
            load_error: false,
            live: true,
            log: log_state(0),
            right_width: None,
            members_height: None,
        };
        view.load_error = !view.update_from_json(json);
        view
    }

    /// Applies a snapshot body, as the first load and each event of the live
    /// stream carry it. A body that cannot be read changes nothing (`false`):
    /// the next event replaces all values anyway.
    pub fn update_from_json(&mut self, json: &str) -> bool {
        let Some(snapshot) = snapshot::decode(json) else {
            return false;
        };
        self.apply(snapshot);
        true
    }

    fn select_conversation(&mut self, id: ConversationId) -> bool {
        if self.chat.conversation(id).is_none() {
            return false;
        }
        if self.selected_conversation != Some(id) {
            self.selected_conversation = Some(id);
            // A different log starts at its top, as on the first load.
            self.log.reset(lines_of(&self.chat, id).len());
        }
        true
    }

    /// Replaces every value with the ones of a newer snapshot. In the same ID
    /// scope the selected conversation stays selected while it exists, and its
    /// log keeps its place, or keeps following the end if it was there.
    fn apply(&mut self, snapshot: snapshot::Snapshot) {
        let next = Rc::new(self.chat.replaced_by(snapshot.values));
        let same_scope = self.id_space == snapshot.id_space;
        let kept = self
            .selected_conversation
            .filter(|id| same_scope && next.conversation(*id).is_some());
        let selected = kept.or_else(|| next.conversations().first().map(|c| c.id));
        match kept {
            Some(id) => self.follow_log(lines_of(&self.chat, id), lines_of(&next, id)),
            // A different log starts at its top, as on the first load.
            None => self
                .log
                .reset(selected.map_or(0, |id| lines_of(&next, id).len())),
        }
        self.chat = next;
        self.id_space = snapshot.id_space;
        self.selected_conversation = selected;
        self.omitted = snapshot.omitted;
        self.load_error = false;
    }

    fn follow_log(&self, old: &[Message], new: &[Message]) {
        // At the end (a log that fits has nothing behind it) the view keeps
        // following it; otherwise the line being read stays put.
        let max = f32::from(self.log.max_offset_for_scrollbar().y);
        let offset = f32::from(-self.log.scroll_px_offset_for_scrollbar().y);
        let following_end = offset >= max - 1.0;
        let top = self.log.logical_scroll_top();
        splice_changed(&self.log, old, new);
        if following_end {
            self.log.scroll_to_end();
        } else {
            self.log.scroll_to(kept_position(old, new, top));
        }
    }

    fn network_name(&self, id: NetworkId) -> &str {
        self.chat
            .networks()
            .iter()
            .find(|network| network.id == id)
            .map_or("Network", |network| network.name.as_str())
    }

    fn status_text(&self, id: NetworkId) -> &'static str {
        match self.chat.status(id) {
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
            .and_then(|id| self.chat.conversation(id));
        let network = selected
            .map(|conversation| conversation.network)
            .or_else(|| self.chat.networks().first().map(|network| network.id));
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
        let unavailable = selected.is_some_and(|id| details_unavailable(&self.chat, id));
        let chat = self.chat.clone();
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
                    let line = selected.and_then(|id| lines_of(&chat, id).get(index));
                    div()
                        .w(line_width)
                        .whitespace_normal()
                        .child(line.map(render_line).unwrap_or_default())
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

    /// The selected conversation's members, when they are known.
    fn members(&self) -> Option<&[Member]> {
        self.selected_conversation
            .filter(|id| !details_unavailable(&self.chat, *id))
            .and_then(|id| self.chat.members(id))
    }

    /// The member list's heading. It has no count when the members are not
    /// known, which is not the same as there being none.
    fn members_heading(&self) -> String {
        self.members().map_or_else(
            || "Members".to_owned(),
            |members| format!("Members: {}", members.len()),
        )
    }

    fn members_pane(&self, height: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = self.selected_conversation.map_or(0, |id| id.0);
        // Each conversation of each ID scope keeps a scroll position of its own.
        let list_id = SharedString::from(format!("members-{}-{id}", self.id_space));
        let count = self.members().map_or(0, <[_]>::len);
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
                uniform_list(
                    list_id,
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _, _| {
                        let members = this.members().unwrap_or_default();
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
        let mut conversations: HashMap<_, Vec<_>> = HashMap::new();
        for conversation in self.chat.conversations() {
            conversations
                .entry(conversation.network)
                .or_default()
                .push(conversation);
        }
        // Groups are the host's own: servers, each with its conversations.
        for network in self.chat.networks().iter().map(|network| network.id) {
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
            for conversation in conversations.remove(&network).unwrap_or_default() {
                let id = conversation.id;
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
        with_chat(|chat, _| {
            chat.update_from_json(&snapshot_json);
        });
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

    const ALPHA: ConversationId = ConversationId(42);
    const BETA: ConversationId = ConversationId(43);

    fn body(space: &str, conversations: &str) -> String {
        format!(
            r#"{{"id_space":"{space}","networks":[{{"id":7,"name":"Example","status":{{"state":"online"}}}}],"conversations":[{conversations}],"omitted":{{"networks":0,"conversations":0,"detail":0}}}}"#
        )
    }

    fn line(sequence: u64, text: &str) -> String {
        format!(
            r#"{{"sequence":"{sequence}","time":"12:34","ordered_at":"5","sender":"alice","text":"{text}"}}"#
        )
    }

    fn channel(id: ConversationId, messages: &[String]) -> String {
        format!(
            r##"{{"id":{},"network":7,"kind":"channel","name":"#room","joined":true,"topic":"","members":[{{"nickname":"alice","symbol":"@","operator":true}}],"messages":[{}],"omitted_before":null,"history_gap":false}}"##,
            id.0,
            messages.join(",")
        )
    }

    fn lines(range: &[u64]) -> Vec<Message> {
        let lines: Vec<_> = range.iter().map(|n| line(*n, "same")).collect();
        let chat = BrowserChat::from_json(&body("a", &channel(ALPHA, &lines)));
        lines_of(&chat.chat, ALPHA).to_vec()
    }

    #[test]
    fn a_body_fills_the_shared_model() {
        let big = (1_u64 << 53) + 1;
        let messages = format!(
            r#"{{"sequence":"{big}","time":"12:34","ordered_at":"{big}","sender":"alice\u202e","text":"hello\u000304 world","highlights":[{{"start":0,"end":5}},{{"start":0,"end":99}}],"links":[{{"range":{{"start":0,"end":5}},"url":"https://example.com/"}}],"delivery_failed":true,"alert":true}}"#
        );
        let chat = BrowserChat::from_json(&body("a", &channel(ALPHA, &[messages])));
        assert!(!chat.load_error);
        assert_eq!(chat.selected_conversation, Some(ALPHA));
        assert_eq!(
            chat.chat.status(NetworkId(7)),
            Some(&ConnectionStatus::Online)
        );
        assert_eq!(chat.chat.members(ALPHA).unwrap()[0].label(), "@alice");
        let message = &lines_of(&chat.chat, ALPHA)[0];
        assert_eq!(message.sequence, big);
        assert_eq!(message.ordered_at.as_millis(), big);
        assert!(message.delivery_failed && message.alert);
        // A span that is not on the text is dropped.
        assert_eq!(message.highlights.as_slice().to_vec(), vec![0..5]);
        assert_eq!(message.links.as_slice()[0].1, "https://example.com/");
        assert_eq!(render_line(message), "12:34  <alice\u{200b}> hello world");
    }

    #[test]
    fn omitted_details_are_not_presented_as_empty() {
        let chat = BrowserChat::from_json(&body(
            "a",
            r##"{"id":42,"network":7,"kind":"private","name":"alice","joined":false,"topic":"","members":null,"messages":null,"omitted_before":null,"history_gap":false}"##,
        ));
        assert_eq!(chat.selected_conversation, Some(ALPHA));
        assert!(details_unavailable(&chat.chat, ALPHA));
        assert_eq!(chat.members_heading(), "Members");
    }

    #[test]
    fn selection_is_kept_only_within_one_id_scope() {
        let both = format!("{},{}", channel(ALPHA, &[]), channel(BETA, &[]));
        let mut chat = BrowserChat::from_json(&body("a", &both));
        assert!(chat.select_conversation(BETA));
        assert!(!chat.select_conversation(ConversationId(999)));
        assert!(chat.update_from_json(&body("a", &both)));
        assert_eq!(chat.selected_conversation, Some(BETA));
        // Another host state may give the same number to something else.
        assert!(chat.update_from_json(&body("b", &both)));
        assert_eq!(chat.selected_conversation, Some(ALPHA));
        assert!(chat.select_conversation(BETA));
        assert!(chat.update_from_json(&body("b", &channel(ALPHA, &[]))));
        assert_eq!(chat.selected_conversation, Some(ALPHA));
        assert!(chat.chat.conversation(BETA).is_none());
    }

    #[test]
    fn a_broken_body_leaves_the_view_as_it_was() {
        let good = body("a", &channel(ALPHA, &[line(1, "one")]));
        let mut chat = BrowserChat::from_json(&good);
        let duplicate = format!("{},{}", channel(ALPHA, &[]), channel(ALPHA, &[]));
        for broken in [
            good[..good.len() - 10].to_owned(),
            body("b", &channel(ALPHA, &[line(2, "b"), line(1, "a")])),
            body("b", &duplicate),
            body(
                "b",
                &channel(ALPHA, &[]).replace("\"network\":7", "\"network\":8"),
            ),
            body(
                "b",
                &channel(ALPHA, &[line(1, "x").replace("12:34", "bad")]),
            ),
        ] {
            assert!(!chat.update_from_json(&broken), "{broken}");
        }
        assert_eq!(chat.id_space, "a");
        assert_eq!(lines_of(&chat.chat, ALPHA)[0].text, "one");
        assert!(BrowserChat::from_json("").load_error);
        // The next good body clears a failed load.
        let mut failed = BrowserChat::from_json("");
        assert!(failed.update_from_json(&good));
        assert!(!failed.load_error);
    }

    #[test]
    fn a_body_without_a_required_key_or_with_half_the_details_changes_nothing() {
        let lines: Vec<_> = (1..=20).map(|n| line(n, "same")).collect();
        let good = body("a", &channel(ALPHA, &lines));
        let mut chat = BrowserChat::from_json(&good);
        chat.log.scroll_to(ListOffset {
            item_ix: 5,
            offset_in_item: px(3.),
        });
        let members = r#"[{"nickname":"alice","symbol":"@","operator":true}]"#;
        let messages = format!("[{}]", lines.join(","));
        for (from, to) in [
            (format!(r#""members":{members},"#), ""),
            (format!(r#""messages":{messages},"#), ""),
            (r#""omitted_before":null,"#.to_owned(), ""),
            (r#""symbol":"@","#.to_owned(), ""),
            (members.to_owned(), "null"),
            (messages.clone(), "null"),
        ] {
            let broken = good.replace(&from, to);
            assert_ne!(broken, good, "{from}");
            assert!(!chat.update_from_json(&broken), "{broken}");
        }
        assert_eq!(chat.selected_conversation, Some(ALPHA));
        assert_eq!(chat.chat.members(ALPHA).unwrap().len(), 1);
        assert_eq!(lines_of(&chat.chat, ALPHA).len(), 20);
        let top = chat.log.logical_scroll_top();
        assert_eq!((top.item_ix, top.offset_in_item), (5, px(3.)));
    }

    #[test]
    fn the_reading_position_follows_the_sequence_of_the_line() {
        let at = |item_ix| ListOffset {
            item_ix,
            offset_in_item: px(3.),
        };
        let place = |old: &[u64], new: &[u64], top: usize| {
            let kept = kept_position(&lines(old), &lines(new), at(top));
            (kept.item_ix, f32::from(kept.offset_in_item))
        };
        // Identical texts: older ones trimmed, newer ones added.
        assert_eq!(place(&[1, 2, 3, 4], &[3, 4, 5, 6], 2), (0, 3.));
        // Older lines added in front.
        assert_eq!(place(&[5, 6], &[1, 2, 5, 6], 1), (3, 3.));
        // The line being read is gone: the next one that stayed, not the one
        // that took its place.
        assert_eq!(place(&[1, 2, 3], &[0, 1, 3, 7], 1), (2, 0.));
        // Nothing after it stayed: the one before it.
        assert_eq!(place(&[1, 2], &[1, 9], 1), (0, 0.));
        // Nothing of the old log is left (a gap).
        assert_eq!(place(&[1, 2], &[8, 9], 1), (0, 0.));
    }

    #[test]
    fn changed_rows_are_spliced_in() {
        for (old, new) in [
            (&[1, 2, 3][..], &[1, 2, 3, 4][..]),
            (&[1, 2, 3], &[2, 3]),
            (&[2, 5], &[1, 2, 3, 6]),
            (&[1, 2], &[]),
            (&[], &[1, 2]),
            (&[1, 2], &[3, 4, 5]),
        ] {
            let log = log_state(old.len());
            splice_changed(&log, &lines(old), &lines(new));
            assert_eq!(log.item_count(), new.len(), "{old:?} -> {new:?}");
        }
    }
}
