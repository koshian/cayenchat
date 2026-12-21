// SPDX-License-Identifier: GPL-3.0-only
//! Web host for the shared GPUI chat screen. The loader supplies complete
//! snapshots. Selection and pane positions stay local to this session.

use cayenchat_app::stream::MAX_DETAIL_CONVERSATIONS;
use cayenchat_app::{ChatState, ConnectionStatus, DisplayTree, Selection};
use cayenchat_model::{ConversationId, Message, NetworkId, display, names::NameRule};
use cayenchat_panes::log::{
    LogColors, TimeColumn, history_gap_notice, message_row, message_text, sender_prefix,
    styled_log_text,
};
use cayenchat_panes::members::{MemberSource, Participants, conversation_participants};
use cayenchat_panes::screen::{ChatScreen, Layout};
use cayenchat_panes::tree::{self, TreeKey};
use cayenchat_ui_common::log_list::LogList;
use gpui::{
    Context, Div, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, list,
    prelude::*, px, rgb,
};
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
pub struct WebSession {
    chat: Rc<ChatState>,
    /// The scope of the IDs in `chat`: in another one, such as after a host
    /// restart, the same number names something else.
    id_space: String,
    selected_conversation: Option<ConversationId>,
    /// The conversation the last stream query asked to carry first.
    requested: Option<ConversationId>,
    /// How many streams were asked for.
    #[cfg(test)]
    requests: usize,
    omitted: snapshot::Omitted,
    load_error: bool,
    /// The live update stream is connected (it reconnects by itself).
    live: bool,
    log: LogList,
    tree: Option<gpui::Entity<WebTree>>,
    /// The dragged sizes of the right column and of the member list in it.
    right_width: Option<f32>,
    members_height: Option<f32>,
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

fn sequences(lines: &[Message]) -> Vec<u64> {
    lines.iter().map(|line| line.sequence).collect()
}

fn conversation_log(lines: &[Message]) -> LogList {
    let mut log = LogList::new_top();
    log.sync(0, &sequences(lines));
    log
}

/// A correction can change the width of the prefix or make words bold.
fn drawn_alike(a: &Message, b: &Message) -> bool {
    a.time == b.time
        && a.activity == b.activity
        && a.action == b.action
        && a.sender == b.sender
        && a.text == b.text
        && a.highlights == b.highlights
}

fn displayed_line(message: &Message) -> (String, String) {
    let text = display::strip_formatting(&message.text);
    let text = display::shown_line(&text, Some(1024));
    let prefix = if message.activity {
        String::new()
    } else {
        sender_prefix(
            &display::shown_line(&message.sender, Some(256)),
            message.action,
        )
    };
    (prefix, text)
}

fn render_line(
    index: usize,
    message: &Message,
    colors: &LogColors,
    time: &TimeColumn,
) -> gpui::Div {
    let (prefix, text) = displayed_line(message);
    // Snapshot ranges are byte offsets into the original text. Never apply
    // them to a string whose bytes changed at the display boundary.
    let (links, highlights) = if text == message.text {
        (message.links.as_slice(), message.highlights.as_slice())
    } else {
        (&[][..], &[][..])
    };
    let styled = styled_log_text(
        &prefix,
        &text,
        links,
        &[],
        highlights,
        &[],
        false,
        None,
        colors,
    );
    message_row()
        .child(time.draw(message.time))
        .child(message_text(index, message, styled, colors, false))
}

impl WebSession {
    /// The view of one `/api/snapshot` body, or of a failed load when it
    /// cannot be read.
    pub fn from_json(json: &str) -> Self {
        let mut view = Self {
            chat: Rc::default(),
            id_space: String::new(),
            selected_conversation: None,
            requested: None,
            #[cfg(test)]
            requests: 0,
            omitted: snapshot::Omitted::default(),
            load_error: false,
            live: true,
            log: LogList::new_top(),
            tree: None,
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
            self.log = conversation_log(lines_of(&self.chat, id));
            self.request_selected();
        }
        true
    }

    /// Has the live stream replaced by one that carries the selected
    /// conversation's details, if the values lack them. Asked once per
    /// conversation in a row, so one the host has to leave out (a size limit)
    /// does not reconnect for ever.
    fn request_selected(&mut self) {
        if self
            .selected_conversation
            .is_none_or(|id| !details_unavailable(&self.chat, id) || self.requested == Some(id))
        {
            return;
        }
        #[cfg(test)]
        {
            self.requests += 1;
        }
        let query = self.stream_query();
        #[cfg(target_arch = "wasm32")]
        web::follow_conversation(&query);
        #[cfg(not(target_arch = "wasm32"))]
        let _ = query;
    }

