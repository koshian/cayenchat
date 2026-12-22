// SPDX-License-Identifier: GPL-3.0-only
//! The screen, drawn in GPUI's test window from what the HTTP service of the
//! host answers for its own `AppState`.

use super::*;
use cayenchat_app::{
    AppState, Kind, MessageMeta, NetworkConfig, Selection, Unread,
    stream::{Change, Item, SubscriptionId, Value, wire},
};
use cayenchat_model::Member;
use cayenchat_panes::header::ConversationHeader;
use cayenchat_panes::log::{MessageFormat, MessageLine};
use cayenchat_panes::members::MemberSource;
use cayenchat_panes::tree::{Item as TreeItem, TreeKey, TreeSource};
use cayenchat_webui_server::{
    Batch, EventFeed, Server, capture, event_channel, poll, snapshot_channel, subscribe,
};
use gpui::{Bounds, ListOffset, Modifiers, Pixels, TestAppContext, VisualTestContext};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;

const ALPHA: ConversationId = ConversationId(1);
const BETA: ConversationId = ConversationId(2);

fn host_state() -> AppState {
    let network = NetworkId(7);
    let mut state = AppState::with_networks_and_ids(
        vec![NetworkConfig {
            id: network,
            name: "irc.example".into(),
            channels: vec!["#alpha".into(), "#beta".into()],
            name_rule: Default::default(),
        }],
        vec![
            (network, "#alpha".into(), ALPHA),
            (network, "#beta".into(), BETA),
        ],
    );
    state.set_status(network, ConnectionStatus::Online);
    for (id, name, member, text) in [
        (ALPHA, "#alpha", "alice", "alpha log"),
        (BETA, "#beta", "bob", "beta log"),
    ] {
        state.joined_channel(network, name);
        state.set_members(network, name, vec![Member::plain(member)]);
        state.append_conversation_message(
            id,
            member,
            text,
            Kind::Message,
            MessageMeta::live(),
            Unread::Leave,
        );
    }
    state
}

