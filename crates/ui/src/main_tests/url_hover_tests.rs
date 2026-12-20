// SPDX-License-Identifier: GPL-3.0-only
use super::{ChatWindow, Worker};
use cayenchat_irc_core::Event;
use cayenchat_model::NetworkId;
use gpui::{Modifiers, TestAppContext, point, px};

#[gpui::test]
fn the_pointer_is_a_hand_over_a_url_in_the_channel_log(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let message = |text: &str| {
        Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
            channel: "#a".into(),
            sender: "bob".into(),
            text: text.into(),
            notice: false,
            server_time: None,
            msgid: None,
            account: None,
            replayed: false,
        })
    };
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                message("https://example.org/x"),
                message("hello there"),
            ],
            Worker::Running,
            cx,
        );
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        cx.notify();
    });
    cx.run_until_parked();
    let over = |row: usize, cx: &mut gpui::VisualTestContext| {
        let selector: &'static str = ["message-text-0", "message-text-1"][row];
        let bounds = cx.debug_bounds(selector).expect("row drawn");
        // Past the "bob: " prefix the nickname shares the text with.
        let at = point(bounds.origin.x + px(60.), bounds.center().y);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        chat.read_with(cx, |chat, cx| chat.channel_log.read(cx).url_hover.is_some())
    };
    assert!(over(0, cx), "on the link");
    assert!(!over(1, cx), "on plain text");
    assert!(over(0, cx), "back on the link");
}

#[gpui::test]
fn the_combined_log_flows_channel_network_and_nickname_into_the_text(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a,#b");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#b".into(),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#b".into(),
                    sender: "bob".into(),
                    text: "hello".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
            ],
            Worker::Running,
            cx,
        );
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        cx.notify();
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("sub-text-0").expect("combined row drawn");
    // No fixed channel name column (162 px by default) before the text:
    // only the time column and its gap precede it.
    assert!(
        bounds.origin.x < px(100.),
        "text starts at {:?}",
        bounds.origin.x
    );
    chat.read_with(cx, |chat, cx| {
        assert_eq!(chat.combined_log.read(cx).rows.len(), 1)
    });
}

#[gpui::test]
fn a_decoded_reference_shows_its_original_and_copies_only_that(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.appearance.decode_char_refs = true;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#a".into(),
                    sender: "bob".into(),
                    text: "&#x1F352;&#127826; hi".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
            ],
            Worker::Running,
            cx,
        );
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        cx.notify();
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("message-text-0").expect("row drawn");
    // Past the "bob: " prefix, on the first drawn character.
    let at = point(bounds.origin.x + px(40.), bounds.center().y);
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("char-ref-original").is_some(),
        "the bubble shows the original text"
    );
    let copy = cx.debug_bounds("char-ref-copy").expect("copy button");
    cx.simulate_mouse_move(copy.center(), None, Modifiers::none());
    cx.simulate_click(copy.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("&#x1F352;&#127826;")
    );
}

#[gpui::test]
fn selecting_decoded_text_copies_the_characters_shown(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.appearance.decode_char_refs = true;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#a".into(),
                    sender: "bob".into(),
                    text: "&#x1F352;&#127826; hi".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
            ],
            Worker::Running,
            cx,
        );
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        let id = chat.state.read(cx).conversations()[0].id;
        let first = &chat.state.read(cx).selected_channel().unwrap().messages[0];
        let (row, end) = (
            (cayenchat_app::LineKind::Message, first.sequence),
            first.text.len(),
        );
        chat.channel_log.update(cx, |log, _| {
            log.selection = Some(crate::LogSelection {
                source: cayenchat_app::Selection::Channel(id),
                anchor: crate::LogPosition { row, byte: 0 },
                cursor: crate::LogPosition { row, byte: end },
            });
        });
        chat.copy_selected_log(cx);
    });
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("🍒🍒 hi")
    );
}

#[gpui::test]
fn copying_an_action_adds_the_prefix_only_when_it_is_selected_whole(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let id = chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#a".into(),
                    sender: "bob".into(),
                    text: "\u{1}ACTION waves\u{1}".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
            ],
            Worker::Running,
            cx,
        );
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        assert_eq!(
            chat.state.read(cx).selected_channel().unwrap().messages[0].text,
            "waves"
        );
        channel
    });
    let copied = |from: usize, to: usize, cx: &mut gpui::VisualTestContext| {
        chat.update(cx, |chat, cx| {
            let row = (
                cayenchat_app::LineKind::Message,
                chat.state.read(cx).selected_channel().unwrap().messages[0].sequence,
            );
            chat.channel_log.update(cx, |log, _| {
                log.selection = Some(crate::LogSelection {
                    source: cayenchat_app::Selection::Channel(id),
                    anchor: crate::LogPosition { row, byte: from },
                    cursor: crate::LogPosition { row, byte: to },
                });
            });
            chat.copy_selected_log(cx);
        });
        cx.read_from_clipboard().and_then(|item| item.text())
    };
    assert_eq!(copied(0, 5, cx).as_deref(), Some("* bob waves"));
    assert_eq!(copied(0, 1, cx).as_deref(), Some("w"));
    assert_eq!(copied(1, 4, cx).as_deref(), Some("ave"));
    assert_eq!(copied(1, 5, cx).as_deref(), Some("aves"));
}