    /// The query of the next live stream, of a new selection or of a
    /// reconnect: the selected conversation, and where each held log ends so
    /// the host can tell whether lines were lost in between. The host ignores
    /// both after a restart, by the ID scope. A reconnect can leave out what
    /// an earlier stream carried, so every query notes what it asks for.
    fn stream_query(&mut self) -> String {
        self.requested = self.selected_conversation;
        let Some(selected) = self.selected_conversation else {
            return String::new();
        };
        let mut points: Vec<_> = self.chat.resume_points().into_iter().collect();
        points.sort_unstable_by_key(|(id, _)| id.0);
        let points: Vec<_> = points
            .into_iter()
            .take(MAX_DETAIL_CONVERSATIONS)
            .map(|(id, sequence)| format!("{}.{sequence}", id.0))
            .collect();
        let mut query = format!("?id_space={}&conversation={}", self.id_space, selected.0);
        if !points.is_empty() {
            query.push_str("&resume=");
            query.push_str(&points.join(","));
        }
        query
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
        let lines = selected.map_or(&[][..], |id| lines_of(&next, id));
        // A log whose lines only now arrive starts like one just selected.
        if let Some(id) = kept.filter(|id| !details_unavailable(&self.chat, *id)) {
            let old = lines_of(&self.chat, id);
            self.log
                .sync_snapshot(&sequences(lines), |i, j| !drawn_alike(&old[i], &lines[j]));
        } else {
            self.log = conversation_log(lines);
        }
        if !same_scope {
            self.tree = None;
            self.requested = None;
        }
        self.chat = next;
        self.id_space = snapshot.id_space;
        self.selected_conversation = selected;
        self.omitted = snapshot.omitted;
        self.load_error = false;
        // Also after a stream asked for an earlier selection, or after the
        // selected conversation was removed.
        self.request_selected();
    }

    fn tree_source(
        &mut self,
        data: &WebSelection,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<WebTree> {
        let source = self.tree.get_or_insert_with(|| {
            let session = cx.weak_entity();
            cx.new(|_| WebTree {
                data: WebSelection::default(),
                tree: LogList::new_top(),
                select: Rc::new(move |id, scope, cx| {
                    let _ = session.update(cx, |this, cx| {
                        if this.id_space == scope && this.select_conversation(id) {
                            cx.notify();
                        }
                    });
                }),
            })
        });
        source.update(cx, |source, _| source.update_selection(data));
        source.clone()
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
                    display::shown_line(network_name(&self.chat, conversation.network), Some(1024)),
                    display::shown_line(&conversation.name, Some(1024))
                )
            },
        );
        let status = network.map_or("Unavailable", |id| status_text(&self.chat, id));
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

