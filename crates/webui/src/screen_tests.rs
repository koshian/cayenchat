// SPDX-License-Identifier: GPL-3.0-only
//! The screen, drawn in GPUI's test window from what the HTTP service of the
//! host answers for its own `AppState`.

use super::*;
use cayenchat_app::Selection;
use cayenchat_webui_server::{Server, capture, event_channel, snapshot_channel};
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext};
use std::io::{Read as _, Write as _};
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
    for (id, member, text) in [(ALPHA, "alice", "alpha log"), (BETA, "bob", "beta log")] {
        state.joined_channel_with_id(network, id);
        state.set_members_for(network, id, vec![Member::plain(member)]);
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

#[gpui::test]
fn the_snapshot_fills_four_panes_and_selection_stays_in_the_browser(cx: &mut TestAppContext) {
    let mut host = host_state();
    let host_selection = host.selection();
    let body = get_snapshot(&mut host);
    let (chat, cx) = cx.add_window_view(|_, _| BrowserChat::from_json(&body));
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
        assert_eq!(chat.network_name(NetworkId(7)), "Example");
        assert_eq!(chat.status_text(NetworkId(7)), "Connected");
        assert!(chat.rendered_lines[&ALPHA][0].ends_with("<alice> alpha log"));
    });

    let beta = bounds(cx, "conversation-2");
    cx.simulate_click(beta.center(), Modifiers::none());
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.selected_conversation, Some(BETA));
        assert_eq!(chat.log.item_count(), 1);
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
fn small_windows_keep_all_four_panes(cx: &mut TestAppContext) {
    let body = get_snapshot(&mut host_state());
    let (_, cx) = cx.add_window_view(|_, _| BrowserChat::from_json(&body));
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
    let (chat, cx) = cx.add_window_view(|_, _| BrowserChat::from_json(&body));
    for (id, heading) in [(1, "Members: 0"), (17, "Members")] {
        chat.update(cx, |chat, cx| {
            assert!(chat.select_conversation(ConversationId(id)));
            cx.notify();
        });
        cx.run_until_parked();
        chat.read_with(cx, |chat, _| assert_eq!(chat.members_heading(), heading));
    }
}

#[gpui::test]
fn an_unreadable_snapshot_still_draws_the_panes(cx: &mut TestAppContext) {
    let (chat, cx) = cx.add_window_view(|_, _| BrowserChat::from_json(""));
    cx.run_until_parked();
    bounds(cx, "pane-log");
    bounds(cx, "pane-tree");
    chat.read_with(cx, |chat, _| assert!(chat.load_error));
}