/// `GET /api/snapshot` of a real listener, answered from `state`.
fn get_snapshot(state: &mut AppState) -> String {
    let (client, mut requests) = snapshot_channel();
    let server = Server::bind(0, client, event_channel().0, Vec::new()).unwrap();
    let address = server.address();
    let response = std::thread::spawn(move || {
        let mut stream = TcpStream::connect(address).unwrap();
        write!(
            stream,
            "GET /api/snapshot HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let reply = runtime.block_on(requests.recv()).unwrap();
    let capture = capture(state, |_| "Example".into()).unwrap();
    reply
        .send(Ok(capture.encode().unwrap()))
        .expect("the listener waits for the snapshot");
    let response = response.join().unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    body.to_owned()
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
}

#[test]
fn messages_read_directly_and_from_a_snapshot_have_the_same_flow_and_spans() {
    let mut host = host_state();
    for kind in [Kind::Message, Kind::Action, Kind::Notice] {
        host.append_conversation_message(
            ALPHA,
            "alice",
            "日本語 abc https://example.org/",
            kind,
            MessageMeta {
                highlights: vec![0..9, 10..13],
                ..MessageMeta::live()
            },
            Unread::Leave,
        );
    }
    let web = WebSession::from_json(&get_snapshot(&mut host));
    let direct = host.chat().lines(ALPHA).unwrap();
    let streamed = lines_of(&web.chat, ALPHA);
    assert_eq!(direct.len(), 4);
    assert_eq!(direct.len(), streamed.len());
    for (original, received) in direct[1..].iter().zip(&streamed[1..]) {
        let full = MessageLine::new(
            original,
            MessageFormat::Full {
                reiwa_mode: false,
                compact_urls: false,
                decode_char_refs: false,
            },
        );
        let bounded = MessageLine::new(received, MessageFormat::Bounded);
        assert_eq!(original.notice, received.notice);
        assert_eq!(
            full.prefix,
            if original.action {
                "* alice "
            } else {
                "alice: "
            }
        );
        assert_eq!(full.prefix, bounded.prefix);
        assert_eq!(full.body.text(), bounded.body.text());
        assert_eq!(full.urls.len(), 1);
        assert_eq!(full.urls, bounded.urls);
        assert_eq!(full.highlights.len(), 2);
        assert_eq!(full.highlights, bounded.highlights);
    }
}

/// Draw the shared screen straight from the common subscription. No HTTP
/// listener, JSON, WebSession or desktop window is involved.
#[gpui::test]
fn two_screens_share_chat_values_but_not_selection_or_input(cx: &mut TestAppContext) {
    use cayenchat_app::stream::{ChatStateSync, Scope};
    use cayenchat_ui_common::input::TextInput;
    use gpui::Entity;

    struct Screen {
        data: ChatSelection,
        tree: Option<Entity<ConversationTree>>,
        log: LogList,
        editor: Option<Entity<TextInput>>,
    }
    impl Render for Screen {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tree = ConversationTree::for_screen(
                &mut self.tree,
                &self.data,
                cx,
                |this, id, scope, cx| {
                    assert_eq!(this.data.scope, scope);
                    this.data.selected = Some(id);
                    sync_snapshot(&mut this.log, None, &this.data.chat, Some(id));
                    cx.notify();
                },
            );
            let input = match &self.editor {
                None => InputPane::ReadOnly {
                    muted: self.data.muted,
                },
                Some(input) => InputPane::Editor {
                    input: input.clone(),
                    height: px(36.),
                    background: rgb(0xffffff),
                    font: None,
                    size: None,
                    drop_files: None,
                    upload: None,
                },
            };
            let viewport = window.viewport_size();
            let layout = Layout::new(180., 80. ..=250., None, Some(viewport.height.into()), 40.);
            ChatScreen::from_selection(
                &self.data,
                tree,
                &self.log,
                log_style(&LIGHT),
                size(
                    px(layout.left_width(viewport.width.into())),
                    viewport.height,
                ),
                vec![],
                input,
            )
            .draw(
                layout,
                rgb(LIGHT.border),
                window,
                cx,
                |_, _, _| {},
                |_, _, _| {},
            )
            .size_full()
        }
    }

    let mut host = host_state();
    let id = host
        .subscribe(&Scope {
            detail: vec![ALPHA, BETA],
            lines: 10,
            ..Default::default()
        })
        .unwrap();
    let mut sync = ChatStateSync::default();
    let mut chat = ChatState::default();
    // The second message is a change after the sync boundary.
    host.append_conversation_message(
        BETA,
        "bob",
        "another",
        Kind::Message,
        MessageMeta::live(),
        Unread::Leave,
    );
    for item in host.poll_subscription(id, usize::MAX).unwrap() {
        sync.feed(&mut chat, id, item);
    }
    host.unsubscribe(id);
    assert!(sync.is_ready());
    let data = ChatSelection {
        chat: Rc::new(chat),
        scope: sync.id_space().to_string(),
        selected: Some(ALPHA),
        muted: rgb(LIGHT.text_muted),
        highlight: rgb(LIGHT.selected),
    };
    let screen = |editor| {
        let mut log = LogList::new_top();
        sync_snapshot(&mut log, None, &data.chat, data.selected);
        Screen {
            data: data.clone(),
            tree: None,
            log,
            editor,
        }
    };
    let editor = cx.new(|cx| TextInput::new_live("Draft", cx));
    let mut other = cx.clone();
    let (first, a) = cx.add_window_view(|_, _| screen(None));
    let (second, b) = other.add_window_view(|_, _| screen(Some(editor.clone())));
    for view in [&mut *a, &mut *b] {
        view.run_until_parked();
        for selector in [
            "message-text-0",
            "member-row-0",
            "conversation-2",
            "pane-input",
        ] {
            bounds(view, selector);
        }
        assert!(view.debug_bounds("message-text-1").is_none());
    }
    let beta = bounds(a, "conversation-2").center();
    a.simulate_click(beta, Modifiers::none());
    a.run_until_parked();
    bounds(a, "message-text-1");
    assert!(b.debug_bounds("message-text-1").is_none());
    for (screen, view, expected) in [(first, a, BETA), (second, &mut *b, ALPHA)] {
        screen.read_with(view, |screen, _| {
            assert_eq!(screen.data.selected, Some(expected));
            let direct = host.chat();
            assert_eq!(
                screen.data.members().get(0).unwrap().nickname,
                direct.members(expected).unwrap()[0].nickname
            );
            assert_eq!(
                screen.log.state.item_count(),
                lines_of(direct, expected).len()
            );
            assert_eq!(
                lines_of(&screen.data.chat, expected).last().unwrap().text,
                lines_of(direct, expected).last().unwrap().text
            );
        });
    }
    let input = bounds(b, "pane-input").center();
    b.simulate_click(input, Modifiers::none());
    b.simulate_input("hello");
    editor.read_with(b, |editor, _| assert_eq!(editor.text(), "hello"));
}

#[gpui::test]
fn the_snapshot_fills_four_panes_and_selection_stays_in_the_browser(cx: &mut TestAppContext) {
    let mut host = host_state();
    let host_selection = host.selection();
    let body = get_snapshot(&mut host);
    let (chat, cx) = cx.add_window_view(|_, _| WebSession::from_json(&body));
    cx.run_until_parked();

    let log = bounds(cx, "pane-log");
    let input = bounds(cx, "pane-input");
    let members = bounds(cx, "pane-members");
    let tree = bounds(cx, "pane-tree");
    for pane in [log, input, members, tree] {
        assert!(pane.size.width > px(0.) && pane.size.height > px(0.));
    }
    // As on the desktop: log over input on the left, members over the tree
    // on the right.
    assert!(log.bottom() <= input.top());
    assert!(members.bottom() <= tree.top());
    assert!(log.right() <= members.left() && input.right() <= tree.left());

    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(ALPHA));
        let header = ConversationHeader::new(&chat.chat, Selection::Channel(ALPHA));
        assert_eq!(header.network_name(), "Example");
        assert_eq!(header.status_text(), "Connected");
        let line = MessageLine::new(&lines_of(&chat.chat, ALPHA)[0], MessageFormat::Bounded);
        assert_eq!(line.prefix, "alice: ");
        assert_eq!(line.body.text(), "alpha log");
    });

    let text = bounds(cx, "message-text-0");
    assert!(text.left() > log.left() && text.right() <= log.right());
    let beta = bounds(cx, "conversation-2");
    cx.simulate_click(beta.center(), Modifiers::none());
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(BETA));
        assert_eq!(chat.log.state.item_count(), 1);
    });
    assert_eq!(host.selection(), host_selection);

    // The host moving to a channel of its own leaves the browser where it is.
    host.dispatch(cayenchat_app::commands::Command::SelectChannel(ALPHA));
    assert_eq!(host.selection(), Selection::Channel(ALPHA));
    let body = get_snapshot(&mut host);
    chat.update(cx, |chat, cx| {
        chat.update_from_json(&body);
        cx.notify();
    });
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(BETA));
    });
    assert_eq!(host.selection(), Selection::Channel(ALPHA));
}

#[gpui::test]
fn long_member_names_use_one_row_and_the_roster_stays_virtual(cx: &mut TestAppContext) {
    let mut host = host_state();
    let members = (0..500)
        .map(|index| Member::plain(format!("member-{index}-{}", "long ".repeat(80))))
        .collect();
    host.set_members(NetworkId(7), "#alpha", members);
    let body = get_snapshot(&mut host);
    let (_chat, cx) = show(cx, &body);
    let pane = bounds(cx, "pane-members");
    let first = bounds(cx, "member-row-0");
    let second = bounds(cx, "member-row-1");
    assert!(first.right() <= pane.right());
    assert!(first.bottom() <= second.top());
    assert!(second.bottom() <= pane.bottom());
    assert!(cx.debug_bounds("member-row-499").is_none());
}

