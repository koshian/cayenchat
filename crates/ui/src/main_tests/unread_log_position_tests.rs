// SPDX-License-Identifier: GPL-3.0-only
use super::{ChatWindow, Worker};
use cayenchat_app::{Command, Kind, Selection};
use cayenchat_irc_core::Event;
use cayenchat_model::{NetworkId, Provenance};
use cayenchat_storage::UnreadLogPosition;
use gpui::{Entity, ListOffset, TestAppContext, VisualTestContext, px};

/// Two channels; `#b` has a log scrolled to its top and `#a` is selected.
fn open_chat(
    position: UnreadLogPosition,
    cx: &mut TestAppContext,
) -> (Entity<ChatWindow>, &mut VisualTestContext) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        crate::theme::apply(
            cayenchat_storage::ThemeMode::Light,
            &cayenchat_storage::Appearance::default(),
            cx,
        );
    });
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.unread_log_position = position;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        let mut events = vec![Event::Connection(
            cayenchat_irc_core::ConnectionEvent::Registered {
                nickname: "me".into(),
            },
        )];
        for channel in ["#a", "#b"] {
            events.push(Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                channel: channel.into(),
            }));
        }
        chat.handle_events(NetworkId(1), events, Worker::Running, cx);
        let (a, b) = (
            chat.state.read(cx).conversations()[0].id,
            chat.state.read(cx).conversations()[1].id,
        );
        chat.state.as_mut(cx).dispatch(Command::SelectChannel(b));
        for n in 0..30 {
            append(&mut chat.state.as_mut(cx), "#b", &format!("line {n}"));
        }
        chat.sync_log_lists(cx);
        chat.channel_log.read(cx).lists[&Selection::Channel(b)]
            .state
            .scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
        chat.state.as_mut(cx).dispatch(Command::SelectChannel(a));
        cx.notify();
    });
    cx.run_until_parked();
    (chat, cx)
}

fn append(state: &mut cayenchat_app::AppState, channel: &str, text: &str) {
    state.append_channel_message(
        NetworkId(1),
        channel,
        "bob",
        text,
        Kind::Message,
        Provenance::Live,
    );
}

#[gpui::test]
fn the_selected_log_tracks_state_without_a_window_notification(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(UnreadLogPosition::Latest, cx);
    let (state, log, selected) = chat.read_with(cx, |chat, cx| {
        (
            chat.state.clone(),
            chat.channel_log.clone(),
            chat.state.read(cx).selection(),
        )
    });
    let counts = |cx: &VisualTestContext| {
        log.read_with(cx, |log, _| {
            (log.renders, log.lists[&selected].state.item_count())
        })
    };
    let (renders, rows) = counts(cx);
    cx.update(|_, cx| append(&mut state.as_mut(cx), "#b", "other"));
    cx.run_until_parked();
    assert_eq!(counts(cx), (renders, rows));
    cx.update(|_, cx| append(&mut state.as_mut(cx), "#a", "visible"));
    cx.run_until_parked();
    assert_eq!(counts(cx), (renders + 1, rows + 1));
}

/// Selects `#b` and returns whether its log follows the bottom afterwards.
fn select_b_follows_bottom(
    chat: &Entity<ChatWindow>,
    unread: bool,
    cx: &mut VisualTestContext,
) -> bool {
    chat.update_in(cx, |chat, window, cx| {
        let b = chat.state.read(cx).conversations()[1].id;
        if unread {
            append(&mut chat.state.as_mut(cx), "#b", "new");
        }
        assert_eq!(chat.state.read(cx).is_unread(b), unread);
        chat.dispatch(Command::SelectChannel(b), window, cx);
        let list = &chat.channel_log.read(cx).lists[&Selection::Channel(b)];
        if unread && chat.unread_log_position == UnreadLogPosition::Latest {
            // The jump must include the new row before the next paint.
            let selected = chat.state.read(cx).selected_channel().unwrap();
            assert_eq!(list.state.item_count(), selected.messages.len());
        }
        list.state.logical_scroll_top().item_ix >= list.state.item_count()
    })
}

#[gpui::test]
fn a_correction_wraps_in_place_while_reading(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(UnreadLogPosition::Previous, cx);
    assert!(!select_b_follows_bottom(&chat, false, cx));
    cx.run_until_parked();
    let before = cx.debug_bounds("message-text-0").unwrap();
    let key = chat.update(cx, |chat, cx| {
        let channel = chat.state.read(cx).selected_channel().unwrap();
        let id = channel.id;
        let sequence = channel.messages[0].sequence;
        assert!(chat.state.as_mut(cx).confirm_message(
            id,
            sequence,
            Some("a corrected sentence ".repeat(18)),
            Kind::Message,
            cayenchat_app::MessageMeta::live(),
        ));
        chat.sync_log_lists(cx);
        chat.redraw_channel_log(cx);
        (id, sequence)
    });
    cx.run_until_parked();
    let after = cx.debug_bounds("message-text-0").unwrap();
    assert!(after.size.height > before.size.height);
    assert_eq!(after.top(), before.top());
    chat.read_with(cx, |chat, cx| {
        let list = &chat.channel_log.read(cx).lists[&Selection::Channel(key.0)];
        assert_eq!(
            list.key_at(list.state.logical_scroll_top().item_ix),
            Some(key.1)
        );
    });
}

#[gpui::test]
fn latest_scrolls_an_unread_channel_to_its_end(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(UnreadLogPosition::Latest, cx);
    assert!(select_b_follows_bottom(&chat, true, cx));
}

#[gpui::test]
fn latest_keeps_the_position_of_a_read_channel(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(UnreadLogPosition::Latest, cx);
    assert!(!select_b_follows_bottom(&chat, false, cx));
}

#[gpui::test]
fn previous_keeps_the_position_of_an_unread_channel(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(UnreadLogPosition::Previous, cx);
    assert!(!select_b_follows_bottom(&chat, true, cx));
}
