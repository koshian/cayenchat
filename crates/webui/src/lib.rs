// SPDX-License-Identifier: GPL-3.0-only
//! Web host for the shared GPUI chat screen. The browser consumes the
//! common subscription. Selection and pane positions stay local.

use cayenchat_app::ChatState;
#[cfg(test)]
use cayenchat_app::ConnectionStatus;
use cayenchat_app::combined::{COMBINED_LOG_LIMIT, CombinedKey, CombinedOrders};
use cayenchat_app::stream::{ChatStateSync, MAX_DETAIL_CONVERSATIONS, Omitted};
use cayenchat_model::ConversationId;
#[cfg(test)]
use cayenchat_model::NetworkId;
use cayenchat_panes::header::Notice;
use cayenchat_panes::input::InputPane;
use cayenchat_panes::log::{LogColors, TimeColumn};
#[cfg(test)]
use cayenchat_panes::log_pane::drawn_alike;
use cayenchat_panes::log_pane::{
    BoundedCombined, OpenLine, ReadLog, details_unavailable, lines_of, sync_changes, sync_snapshot,
};
use cayenchat_panes::palette::{DARK, LIGHT, Palette};
use cayenchat_panes::screen::{ChatScreen, Combined, Layout};
use cayenchat_panes::selection::{ChatSelection, ConversationTree};
use cayenchat_ui_common::log_list::LogList;
#[cfg(any(test, target_arch = "wasm32"))]
use gpui::AppContext;
use gpui::{
    Context, InteractiveElement, IntoElement, ListOffset, Render, Styled, Window, WindowAppearance,
    div, px, rgb, size,
};
use std::rc::Rc;

#[cfg(test)]
mod snapshot;

/// The narrowest the right column and the smallest a pane in it can be made.
const RIGHT_WIDTH_MIN: f32 = 80.;
const RIGHT_WIDTH: f32 = 240.;
const PANE_HEIGHT_MIN: f32 = 40.;
/// The text size of the member list, as on the desktop.
const MEMBER_TEXT_SIZE: f32 = 12.;

/// The values delivered by the subscription. What is selected, how far each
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
    omitted: Omitted,
    sync: ChatStateSync,
    load_error: bool,
    /// The live update stream is connected (it reconnects by itself).
    live: bool,
    log: LogList,
    /// The combined log: what it shows, its scroll state and the cached
    /// order of the conversations in `chat`.
    combined_rows: Rc<Vec<(CombinedKey, ConversationId, usize)>>,
    combined: LogList<CombinedKey>,
    orders: CombinedOrders,
    tree: Option<gpui::Entity<ConversationTree>>,
    /// The dragged sizes of the right column and of the member list in it.
    right_width: Option<f32>,
    members_height: Option<f32>,
}

impl WebSession {
    #[cfg(any(test, target_arch = "wasm32"))]
    fn new() -> Self {
        Self {
            chat: Rc::default(),
            id_space: String::new(),
            selected_conversation: None,
            requested: None,
            #[cfg(test)]
            requests: 0,
            omitted: Omitted::default(),
            sync: ChatStateSync::default(),
            load_error: false,
            live: true,
            log: LogList::new(),
            combined_rows: Rc::default(),
            combined: LogList::new(),
            orders: CombinedOrders::default(),
            tree: None,
            right_width: None,
            members_height: None,
        }
    }

    #[cfg(test)]
    fn from_json(json: &str) -> Self {
        let mut view = Self::new();
        view.load_error = !view.update_from_json(json);
        view
    }

    #[cfg(test)]
    fn update_from_json(&mut self, json: &str) -> bool {
        let Some(snapshot) = snapshot::decode(json) else {
            return false;
        };
        let omitted = snapshot.omitted;
        self.install(
            self.chat.replaced_by(snapshot.values),
            snapshot.id_space,
            Omitted {
                networks: omitted.networks,
                conversations: omitted.conversations,
                detail: omitted.detail,
            },
        );
        true
    }

    fn select_conversation(&mut self, id: ConversationId) -> bool {
        if self.chat.conversation(id).is_none() {
            return false;
        }
        if self.selected_conversation != Some(id) {
            self.selected_conversation = Some(id);
            // A different log starts at its newest line, as on the first load.
            sync_snapshot(&mut self.log, None, &self.chat, Some(id));
            self.sync_combined();
            self.request_selected();
        }
        true
    }

    /// The combined log shows the other conversations this browser holds the
    /// lines of.
    fn sync_combined(&mut self) {
        let rows = self.orders.lines(
            self.chat.conversations(),
            self.selected_conversation,
            COMBINED_LOG_LIMIT,
        );
        let keys: Vec<_> = rows.iter().map(|(key, ..)| *key).collect();
        self.combined.sync(0, &keys);
        self.combined_rows = Rc::new(rows);
    }