#[gpui::test]
fn copying_several_lines_carries_the_time_and_sender_drawn_on_each(cx: &mut TestAppContext) {
    use std::time::{Duration, UNIX_EPOCH};
    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.appearance.decode_char_refs = true;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let at = |seconds: u64| Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds));
    let message = |text: &str, seconds: u64| {
        Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
            channel: "#a".into(),
            sender: "bob".into(),
            text: text.into(),
            notice: false,
            server_time: at(seconds),
            msgid: None,
            account: None,
            replayed: false,
        })
    };
    let id = chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                message("one &#127826;", 0),
                message("two", 10),
                message("three", 120),
                message("\u{1}ACTION waves\u{1}", 130),
            ],
            Worker::Running,
            cx,
        );
        let id = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(id));
        chat.state
            .as_mut(cx)
            .append_channel_activity(NetworkId(1), "#a", "carol joined".into());
        id
    });
    let times: Vec<String> = chat.update(cx, |chat, cx| {
        let channel = chat.state.read(cx).selected_channel().unwrap();
        assert_eq!(channel.messages.len(), 5);
        channel
            .messages
            .iter()
            .map(|m| m.time.to_string())
            .collect()
    });
    let copied = |from: (usize, usize),
                  to: (usize, usize),
                  reiwa: bool,
                  cx: &mut gpui::VisualTestContext| {
        chat.update(cx, |chat, cx| {
            chat.appearance.reiwa_mode = reiwa;
            let sequences: Vec<_> = chat
                .state
                .read(cx)
                .selected_channel()
                .unwrap()
                .messages
                .iter()
                .map(|m| (cayenchat_app::LineKind::Message, m.sequence))
                .collect();
            chat.channel_log.update(cx, |log, _| {
                log.selection = Some(crate::LogSelection {
                    source: cayenchat_app::Selection::Channel(id),
                    anchor: crate::LogPosition {
                        row: sequences[from.0],
                        byte: from.1,
                    },
                    cursor: crate::LogPosition {
                        row: sequences[to.0],
                        byte: to.1,
                    },
                });
            });
            chat.copy_selected_log(cx);
        });
        cx.read_from_clipboard().and_then(|item| item.text())
    };
    let t = &times;
    assert_eq!(
        copied((0, 0), (4, 12), false, cx),
        Some(format!(
            "{0} bob: one 🍒\n{1} bob: two\n{2} bob: three\n{3} * bob waves\n{4} carol joined",
            t[0], t[1], t[2], t[3], t[4]
        ))
    );
    // Reiwa mode: a continuation in the same minute has neither, another
    // minute only the time; the header line and the others as drawn.
    assert_eq!(
        copied((0, 0), (4, 12), true, cx),
        Some(format!(
            "{0} bob: one 🍒\ntwo\n{1} three\n{2} * bob waves\n{3} carol joined",
            t[0], t[2], t[3], t[4]
        ))
    );
    // Partial first and last lines keep their time and sender.
    assert_eq!(
        copied((0, 1), (3, 2), false, cx),
        Some(format!(
            "{0} bob: ne 🍒\n{1} bob: two\n{2} bob: three\n{3} * bob wa",
            t[0], t[1], t[2], t[3]
        ))
    );
    // One line is still only the selected part of the body.
    assert_eq!(copied((2, 1), (2, 4), true, cx).as_deref(), Some("hre"));
}

fn open_with_url(
    cx: &mut TestAppContext,
) -> (gpui::Entity<ChatWindow>, &mut gpui::VisualTestContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#a".into(),
                    sender: "bob".into(),
                    text: "https://example.org/x".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
            ],
            Worker::Running,
            cx,
        );
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        cx.notify();
    });
    cx.run_until_parked();
    (chat, cx)
}

fn right_click(cx: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Right,
        position: at,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_right_click_on_a_url_offers_to_copy_it(cx: &mut TestAppContext) {
    let (chat, cx) = open_with_url(cx);
    let bounds = cx.debug_bounds("message-text-0").expect("row drawn");
    // On the nickname prefix: no URL.
    right_click(cx, point(bounds.origin.x + px(2.), bounds.center().y));
    chat.read_with(cx, |chat, _| {
        let menu = chat.log_menu.as_ref().unwrap();
        assert_eq!(menu.sender.as_deref(), Some("bob"));
        assert!(menu.url.is_none());
    });
    // On the link.
    right_click(cx, point(bounds.origin.x + px(60.), bounds.center().y));
    chat.update_in(cx, |chat, window, cx| {
        assert_eq!(
            chat.log_menu.as_ref().unwrap().url.as_deref(),
            Some("https://example.org/x")
        );
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("old".into()));
        chat.log_menu_choice(crate::LogMenuChoice::CopyUrl, window, cx);
        assert!(chat.log_menu.is_none());
    });
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("https://example.org/x")
    );
}