#[gpui::test]
fn a_roster_keeps_its_scroll_only_in_the_same_id_space(cx: &mut TestAppContext) {
    fn populated() -> AppState {
        let mut host = host_state();
        host.set_members(
            NetworkId(7),
            "#alpha",
            (0..500)
                .map(|i| Member::plain(format!("nick{i}")))
                .collect(),
        );
        host
    }
    let mut host = populated();
    let (chat, cx) = show(cx, &get_snapshot(&mut host));
    let first = bounds(cx, "member-row-0");
    let pane = bounds(cx, "pane-members");
    cx.simulate_event(gpui::ScrollEvent {
        position: pane.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), first.size.height * -40.)),
        ..Default::default()
    });
    cx.run_until_parked();
    let before = bounds(cx, "member-row-41");
    assert!(before.top() >= first.top() && before.bottom() <= pane.bottom());
    say(&mut host, "new line");
    update(&chat, cx, &get_snapshot(&mut host));
    assert_eq!(bounds(cx, "member-row-41"), before);
    update(&chat, cx, &get_snapshot(&mut populated()));
    assert_eq!(bounds(cx, "member-row-0"), first);
}

#[gpui::test]
fn the_virtual_tree_follows_a_channel_only_in_its_id_scope(cx: &mut TestAppContext) {
    let body = |scope: &str, first: u32| {
        let channels: Vec<_> = (first..=500)
            .map(|id| super::tests::channel(ConversationId(id), &[]))
            .collect();
        super::tests::body(scope, &channels.join(","))
    };
    let (chat, cx) = show(cx, &body("one", 1));
    bounds(cx, "conversation-1");
    assert!(cx.debug_bounds("conversation-500").is_none());
    chat.update(cx, |chat, cx| {
        let tree = chat.tree.as_ref().unwrap().read(cx).tree();
        assert_eq!(tree.state.item_count(), 501);
        // A server and a conversation can have the same number.
        assert!(matches!(tree.key_at(0), Some(TreeKey::Server(7))));
        assert!(matches!(tree.key_at(7), Some(TreeKey::Channel(7))));
        tree.state.scroll_to(ListOffset {
            item_ix: 200,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    cx.run_until_parked();
    let first = bounds(cx, "conversation-200");
    let pane = bounds(cx, "pane-tree");
    assert_eq!(first.top(), pane.top());
    update(&chat, cx, &body("one", 10));
    let kept = bounds(cx, "conversation-200");
    assert_eq!(kept.top(), first.top());
    cx.simulate_click(kept.center(), Modifiers::none());
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(ConversationId(200)));
    });
    update(&chat, cx, &body("two", 1));
    bounds(cx, "conversation-1");
    assert!(cx.debug_bounds("conversation-200").is_none());
}

#[gpui::test]
fn both_shared_splitters_resize_the_web_panes(cx: &mut TestAppContext) {
    let (_session, cx) = show(cx, &get_snapshot(&mut host_state()));
    cx.simulate_resize(gpui::size(px(800.), px(450.)));
    cx.run_until_parked();
    let drag = |cx: &mut VisualTestContext, selector, dx, dy| {
        let start = bounds(cx, selector).center();
        let end = start + gpui::point(px(dx), px(dy));
        cx.simulate_mouse_move(start, None, Modifiers::none());
        cx.simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::none());
        for point in [start + gpui::point(px(dx / 2.), px(dy / 2.)), end] {
            cx.simulate_mouse_move(point, gpui::MouseButton::Left, Modifiers::none());
        }
        cx.run_until_parked();
        cx.simulate_mouse_up(end, gpui::MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    };
    let before = bounds(cx, "pane-members");
    drag(cx, "right-split", -60., 0.);
    drag(cx, "members-split", 0., 40.);
    let after = bounds(cx, "pane-members");
    assert_eq!(after.size.width, before.size.width + px(60.));
    assert_eq!(after.size.height, before.size.height + px(40.));
    assert!(bounds(cx, "pane-log").right() <= after.left());
    assert!(after.bottom() <= bounds(cx, "pane-tree").top());
    cx.simulate_resize(gpui::size(px(320.), px(165.)));
    cx.run_until_parked();
    assert!(bounds(cx, "pane-members").size.width <= px(160.));
    assert!(bounds(cx, "pane-tree").size.height > px(0.));
}

#[gpui::test]
fn small_windows_keep_all_four_panes(cx: &mut TestAppContext) {
    let body = get_snapshot(&mut host_state());
    let (_, cx) = cx.add_window_view(|_, _| WebSession::from_json(&body));
    for (width, height) in [(320., 240.), (380., 165.)] {
        cx.simulate_resize(gpui::size(px(width), px(height)));
        cx.run_until_parked();
        for selector in ["pane-log", "pane-input", "pane-members", "pane-tree"] {
            let pane = bounds(cx, selector);
            assert!(pane.size.height > px(0.), "{selector} at {width}x{height}");
            assert!(pane.bottom() <= px(height) && pane.right() <= px(width));
        }
    }
}

#[gpui::test]
fn a_private_conversation_shows_the_known_peer(cx: &mut TestAppContext) {
    let mut host = host_state();
    let id = ConversationId(3);
    host.private_conversation_with_id(NetworkId(7), "bob", "Bob", id);
    let body = get_snapshot(&mut host);
    let (chat, cx) = cx.add_window_view(|_, _| WebSession::from_json(&body));
    chat.update(cx, |chat, cx| {
        assert!(chat.select_conversation(id));
        let source = chat.screen_selection(&LIGHT);
        assert_eq!(source.members().get(0).unwrap().nickname, "Bob");
        assert_eq!(source.members().heading("Members"), "Members");
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("member-row-0").is_some());
}

#[gpui::test]
fn members_that_were_not_sent_are_not_counted_as_none(cx: &mut TestAppContext) {
    // The snapshot carries the details of the first 16 conversations only.
    let network = NetworkId(7);
    let channels: Vec<String> = (1..=17).map(|n| format!("#room{n}")).collect();
    let ids = channels
        .iter()
        .zip(1..)
        .map(|(name, id)| (network, name.clone(), ConversationId(id)))
        .collect();
    let mut host = AppState::with_networks_and_ids(
        vec![NetworkConfig {
            id: network,
            name: "irc.example".into(),
            channels,
            name_rule: Default::default(),
        }],
        ids,
    );
    let body = get_snapshot(&mut host);
    let (chat, cx) = cx.add_window_view(|_, _| WebSession::from_json(&body));
    for (id, heading) in [(1, "Members: 0"), (17, "Members")] {
        chat.update(cx, |chat, cx| {
            assert!(chat.select_conversation(ConversationId(id)));
            cx.notify();
        });
        cx.run_until_parked();
        // What the member pane writes above the list.
        chat.read_with(cx, |chat, _| {
            let source = chat.screen_selection(&LIGHT);
            let (label, _) = source.heading().expect("the pane has a heading");
            assert_eq!(source.members().heading(label), heading);
        });
    }
}

#[gpui::test]
fn an_unreadable_snapshot_still_draws_the_panes(cx: &mut TestAppContext) {
    let (chat, cx) = cx.add_window_view(|_, _| WebSession::from_json(""));
    cx.run_until_parked();
    bounds(cx, "pane-log");
    bounds(cx, "pane-tree");
    chat.read_with(cx, |chat, _| assert!(chat.load_error));
}

/// One live connection to a real listener, with the host side run by hand:
/// `next` hands over what the subscription has and reads the event.
struct Live {
    _server: Server,
    stream: BufReader<TcpStream>,
    feed: EventFeed,
    subscription: SubscriptionId,
    runtime: tokio::runtime::Runtime,
}

impl Live {
    fn connect(state: &mut AppState) -> Self {
        Self::open(state, "")
    }

    /// As the loader opens it: with the query the session gives.
    fn open(state: &mut AppState, query: &str) -> Self {
        let (events, mut requests) = event_channel();
        let server = Server::bind(0, snapshot_channel().0, events, Vec::new()).unwrap();
        let address = server.address();
        let mut socket = TcpStream::connect(address).unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        write!(
            socket,
            "GET /api/events{query} HTTP/1.0\r\nHost: {address}\r\n\r\n"
        )
        .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let request = runtime.block_on(requests.recv()).unwrap();
        let subscription = subscribe(state, request.selected()).unwrap();
        let items = poll(state, subscription, |_| "Example".into()).unwrap();
        assert!(runtime.block_on(request.feed().send(Batch {
            subscription,
            items
        })));
        let feed = request.respond(true);
        let mut stream = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(stream.read_line(&mut headers).unwrap(), 0);
        }
        assert!(headers.contains("200 OK"));
        assert!(headers.contains("application/octet-stream"));
        Self {
            _server: server,
            stream,
            feed,
            subscription,
            runtime,
        }
    }

    fn event(&mut self) -> Vec<u8> {
        let mut len = [0; 4];
        self.stream.read_exact(&mut len).unwrap();
        let mut bytes = vec![0; u32::from_be_bytes(len) as usize];
        self.stream.read_exact(&mut bytes).unwrap();
        bytes
    }

    fn next(&mut self, state: &mut AppState) -> Vec<u8> {
        let items = poll(state, self.subscription, |_| "Example".into()).unwrap();
        let batch = Batch {
            subscription: self.subscription,
            items,
        };
        assert!(self.runtime.block_on(self.feed.send(batch)));
        self.event()
    }
}

fn deliver(
    chat: &gpui::Entity<WebSession>,
    cx: &mut VisualTestContext,
    bytes: &[u8],
    reconnect: bool,
) {
    chat.update(cx, |view, cx| {
        if reconnect {
            view.sync = ChatStateSync::default();
        }
        assert!(view.receive(bytes));
        cx.notify();
    });
    cx.run_until_parked();
}

fn say(state: &mut AppState, text: &str) {
    state.append_conversation_message(
        ALPHA,
        "alice",
        text,
        Kind::Message,
        MessageMeta::live(),
        Unread::Leave,
    );
}

fn show<'a>(
    cx: &'a mut TestAppContext,
    body: &str,
) -> (gpui::Entity<WebSession>, &'a mut VisualTestContext) {
    let (chat, cx) = cx.add_window_view(|_, _| WebSession::from_json(body));
    cx.run_until_parked();
    (chat, cx)
}