    /// Selects the conversation of a combined log line and shows that line,
    /// as a double click on the desktop does.
    fn open_line(&mut self, id: ConversationId, sequence: u64) -> bool {
        if !self.select_conversation(id) {
            return false;
        }
        if let Some(index) = lines_of(&self.chat, id)
            .iter()
            .position(|line| line.sequence == sequence)
        {
            self.log.state.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            });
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

    /// A new connection starts with an atomic sync. Keep showing the old
    /// selection until SyncEnd, even if the transport splits the sync.
    pub fn receive(&mut self, bytes: &[u8]) -> bool {
        if !self.sync.is_ready() {
            let mut next = ChatState::default();
            if self.sync.feed_frame(&mut next, bytes).is_none() {
                return false;
            }
            if self.sync.is_ready() {
                self.install(next, self.sync.id_space().to_string(), self.sync.omitted());
            }
            return true;
        }

        let selected = self.selected_conversation;
        let available = selected.is_some_and(|id| !details_unavailable(&self.chat, id));
        let Some(changes) = self.sync.feed_frame(Rc::make_mut(&mut self.chat), bytes) else {
            return false;
        };
        self.selected_conversation = selected
            .filter(|id| self.chat.conversation(*id).is_some())
            .or_else(|| self.chat.conversations().first().map(|c| c.id));
        if available && selected == self.selected_conversation {
            if let Some(id) = selected {
                sync_changes(&mut self.log, &self.chat, id, &changes);
            }
        } else {
            sync_snapshot(&mut self.log, None, &self.chat, self.selected_conversation);
        }
        self.sync_combined();
        self.request_selected();
        true
    }

    fn install(&mut self, next: ChatState, id_space: String, omitted: Omitted) {
        let same_scope = self.id_space == id_space;
        let kept = self
            .selected_conversation
            .filter(|id| same_scope && next.conversation(*id).is_some());
        let selected = kept.or_else(|| next.conversations().first().map(|c| c.id));
        sync_snapshot(
            &mut self.log,
            kept.map(|_| self.chat.as_ref()),
            &next,
            selected,
        );
        if !same_scope {
            self.requested = None;
            self.combined = LogList::new();
        }
        self.chat = Rc::new(next);
        self.id_space = id_space;
        self.selected_conversation = selected;
        // A new set of values may count its revisions from the start again.
        self.orders = CombinedOrders::default();
        self.sync_combined();
        self.omitted = omitted;
        self.load_error = false;
        // Also after a stream asked for an earlier selection, or after the
        // selected conversation was removed.
        self.request_selected();
    }

    fn notices(&self) -> Vec<Notice> {
        let mut notices = Vec::new();
        if !self.live {
            notices.push(Notice::Info(
                "Live updates are disconnected. Reconnecting…".into(),
            ));
        }
        if self.load_error {
            notices.push(Notice::Error(
                "同期データを読み込めませんでした。ページを再読み込みしてください。".into(),
            ));
        }
        let omitted = &self.omitted;
        if omitted.networks > 0 || omitted.conversations > 0 || omitted.detail > 0 {
            notices.push(Notice::Info(
                format!(
                    "Initial sync omitted data ({} networks, {} conversations, {} details).",
                    omitted.networks, omitted.conversations, omitted.detail
                )
                .into(),
            ));
        }
        notices
    }

    fn screen_selection(&self, palette: &Palette) -> ChatSelection {
        ChatSelection {
            chat: self.chat.clone(),
            selected: self.selected_conversation,
            scope: self.id_space.clone(),
            muted: rgb(palette.text_muted),
            highlight: rgb(palette.selected),
        }
    }
}

/// The desktop's default colors for the browser's light or dark appearance.
/// The desktop's own Appearance settings are not sent to the browser.
fn palette(appearance: WindowAppearance) -> &'static Palette {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => &DARK,
        _ => &LIGHT,
    }
}