#[gpui::test]
fn a_menu_request_cannot_move_to_another_log(cx: &mut TestAppContext) {
    use crate::log_view::ChannelLogEvent;
    let (chat, cx) = open_with_url(cx);
    let log = chat.read_with(cx, |chat, _| chat.channel_log.clone());
    log.update(cx, |_, cx| {
        cx.emit(ChannelLogEvent::Menu {
            source: cayenchat_app::Selection::Server(NetworkId(1)),
            position: point(px(10.), px(10.)),
            sender: None,
            url: None,
            translate: None,
        });
    });
    chat.read_with(cx, |chat, _| assert!(chat.log_menu.is_none()));
    chat.update(cx, |chat, cx| {
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectServer(NetworkId(1)));
        chat.state
            .as_mut(cx)
            .append_server_message(NetworkId(1), "server line".into());
        chat.sync_log_lists(cx);
        cx.notify();
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("server-text-0").expect("server row drawn");
    right_click(cx, bounds.center());
    chat.read_with(cx, |chat, _| {
        let menu = chat.log_menu.as_ref().unwrap();
        assert_eq!(menu.source, cayenchat_app::Selection::Server(NetworkId(1)));
        assert!(menu.sender.is_none() && menu.url.is_none() && menu.translate.is_none());
    });
}

#[gpui::test]
fn no_url_bubble_shows_while_the_log_menu_is_open(cx: &mut TestAppContext) {
    let (chat, cx) = open_with_url(cx);
    let bounds = cx.debug_bounds("message-text-0").expect("row drawn");
    let at = point(bounds.origin.x + px(60.), bounds.center().y);
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert!(cx.debug_bounds("url-tooltip").is_some(), "shown on hover");
    // The menu opens at the pointer: the shown bubble goes.
    right_click(cx, at);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert!(cx.debug_bounds("url-tooltip").is_none(), "closed by menu");
    // Closed, the hover works again.
    chat.update(cx, |chat, cx| {
        chat.dismiss_menus(cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert!(cx.debug_bounds("url-tooltip").is_some(), "back to normal");
}

/// A shown text tooltip must not keep its builder (and what the builder
/// captured) alive once the window is gone: the tooltip's visibility check
/// holds the shared tooltip state, so nothing in it may hold that state back.
mod tooltip_lifetime {
    use gpui::{
        Context, InteractiveText, IntoElement, Modifiers, Render, StyledText, TestAppContext,
        VisualTestContext, Window, div, point, prelude::*, px,
    };
    use std::{rc::Rc, time::Duration};

    struct Bubble;
    impl Render for Bubble {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child("bubble")
        }
    }

    struct Owner {
        marker: Rc<()>,
        hoverable: bool,
    }
    impl Render for Owner {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let marker = self.marker.clone();
            let text = InteractiveText::new("text", StyledText::new("https://example.test"));
            let text = if self.hoverable {
                text.hoverable_tooltip(
                    |_| Some(0..20),
                    move |_, _, cx| {
                        let _ = &marker;
                        cx.new(|_| Bubble).into()
                    },
                )
            } else {
                text.tooltip(move |_, _, cx| {
                    let _ = &marker;
                    Some(cx.new(|_| Bubble).into())
                })
            };
            div().size_full().child(text)
        }
    }

    /// `hover`: move the pointer on the text (0: not at all, 1: shown, 2:
    /// still waiting for the delay) before closing the window.
    fn released(hoverable: bool, hover: u8) -> usize {
        let marker = Rc::new(());
        {
            let mut app = TestAppContext::single();
            let window = app.add_window(|_, _| Owner {
                marker: marker.clone(),
                hoverable,
            });
            let mut visual = VisualTestContext::from_window(window.into(), &app);
            let cx = &mut visual;
            cx.run_until_parked();
            if hover > 0 {
                cx.simulate_mouse_move(point(px(10.), px(10.)), None, Modifiers::none());
            }
            if hover == 1 {
                cx.executor().advance_clock(Duration::from_secs(2));
            }
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, _| window.remove_window())
                .unwrap();
            cx.run_until_parked();
            drop(visual);
            app.quit();
        }
        Rc::strong_count(&marker)
    }

    #[test]
    fn a_shown_hoverable_tooltip_is_released_with_its_window() {
        assert_eq!(released(true, 1), 1);
    }

    #[test]
    fn a_shown_plain_tooltip_is_released_with_its_window() {
        assert_eq!(released(false, 1), 1);
    }

    #[test]
    fn a_waiting_tooltip_is_released_with_its_window() {
        assert_eq!(released(true, 2), 1);
        assert_eq!(released(false, 2), 1);
    }
}