fn update(chat: &gpui::Entity<WebSession>, cx: &mut VisualTestContext, body: &str) {
    chat.update(cx, |chat, cx| {
        assert!(chat.update_from_json(body));
        cx.notify();
    });
    cx.run_until_parked();
}

/// Scrolls so that row `item_ix` is at the top.
fn read_at(chat: &gpui::Entity<WebSession>, cx: &mut VisualTestContext, item_ix: usize) {
    chat.update(cx, |chat, cx| {
        chat.log.state.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    cx.run_until_parked();
}

/// The row at the top and the sequence of its line.
fn top(chat: &gpui::Entity<WebSession>, cx: &mut VisualTestContext) -> (usize, u64) {
    chat.read_with(cx, |chat, _| {
        let row = chat.log.state.logical_scroll_top().item_ix;
        (row, lines_of(&chat.chat, ALPHA)[row].sequence)
    })
}

#[test]
fn a_partial_sync_and_a_corrupt_change_never_replace_the_visible_log() {
    let mut host = host_state();
    let mut view = WebSession::from_json(&get_snapshot(&mut host));
    say(&mut host, "after reconnect");
    let id = subscribe(&mut host, None).unwrap();
    let mut items = poll(&mut host, id, |_| "Example".into()).unwrap();
    let end = items.pop().unwrap();
    let mut bytes = Vec::new();
    for item in items {
        wire::append(&item, &mut bytes).unwrap();
    }
    assert!(view.receive(&bytes));
    assert_eq!(lines_of(&view.chat, ALPHA).len(), 1);
    bytes.clear();
    wire::append(&end, &mut bytes).unwrap();
    assert!(view.receive(&bytes));
    assert_eq!(lines_of(&view.chat, ALPHA).len(), 2);

    say(&mut host, "must not appear");
    bytes.clear();
    for item in poll(&mut host, id, |_| "Example".into()).unwrap() {
        wire::append(&item, &mut bytes).unwrap();
    }
    assert!(!bytes.is_empty());
    bytes.push(0xff);
    assert!(!view.receive(&bytes));
    assert_eq!(lines_of(&view.chat, ALPHA).len(), 2);
}

fn frame<'a>(items: impl IntoIterator<Item = &'a Item>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for item in items {
        wire::append(item, &mut bytes).unwrap();
    }
    bytes
}

#[test]
fn a_broken_sync_or_replacement_changes_nothing() {
    let mut host = host_state();
    let mut view = WebSession::from_json("");
    let id = subscribe(&mut host, None).unwrap();
    let sync = poll(&mut host, id, |_| "Example".into()).unwrap();
    assert!(view.receive(&frame(&sync)));
    assert!(view.select_conversation(BETA));
    let query = view.stream_query();
    assert!(query.contains("&resume="), "{query}");

    let find = |wanted: fn(&Value) -> bool| {
        sync.iter()
            .position(|item| matches!(item, Item::Value(value) if wanted(value)))
            .unwrap()
    };
    let network = find(|value| matches!(value, Value::Network(_)));
    let conversation = find(|value| matches!(value, Value::Conversation(_)));
    let members = find(|value| matches!(value, Value::Members { .. }));
    let lines = find(|value| matches!(value, Value::Lines { .. }));
    let mut broken = Vec::new();
    // No network for the conversations; a detail without the other.
    for missing in [network, conversation, members, lines] {
        let mut items = sync.clone();
        items.remove(missing);
        broken.push(frame(&items));
    }
    for repeated in [network, conversation, members, lines] {
        let mut items = sync.clone();
        items.insert(repeated, items[repeated].clone());
        broken.push(frame(&items));
    }
    // `End` declares five elements and holds four.
    let mut short = frame(&sync[..1]);
    short.extend_from_slice(b"\xa1\x63End\x85\x00\x00\x00\x01");
    broken.push(short);

    for (case, bytes) in broken.iter().enumerate() {
        // As a reconnect does: the sync may also arrive in parts.
        view.sync = ChatStateSync::default();
        assert!(!view.receive(bytes), "case {case}");
        assert_eq!(view.selected_conversation, Some(BETA), "case {case}");
        assert_eq!(view.chat.conversations().len(), 2, "case {case}");
        assert_eq!(view.stream_query(), query, "case {case}");
    }

    // A replacement holding a line outside the range it replaces.
    view.sync = ChatStateSync::default();
    let id = subscribe(&mut host, None).unwrap();
    let sync = poll(&mut host, id, |_| "Example".into()).unwrap();
    assert!(view.receive(&frame(&sync)));
    say(&mut host, "outside");
    let mut changes = poll(&mut host, id, |_| "Example".into()).unwrap();
    let replaced = changes
        .iter_mut()
        .find_map(|item| match item {
            Item::Change(Change::Lines { from, to, .. }) => Some((from, to)),
            _ => None,
        })
        .unwrap();
    *replaced.1 = *replaced.0;
    let before = lines_of(&view.chat, ALPHA).len();
    assert!(!view.receive(&frame(&changes)));
    assert_eq!(lines_of(&view.chat, ALPHA).len(), before);
}

#[gpui::test]
fn the_live_stream_and_the_snapshot_give_the_same_view(cx: &mut TestAppContext) {
    let mut host = host_state();
    let mut live = Live::connect(&mut host);
    let (chat, cx) = cx.add_window_view(|_, _| WebSession::new());
    deliver(&chat, cx, &live.event(), true);
    let snapshot = WebSession::from_json(&get_snapshot(&mut host));
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.id_space, snapshot.id_space);
        assert_eq!(chat.chat.members(ALPHA), snapshot.chat.members(ALPHA));
        assert_eq!(chat.chat.resume_points(), snapshot.chat.resume_points());
        // No live tree or row callback retains history across frames.
        assert_eq!(Rc::strong_count(&chat.chat), 1);
    });
    say(&mut host, "one more");
    let event = live.next(&mut host);
    deliver(&chat, cx, &event, false);
    chat.read_with(cx, |chat, _| {
        assert_eq!(lines_of(&chat.chat, ALPHA).len(), 2);
    });
}