fn log_style(palette: &Palette) -> (TimeColumn, LogColors) {
    (
        TimeColumn {
            font: None,
            size: None,
            color: rgb(palette.time),
        },
        LogColors {
            nickname: rgb(palette.nickname),
            log_link: rgb(palette.log_link),
            log_link_background: None,
            highlight: rgb(palette.highlight),
            selected: rgb(palette.selected),
            event: rgb(palette.channel_event),
            warning: rgb(palette.warning),
            notice: rgb(palette.notice),
        },
    )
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
        let palette = palette(window.appearance());
        let data = self.screen_selection(palette);
        let tree =
            ConversationTree::for_screen(&mut self.tree, &data, cx, |this, id, scope, cx| {
                if this.id_space == scope && this.select_conversation(id) {
                    cx.notify();
                }
            });
        let left_width = px(layout.left_width(width));
        let (time, colors) = log_style(palette);
        let mut screen = ChatScreen::from_selection(
            &data,
            tree,
            &self.log,
            (time.clone(), colors),
            size(left_width, viewport.height),
            self.notices(),
            InputPane::ReadOnly {
                muted: rgb(palette.text_muted),
            },
        );
        screen.log_frame.surface = screen.log_frame.surface.bg(rgb(palette.channel_log));
        screen.member_frame = screen
            .member_frame
            .bg(rgb(palette.member_list))
            .text_size(px(MEMBER_TEXT_SIZE));
        screen.tree_frame = screen.tree_frame.bg(rgb(palette.channel_tree));
        let padding = px(8.);
        let host = cx.weak_entity();
        let scope = self.id_space.clone();
        let open: OpenLine = Rc::new(move |id, sequence, cx| {
            let _ = host.update(cx, |this, cx| {
                // A new host may give the same number to something else.
                if this.id_space == scope && this.open_line(id, sequence) {
                    cx.notify();
                }
            });
        });
        screen.combined = Some(Combined {
            log: ReadLog::Combined(BoundedCombined {
                chat: self.chat.clone(),
                rows: self.combined_rows.clone(),
                state: self.combined.state.clone(),
                time,
                colors,
                hover: rgb(palette.hover),
                line_width: (left_width - padding * 2.).max(px(0.)),
                open,
            }),
            surface: div()
                .id("combined-log")
                .debug_selector(|| "pane-combined".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .px(padding)
                .bg(rgb(palette.combined_log)),
            grow: 1.,
            split_handle: div().into_any_element(),
        });
        screen
            .draw(
                layout,
                rgb(palette.border),
                window,
                cx,
                |this, width, _| this.right_width = Some(width),
                |this, height, _| this.members_height = Some(height),
            )
            .size_full()
            .bg(rgb(palette.window))
            .text_color(rgb(palette.text))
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

    /// Returns false for an incompatible or malformed frame. Do not
    /// reconnect forever to a server sending the same invalid sync.
    #[wasm_bindgen]
    pub fn update(bytes: &[u8]) -> bool {
        let mut valid = false;
        with_chat(|chat, _| valid = chat.receive(bytes));
        valid
    }

    #[wasm_bindgen]
    pub fn stream_error() {
        with_chat(|chat, _| {
            chat.sync.disconnected();
            chat.load_error = true;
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
        with_chat(|chat, _| {
            chat.live = live;
            chat.sync = ChatStateSync::default();
            chat.load_error = false;
        });
    }

    #[wasm_bindgen]
    pub fn start() {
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
            let chat = cx.new(|_| WebSession::new());
            CHAT.with(|slot| *slot.borrow_mut() = Some(chat.clone()));
            cx.open_window(WindowOptions::default(), move |window, _| {
                // The colors follow the browser's light or dark appearance.
                window
                    .observe_window_appearance(|window, _| window.refresh())
                    .detach();
                chat
            })
            .expect("open browser chat window");
            // WebPlatform initializes graphics asynchronously. An earlier
            // response could reach update() before the session exists.
            follow_conversation("");
        });
        APP_HANDLE.with(|slot| *slot.borrow_mut() = Some(handle));
    }
}

#[cfg(test)]
mod screen_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use cayenchat_panes::log::{MessageFormat, MessageLine};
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
        let line = MessageLine::new(message, MessageFormat::Bounded);
        assert_eq!(line.prefix, "alice\u{200b}: ");
        assert_eq!(line.body.text(), "hello world");
        assert!(line.urls.is_empty() && line.highlights.is_empty());
    }

    #[test]
    fn bounded_lines_drop_source_spans_when_truncated() {
        let chat = WebSession::from_json(&body("a", &channel(ALPHA, &[line(1, "hello")])));
        let mut message = lines_of(&chat.chat, ALPHA)[0].clone();
        message.sender = "人".repeat(257);
        message.text = format!("{} https://example.org/", "字".repeat(1025));
        message.links = cayenchat_model::Links::new(cayenchat_app::links::find(&message.text));
        assert_eq!(message.links.as_slice().len(), 1);
        let line = MessageLine::new(&message, MessageFormat::Bounded);
        assert_eq!(line.prefix, format!("{}…: ", "人".repeat(255)));
        assert_eq!(line.body.text(), format!("{}…", "字".repeat(1023)));
        assert!(line.urls.is_empty());
    }

    #[test]
    fn actions_and_activity_use_the_shared_sender_conventions() {
        let chat = WebSession::from_json(&body("a", &channel(ALPHA, &[line(1, "waves")])));
        let original = &lines_of(&chat.chat, ALPHA)[0];
        let mut edited = original.clone();
        edited.action = true;
        assert!(!drawn_alike(original, &edited));
        let action = MessageLine::new(&edited, MessageFormat::Bounded);
        assert_eq!(action.prefix, "* alice ");
        assert_eq!(action.body.text(), "waves");
        edited.activity = true;
        assert!(
            MessageLine::new(&edited, MessageFormat::Bounded)
                .prefix
                .is_empty()
        );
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
            chat.screen_selection(&LIGHT).members().heading("Members"),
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