    fn log_pane(&self, width: f32) -> Div {
        let selected = self.selected_conversation;
        let unavailable = selected.is_some_and(|id| details_unavailable(&self.chat, id));
        let history_gap = selected.is_some_and(|id| self.chat.history_gap(id));
        let chat = self.chat.clone();
        let time = TimeColumn {
            font: None,
            size: Some(px(13.)),
            color: rgb(MUTED),
        };
        let colors = LogColors {
            nickname: rgb(0x93c5fd),
            log_link: rgb(0x93c5fd),
            log_link_background: None,
            highlight: rgb(0xfde68a),
            selected: rgb(SELECTED),
            event: rgb(0x86efac),
            warning: rgb(0xfca5a5),
            notice: rgb(MUTED),
        };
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
            .when(history_gap, |view| {
                view.child(history_gap_notice(rgb(0xfca5a5)))
            })
            .child(
                list(self.log.state.clone(), move |index, _, _| {
                    let line = selected.and_then(|id| lines_of(&chat, id).get(index));
                    line.map(|message| render_line(index, message, &colors, &time))
                        .unwrap_or_else(div)
                        .w(line_width)
                        .whitespace_normal()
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

    fn screen_selection(&self) -> WebSelection {
        WebSelection {
            chat: self.chat.clone(),
            selected: self.selected_conversation,
            scope: self.id_space.clone(),
        }
    }
}

fn network_name(chat: &ChatState, id: NetworkId) -> &str {
    chat.networks()
        .iter()
        .find(|network| network.id == id)
        .map_or("Network", |network| network.name.as_str())
}

fn status_text(chat: &ChatState, id: NetworkId) -> &'static str {
    match chat.status(id) {
        Some(ConnectionStatus::Connecting) => "Connecting",
        Some(ConnectionStatus::SigningIn) => "Signing in",
        Some(ConnectionStatus::Online) => "Connected",
        Some(ConnectionStatus::Disconnected(_)) => "Disconnected",
        None => "Unavailable",
    }
}

type SelectChannel = Rc<dyn Fn(ConversationId, &str, &mut gpui::App)>;

struct WebTree {
    data: WebSelection,
    tree: LogList<TreeKey>,
    select: SelectChannel,
}

impl WebTree {
    fn update_selection(&mut self, data: &WebSelection) {
        if !Rc::ptr_eq(&self.data.chat, &data.chat) {
            let display = DisplayTree {
                servers: data.chat.server_channels(),
                ..Default::default()
            };
            let rows = tree::visible_rows(
                &display,
                data.selected.map_or(Selection::None, Selection::Channel),
                false,
                |_, _| Default::default(),
            );
            tree::sync(&mut self.tree, &rows);
        }
        self.data = data.clone();
    }
}

impl tree::TreeSource for WebTree {
    fn tree(&self) -> &LogList<TreeKey> {
        &self.tree
    }
    fn scope(&self) -> &str {
        &self.data.scope
    }
    fn name_limit(&self) -> Option<usize> {
        Some(1024)
    }

    fn item(&self, index: usize, _: &mut Context<Self>) -> Option<tree::Item<'_>> {
        match self.tree.key_at(index)? {
            TreeKey::Server(id) => {
                let id = NetworkId(id);
                Some(tree::Item::Server {
                    id,
                    label: network_name(&self.data.chat, id),
                    status: Some((status_text(&self.data.chat, id), rgb(MUTED))),
                })
            }
            TreeKey::Channel(id) => {
                let id = ConversationId(id);
                Some(tree::Item::Channel {
                    id,
                    name: &self.data.chat.conversation(id)?.name,
                    unread: false,
                    dragging: false,
                    selection: (self.data.selected == Some(id)).then(|| rgb(SELECTED)),
                })
            }
            TreeKey::Group(_) | TreeKey::NewGroup => None,
        }
    }

    fn on_channel(
        &self,
        id: ConversationId,
        _: &Context<Self>,
    ) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
        // A new snapshot may already have arrived before the next frame.
        let scope = self.data.scope.clone();
        let select = self.select.clone();
        move |_, _, cx| select(id, &scope, cx)
    }
}

#[derive(Clone, Default)]
struct WebSelection {
    chat: Rc<ChatState>,
    selected: Option<ConversationId>,
    scope: String,
}

impl MemberSource for WebSelection {
    fn id(&self) -> gpui::ElementId {
        let id = self.selected.map_or(0, |id| id.0);
        SharedString::from(format!("members-{}-{id}", self.scope)).into()
    }
    fn heading(&self) -> Option<(&'static str, gpui::Rgba)> {
        Some(("Members", rgb(MUTED)))
    }
    fn participants<'a>(&'a self, _: &'a gpui::App) -> Participants<'a> {
        self.members()
    }
    fn name_limit(&self) -> Option<usize> {
        Some(256)
    }
}

impl WebSelection {
    fn members(&self) -> Participants<'_> {
        self.selected
            .filter(|id| !details_unavailable(&self.chat, *id))
            .and_then(|id| self.chat.conversation(id))
            .map(|c| conversation_participants(NameRule::EXACT, c, None))
            .unwrap_or_default()
    }
}