#[gpui::test]
fn live_reordering_moves_rows_without_changing_the_selected_conversation(cx: &mut TestAppContext) {
    let mut host = host_state();
    let mut live = Live::connect(&mut host);
    let (chat, cx) = cx.add_window_view(|_, _| WebSession::new());
    deliver(&chat, cx, &live.event(), true);
    assert!(bounds(cx, "conversation-1").top() < bounds(cx, "conversation-2").top());
    let selection = host.selection();
    assert_eq!(
        host.move_conversation(BETA, cayenchat_app::MoveTo::First),
        Some(NetworkId(7))
    );
    let event = live.next(&mut host);
    deliver(&chat, cx, &event, false);
    let beta = bounds(cx, "conversation-2");
    assert!(beta.top() < bounds(cx, "conversation-1").top());
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(ALPHA))
    });
    cx.simulate_click(beta.center(), Modifiers::none());
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(BETA));
        assert_eq!(
            chat.screen_selection(&LIGHT)
                .members()
                .get(0)
                .unwrap()
                .nickname,
            "bob"
        );
        assert_eq!(lines_of(&chat.chat, BETA)[0].text, "beta log");
    });
    assert_eq!(host.selection(), selection);
}

#[gpui::test]
fn a_replacement_remeasures_only_the_corrected_line(cx: &mut TestAppContext) {
    let mut host = host_state();
    say(&mut host, "correct me");
    say(&mut host, "keep me");
    for _ in 0..100 {
        say(&mut host, "more");
    }
    let body = get_snapshot(&mut host);
    let (chat, cx) = show(cx, &body);
    read_at(&chat, cx, 0);
    chat.update(cx, |chat, _| {
        assert!(chat.log.state.bounds_for_item(1).is_some());
        assert!(chat.log.state.bounds_for_item(2).is_some());
        assert!(chat.update_from_json(&body.replace("correct me", &"longer ".repeat(40))));
        // Before the next layout only the corrected row lost its measurement.
        assert!(chat.log.state.bounds_for_item(1).is_none());
        assert!(chat.log.state.bounds_for_item(2).is_some());
    });
    read_at(&chat, cx, 1);
    let first = top(&chat, cx);
    let before = bounds(cx, "message-text-1");
    update(&chat, cx, &body);
    assert_eq!(top(&chat, cx), first);
    let after = bounds(cx, "message-text-1");
    assert_eq!(after.top(), before.top());
    assert!(after.size.height < before.size.height);
}

#[gpui::test]
fn an_open_log_follows_new_lines_only_at_the_end(cx: &mut TestAppContext) {
    let mut host = host_state();
    let (chat, cx) = show(cx, &get_snapshot(&mut host));
    for _ in 0..100 {
        say(&mut host, "first burst");
    }
    update(&chat, cx, &get_snapshot(&mut host));
    assert!(!chat.read_with(cx, |chat, _| chat.log.is_behind_latest()));
    assert!(chat.read_with(cx, |chat, _| chat.log.state.logical_scroll_top().item_ix) > 0);
    read_at(&chat, cx, 10);
    say(&mut host, "next");
    update(&chat, cx, &get_snapshot(&mut host));
    assert_eq!(top(&chat, cx).0, 10);
}

#[gpui::test]
fn the_line_being_read_is_followed_by_its_sequence(cx: &mut TestAppContext) {
    let mut host = host_state();
    for _ in 1..500 {
        say(&mut host, "same text");
    }
    let (chat, cx) = show(cx, &get_snapshot(&mut host));
    read_at(&chat, cx, 100);
    let (_, sequence) = top(&chat, cx);

    // The window of the newest 500 lines moves on: three identical lines in,
    // three out at the front.
    for _ in 0..3 {
        say(&mut host, "same text");
    }
    update(&chat, cx, &get_snapshot(&mut host));
    assert_eq!(top(&chat, cx), (97, sequence));

    // A correction of the line being read changes it in place.
    host.fail_message(ALPHA, sequence);
    update(&chat, cx, &get_snapshot(&mut host));
    assert_eq!(top(&chat, cx), (97, sequence));
    chat.read_with(cx, |chat, _| {
        assert!(lines_of(&chat.chat, ALPHA)[97].delivery_failed);
    });

    // Everything that was held is past the window: a gap, so the log starts
    // at its top again.
    for _ in 0..600 {
        say(&mut host, "same text");
    }
    update(&chat, cx, &get_snapshot(&mut host));
    assert_eq!(top(&chat, cx).0, 0);
}

#[gpui::test]
fn a_press_begun_before_a_restart_selects_nothing_after_it(cx: &mut TestAppContext) {
    let (chat, cx) = show(cx, &get_snapshot(&mut host_state()));
    let beta = bounds(cx, "conversation-2").center();
    cx.simulate_mouse_down(beta, gpui::MouseButton::Left, Modifiers::none());
    // Another host puts other conversations under the same numbers.
    update(&chat, cx, &get_snapshot(&mut host_state()));
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(ALPHA));
    });
    cx.simulate_mouse_up(beta, gpui::MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(ALPHA));
    });
}

#[gpui::test]
fn a_release_before_the_next_frame_selects_nothing_after_a_restart(cx: &mut TestAppContext) {
    let (chat, cx) = show(cx, &get_snapshot(&mut host_state()));
    let beta = bounds(cx, "conversation-2").center();
    cx.simulate_mouse_down(beta, gpui::MouseButton::Left, Modifiers::none());
    // The new state is applied, but the old frame's listeners still receive
    // the release.
    chat.update(cx, |chat, _| {
        assert!(chat.update_from_json(&get_snapshot(&mut host_state())));
    });
    cx.simulate_mouse_up(beta, gpui::MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(ALPHA));
    });
}

#[gpui::test]
fn a_click_across_an_update_in_the_same_host_still_selects(cx: &mut TestAppContext) {
    let mut host = host_state();
    let (chat, cx) = show(cx, &get_snapshot(&mut host));
    let beta = bounds(cx, "conversation-2").center();
    cx.simulate_mouse_down(beta, gpui::MouseButton::Left, Modifiers::none());
    update(&chat, cx, &get_snapshot(&mut host));
    cx.simulate_mouse_up(beta, gpui::MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(BETA));
    });
}

#[gpui::test]
fn a_restarted_host_inherits_nothing_by_number(cx: &mut TestAppContext) {
    let busy = || {
        let mut host = host_state();
        for _ in 0..100 {
            say(&mut host, "same text");
        }
        host
    };
    let mut host = busy();
    let (chat, cx) = show(cx, &get_snapshot(&mut host));
    chat.update(cx, |chat, _| assert!(chat.select_conversation(BETA)));
    // Reconnecting to the same host keeps the choice and the place.
    let mut live = Live::connect(&mut host);
    deliver(&chat, cx, &live.event(), true);
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(BETA));
    });
    chat.update(cx, |chat, _| assert!(chat.select_conversation(ALPHA)));
    read_at(&chat, cx, 40);
    deliver(&chat, cx, &Live::connect(&mut host).event(), true);
    assert_eq!(top(&chat, cx).0, 40);

    // The same IDs and sequences in another host are other things.
    let mut restarted = busy();
    update(&chat, cx, &get_snapshot(&mut restarted));
    assert!(!chat.read_with(cx, |chat, _| chat.log.is_behind_latest()));
    chat.update(cx, |chat, _| assert!(chat.select_conversation(BETA)));
    update(&chat, cx, &get_snapshot(&mut busy()));
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(ALPHA));
    });
}