impl Render for WebSession {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        let layout = Layout::new(
            self.right_width.unwrap_or(RIGHT_WIDTH.min(width * 0.35)),
            RIGHT_WIDTH_MIN..=(width / 2.).max(RIGHT_WIDTH_MIN),
            Some(self.members_height.unwrap_or(height / 2.)),
            Some(height),
            PANE_HEIGHT_MIN,
        );
        let data = self.screen_selection();
        let tree = self.tree_source(&data, cx);
        ChatScreen {
            left: div().child(self.header(height / 3.)),
            right: div(),
            log: self.log_pane(layout.left_width(width)),
            input: self.input_pane().into_any_element(),
            combined: None,
            member_frame: div(),
            members: data,
            tree_frame: div(),
            tree,
        }
        .draw(
            layout,
            rgb(LINE),
            window,
            cx,
            |this, width, _| this.right_width = Some(width),
            |this, height, _| this.members_height = Some(height),
        )
        .size_full()
        .bg(rgb(BACKGROUND))
        .text_color(rgb(TEXT))
    }
}

/// Starts the GPUI Web backend after the JavaScript loader initialized WASM.
#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use gpui::{App, Application, ApplicationHandle, WindowOptions};
    use wasm_bindgen::prelude::wasm_bindgen;

    #[wasm_bindgen]
    extern "C" {
        /// The loader's: replaces the live stream with one of this query.
        #[wasm_bindgen(js_namespace = window, js_name = cayenchatFollow)]
        pub(super) fn follow_conversation(query: &str);
    }

    thread_local! {
        static APP_HANDLE: std::cell::RefCell<Option<ApplicationHandle>> =
            const { std::cell::RefCell::new(None) };
        static CHAT: std::cell::RefCell<Option<gpui::Entity<WebSession>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Runs `f` on the chat view, from the loader's JavaScript callbacks.
    fn with_chat(f: impl FnOnce(&mut WebSession, &mut Context<WebSession>)) {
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

    /// The query of a stream the loader opens ([`WebSession::stream_query`]).
    #[wasm_bindgen]
    pub fn stream_query() -> String {
        let Some(chat) = CHAT.with(|slot| slot.borrow().clone()) else {
            return String::new();
        };
        APP_HANDLE.with(|slot| {
            slot.borrow().as_ref().map_or_else(String::new, |handle| {
                handle.update(|cx| chat.update(cx, |chat, _| chat.stream_query()))
            })
        })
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
            let chat = cx.new(|_| WebSession::from_json(&snapshot_json));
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
    use gpui::ListOffset;

    const ALPHA: ConversationId = ConversationId(42);
    const BETA: ConversationId = ConversationId(43);

    pub(super) fn body(space: &str, conversations: &str) -> String {
        format!(
            r#"{{"id_space":"{space}","networks":[{{"id":7,"name":"Example","status":{{"state":"online"}}}}],"conversations":[{conversations}],"omitted":{{"networks":0,"conversations":0,"detail":0}}}}"#
        )
    }

    fn line(sequence: u64, text: &str) -> String {
        format!(
            r#"{{"sequence":"{sequence}","time":"12:34","ordered_at":"5","sender":"alice","text":"{text}"}}"#
        )
    }

    pub(super) fn channel(id: ConversationId, messages: &[String]) -> String {
        format!(
            r##"{{"id":{},"network":7,"kind":"channel","name":"#room","joined":true,"topic":"","members":[{{"nickname":"alice","symbol":"@","operator":true}}],"messages":[{}],"omitted_before":null,"history_gap":false}}"##,
            id.0,
            messages.join(",")
        )
    }

    #[test]
    fn a_body_fills_the_shared_model() {
        let big = (1_u64 << 53) + 1;
        let messages = format!(
            r#"{{"sequence":"{big}","time":"12:34","ordered_at":"{big}","sender":"alice\u202e","text":"hello\u000304 world","highlights":[{{"start":0,"end":5}},{{"start":0,"end":99}}],"links":[{{"range":{{"start":0,"end":5}},"url":"https://example.com/"}}],"delivery_failed":true,"alert":true}}"#
        );
        let chat = WebSession::from_json(&body("a", &channel(ALPHA, &[messages])));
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
        assert_eq!(
            displayed_line(message),
            ("alice\u{200b}: ".into(), "hello world".into())
        );
    }

    #[test]
    fn actions_and_activity_use_the_shared_sender_conventions() {
        let chat = WebSession::from_json(&body("a", &channel(ALPHA, &[line(1, "waves")])));
        let original = &lines_of(&chat.chat, ALPHA)[0];
        let mut edited = original.clone();
        edited.action = true;
        assert!(!drawn_alike(original, &edited));
        assert_eq!(displayed_line(&edited), ("* alice ".into(), "waves".into()));
        edited.activity = true;
        assert!(displayed_line(&edited).0.is_empty());
        edited = original.clone();
        edited.highlights = cayenchat_model::Highlights::new(vec![0..2, 3..5]);
        assert!(!drawn_alike(original, &edited));
    }

    #[test]
    fn omitted_details_are_not_presented_as_empty() {
        let chat = WebSession::from_json(&body(
            "a",
            r##"{"id":42,"network":7,"kind":"private","name":"alice","joined":false,"topic":"","members":null,"messages":null,"omitted_before":null,"history_gap":false}"##,
        ));
        assert_eq!(chat.selected_conversation, Some(ALPHA));
        assert!(details_unavailable(&chat.chat, ALPHA));
        assert_eq!(
            chat.screen_selection().members().heading("Members"),
            "Members"
        );
    }

    #[test]
    fn selection_is_kept_only_within_one_id_scope() {
        let both = format!("{},{}", channel(ALPHA, &[]), channel(BETA, &[]));
        let mut chat = WebSession::from_json(&body("a", &both));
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
    fn details_are_asked_for_once_and_again_after_another_stream() {
        const GAMMA: ConversationId = ConversationId(44);
        let bare = |id: ConversationId| {
            format!(
                r##"{{"id":{},"network":7,"kind":"channel","name":"#bare","joined":true,"topic":"","members":null,"messages":null,"omitted_before":null,"history_gap":false}}"##,
                id.0
            )
        };
        let without = format!("{},{},{}", channel(ALPHA, &[]), bare(BETA), bare(GAMMA));
        let with_beta = format!(
            "{},{},{}",
            channel(ALPHA, &[]),
            channel(BETA, &[line(1, "one")]),
            bare(GAMMA)
        );
        let mut chat = WebSession::from_json(&body("a", &without));
        assert_eq!(chat.requested, None);
        assert!(chat.select_conversation(BETA));
        assert_eq!(chat.requested, Some(BETA));
        // Left out again, for a limit: not asked twice.
        assert!(chat.update_from_json(&body("a", &without)));
        assert_eq!((chat.requested, chat.requests), (Some(BETA), 1));
        assert!(chat.update_from_json(&body("a", &with_beta)));
        assert_eq!(lines_of(&chat.chat, BETA).len(), 1);
        // One held already needs no new stream.
        assert!(chat.select_conversation(ALPHA));
        assert_eq!(chat.requested, Some(BETA));
        // Chosen while the stream for an earlier selection was on its way.
        assert!(chat.select_conversation(GAMMA));
        assert!(chat.select_conversation(BETA));
        assert_eq!(chat.requested, Some(GAMMA));
        assert!(chat.update_from_json(&body("a", &without)));
        assert_eq!(chat.requested, Some(BETA));
        // A restarted host starts over with its own first conversation.
        assert!(chat.update_from_json(&body("b", &with_beta)));
        assert_eq!(chat.selected_conversation, Some(ALPHA));
        assert_eq!(chat.requested, None);
    }

    #[test]
    fn a_broken_body_leaves_the_view_as_it_was() {
        let good = body("a", &channel(ALPHA, &[line(1, "one")]));
        let mut chat = WebSession::from_json(&good);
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
        assert!(WebSession::from_json("").load_error);
        // The next good body clears a failed load.
        let mut failed = WebSession::from_json("");
        assert!(failed.update_from_json(&good));
        assert!(!failed.load_error);
    }

    #[test]
    fn a_body_without_a_required_key_or_with_half_the_details_changes_nothing() {
        let lines: Vec<_> = (1..=20).map(|n| line(n, "same")).collect();
        let good = body("a", &channel(ALPHA, &lines));
        let mut chat = WebSession::from_json(&good);
        chat.log.state.scroll_to(ListOffset {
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
        let top = chat.log.state.logical_scroll_top();
        assert_eq!((top.item_ix, top.offset_in_item), (5, px(3.)));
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
            let snapshot = |keys: &[u64]| {
                let lines: Vec<_> = keys.iter().map(|n| line(*n, "same")).collect();
                body("a", &channel(ALPHA, &lines))
            };
            let mut chat = WebSession::from_json(&snapshot(old));
            assert!(chat.update_from_json(&snapshot(new)));
            assert_eq!(chat.log.state.item_count(), new.len(), "{old:?} -> {new:?}");
        }
    }
}