#[gpui::test]
fn a_standalone_log_and_the_snapshot_wrap_at_the_same_width(cx: &mut TestAppContext) {
    use cayenchat_panes::log::bounded_message_row;
    use cayenchat_panes::log_pane::{LogPane, LogRows, LogSource, sync_messages};

    // Read the host directly, without a ChatWindow or WebSession.
    struct Direct(Rc<AppState>, Pixels);
    impl LogSource for Direct {
        fn prepare(&self, _: &mut Window, _: &mut gpui::App) -> Option<LogRows> {
            let host = self.0.clone();
            let width = self.1;
            let mut log = LogList::new_top();
            sync_messages(&mut log, lines_of(host.chat(), ALPHA), false, &[]);
            let (time, colors) = log_style(&LIGHT);
            Some(LogRows::new(log.state, move |index, _, _| {
                let message = &lines_of(host.chat(), ALPHA)[index];
                bounded_message_row(index, message, &colors, &time, width).into_any_element()
            }))
        }
    }

    let mut host = host_state();
    say(&mut host, &"a longer message to wrap ".repeat(18));
    let (width, wrapped) = {
        let (_, view) = show(cx, &get_snapshot(&mut host));
        let short = bounds(view, "message-text-0");
        let long = bounds(view, "message-text-1");
        assert!(long.size.height > short.size.height);
        (bounds(view, "pane-log").size.width - px(16.), long.size)
    };
    let (_, view) = cx.add_window_view(|_, cx| LogPane::new(Direct(Rc::new(host), width), cx));
    view.run_until_parked();
    assert_eq!(bounds(view, "message-text-1").size, wrapped);
}

#[gpui::test]
fn short_lines_keep_the_time_on_one_line(cx: &mut TestAppContext) {
    let mut host = host_state();
    say(&mut host, "two");
    say(&mut host, "three");
    let body = get_snapshot(&mut host);
    let (_chat, cx) = show(cx, &body);
    // Rows are one text line plus 1px of padding on each side. A time that
    // wraps makes its row, and so the distance between the texts, taller.
    let first = bounds(cx, "message-text-0");
    let second = bounds(cx, "message-text-1");
    assert_eq!(second.top() - first.top(), first.size.height + px(2.));
}

/// What the loader does after a lost connection: a new stream with the
/// session's query of that moment, and its first event applied.
fn reconnect(
    chat: &gpui::Entity<WebSession>,
    cx: &mut VisualTestContext,
    host: &mut AppState,
) -> Live {
    let query = chat.update(cx, |chat, _| chat.stream_query());
    let mut live = Live::open(host, &query);
    deliver(chat, cx, &live.event(), true);
    live
}

fn gap(chat: &gpui::Entity<WebSession>, cx: &mut VisualTestContext) -> bool {
    let held = chat.read_with(cx, |chat, _| {
        chat.selected_conversation
            .is_some_and(|id| chat.chat.history_gap(id))
    });
    assert_eq!(cx.debug_bounds("history-gap").is_some(), held);
    held
}

#[gpui::test]
fn a_reconnect_reports_lines_lost_after_the_last_one_received(cx: &mut TestAppContext) {
    let mut host = host_state();
    // Older lines the first sync leaves out are not lost ones.
    for n in 0..600 {
        say(&mut host, &format!("old {n}"));
    }
    let (chat, cx) = show(cx, &get_snapshot(&mut host));
    chat.read_with(cx, |chat, _| {
        assert!(chat.chat.omitted_before(ALPHA).is_some())
    });
    assert!(!gap(&chat, cx));

    // The live stream's lines move the resume point on.
    let mut live = reconnect(&chat, cx, &mut host);
    assert!(!gap(&chat, cx));
    for n in 0..10 {
        say(&mut host, &format!("live {n}"));
    }
    deliver(&chat, cx, &live.next(&mut host), false);
    drop(live);

    // As many new lines as a sync holds: none is lost.
    for n in 0..500 {
        say(&mut host, &format!("away {n}"));
    }
    drop(reconnect(&chat, cx, &mut host));
    assert!(!gap(&chat, cx));

    // One more, and one is.
    for n in 0..501 {
        say(&mut host, &format!("gone {n}"));
    }
    drop(reconnect(&chat, cx, &mut host));
    assert!(gap(&chat, cx));
    // The other conversation lost nothing.
    chat.update(cx, |chat, cx| {
        assert!(chat.select_conversation(BETA));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!gap(&chat, cx));
}

#[gpui::test]
fn a_reconnect_keeps_the_selection_and_the_row_being_read(cx: &mut TestAppContext) {
    let mut host = host_state();
    for n in 0..100 {
        say(&mut host, &format!("line {n}"));
    }
    let (chat, cx) = show(cx, &get_snapshot(&mut host));
    read_at(&chat, cx, 40);
    let before = top(&chat, cx);
    for n in 0..5 {
        say(&mut host, &format!("away {n}"));
    }
    drop(reconnect(&chat, cx, &mut host));
    assert_eq!(top(&chat, cx), before);
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(ALPHA));
        assert_eq!(lines_of(&chat.chat, ALPHA).len(), 106);
    });
}

#[gpui::test]
fn a_restarted_host_ignores_the_resume_points_of_the_old_one(cx: &mut TestAppContext) {
    let mut host = host_state();
    let (chat, cx) = show(cx, &get_snapshot(&mut host));
    // The same numbers, with more lines than a sync holds.
    let mut restarted = host_state();
    for n in 0..600 {
        say(&mut restarted, &format!("new {n}"));
    }
    drop(reconnect(&chat, cx, &mut restarted));
    assert!(!gap(&chat, cx));
}

#[gpui::test]
fn a_conversation_a_reconnect_left_out_is_asked_for_again(cx: &mut TestAppContext) {
    let network = NetworkId(7);
    // One more conversation than a stream carries with members and lines.
    let ids: Vec<_> = (1..=MAX_DETAIL_CONVERSATIONS as u32 + 1)
        .map(ConversationId)
        .collect();
    let last = *ids.last().unwrap();
    let names: Vec<_> = ids.iter().map(|id| format!("#c{}", id.0)).collect();
    let mut host = AppState::with_networks_and_ids(
        vec![NetworkConfig {
            id: network,
            name: "irc.example".into(),
            channels: names.clone(),
            name_rule: Default::default(),
        }],
        ids.iter()
            .zip(&names)
            .map(|(id, name)| (network, name.clone(), *id))
            .collect(),
    );
    for name in &names {
        host.joined_channel(network, name);
        host.set_members(network, name, vec![Member::plain("alice")]);
    }
    let (chat, cx) = show(cx, &get_snapshot(&mut host));
    let select = |cx: &mut VisualTestContext, id| {
        chat.update(cx, |chat, cx| {
            assert!(chat.select_conversation(id));
            cx.notify();
        });
        cx.run_until_parked();
    };
    let available = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| !details_unavailable(&chat.chat, last))
    };

    select(cx, last);
    drop(reconnect(&chat, cx, &mut host));
    assert!(available(cx));
    select(cx, ALPHA);
    drop(reconnect(&chat, cx, &mut host));
    assert!(!available(cx));

    let asked = chat.read_with(cx, |chat, _| chat.requests);
    select(cx, last);
    assert_eq!(chat.read_with(cx, |chat, _| chat.requests), asked + 1);
    drop(reconnect(&chat, cx, &mut host));
    assert!(available(cx));
}

#[gpui::test]
fn the_combined_log_shows_the_other_conversations_and_opens_a_line(cx: &mut TestAppContext) {
    let mut host = host_state();
    for index in 0..100 {
        say(&mut host, &format!("line {index}"));
    }
    let body = get_snapshot(&mut host);
    let (chat, cx) = cx.add_window_view(|_, _| WebSession::from_json(&body));
    cx.run_until_parked();

    // Under the input, as on the desktop.
    assert!(bounds(cx, "pane-input").bottom() <= bounds(cx, "pane-combined").top());
    let sequences = |chat: &gpui::Entity<WebSession>, cx: &mut VisualTestContext, id| {
        chat.read_with(cx, |chat, _| {
            chat.combined_rows
                .iter()
                .filter(|(_, other, _)| *other == id)
                .count()
        })
    };
    assert_eq!(sequences(&chat, cx, ALPHA), 0);
    assert_eq!(sequences(&chat, cx, BETA), 1);

    chat.update(cx, |chat, cx| {
        assert!(chat.select_conversation(BETA));
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(sequences(&chat, cx, BETA), 0);
    assert_eq!(sequences(&chat, cx, ALPHA), 101);
    // It follows its newest line.
    assert!(!chat.read_with(cx, |chat, _| chat.combined.is_behind_latest()));
    let row = bounds(cx, "sub-text-100");
    assert!(row.bottom() <= bounds(cx, "pane-combined").bottom());

    cx.simulate_event(gpui::MouseDownEvent {
        position: row.center(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        ..Default::default()
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: row.center(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        ..Default::default()
    });
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(ALPHA));
    });
    let log = bounds(cx, "pane-log");
    let line = bounds(cx, "message-text-100");
    assert!(line.top() >= log.top() && line.bottom() <= log.bottom());

    // A new line of another conversation arrives at the bottom.
    host.append_conversation_message(
        BETA,
        "bob",
        "later",
        Kind::Message,
        MessageMeta::live(),
        Unread::Leave,
    );
    update(&chat, cx, &get_snapshot(&mut host));
    assert_eq!(sequences(&chat, cx, BETA), 2);
}

/// Each server's name and status, as the drawn tree takes them.
fn server_rows(
    chat: &gpui::Entity<WebSession>,
    cx: &mut VisualTestContext,
) -> Vec<(String, Option<String>)> {
    let tree = chat.read_with(cx, |chat, _| chat.tree.clone().expect("drawn"));
    tree.update(cx, |tree, cx| {
        (0..tree.tree().state.item_count())
            .filter_map(|index| match tree.item(index, cx)? {
                TreeItem::Server { label, status, .. } => {
                    Some((label.into_owned(), status.map(|(text, _)| text.to_owned())))
                }
                _ => None,
            })
            .collect()
    })
}

#[gpui::test]
fn every_server_keeps_its_status_even_without_conversations(cx: &mut TestAppContext) {
    let server = |id, channels: &[&str]| NetworkConfig {
        id: NetworkId(id),
        name: format!("irc{id}.example"),
        channels: channels.iter().map(|name| (*name).to_owned()).collect(),
        name_rule: Default::default(),
    };
    let mut host = AppState::with_networks_and_ids(
        vec![server(7, &["#alpha"]), server(8, &[])],
        vec![(NetworkId(7), "#alpha".into(), ALPHA)],
    );
    host.set_status(NetworkId(7), ConnectionStatus::Online);
    let body = get_snapshot(&mut host);
    let (chat, cx) = cx.add_window_view(|_, _| WebSession::from_json(&body));
    cx.run_until_parked();
    let statuses: Vec<_> = server_rows(&chat, cx)
        .into_iter()
        .map(|(_, status)| status)
        .collect();
    assert_eq!(
        statuses,
        [Some("Connected".into()), Some("Disconnected".into())]
    );
}
