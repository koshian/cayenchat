// SPDX-License-Identifier: GPL-3.0-only
use super::{ChatWindow, LogPosition, LogSelection, Selection, Worker};
use crate::draft_input::PaneInput;
use crate::localization::Key;
use cayenchat_model::NetworkId;
use cayenchat_runtime::events::MessageContext as _;
use cayenchat_storage::Settings;
use gpui::{EntityInputHandler as _, InputHandler as _};
use gpui::{Focusable, TestAppContext};

#[gpui::test]
fn the_title_shows_the_member_count_of_a_channel(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        // Before any connection the title names no server or channel.
        assert!(
            chat.window_title(cx).starts_with("Not connected — ")
                || chat.window_title(cx).starts_with("未接続 — "),
            "{}",
            chat.window_title(cx)
        );
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        // Without a roster there is no count to show.
        assert!(
            chat.window_title(cx).starts_with("#a @ "),
            "{}",
            chat.window_title(cx)
        );
        let members = crate::support::members(&["@op", "alice", "bob"]);
        chat.state
            .as_mut(cx)
            .set_members(NetworkId(1), "#a", members);
        assert!(
            chat.window_title(cx).starts_with("#a (3) @ "),
            "{}",
            chat.window_title(cx)
        );
        chat.state
            .as_mut(cx)
            .set_topic(NetworkId(1), "#a", "Welcome");
        assert!(
            chat.window_title(cx).starts_with("#a (3) @ ")
                && chat.window_title(cx).contains(": Welcome"),
            "{}",
            chat.window_title(cx)
        );
    });
}

#[gpui::test]
fn rosters_around_a_case_mapping_change_update_both_conversations(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{CaseMapping, Event};

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#foo[1],#foo{1}");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let names = |channel: &str, user: &str| {
        Event::Roster(cayenchat_irc_core::RosterEvent::Names {
            channel: channel.into(),
            users: vec![cayenchat_model::Member::plain(user)],
        })
    };
    let rosters = |state: &cayenchat_app::AppState| {
        state
            .conversations()
            .iter()
            .map(|c| (c.name.clone(), crate::support::labels(&c.members)))
            .collect::<Vec<_>>()
    };
    // Servers announce ASCII before the batch under test, so the two
    // names are different conversations at its start.
    let setup = || {
        vec![
            Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                nickname: "me".into(),
            }),
            Event::Connection(cayenchat_irc_core::ConnectionEvent::NameRule(
                CaseMapping::Ascii.rule(),
            )),
            Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                channel: "#foo[1]".into(),
            }),
            Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                channel: "#foo{1}".into(),
            }),
        ]
    };
    let events = || {
        vec![
            names("#foo[1]", "before"),
            Event::Connection(cayenchat_irc_core::ConnectionEvent::NameRule(
                CaseMapping::Rfc1459.rule(),
            )),
            names("#foo{1}", "after"),
        ]
    };
    // The first roster is for the exact square spelling before folding, and
    // the second is for the curly channel after the server changes folding.
    // Applying the events one batch at a time is the reference.
    let (separate, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    separate.update(cx, |chat, cx| {
        chat.handle_events(NetworkId(1), setup(), Worker::Running, cx);
        for event in events() {
            chat.handle_events(NetworkId(1), vec![event], Worker::Running, cx);
        }
    });
    let expected = separate.read_with(cx, |chat, cx| rosters(chat.state.read(cx)));
    chat.update(cx, |chat, cx| {
        chat.handle_events(NetworkId(1), setup(), Worker::Running, cx);
        chat.handle_events(NetworkId(1), events(), Worker::Running, cx);
        assert_eq!(rosters(chat.state.read(cx)), expected);
    });
    assert!(
        expected.iter().any(|(_, m)| m == &["before"]),
        "{expected:?}"
    );
    assert!(
        expected.iter().any(|(_, m)| m == &["after"]),
        "{expected:?}"
    );
}

#[gpui::test]
fn clicking_members_selects_them_and_the_menu_keeps_a_chosen_group(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;
    use gpui::{Modifiers, MouseButton, point, px};

    crate::support::install_test_globals(cx);
    // A menu bar above the panes would move the rows clicked below.
    let mut settings = crate::settings_with_channels("#a");
    settings.menu_bar_auto_hide = true;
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
            ],
            Worker::Running,
            cx,
        );
        chat.handle_event(
            NetworkId(1),
            Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                channel: "#a".into(),
                users: crate::support::members(&["@op", "alice", "bob", "carol"]),
            }),
            cx,
        );
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        cx.notify();
    });
    cx.run_until_parked();
    // The member list is the top of the 240 px column at the right edge;
    // its rows are 22 px tall (a 20 px line and 1 px padding each side).
    let viewport = cx.update(|window, _| window.viewport_size());
    let x = f32::from(viewport.width) - 240. + 30.;
    let toolbar = f32::from(crate::toolbar::HEIGHT);
    let row = |index: usize| point(px(x), px(toolbar + 22. * index as f32 + 11.));
    let none = Modifiers::none();
    let chosen = |chat: &gpui::Entity<ChatWindow>, cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            let channel = chat.state.read(cx).selected_channel().unwrap();
            chat.member_list.read(cx).selection.nicknames(
                cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
                channel.id,
                &channel.members,
            )
        })
    };
    let click = |cx: &mut gpui::VisualTestContext, at, modifiers| {
        cx.simulate_mouse_move(at, None, modifiers);
        cx.simulate_mouse_down(at, MouseButton::Left, modifiers);
        cx.simulate_mouse_up(at, MouseButton::Left, modifiers);
        cx.run_until_parked();
    };

    let whois = |cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            crate::toolbar::displayed_state(chat.toolbar.as_ref().unwrap(), cx).can_whois
        })
    };
    assert!(!whois(cx));
    click(cx, row(1), none);
    assert_eq!(chosen(&chat, cx), ["alice"]);
    assert!(whois(cx));
    click(cx, row(1), crate::shortcuts::secondary_modifiers());
    assert!(!whois(cx));
    click(cx, row(1), none);
    assert!(whois(cx));
    click(cx, row(3), crate::shortcuts::secondary_modifiers());
    assert_eq!(chosen(&chat, cx), ["alice", "carol"]);
    assert!(!whois(cx));
    // The range starts at the member clicked last (carol).
    click(cx, row(0), Modifiers::shift());
    assert_eq!(chosen(&chat, cx), ["op", "alice", "bob", "carol"]);
    click(cx, row(2), none);
    assert_eq!(chosen(&chat, cx), ["bob"]);
    click(cx, row(0), Modifiers::shift());
    assert_eq!(chosen(&chat, cx), ["op", "alice", "bob"]);

    // A menu on a chosen member keeps the group; on another member it
    // acts on that member alone.
    click(cx, row(1), none);
    click(cx, row(3), crate::shortcuts::secondary_modifiers());
    let right_click = |cx: &mut gpui::VisualTestContext, at| {
        cx.simulate_mouse_move(at, None, none);
        cx.simulate_mouse_down(at, MouseButton::Right, none);
        cx.run_until_parked();
    };
    right_click(cx, row(3));
    assert_eq!(chosen(&chat, cx), ["alice", "carol"]);
    let open_menu = |chat: &gpui::Entity<ChatWindow>, cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| chat.member_list.read(cx).menu.clone())
    };
    assert!(open_menu(&chat, cx).is_some());
    // On one of several chosen members the menu acts on all of them.
    let group = |chat: &gpui::Entity<ChatWindow>, cx: &mut gpui::VisualTestContext| {
        open_menu(chat, cx).map(|menu| menu.group)
    };
    assert_eq!(
        group(&chat, cx),
        Some(vec!["alice".to_owned(), "carol".to_owned()])
    );
    right_click(cx, row(2));
    assert_eq!(chosen(&chat, cx), ["bob"]);
    assert_eq!(
        open_menu(&chat, cx).map(|menu| menu.nickname),
        Some("bob".to_owned())
    );
    // On a member who was not chosen it is the menu for that one member.
    assert_eq!(group(&chat, cx), Some(Vec::new()));
    // A single chosen member is not a group either.
    click(cx, row(1), none);
    right_click(cx, row(1));
    assert_eq!(group(&chat, cx), Some(Vec::new()));

    // Choosing a mode closes the menu; without a connection it says so
    // and sends nothing. An open menu blocks the rows under it, so close
    // it first.
    chat.update(cx, |chat, cx| {
        chat.dismiss_menus(cx);
    });
    click(cx, row(1), none);
    click(cx, row(3), crate::shortcuts::secondary_modifiers());
    right_click(cx, row(3));
    assert_eq!(group(&chat, cx).map(|group| group.len()), Some(2));
    chat.update(cx, |chat, cx| {
        chat.member_modes(cayenchat_irc_core::MemberMode::Op, cx);
        assert!(chat.member_list.read(cx).menu.is_none());
        assert!(
            chat.notices
                .all()
                .iter()
                .any(|n| n.detail.contains(&chat.i18n.text(Key::NotConnected)))
        );
    });
}

#[gpui::test]
fn the_logs_redraw_for_their_lines_and_not_for_the_member_menu(cx: &mut TestAppContext) {
    use cayenchat_app::Kind;
    use cayenchat_irc_core::Event;
    use cayenchat_model::Provenance;
    use gpui::{Modifiers, point, px};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.menu_bar_auto_hide = true;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let say = |state: &mut cayenchat_app::AppState, channel: &str, text: &str| {
        state.append_channel_message(
            NetworkId(1),
            channel,
            "bob",
            text,
            Kind::Message,
            Provenance::Live,
        );
    };
    chat.update(cx, |chat, cx| {
        let joined = |channel: &str| {
            Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                channel: channel.into(),
            })
        };
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                joined("#a"),
                joined("#b"),
            ],
            Worker::Running,
            cx,
        );
        let members = crate::support::members(&["@op", "alice", "bob"]);
        chat.state
            .as_mut(cx)
            .set_members(NetworkId(1), "#a", members);
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        say(&mut chat.state.as_mut(cx), "#a", "here");
        say(&mut chat.state.as_mut(cx), "#b", "there");
        cx.notify();
    });
    cx.run_until_parked();
    let renders = |cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            (
                chat.channel_log.read(cx).renders,
                chat.combined_log.read(cx).renders,
            )
        })
    };
    let before = renders(cx);
    assert!(before.0 > 0 && before.1 > 0);

    // Selecting a member, opening the menu, moving over the rows, the menu
    // and its submenu, and closing it: none of this is shown in a log. The
    // state is changed directly, as the click handlers do, because GPUI
    // itself redraws the whole window for a click on a clickable element.
    let viewport = cx.update(|window, _| window.viewport_size());
    let x = f32::from(viewport.width) - 240. + 30.;
    let toolbar = f32::from(crate::toolbar::HEIGHT);
    let row = |index: usize| point(px(x), px(toolbar + 22. * index as f32 + 11.));
    let hover = |cx: &mut gpui::VisualTestContext, at| {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
    };
    hover(cx, row(0));
    hover(cx, row(1));
    chat.update(cx, |chat, cx| {
        chat.click_member(1, crate::member_selection::Click::Only, cx);
        cx.notify();
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        let menu = crate::member_list::MemberMenu {
            position: row(1),
            network: NetworkId(1),
            conversation: chat.state.read(cx).channel_id(NetworkId(1), "#a").unwrap(),
            nickname: "alice".into(),
            channel: "#a".into(),
            private: false,
            group: Vec::new(),
            ctcp_open: false,
        };
        chat.member_list
            .update(cx, |list, _| list.menu = Some(menu));
        cx.notify();
    });
    cx.run_until_parked();
    for step in 1..30 {
        hover(cx, row(1) + point(px(-20.), px(8. * step as f32)));
    }
    chat.update(cx, |chat, cx| chat.set_member_ctcp_open(true, cx));
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        assert!(chat.dismiss_menus(cx));
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(renders(cx), before);

    // A member list update changes nothing a log shows.
    let pane_renders = chat.read_with(cx, crate::ChatWindow::pane_renders);
    chat.update(cx, |chat, cx| {
        chat.state.as_mut(cx).set_members(
            NetworkId(1),
            "#a",
            crate::support::members(&["@op", "alice", "bob", "carol"]),
        );
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(renders(cx), before);
    assert_eq!(
        chat.read_with(cx, crate::ChatWindow::pane_renders),
        pane_renders + 1,
        "a roster change redraws only the member list"
    );

    let pane_renders = chat.read_with(cx, crate::ChatWindow::pane_renders);
    chat.update(cx, |chat, cx| {
        chat.handle_event(
            NetworkId(1),
            Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                channel: "#b".into(),
                users: crate::support::members(&["elsewhere"]),
            }),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        chat.read_with(cx, crate::ChatWindow::pane_renders),
        pane_renders,
        "another channel's roster does not redraw the selected member list"
    );

    // Avatars are disabled in these settings, so the avatar state is not an
    // input to the member list.
    let pane_renders = chat.read_with(cx, crate::ChatWindow::pane_renders);
    chat.update(cx, |chat, cx| {
        let event =
            cayenchat_irc_core::Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar {
                nickname: "bob".into(),
                url: Some("https://example.com/b.png".into()),
            });
        chat.handle_event(NetworkId(1), event, cx);
    });
    cx.run_until_parked();
    let after_avatar = renders(cx);
    assert_eq!(after_avatar, before, "hidden avatars change no log input");
    assert_eq!(
        chat.read_with(cx, crate::ChatWindow::pane_renders),
        pane_renders,
        "an avatar hidden by settings redraws no pane"
    );
    let before = after_avatar;

    // A line in the selected channel redraws its log alone, one elsewhere
    // the combined log alone.
    chat.update(cx, |chat, cx| {
        say(&mut chat.state.as_mut(cx), "#a", "more");
        cx.notify();
    });
    cx.run_until_parked();
    let after_line = renders(cx);
    assert!(after_line.0 > before.0);
    assert_eq!(after_line.1, before.1);
    chat.update(cx, |chat, cx| {
        say(&mut chat.state.as_mut(cx), "#b", "more");
        cx.notify();
    });
    cx.run_until_parked();
    let after_other = renders(cx);
    assert!(after_other.1 > after_line.1);
    assert_eq!(after_other.0, after_line.0);

    // History put above the lines shown redraws their log.
    chat.update(cx, |chat, cx| {
        chat.state.as_mut(cx).history_requested(NetworkId(1), "#a");
        let older = cayenchat_app::timeline::TimelineLine {
            sender: "bob".into(),
            text: "older".into(),
            notice: false,
            action: false,
            attention: false,
            meta: Default::default(),
        };
        let added = chat
            .state
            .as_mut(cx)
            .insert_channel_history(NetworkId(1), "#a", vec![older]);
        assert_eq!(added, 1);
        cx.notify();
    });
    cx.run_until_parked();
    let after_history = renders(cx);
    assert!(after_history.0 > after_other.0);
    assert_eq!(after_history.1, after_other.1);

    // A change to a window option has no corresponding state event.
    chat.update(cx, |chat, cx| {
        chat.auto_phrase = !chat.auto_phrase;
        cx.notify();
    });
    cx.run_until_parked();
    let after_option = renders(cx);
    assert_eq!(after_option, (after_history.0 + 1, after_history.1));
    chat.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(renders(cx), after_option);
}

#[gpui::test]
fn avatar_metadata_only_redraws_a_member_list_that_shows_that_member(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.servers[0].user_avatars = true;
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
                Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                    channel: "#a".into(),
                    users: crate::support::members(&["me", "alice"]),
                }),
                Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                    channel: "#b".into(),
                    users: crate::support::members(&["me", "bob"]),
                }),
            ],
            Worker::Running,
            cx,
        );
        let channel = chat
            .state
            .read(cx)
            .conversations()
            .iter()
            .find(|conversation| conversation.name == "#b")
            .unwrap()
            .id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
    });
    cx.run_until_parked();
    let before = chat.read_with(cx, crate::ChatWindow::pane_renders);
    let logs_before = chat.read_with(cx, |chat, cx| {
        (
            chat.channel_log.read(cx).renders,
            chat.combined_log.read(cx).renders,
        )
    });
    let renders = chat.read_with(cx, |chat, cx| chat.member_list.read(cx).renders);
    chat.update(cx, |chat, cx| {
        chat.handle_event(
            NetworkId(1),
            Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar {
                nickname: "alice".into(),
                url: Some("https://example.com/alice.png".into()),
            }),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        chat.read_with(cx, |chat, cx| (
            chat.channel_log.read(cx).renders,
            chat.combined_log.read(cx).renders,
        )),
        logs_before,
        "an avatar unused by the selected log redraws neither log"
    );
    assert_eq!(
        chat.read_with(cx, crate::ChatWindow::pane_renders),
        before,
        "the unrelated member list is not notified"
    );
    assert_eq!(
        chat.read_with(cx, |chat, cx| chat.member_list.read(cx).renders),
        renders
    );

    let before = chat.read_with(cx, crate::ChatWindow::pane_renders);
    let logs_before = chat.read_with(cx, |chat, cx| {
        (
            chat.channel_log.read(cx).renders,
            chat.combined_log.read(cx).renders,
        )
    });
    let renders = chat.read_with(cx, |chat, cx| chat.member_list.read(cx).renders);
    chat.update(cx, |chat, cx| {
        chat.handle_event(
            NetworkId(1),
            Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar {
                nickname: "bob".into(),
                url: Some("https://example.com/bob.png".into()),
            }),
            cx,
        );
    });
    cx.run_until_parked();
    assert!(
        chat.read_with(cx, crate::ChatWindow::pane_renders) > before,
        "an avatar for a selected roster member redraws the member list"
    );
    assert_eq!(
        chat.read_with(cx, |chat, cx| (
            chat.channel_log.read(cx).renders,
            chat.combined_log.read(cx).renders,
        )),
        logs_before,
        "the unused logs stay cached"
    );
    // A load completing can also repaint the row.
    assert!(chat.read_with(cx, |chat, cx| chat.member_list.read(cx).renders) > renders);
}

#[gpui::test]
fn a_private_peer_rename_redraws_the_selected_member_list(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "charlie".into(),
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
        let conversation = chat
            .state
            .read(cx)
            .conversations()
            .iter()
            .find(|conversation| conversation.is_private())
            .unwrap()
            .id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(conversation));
        cx.notify();
    });
    cx.run_until_parked();
    let before = chat.read_with(cx, crate::ChatWindow::pane_renders);
    chat.update(cx, |chat, cx| {
        chat.handle_event(
            NetworkId(1),
            Event::Roster(cayenchat_irc_core::RosterEvent::UserNickChanged {
                from: "charlie".into(),
                to: "ChArLiE".into(),
            }),
            cx,
        );
    });
    cx.run_until_parked();
    assert!(
        chat.read_with(cx, crate::ChatWindow::pane_renders) > before,
        "the selected member list redraws when its private peer's display name changes"
    );
    assert_eq!(
        chat.read_with(cx, |chat, cx| {
            chat.state.read(cx).selected_channel().unwrap().name.clone()
        }),
        "ChArLiE"
    );
}

#[gpui::test]
fn disconnecting_a_private_peer_refreshes_the_avatar_icon_and_status_row(cx: &mut TestAppContext) {
    disconnect_private_peer("", cx);
}

#[gpui::test]
fn disconnecting_also_draws_the_other_channels_disconnect_line(cx: &mut TestAppContext) {
    disconnect_private_peer("#a", cx);
}

fn disconnect_private_peer(channels: &str, cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels(channels);
    settings.servers[0].user_avatars = true;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "charlie".into(),
                    text: "hello".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
                Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar {
                    nickname: "charlie".into(),
                    url: Some("https://example.com/charlie.png".into()),
                }),
            ],
            Worker::Running,
            cx,
        );
        let id = chat
            .state
            .read(cx)
            .conversations()
            .iter()
            .find(|c| c.is_private())
            .unwrap()
            .id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(id));
        cx.notify();
    });
    cx.run_until_parked();
    let (channel_before, combined_before, members_before, tree_before) =
        chat.read_with(cx, |chat, cx| {
            let tree = chat.panes.as_ref().unwrap().channel_tree.read(cx);
            assert_eq!(
                tree.data.server_status(NetworkId(1)),
                Some(&cayenchat_app::ConnectionStatus::Online)
            );
            let log = chat.channel_log.read(cx);
            let selected = chat.state.read(cx).selection();
            assert_eq!(log.lists[&selected].state.item_count(), 1);
            (
                log.renders,
                chat.combined_log.read(cx).renders,
                chat.member_list.read(cx).renders,
                tree.renders,
            )
        });
    chat.update(cx, |chat, cx| {
        chat.handle_event(
            NetworkId(1),
            Event::Connection(cayenchat_irc_core::ConnectionEvent::Disconnected(
                "closed".into(),
            )),
            cx,
        );
    });
    cx.run_until_parked();
    // A DM alone has no other log to update. With #a, the disconnect
    // appends one activity line there even if the host does not redraw.
    let other = usize::from(!channels.is_empty());
    chat.read_with(cx, |chat, cx| {
        let tree = chat.panes.as_ref().unwrap().channel_tree.read(cx);
        assert_eq!(tree.renders, tree_before + 1);
        assert!(matches!(
            tree.data.server_status(NetworkId(1)),
            Some(cayenchat_app::ConnectionStatus::Disconnected(_))
        ));
        assert_eq!(chat.member_list.read(cx).renders, members_before + 1);
        let log = chat.channel_log.read(cx);
        let selected = chat.state.read(cx).selection();
        assert_eq!(log.renders, channel_before + 1);
        // Status, original DM, and the network's disconnect activity.
        let messages = &chat.state.read(cx).selected_channel().unwrap().messages;
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].text, "hello");
        assert!(messages[1].activity);
        assert_eq!(log.lists[&selected].state.item_count(), 3);
        let combined = chat.combined_log.read(cx);
        assert_eq!(combined.renders, combined_before + other);
        assert_eq!(combined.rows.len(), other);
        if let Some(id) = chat.state.read(cx).channel_id(NetworkId(1), "#a") {
            assert_eq!(combined.rows, [super::CombinedRow::Line(id, 0)]);
        }
    });
}

use gpui::{Context, IntoElement, Window, div, prelude::*, px};

/// Two rows one above the other, each noting whether it is hovered.
struct TwoRows {
    hovered: std::rc::Rc<std::cell::Cell<[bool; 2]>>,
    exclusive: bool,
}

impl gpui::Render for TwoRows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let row = |index: usize| {
            let hovered = self.hovered.clone();
            let row = div()
                .id(("row", index))
                .h(px(22.))
                .on_hover(move |on, _, _| {
                    let mut now = hovered.get();
                    now[index] = *on;
                    hovered.set(now);
                });
            if self.exclusive {
                super::exclusive_row(row)
            } else {
                row
            }
        };
        div().size_full().child(row(0)).child(row(1))
    }
}

#[gpui::test]
fn only_one_row_is_hovered_on_the_line_between_two(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point};

    // GPUI 0.3 no longer counts the lower edge as inside, so the line between
    // the rows belongs to the lower one even without `exclusive_row`.
    for (exclusive, expected) in [(false, [false, true]), (true, [false, true])] {
        let hovered = std::rc::Rc::new(std::cell::Cell::new([false; 2]));
        let (_view, cx) = cx.add_window_view(|_, _| TwoRows {
            hovered: hovered.clone(),
            exclusive,
        });
        cx.run_until_parked();
        // Rows are 22 px tall: the line at 22 belongs to both.
        cx.simulate_mouse_move(point(px(10.), px(22.)), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(hovered.get(), expected, "exclusive: {exclusive}");
        // Inside a row, only that row.
        cx.simulate_mouse_move(point(px(10.), px(11.)), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(hovered.get(), [true, false], "exclusive: {exclusive}");
    }
}

#[gpui::test]
fn member_rows_do_not_overlap(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    for avatars in [false, true] {
        cx.update(|cx| {
            crate::secrets::install_memory(cx);
            cx.set_global(crate::theme::Theme::new(
                cayenchat_storage::ThemeMode::Light,
                gpui::WindowAppearance::Light,
                &cayenchat_storage::Appearance::default(),
            ));
        });
        let mut settings = crate::settings_with_channels("#a");
        settings.menu_bar_auto_hide = true;
        for server in &mut settings.servers {
            server.user_avatars = avatars;
        }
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
                    Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                        channel: "#a".into(),
                        // The middle one is too long for the list and
                        // has places where a line could break.
                        users: crate::support::members(&[
                            "@op",
                            "a-very-long-nickname-that-does-not-fit|in[the]narrow-list",
                            "bob",
                        ]),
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
        let rows: Vec<_> = ["member-row-0", "member-row-1", "member-row-2"]
            .into_iter()
            .map(|selector| cx.debug_bounds(selector).expect("row drawn"))
            .collect();
        for pair in rows.windows(2) {
            assert!(
                pair[0].bottom() <= pair[1].top(),
                "avatars {avatars}: {:?} overlaps {:?}",
                pair[0],
                pair[1]
            );
        }
    }
}

#[gpui::test]
fn focused_lists_take_the_standard_movement_keys(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.menu_bar_auto_hide = true;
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
            events.push(Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                channel: channel.into(),
                users: crate::support::members(&["@op", "alice", "bob"]),
            }));
        }
        chat.handle_events(NetworkId(1), events, Worker::Running, cx);
        let first = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(first));
        cx.notify();
    });
    cx.run_until_parked();
    let selected = |cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            chat.state
                .read(cx)
                .selected_channel()
                .map(|c| c.name.clone())
        })
    };
    // The draft keeps J/K as text and Up/Down as history.
    cx.simulate_keystrokes("j");
    assert_eq!(selected(cx).as_deref(), Some("#a"));

    chat.update_in(cx, |chat, window, cx| window.focus(&chat.tree_focus, cx));
    cx.simulate_keystrokes("down");
    assert_eq!(selected(cx).as_deref(), Some("#b"));
    assert!(
        chat.update_in(cx, |chat, window, _| chat.tree_focus.is_focused(window)),
        "moving keeps focus on the tree"
    );
    cx.simulate_keystrokes("up");
    assert_eq!(selected(cx).as_deref(), Some("#a"));
    cx.simulate_keystrokes("end");
    assert_eq!(selected(cx).as_deref(), Some("#b"));
    cx.simulate_keystrokes("home");
    // The first row is the server.
    assert_eq!(
        chat.read_with(cx, |chat, cx| chat.state.read(cx).selection()),
        Selection::Server(NetworkId(1))
    );
    cx.simulate_keystrokes("right");
    assert_eq!(selected(cx).as_deref(), Some("#a"));
    cx.simulate_keystrokes("left");
    assert_eq!(
        chat.read_with(cx, |chat, cx| chat.state.read(cx).selection()),
        Selection::Server(NetworkId(1))
    );
    cx.simulate_keystrokes("down enter");
    assert!(
        chat.update_in(cx, |chat, window, cx| chat
            .draft_for(chat.state.read(cx).selection(), cx)
            .focus_handle(cx)
            .is_focused(window)),
        "Enter activates the channel and returns to the draft"
    );

    chat.update_in(cx, |chat, window, cx| window.focus(&chat.members_focus, cx));
    cx.simulate_keystrokes("down down");
    let chosen = |cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            let channel = chat.state.read(cx).selected_channel().unwrap();
            chat.member_list.read(cx).selection.nicknames(
                cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
                channel.id,
                &channel.members,
            )
        })
    };
    // Moving from nothing starts at the first row.
    assert_eq!(chosen(cx), ["alice"]);
    cx.simulate_keystrokes("end");
    assert_eq!(chosen(cx), ["bob"]);
    cx.simulate_keystrokes("up");
    assert_eq!(chosen(cx), ["alice"]);
    // Focus moving to another pane ends the choice (#294).
    // Focus events are only sent to an active window, and from a frame
    // drawn with the list focused.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    chat.update_in(cx, |chat, window, cx| window.focus(&chat.log_focus, cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(chosen(cx).is_empty());
}

#[gpui::test]
fn typing_in_the_log_goes_to_the_draft(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update_in(cx, |chat, window, cx| window.focus(&chat.log_focus, cx));
    cx.simulate_keystrokes("h i");
    let (text, focused) = chat.update_in(cx, |chat, window, cx| {
        let input = chat.draft_for(chat.state.read(cx).selection(), cx);
        (
            input.read(cx).text().to_owned(),
            input.focus_handle(cx).is_focused(window),
        )
    });
    assert_eq!(text, "hi");
    assert!(focused);
}

#[gpui::test]
fn composing_in_the_log_goes_to_the_draft(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update_in(cx, |chat, window, cx| {
        window.focus(&chat.log_focus, cx);
        let mut pane =
            PaneInput::new(&chat.draft_input, &chat.log_focus, Default::default(), cx).unwrap();
        pane.replace_and_mark_text_in_range(None, "にほ", None, window, cx);
        pane.replace_text_in_range(None, "日本", window, cx);
    });
    let (text, focused) = chat.update_in(cx, |chat, window, cx| {
        let input = chat.draft_for(chat.state.read(cx).selection(), cx);
        (
            input.read(cx).text().to_owned(),
            input.focus_handle(cx).is_focused(window),
        )
    });
    assert_eq!(text, "日本");
    assert!(focused);
}

#[gpui::test]
fn delayed_pane_input_stays_with_its_draft_without_taking_focus(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a,#b");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update_in(cx, |chat, window, cx| {
        window.focus(&chat.log_focus, cx);
        let original = chat.draft_for(chat.state.read(cx).selection(), cx);
        let mut pane =
            PaneInput::new(&chat.draft_input, &chat.log_focus, Default::default(), cx).unwrap();

        // The same log pane now shows another conversation.
        let channel = chat
            .state
            .read(cx)
            .conversations()
            .iter()
            .find(|c| Selection::Channel(c.id) != chat.state.read(cx).selection())
            .unwrap()
            .id;
        chat.dispatch_keeping_focus(cayenchat_app::Command::SelectChannel(channel), window, cx);
        // The previous handler can commit before the next paint.
        let selection = chat.state.read(cx).selection();
        let current = chat.draft_for(selection, cx);
        assert_ne!(original, current);
        pane.replace_text_in_range(None, "元", window, cx);
        assert_eq!(original.read(cx).text(), "元");
        assert_eq!(current.read(cx).text(), "");
        assert!(chat.log_focus.is_focused(window));

        let mut pane =
            PaneInput::new(&chat.draft_input, &chat.log_focus, Default::default(), cx).unwrap();
        window.focus(&chat.tree_focus, cx);
        pane.replace_text_in_range(None, "次", window, cx);
        assert_eq!(current.read(cx).text(), "次");
        assert!(chat.tree_focus.is_focused(window));
    });
}

#[gpui::test]
fn a_delayed_input_target_cannot_edit_a_replaced_draft(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a,#b");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let (target, old, new) = chat.update_in(cx, |chat, window, cx| {
        window.focus(&chat.log_focus, cx);
        let drafts = &chat.draft_input;
        let selection = chat.state.read(cx).selection();
        let old = chat.draft_for(selection, cx);
        let mut pane = PaneInput::new(drafts, &chat.log_focus, Default::default(), cx).unwrap();
        let target = pane.input_target(window, cx).unwrap();
        drafts.update(cx, |draft, cx| {
            draft.forget(selection);
            draft.ensure_inputs([selection], "", cx);
        });
        (target, old, chat.draft_for(selection, cx))
    });
    target.apply(gpui::InputEdit::Commit("遅延".into()));
    old.read_with(cx, |input, _| assert_eq!(input.text(), ""));
    new.read_with(cx, |input, _| assert_eq!(input.text(), ""));
}

#[gpui::test]
fn pane_input_ignores_a_forgotten_draft_and_its_replacement(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update_in(cx, |chat, window, cx| {
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        let selection = Selection::Channel(channel);
        let drafts = &chat.draft_input;
        // Keep the old editor alive as a cached frame might.
        let old = chat.draft_for(selection, cx);
        let mut pane = PaneInput::new(drafts, &chat.log_focus, Default::default(), cx).unwrap();
        drafts.update(cx, |draft, cx| {
            draft.forget(selection);
            draft.ensure_inputs([selection], "", cx);
        });
        assert!(pane.selected_text_range(false, window, cx).is_none());
        pane.replace_text_in_range(None, "遅延", window, cx);
        assert_eq!(old.read(cx).text(), "");
        assert_eq!(chat.draft_for(selection, cx).read(cx).text(), "");
    });
}

#[gpui::test]
fn the_log_input_handler_mirrors_a_non_empty_draft(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update_in(cx, |chat, window, cx| {
        let input = chat.draft_for(chat.state.read(cx).selection(), cx);
        input.update(cx, |input, cx| input.set_text("abc", cx));
        window.focus(&chat.log_focus, cx);
        // The cursor and composition are the draft's, not an empty log's.
        let mut pane =
            PaneInput::new(&chat.draft_input, &chat.log_focus, Default::default(), cx).unwrap();
        let selection = pane.selected_text_range(false, window, cx).unwrap();
        assert_eq!(selection.range, 3..3);
        assert_eq!(pane.marked_text_range(window, cx), None);
        assert!(chat.log_focus.is_focused(window));
        pane.replace_and_mark_text_in_range(None, "にほ", None, window, cx);
        assert_eq!(pane.marked_text_range(window, cx), Some(3..5));
        let mut actual = None;
        assert_eq!(
            pane.text_for_range(0..5, &mut actual, window, cx)
                .as_deref(),
            Some("abcにほ")
        );
        pane.unmark_text(window, cx);
        assert_eq!(pane.marked_text_range(window, cx), None);
        // An explicit UTF-16 range replaces inside the draft.
        pane.replace_text_in_range(Some(0..1), "X", window, cx);
        let text = input.read(cx).text().to_owned();
        assert_eq!(text, "Xbcにほ");
    });
}

#[gpui::test]
fn the_list_panes_forward_typing_and_candidate_position(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    for pane in ["members", "tree"] {
        chat.update_in(cx, |chat, window, cx| {
            let input = chat.draft_for(chat.state.read(cx).selection(), cx);
            input.update(cx, |input, cx| input.set_text("", cx));
            match pane {
                "members" => window.focus(&chat.members_focus, cx),
                _ => window.focus(&chat.tree_focus, cx),
            }
        });
        cx.simulate_keystrokes("h i");
        let (text, focused) = chat.update_in(cx, |chat, window, cx| {
            let input = chat.draft_for(chat.state.read(cx).selection(), cx);
            (
                input.read(cx).text().to_owned(),
                input.focus_handle(cx).is_focused(window),
            )
        });
        assert_eq!(text, "hi", "typing in the {pane} pane");
        assert!(focused, "focus moves to the draft from the {pane} pane");
    }
    // The candidate window follows the draft, not the pane that forwards.
    chat.update_in(cx, |chat, window, cx| {
        let input = chat.draft_for(chat.state.read(cx).selection(), cx);
        let own = input.read(cx).last_bounds().expect("the draft was painted");
        let stray = gpui::Bounds::new(gpui::point(px(900.), px(5.)), gpui::size(px(10.), px(10.)));
        let mut pane = PaneInput::new(&chat.draft_input, &chat.tree_focus, stray, cx).unwrap();
        let forwarded = pane.bounds_for_range(0..0, window, cx).unwrap();
        let direct = input
            .update(cx, |input, cx| {
                input.bounds_for_range(0..0, own, window, cx)
            })
            .unwrap();
        assert_eq!(forwarded, direct);
    });
}

#[gpui::test]
fn changing_only_the_member_font_refreshes_cached_rows(cx: &mut TestAppContext) {
    let (chat, cx) = crate::support::window(&crate::settings_with_channels("#a"), cx);
    let renders = |chat: &ChatWindow, cx: &gpui::App| chat.member_list.read(cx).renders;
    let before = chat.read_with(cx, renders);
    chat.update(cx, |chat, cx| {
        let mut appearance = chat.appearance.clone();
        appearance.fonts.member_list_font = "monospace".into();
        chat.apply_appearance(appearance, chat.theme_mode, cx);
    });
    cx.run_until_parked();
    assert!(chat.read_with(cx, renders) > before);
}

#[gpui::test]
fn member_keys_scroll_only_when_the_row_leaves_the_view(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.menu_bar_auto_hide = true;
    // The test measures 22 px rows: a 13 px text (the list standard is smaller).
    settings.appearance.fonts.member_list_font_size = 13;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        let users = (0..200)
            .map(|n| cayenchat_model::Member::plain(format!("user{n:03}")))
            .collect();
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                    channel: "#a".into(),
                    users,
                }),
            ],
            Worker::Running,
            cx,
        );
        let first = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(first));
        cx.notify();
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| window.focus(&chat.members_focus, cx));
    let top = |cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            let handle = chat.member_list.read(cx).scroll.0.borrow();
            (-f32::from(handle.base_handle.offset().y) / 22.).round() as usize
        })
    };
    let chosen = |cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            let channel = chat.state.read(cx).selected_channel().unwrap();
            chat.member_list.read(cx).selection.anchor_index(
                cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
                channel.id,
                &channel.members,
            )
        })
    };

    // Rows still in view do not scroll the list.
    cx.simulate_keystrokes("down down down down");
    cx.run_until_parked();
    assert_eq!(chosen(cx), Some(3));
    assert_eq!(top(cx), 0, "a visible row does not move to the top");

    // Paging past the view keeps the chosen row in view, at the bottom.
    cx.simulate_keystrokes("pagedown pagedown pagedown pagedown");
    cx.run_until_parked();
    let (row, first) = (chosen(cx).unwrap(), top(cx));
    assert!(row > 3 && first > 0 && first <= row, "{first} {row}");
    let visible = chat.read_with(cx, |chat, cx| {
        let handle = chat.member_list.read(cx).scroll.0.borrow();
        (f32::from(handle.base_handle.bounds().size.height) / 22.) as usize
    });
    assert!(row < first + visible + 1, "{first} {row} {visible}");

    // Moving up inside the view leaves the scroll position alone.
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(top(cx), first);

    // After the wheel moves the view away from the chosen row, a key
    // brings the new row in at the nearest edge, not the far one.
    let wheel_to = |cx: &mut gpui::VisualTestContext, row: usize| {
        chat.update(cx, |chat, cx| {
            let handle = chat.member_list.read(cx).scroll.0.borrow();
            let mut offset = handle.base_handle.offset();
            offset.y = px(-(row as f32) * 22.);
            handle.base_handle.set_offset(offset);
        });
        cx.run_until_parked();
    };
    let row = chosen(cx).unwrap();
    wheel_to(cx, row + 50);
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(chosen(cx), Some(row - 1));
    assert_eq!(top(cx), row - 1, "a row above the view lands at the top");

    cx.simulate_keystrokes("end");
    wheel_to(cx, 0);
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    let (row, first) = (chosen(cx).unwrap(), top(cx));
    assert_eq!(row, 198);
    assert!(
        first > 100 && row < first + visible + 1,
        "a row below the view lands at the bottom: {first} {row}"
    );
}

fn joined_with_alice() -> Vec<cayenchat_irc_core::Event> {
    use cayenchat_irc_core::{ChannelEvent, ConnectionEvent, Event, RosterEvent};

    vec![
        Event::Connection(ConnectionEvent::Registered {
            nickname: "me".into(),
        }),
        Event::Channel(ChannelEvent::Joined {
            channel: "#a".into(),
        }),
        Event::Roster(RosterEvent::Names {
            channel: "#a".into(),
            users: crate::support::members(&["alice"]),
        }),
    ]
}

#[gpui::test]
fn reconnect_does_not_choose_a_new_user_of_the_same_nickname(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{ConnectionEvent, Event};
    let (chat, cx) = crate::support::window(&crate::settings_with_channels("#a"), cx);
    let network = NetworkId(1);
    let id = chat.update_in(cx, |chat, window, cx| {
        chat.handle_events(network, joined_with_alice(), Worker::Running, cx);
        let id = chat.state.read(cx).channel_id(network, "#a").unwrap();
        chat.dispatch(cayenchat_app::Command::SelectChannel(id), window, cx);
        window.focus(&chat.members_focus, cx);
        chat.click_member(0, crate::member_selection::Click::Only, cx);
        id
    });
    cx.run_until_parked();
    let chosen = |chat: &ChatWindow, cx: &gpui::App| chat.member_list.read(cx).selection.count(id);
    assert_eq!(chat.read_with(cx, chosen), 1);
    chat.update(cx, |chat, cx| {
        let lost = Event::Connection(ConnectionEvent::Disconnected("connection lost".into()));
        chat.handle_events(network, vec![lost], Worker::Running, cx);
        assert_eq!(chosen(chat, cx), 0);
        assert!(
            chat.state
                .read(cx)
                .conversation(id)
                .unwrap()
                .members
                .is_empty()
        );
    });
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        chat.handle_events(network, joined_with_alice(), Worker::Running, cx);
        assert_eq!(
            chat.state.read(cx).conversation(id).unwrap().members[0].nickname,
            "alice"
        );
    });
    cx.run_until_parked();
    assert_eq!(chat.read_with(cx, chosen), 0);
}

#[gpui::test]
fn a_message_batch_reuses_the_roster(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{Event, MessageEvent};
    let (chat, cx) = crate::support::window(&crate::settings_with_channels("#a"), cx);
    let network = NetworkId(1);
    chat.update_in(cx, |chat, window, cx| {
        chat.handle_events(network, joined_with_alice(), Worker::Running, cx);
        let id = chat.state.read(cx).channel_id(network, "#a").unwrap();
        chat.dispatch(cayenchat_app::Command::SelectChannel(id), window, cx);
    });
    cx.run_until_parked();
    let counts = |chat: &ChatWindow, cx: &gpui::App| {
        let list = chat.member_list.read(cx);
        (list.checks, list.renders, chat.window_renders)
    };
    let before = chat.read_with(cx, counts);
    chat.update(cx, |chat, cx| {
        let messages = (0..256)
            .map(|i| {
                Event::Message(MessageEvent::ChannelMessage {
                    channel: "#a".into(),
                    sender: "alice".into(),
                    text: i.to_string(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                })
            })
            .collect();
        chat.handle_events(network, messages, Worker::Running, cx);
    });
    cx.run_until_parked();
    let after = chat.read_with(cx, counts);
    assert_eq!(after.0, before.0 + 1);
    assert_eq!(after.2, before.2 + 1);
    assert_eq!(after.1, before.1);

    // Reading the event stream must not wake any view.
    chat.update(cx, |chat, cx| {
        chat.state.update(cx, |state, _| {
            let id = cayenchat_webui_server::subscribe(state, None).unwrap();
            cayenchat_webui_server::poll(state, id, |_| "test".into()).unwrap();
            assert!(
                cayenchat_webui_server::poll(state, id, |_| "test".into())
                    .unwrap()
                    .is_empty()
            );
            state.unsubscribe(id);
        });
    });
    cx.run_until_parked();
    assert_eq!(chat.read_with(cx, counts), after);

    chat.update(cx, |chat, cx| {
        let rosters = (0..32)
            .map(|i| {
                Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                    channel: "#a".into(),
                    users: vec![cayenchat_model::Member::plain(format!("user{i}"))],
                })
            })
            .collect();
        chat.handle_events(network, rosters, Worker::Running, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        chat.read_with(cx, counts),
        (after.0 + 1, after.1 + 1, after.2 + 1)
    );
}

#[gpui::test]
fn a_member_who_leaves_stays_unchosen_when_the_nickname_is_taken_again(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;
    use gpui::{Modifiers, MouseButton, point, px};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.menu_bar_auto_hide = true;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let names = |users: &[&str]| {
        Event::Roster(cayenchat_irc_core::RosterEvent::Names {
            channel: "#a".into(),
            users: crate::support::members(users),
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
                names(&["@op", "alice", "bob"]),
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
    let chosen = |chat: &gpui::Entity<ChatWindow>, cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            let channel = chat.state.read(cx).selected_channel().unwrap();
            chat.member_list.read(cx).selection.nicknames(
                cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
                channel.id,
                &channel.members,
            )
        })
    };
    let width = f32::from(cx.update(|window, _| window.viewport_size()).width);
    // Rows are 22 px tall; the second row is alice.
    let toolbar = f32::from(crate::toolbar::HEIGHT);
    let alice = point(px(width - 240. + 30.), px(toolbar + 22. + 11.));
    let none = Modifiers::none();
    cx.simulate_mouse_move(alice, None, none);
    cx.simulate_mouse_down(alice, MouseButton::Left, none);
    cx.simulate_mouse_up(alice, MouseButton::Left, none);
    cx.run_until_parked();
    assert_eq!(chosen(&chat, cx), ["alice"]);

    // She quits, and someone else uses the nickname: not chosen.
    for users in [&["@op", "bob"][..], &["@op", "alice", "bob"][..]] {
        chat.update(cx, |chat, cx| {
            chat.handle_events(NetworkId(1), vec![names(users)], Worker::Running, cx)
        });
        cx.run_until_parked();
    }
    assert!(chosen(&chat, cx).is_empty());

    // The same when both rosters arrive in one batch: only the last is
    // applied, but the one before still ends her choice.
    cx.simulate_mouse_move(alice, None, none);
    cx.simulate_mouse_down(alice, MouseButton::Left, none);
    cx.simulate_mouse_up(alice, MouseButton::Left, none);
    cx.run_until_parked();
    assert_eq!(chosen(&chat, cx), ["alice"]);
    chat.update(cx, |chat, cx| {
        let batch = vec![
            names(&["@op", "bob"]),
            names(&["@op", "alice", "bob", "carol"]),
        ];
        chat.handle_events(NetworkId(1), batch, Worker::Running, cx)
    });
    cx.run_until_parked();
    assert!(chosen(&chat, cx).is_empty());
    chat.read_with(cx, |chat, cx| {
        let members = &chat.state.read(cx).selected_channel().unwrap().members;
        assert_eq!(
            crate::support::labels(members),
            ["@op", "alice", "bob", "carol"]
        );
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![names(&["@op", "alice", "bob"])],
            Worker::Running,
            cx,
        )
    });
    cx.run_until_parked();

    // Live JOIN/PART arrive as deltas rather than replacement rosters.
    chat.update(cx, |chat, cx| {
        use cayenchat_irc_core::{ChannelActivityKind, RosterEvent};
        use cayenchat_model::MemberChange;
        chat.click_member(1, crate::member_selection::Click::Only, cx);
        let activity = |kind, change| {
            Event::Roster(RosterEvent::ChannelActivity {
                channel: "#a".into(),
                actor: "alice".into(),
                kind,
                server_time: None,
                replayed: false,
                members: vec![change],
            })
        };
        let left = activity(
            ChannelActivityKind::Left { reason: None },
            MemberChange::Left {
                nickname: "alice".into(),
            },
        );
        let joined = activity(
            ChannelActivityKind::Joined { mask: None },
            MemberChange::Joined {
                nickname: "alice".into(),
            },
        );
        chat.handle_events(NetworkId(1), vec![left, joined], Worker::Running, cx);
        assert_eq!(
            chat.state.read(cx).selected_channel().unwrap().members[1].nickname,
            "alice"
        );
    });
    cx.run_until_parked();
    assert!(chosen(&chat, cx).is_empty());

    // The same while a group menu is open: it keeps the nicknames it was
    // opened with, but what it acts on is who is still chosen when an item
    // is clicked.
    let toolbar = f32::from(crate::toolbar::HEIGHT);
    let bob = point(px(width - 240. + 30.), px(toolbar + 22. * 2. + 11.));
    cx.simulate_mouse_move(alice, None, none);
    cx.simulate_mouse_down(alice, MouseButton::Left, none);
    cx.simulate_mouse_up(alice, MouseButton::Left, none);
    let secondary = crate::shortcuts::secondary_modifiers();
    cx.simulate_mouse_move(bob, None, secondary);
    cx.simulate_mouse_down(bob, MouseButton::Left, secondary);
    cx.simulate_mouse_up(bob, MouseButton::Left, secondary);
    cx.simulate_mouse_move(bob, None, none);
    cx.simulate_mouse_down(bob, MouseButton::Right, none);
    cx.run_until_parked();
    let (menu_group, now) = chat.read_with(cx, |chat, cx| {
        let menu = chat.member_list.read(cx).menu.as_ref();
        let menu = menu.expect("group menu open");
        (menu.group.clone(), chat.menu_group_now(menu, cx))
    });
    assert_eq!(menu_group, ["alice", "bob"]);
    assert_eq!(now, ["alice", "bob"]);
    for users in [&["@op", "bob"][..], &["@op", "alice", "bob"][..]] {
        chat.update(cx, |chat, cx| {
            chat.handle_events(NetworkId(1), vec![names(users)], Worker::Running, cx)
        });
        cx.run_until_parked();
    }
    let (menu_group, now) = chat.read_with(cx, |chat, cx| {
        let menu = chat.member_list.read(cx).menu.as_ref();
        let menu = menu.expect("the menu stays open");
        (menu.group.clone(), chat.menu_group_now(menu, cx))
    });
    assert_eq!(menu_group, ["alice", "bob"], "opened with both");
    assert_eq!(now, ["bob"], "the newcomer named alice is not acted on");
}

/// A click lands on the rows as drawn: after the conversation or the roster
/// changed and before the next draw, it must not pair a row's old name with
/// what is there now.
#[gpui::test]
fn a_click_on_a_stale_member_row_does_nothing(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;
    use gpui::{Modifiers, MouseButton, point, px};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.menu_bar_auto_hide = true;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        let joined = |channel: &str| {
            Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                channel: channel.into(),
            })
        };
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                joined("#a"),
                joined("#b"),
            ],
            Worker::Running,
            cx,
        );
        let members = crate::support::members(&["me", "alice"]);
        chat.state
            .as_mut(cx)
            .set_members(NetworkId(1), "#a", members);
        let members = crate::support::members(&["me", "bob"]);
        chat.state
            .as_mut(cx)
            .set_members(NetworkId(1), "#b", members);
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        cx.notify();
    });
    cx.run_until_parked();
    let width = f32::from(cx.update(|window, _| window.viewport_size()).width);
    // Our own row comes first, so the second row is the other member.
    let toolbar = f32::from(crate::toolbar::HEIGHT);
    let second = point(px(width - 240. + 30.), px(toolbar + 22. + 11.));
    let none = Modifiers::none();
    let unchanged = |cx: &mut gpui::VisualTestContext| {
        chat.read_with(cx, |chat, cx| {
            let list = chat.member_list.read(cx);
            let channel = chat.state.read(cx).selected_channel().unwrap().id;
            assert!(list.menu.is_none());
            assert_eq!(list.selection.count(channel), 0);
        })
    };
    let changes: [fn(&mut cayenchat_app::AppState); 2] = [
        // Another conversation is selected.
        |state| {
            let channel = state.conversations()[1].id;
            state.dispatch(cayenchat_app::Command::SelectChannel(channel));
        },
        // The same conversation, with another member on the clicked row.
        |state| {
            let name = state.selected_channel().unwrap().name.clone();
            let members = crate::support::members(&["me", "aaron", "alice"]);
            state.set_members(NetworkId(1), &name, members);
        },
    ];
    // The position does hit a member's row while the frame is current.
    cx.simulate_mouse_move(second, None, none);
    cx.simulate_mouse_down(second, MouseButton::Left, none);
    cx.simulate_mouse_up(second, MouseButton::Left, none);
    cx.run_until_parked();
    assert_eq!(
        chat.read_with(cx, |chat, cx| chat.whois_target(cx))
            .as_deref(),
        Some("alice")
    );
    chat.update(cx, |chat, cx| chat.clear_member_selection(cx));
    for change in changes {
        for button in [MouseButton::Right, MouseButton::Left] {
            // Draw the rows of the state before the change.
            let before = chat.update(cx, |chat, cx| {
                cx.notify();
                let conversation = chat.state.read(cx).selected_channel().unwrap();
                (conversation.id, conversation.members.clone())
            });
            cx.simulate_mouse_move(second, None, none);
            cx.run_until_parked();
            // Keep the old frame on screen until the click. Dropping an
            // as_mut borrow now wakes the list and replaces its listeners.
            chat.update(cx, |chat, cx| {
                chat.state.update(cx, |state, _| change(state))
            });
            cx.simulate_mouse_down(second, button, none);
            cx.simulate_mouse_up(second, button, none);
            cx.run_until_parked();
            unchanged(cx);
            chat.update(cx, |chat, cx| {
                let name = chat
                    .state
                    .read(cx)
                    .conversation(before.0)
                    .unwrap()
                    .name
                    .clone();
                chat.state
                    .as_mut(cx)
                    .set_members(NetworkId(1), &name, before.1);
                chat.state
                    .as_mut(cx)
                    .dispatch(cayenchat_app::Command::SelectChannel(before.0));
            });
        }
    }
}

#[gpui::test]
fn the_color_picker_and_palette_edit_the_color_fields(cx: &mut TestAppContext) {
    use crate::color_picker::{ColorChanged, format_hex};

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let owner =
        cx.add_window(|window, cx| ChatWindow::with_settings(settings.clone(), None, window, cx));
    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = super::SettingsWindow::new(owner, settings.clone(), window, cx);
        form.tab = super::SettingsTab::Appearance;
        form
    });
    let field = form.read_with(cx, |form, _| form.settings.channel_log_background.clone());
    let text = |cx: &mut gpui::VisualTestContext| field.read_with(cx, |f, _| f.text().to_owned());
    let before = text(cx);

    // Opening the picker for a field starts from that field's color;
    // opening it again closes it.
    form.update(cx, |form, cx| form.toggle_color_picker(&field, cx));
    cx.run_until_parked();
    let picker = form
        .read_with(cx, |form, _| {
            form.color_picker.as_ref().map(|open| open.picker.clone())
        })
        .expect("open");
    assert_eq!(
        format_hex(picker.read_with(cx, |p, _| p.color())),
        before.to_uppercase()
    );

    // Picking writes the color into the field.
    picker.update(cx, |_, cx| cx.emit(ColorChanged(0xAA0000)));
    cx.run_until_parked();
    assert_eq!(text(cx), "#AA0000");
    // Typing in the field moves the picker.
    field.update(cx, |field, cx| field.set_text("#112233", cx));
    cx.run_until_parked();
    assert_eq!(picker.read_with(cx, |p, _| p.color()), 0x112233);

    // The palette keeps colors, applies one, and forgets one.
    let palette = |form: &gpui::Entity<super::SettingsWindow>, cx: &mut gpui::VisualTestContext| {
        form.read_with(cx, |form, _| {
            form.settings.values.appearance.saved_colors.clone()
        })
    };
    form.update(cx, |form, cx| {
        let _ = form.settings.values.appearance.save_color("#112233");
        let _ = form.settings.values.appearance.save_color("#FFEE00");
        form.apply_palette_color("#FFEE00", cx);
    });
    cx.run_until_parked();
    assert_eq!(palette(&form, cx), ["#112233", "#FFEE00"]);
    assert_eq!(text(cx), "#FFEE00");
    assert_eq!(picker.read_with(cx, |p, _| p.color()), 0xFFEE00);
    form.update(cx, |form, _| {
        form.settings
            .values
            .appearance
            .remove_saved_color("#112233")
    });
    assert_eq!(palette(&form, cx), ["#FFEE00"]);

    // The field is what gets saved, palette included.
    let saved = form
        .update(cx, |form, cx| form.settings.snapshot(cx))
        .unwrap();
    assert_eq!(saved.appearance.channel_log_background, "#FFEE00");
    assert_eq!(saved.appearance.saved_colors, ["#FFEE00"]);

    // The same swatch closes it; another field's swatch moves it.
    let other = form.read_with(cx, |form, _| {
        form.settings.dark_channel_log_background.clone()
    });
    form.update(cx, |form, cx| form.toggle_color_picker(&other, cx));
    assert!(
        form.read_with(cx, |form, _| form.color_picker.as_ref().unwrap().field
            == other)
    );
    form.update(cx, |form, cx| form.toggle_color_picker(&other, cx));
    assert!(form.read_with(cx, |form, _| form.color_picker.is_none()));

    // Leaving the tab closes an open picker; coming back finds it closed.
    form.update(cx, |form, cx| form.toggle_color_picker(&field, cx));
    assert!(form.read_with(cx, |form, _| form.color_picker.is_some()));
    form.update(cx, |form, cx| {
        form.show_tab(super::SettingsTab::Connection, cx)
    });
    assert!(form.read_with(cx, |form, _| form.color_picker.is_none()));
    // The picker opened here has no field of its own (the row has one),
    // and still follows what is typed in the row.
    form.update(cx, |form, cx| form.toggle_color_picker(&field, cx));
    let picker = form
        .read_with(cx, |form, _| {
            form.color_picker.as_ref().map(|open| open.picker.clone())
        })
        .expect("open");
    assert!(!picker.read_with(cx, |picker, _| picker.shows_hex_field()));
    field.update(cx, |field, cx| field.set_text("#123456", cx));
    cx.run_until_parked();
    assert_eq!(picker.read_with(cx, |picker, _| picker.color()), 0x123456);
}

#[gpui::test]
fn login_startup_is_set_without_a_server_and_follows_the_system(cx: &mut TestAppContext) {
    use crate::autostart::{AutostartStatus, fake};

    crate::support::install_test_globals(cx);
    *fake::STATE.lock().unwrap() = Ok(AutostartStatus::Disabled);
    *fake::FAIL_CHANGES.lock().unwrap() = false;
    // No server is registered, so the server form is not drawn at all.
    let settings = Settings::default();
    assert!(settings.selected_profile().is_none());
    let owner = cx.add_window(|window, cx| {
        ChatWindow::with_settings(crate::settings_with_channels("#a"), None, window, cx)
    });
    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = super::SettingsWindow::new(owner, settings.clone(), window, cx);
        form.tab = super::SettingsTab::Application;
        form
    });
    cx.run_until_parked();
    let shown = |form: &gpui::Entity<super::SettingsWindow>, cx: &mut gpui::VisualTestContext| {
        form.read_with(cx, |form, _| form.autostart.clone())
    };
    assert_eq!(shown(&form, cx), Some(Ok(AutostartStatus::Disabled)));

    // A click changes the system and the checkbox follows it. The
    // checkbox ignores clicks until the change has finished.
    form.update(cx, |form, cx| {
        form.toggle_autostart(cx);
        assert!(form.autostart_busy);
        form.toggle_autostart(cx);
    });
    cx.run_until_parked();
    assert_eq!(shown(&form, cx), Some(Ok(AutostartStatus::Enabled)));
    assert!(!form.read_with(cx, |form, _| form.autostart_busy));

    // A refused change leaves the real state on screen, with the error.
    *fake::FAIL_CHANGES.lock().unwrap() = true;
    form.update(cx, |form, cx| form.toggle_autostart(cx));
    cx.run_until_parked();
    assert_eq!(shown(&form, cx), Some(Ok(AutostartStatus::Enabled)));
    assert!(form.read_with(cx, |form, _| form.feedback.is_some()));
    *fake::FAIL_CHANGES.lock().unwrap() = false;

    // A change made in the system is seen when a tab is shown again.
    *fake::STATE.lock().unwrap() = Ok(AutostartStatus::DisabledByUser);
    form.update(cx, |form, cx| {
        form.show_tab(super::SettingsTab::Appearance, cx)
    });
    cx.run_until_parked();
    assert_eq!(shown(&form, cx), Some(Ok(AutostartStatus::DisabledByUser)));
    *fake::STATE.lock().unwrap() = Ok(AutostartStatus::Disabled);
}

#[gpui::test]
fn dragging_the_splitters_resizes_the_right_column_within_limits(cx: &mut TestAppContext) {
    use super::{LEFT_MIN_WIDTH, RIGHT_PANE_MIN_HEIGHT, RIGHT_WIDTH_MIN};
    use gpui::{Modifiers, MouseButton, point, px};

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    let none = Modifiers::none();
    let viewport = cx.update(|window, _| window.viewport_size());
    let width = f32::from(viewport.width);
    let drag = |cx: &mut gpui::VisualTestContext, from: (f32, f32), steps: &[(f32, f32)]| {
        let at = |(x, y): (f32, f32)| point(px(x), px(y));
        cx.simulate_mouse_move(at(from), None, none);
        cx.simulate_mouse_down(at(from), MouseButton::Left, none);
        for step in steps {
            cx.simulate_mouse_move(at(*step), MouseButton::Left, none);
        }
        cx.run_until_parked();
        cx.simulate_mouse_up(at(*steps.last().unwrap()), MouseButton::Left, none);
    };

    // The handle sits just left of the 240 px column; pulling it left
    // widens the column, and the window keeps room for the left column.
    let handle_x = width - 240. - 2.;
    drag(
        cx,
        (handle_x, 300.),
        &[(handle_x - 10., 300.), (handle_x - 60., 300.)],
    );
    let widened = chat.read_with(cx, |chat, _| chat.right_width);
    assert!((295.0..=305.0).contains(&widened), "{widened}");
    let x = width - widened - 2.;
    drag(cx, (x, 300.), &[(x - 10., 300.), (-500., 300.)]);
    assert_eq!(
        chat.read_with(cx, |chat, _| chat.right_width),
        width - LEFT_MIN_WIDTH
    );
    let x = width - (width - LEFT_MIN_WIDTH) - 2.;
    drag(cx, (x, 300.), &[(x + 10., 300.), (width + 500., 300.)]);
    assert_eq!(
        chat.read_with(cx, |chat, _| chat.right_width),
        RIGHT_WIDTH_MIN
    );

    // The member list and channel tree share the column; the boundary
    // starts in the middle and cannot squeeze either below its minimum.
    assert_eq!(chat.read_with(cx, |chat, _| chat.members_height), None);
    let column = chat
        .read_with(cx, |chat, _| chat.right_column_bounds.get())
        .expect("the column was laid out");
    let (left, top, height) = (
        f32::from(column.origin.x) + 20.,
        f32::from(column.origin.y),
        f32::from(column.size.height),
    );
    let y = top + height / 2. + 2.;
    drag(cx, (left, y), &[(left, y + 10.), (left, y + 40.)]);
    let members = chat
        .read_with(cx, |chat, _| chat.members_height)
        .expect("dragged");
    assert!(
        (height / 2. + 33.0..=height / 2. + 43.0).contains(&members),
        "{members}"
    );
    let y = top + members + 2.;
    // The list really is that tall: the handle sits right below it.
    let handle = cx.debug_bounds("members-split").expect("handle drawn");
    assert!(
        (f32::from(handle.origin.y) - (top + members)).abs() < 1.,
        "{handle:?} for a list of {members}"
    );
    drag(cx, (left, y), &[(left, y - 10.), (left, -300.)]);
    assert_eq!(
        chat.read_with(cx, |chat, _| chat.members_height),
        Some(RIGHT_PANE_MIN_HEIGHT)
    );
}

#[gpui::test]
fn the_window_layout_is_saved_after_changes_and_applied_at_startup(cx: &mut TestAppContext) {
    use super::{DEFAULT_LOG_SPLIT, DEFAULT_RIGHT_WIDTH, LAYOUT_SAVE_DELAY, LOG_SPLIT_LIMITS};
    use cayenchat_storage::layout::{Layout, load_layout_from};
    use gpui::{Modifiers, MouseButton, point, px};

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    // Tests never write the user's real layout file: the path is given
    // here, and without one nothing is written.
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("window.json");
    // Saving needs no window at hand, as when the application quits.
    let save = |cx: &mut gpui::VisualTestContext| chat.update(cx, |chat, _| chat.save_layout_now());
    save(cx);
    assert!(!file.exists(), "no path, no file");

    // Applying a saved layout takes over the pane sizes; a split from
    // damage is held within limits.
    chat.update(cx, |chat, _| {
        chat.layout_file = Some(file.clone());
        chat.apply_layout(&Layout {
            right_width: Some(300.),
            members_height: Some(200.),
            log_split: Some(5.0),
            ..Layout::default()
        });
        assert_eq!(chat.right_width, 300.);
        assert_eq!(chat.members_height, Some(200.));
        assert_eq!(chat.log_split, LOG_SPLIT_LIMITS.1);
        chat.apply_layout(&Layout::default());
        assert_eq!(chat.right_width, 300., "nothing saved leaves it alone");
        chat.right_width = DEFAULT_RIGHT_WIDTH;
        chat.members_height = None;
        chat.log_split = DEFAULT_LOG_SPLIT;
    });

    // Saving records the window and the pane sizes.
    save(cx);
    let saved = load_layout_from(&file);
    assert!(saved.window.is_some());
    assert_eq!(saved.right_width, Some(DEFAULT_RIGHT_WIDTH));
    assert_eq!(saved.members_height, None);
    assert_eq!(saved.log_split, Some(DEFAULT_LOG_SPLIT));

    // A resize is noted, so a later write without the window has it.
    cx.simulate_resize(gpui::size(px(1111.), px(777.)));
    cx.run_until_parked();
    save(cx);
    let resized = load_layout_from(&file).window.expect("window saved");
    assert_eq!((resized.width, resized.height), (1111., 777.));

    // Switched off, nothing is written.
    std::fs::remove_file(&file).unwrap();
    chat.update(cx, |chat, _| chat.restore_layout = false);
    save(cx);
    assert!(!file.exists());
    chat.update(cx, |chat, _| chat.restore_layout = true);

    // Dragging the splitter writes it shortly after the last move.
    let none = Modifiers::none();
    let width = f32::from(cx.update(|window, _| window.viewport_size()).width);
    let handle = point(px(width - DEFAULT_RIGHT_WIDTH - 2.), px(300.));
    cx.simulate_mouse_move(handle, None, none);
    cx.simulate_mouse_down(handle, MouseButton::Left, none);
    for step in [10., 60.] {
        cx.simulate_mouse_move(
            point(handle.x - px(step), handle.y),
            MouseButton::Left,
            none,
        );
    }
    cx.run_until_parked();
    cx.simulate_mouse_up(handle, MouseButton::Left, none);
    assert!(!file.exists(), "not before the pause is over");
    cx.executor().advance_clock(LAYOUT_SAVE_DELAY * 2);
    cx.run_until_parked();
    let dragged = load_layout_from(&file);
    let widened = dragged.right_width.expect("saved after the drag");
    assert!((295.0..=305.0).contains(&widened), "{widened}");
}

#[gpui::test]
fn an_older_layout_write_never_replaces_a_newer_one(cx: &mut TestAppContext) {
    use cayenchat_storage::layout::load_layout_from;

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("window.json");
    let (older, newer) = chat.update(cx, |chat, _| {
        chat.layout_file = Some(file.clone());
        chat.right_width = 250.;
        let older = chat.take_layout_write().expect("kept");
        chat.right_width = 350.;
        let newer = chat.take_layout_write().expect("kept");
        (older, newer)
    });
    // The newer write lands first, as when the older one was left waiting.
    newer();
    older();
    assert_eq!(load_layout_from(&file).right_width, Some(350.));
    // Saving at quit returns with the file written.
    chat.update(cx, |chat, _| {
        chat.right_width = 400.;
        chat.save_layout_now();
    });
    assert_eq!(load_layout_from(&file).right_width, Some(400.));
}

#[gpui::test]
fn server_prompts_open_where_the_menu_was_and_need_a_connection(cx: &mut TestAppContext) {
    use super::{MemberPromptKind, ServerMenu};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.servers[0].nickname = "alice".into();
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    for kind in [MemberPromptKind::Join, MemberPromptKind::Nick] {
        chat.update_in(cx, |chat, window, cx| {
            chat.server_menu = Some(ServerMenu {
                position: gpui::point(gpui::px(10.), gpui::px(10.)),
                network: NetworkId(1),
            });
            chat.open_server_prompt(kind, window, cx);
            assert!(chat.server_menu.is_none());
            let prompt = chat.member_prompt.as_ref().expect("prompt opened");
            assert_eq!(prompt.network, NetworkId(1));
            // A new nickname starts from the current one; a channel from nothing.
            let initial = prompt.input.read(cx).text().to_owned();
            match kind {
                MemberPromptKind::Nick => {
                    let saved = chat.saved.servers[0].nickname.clone();
                    assert!(!saved.is_empty());
                    assert_eq!(initial, saved);
                }
                _ => assert_eq!(initial, ""),
            }
            let prompt = chat.member_prompt.as_ref().expect("prompt opened");
            prompt
                .input
                .update(cx, |input, cx| input.set_text("#b", cx));
            chat.submit_member_prompt(window, cx);
            // Not connected: kept open with the reason.
            assert!(chat.member_prompt.is_some());
            assert_eq!(
                chat.prompt_feedback,
                Some(chat.i18n.text(Key::NotConnected))
            );
        });
    }
}

#[gpui::test]
fn ircv3_choices_are_per_server_and_wait_for_the_next_connection(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Ircv3Options;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.servers[0].nickname = "me".into();
    settings.servers[0].username = "me".into();
    settings.add_server("irc.example.org");
    settings.servers[1].nickname = "me".into();
    settings.servers[1].username = "me".into();
    settings.servers[1].ircv3.server_time = true;
    settings.servers[1].ircv3.batch = true;
    settings.servers[1].ircv3.peer_avatars = true;
    let config = |settings: &Settings, index: usize| {
        crate::connection_config(
            &settings.servers[index],
            cayenchat_storage::Language::English,
            None,
            None,
        )
        .unwrap()
    };
    // Avatar metadata is always asked for; the rest follows the options.
    assert_eq!(
        config(&settings, 0).ircv3,
        Ircv3Options {
            metadata: true,
            ..Ircv3Options::default()
        }
    );
    assert_eq!(
        config(&settings, 1).ircv3,
        Ircv3Options {
            message_tags: false,
            server_time: true,
            batch: true,
            metadata: true,
            peer_avatars: true,
            chathistory: false,
            confirmed_sending: false,
            accounts: false,
        }
    );
    // Peer avatars alone share nothing and leave the realname unmarked.
    assert_eq!(config(&settings, 1).shared_avatar, None);
    assert!(!config(&settings, 1).advertises_avatar());
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let (first, second) = (NetworkId(1), NetworkId(2));
    chat.update(cx, |chat, cx| {
        // Both servers were used in this run (as after a connection attempt).
        chat.sessions.get_mut(&first).unwrap().active_config = Some(config(&settings, 0));
        chat.sessions.get_mut(&second).unwrap().active_config = Some(config(&settings, 1));
        let generation = chat.sessions[&first].lifecycle.generation();
        let mut next = settings.clone();
        next.servers[0].ircv3.message_tags = true;
        chat.apply_servers(next, cx);
        let ircv3 = |network| {
            chat.sessions[&network]
                .active_config
                .as_ref()
                .unwrap()
                .ircv3
        };
        assert_eq!(
            ircv3(first),
            Ircv3Options {
                message_tags: true,
                server_time: false,
                batch: false,
                metadata: true,
                peer_avatars: false,
                chathistory: false,
                confirmed_sending: false,
                accounts: false,
            },
            "reconnects use the new choice; batch stays off here"
        );
        assert_eq!(
            ircv3(second),
            config(&settings, 1).ircv3,
            "other server unchanged"
        );
        assert_eq!(
            chat.sessions[&first].lifecycle.generation(),
            generation,
            "no reconnect"
        );
        assert!(chat.sessions[&first].irc.is_none());
    });
}

#[gpui::test]
fn disconnect_is_offered_only_while_there_is_something_to_stop(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update(cx, |chat, cx| {
        let network = NetworkId(1);
        assert!(!chat.can_disconnect(network), "never connected");
        // A failed connection waiting to retry can still be stopped.
        chat.sessions
            .get_mut(&network)
            .unwrap()
            .lifecycle
            .schedule_retry(true);
        assert!(chat.can_disconnect(network));
        chat.disconnect(network, cx);
        let session = &chat.sessions[&network];
        assert!(session.lifecycle.manual_disconnect() && !session.lifecycle.retry_pending());
        assert!(!chat.can_disconnect(network));
    });
}

#[gpui::test]
fn a_connection_the_user_ended_is_not_reconnected(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{ConnectionConfig, Event};
    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update(cx, |chat, cx| {
        let network = NetworkId(1);
        let connected = |chat: &mut ChatWindow| {
            let session = chat.sessions.get_mut(&network).unwrap();
            session.active_config = Some(ConnectionConfig::tls(
                "irc.example".into(),
                "alice".into(),
                vec!["#a".into()],
            ));
            session.lifecycle.reconnect_requested();
        };
        connected(chat);
        chat.handle_events(
            network,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Disconnected("gone".into()),
            )],
            Worker::Running,
            cx,
        );
        assert!(
            chat.sessions[&network].lifecycle.retry_pending(),
            "a lost link retries"
        );
        // `/quit` reaches the worker as a command; it reports the end as Closed.
        connected(chat);
        chat.handle_events(
            network,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Closed("bye".into()),
            )],
            Worker::Running,
            cx,
        );
        let session = &chat.sessions[&network];
        assert!(session.lifecycle.manual_disconnect() && !session.lifecycle.retry_pending());
    });
}

#[gpui::test]
fn repeated_message_ids_are_shown_and_notified_once(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_790_553_511_123);
    let mention = |msgid: &str, replayed| {
        Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
            channel: "#b".into(),
            sender: "bob".into(),
            text: "alice: look".into(),
            notice: false,
            server_time: Some(stamp),
            msgid: Some(msgid.into()),
            account: None,
            replayed,
        })
    };
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#b".into(),
                }),
                mention("m1", false),
                // A bouncer or history request delivering it again.
                mention("m1", true),
                mention("m1", false),
                mention("m2", false),
            ],
            Worker::Running,
            cx,
        );
        assert_eq!(chat.notifier.shown.len(), 2);
        let b = &chat.state.read(cx).conversations()[1];
        assert_eq!(b.messages.len(), 2);
        let ids: Vec<_> = b
            .messages
            .iter()
            .map(|m| m.native_id.as_ref().map(|id| id.as_str()))
            .collect();
        assert_eq!(ids, [Some("m1"), Some("m2")]);
        assert!(b.messages.iter().all(|m| {
            m.timestamp
                .is_some_and(|t| t.as_millis() == 1_790_553_511_123)
        }));
    });
}

/// The events of a reply to a request for the latest lines: each line as it
/// arrives, then the end.
fn latest_reply(
    channel: &str,
    messages: Vec<cayenchat_irc_core::HistoryMessage>,
    incomplete: bool,
) -> Vec<cayenchat_irc_core::Event> {
    use cayenchat_irc_core::Event;
    let mut events: Vec<_> = messages
        .into_iter()
        .map(|message| {
            Event::History(cayenchat_irc_core::HistoryEvent::HistoryLine {
                channel: channel.into(),
                request: None,
                message,
            })
        })
        .collect();
    events.push(Event::History(
        cayenchat_irc_core::HistoryEvent::ChannelHistory {
            channel: channel.into(),
            incomplete,
        },
    ));
    events
}

/// The events of a reply to an older-page request.
fn older_reply(
    channel: &str,
    request: u64,
    messages: Vec<cayenchat_irc_core::HistoryMessage>,
    status: cayenchat_irc_core::OlderHistoryStatus,
) -> Vec<cayenchat_irc_core::Event> {
    use cayenchat_irc_core::Event;
    let mut events: Vec<_> = messages
        .into_iter()
        .map(|message| {
            Event::History(cayenchat_irc_core::HistoryEvent::HistoryLine {
                channel: channel.into(),
                request: Some(request),
                message,
            })
        })
        .collect();
    events.push(Event::History(
        cayenchat_irc_core::HistoryEvent::OlderChannelHistory {
            channel: channel.into(),
            request,
            status,
        },
    ));
    events
}

#[gpui::test]
fn requested_history_is_inserted_quietly_before_newer_lines(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{Event, HistoryMessage};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let old = |text: &str, msgid: &str| HistoryMessage {
        sender: "bob".into(),
        text: text.into(),
        notice: false,
        server_time: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_790_550_000)),
        msgid: Some(msgid.into()),
        account: None,
    };
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#b".into(),
                }),
                Event::History(cayenchat_irc_core::HistoryEvent::HistoryRequested {
                    channel: "#b".into(),
                    resumed: false,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#b".into(),
                    sender: "bob".into(),
                    text: "alice: live".into(),
                    notice: false,
                    server_time: None,
                    msgid: Some("live1".into()),
                    account: None,
                    replayed: false,
                }),
            ]
            .into_iter()
            .chain(latest_reply(
                "#b",
                vec![
                    old("alice: from yesterday", "old1"),
                    HistoryMessage {
                        notice: true,
                        ..old("maintenance", "old2")
                    },
                    old("alice: live", "live1"),
                ],
                false,
            ))
            .collect(),
            Worker::Running,
            cx,
        );
        assert_eq!(chat.notifier.shown.len(), 1, "only the live mention");
        let b = &chat.state.read(cx).conversations()[1];
        let texts: Vec<_> = b.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "alice: live",
                "alice: from yesterday",
                "[NOTICE] maintenance",
            ]
        );
        assert!(!b.messages[0].is_history());
        assert!(b.messages[1].is_history());
        let shown_in = |message: &cayenchat_model::Message| -> Vec<String> {
            message
                .highlights
                .as_slice()
                .iter()
                .map(|r| message.text[r.clone()].to_owned())
                .collect()
        };
        // History is highlighted like a live line, a NOTICE is not.
        assert_eq!(shown_in(&b.messages[0]), ["alice"]);
        assert_eq!(shown_in(&b.messages[1]), ["alice"]);
        assert!(b.messages[2].highlights.is_empty());
        // Both mentions can be visited, in log order, though only the live
        // one was notified.
        let (live, older) = (b.messages[0].sequence, b.messages[1].sequence);
        let id = b.id;
        for sequence in [live, older] {
            assert_eq!(
                chat.state
                    .as_mut(cx)
                    .dispatch(cayenchat_app::Command::NextNotifiedMessage),
                [cayenchat_app::commands::Effect::Reveal {
                    conversation: id,
                    sequence
                }]
            );
        }
        let b = &chat.state.read(cx).conversations()[1];
        // The combined log shows every line the conversation holds, history
        // included, in time order.
        let rows = super::CombinedOrders::default().rows(chat.state.read(cx), None, 10);
        let mut expected: Vec<_> = b.messages.iter().map(super::combined_key).collect();
        expected.sort_unstable();
        assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), expected);
    });
}

/// History that arrives late for one conversation is older than what other
/// conversations already said, and stays above it in the combined log,
/// whichever conversation's reply arrives first.
#[gpui::test]
fn the_combined_log_orders_late_history_by_its_time(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{Event, HistoryMessage, MessageEvent};
    use std::time::{Duration, SystemTime};

    crate::support::install_test_globals(cx);
    for reversed in [false, true] {
        let mut settings = crate::settings_with_channels("#a,#b,#c,#d");
        settings.language = cayenchat_storage::Language::English;
        let (chat, cx) =
            cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
        let wanted = chat.update(cx, |chat, cx| {
            let mut events = vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                },
            )];
            events.extend(["#a", "#b", "#c", "#d"].map(|channel| {
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: channel.into(),
                })
            }));
            chat.handle_events(NetworkId(1), events, Worker::Running, cx);
            let [c, d] = ["#c", "#d"]
                .map(|name| chat.state.read(cx).channel_id(NetworkId(1), name).unwrap());
            chat.state
                .as_mut(cx)
                .dispatch(cayenchat_app::Command::SelectChannel(d));
            let now = SystemTime::now();
            let at = |ago: u64| Some(now - Duration::from_secs(ago));
            let said = |text: &str, server_time| {
                Event::Message(MessageEvent::ChannelMessage {
                    channel: "#a".into(),
                    sender: "bob".into(),
                    text: text.into(),
                    notice: false,
                    server_time,
                    msgid: None,
                    account: None,
                    replayed: false,
                })
            };
            chat.handle_events(
                NetworkId(1),
                vec![said("first", at(360)), said("second", at(359))],
                Worker::Running,
                cx,
            );
            let reply = |channel: &str, lines: &[(&str, u64)]| {
                let lines = lines
                    .iter()
                    .map(|&(text, ago)| HistoryMessage {
                        sender: "carol".into(),
                        text: text.into(),
                        notice: false,
                        server_time: at(ago),
                        msgid: None,
                        account: None,
                    })
                    .collect();
                let mut events = vec![Event::History(
                    cayenchat_irc_core::HistoryEvent::HistoryRequested {
                        channel: channel.into(),
                        resumed: false,
                    },
                )];
                events.extend(latest_reply(channel, lines, false));
                events
            };
            // Each channel has its own request (a connection has one at a
            // time). One is answered between the live lines and the
            // activity, the other after everything else.
            let mut replies = [
                reply("#a", &[("afternoon", 80_000)]),
                reply("#b", &[("noon", 86_400), ("evening", 72_000)]),
            ];
            if reversed {
                replies.reverse();
            }
            let [earlier, later] = replies;
            chat.handle_events(NetworkId(1), earlier, Worker::Running, cx);
            chat.state
                .as_mut(cx)
                .append_conversation_activity(c, "activity".into());
            chat.handle_events(NetworkId(1), vec![said("last", None)], Worker::Running, cx);
            chat.handle_events(NetworkId(1), later, Worker::Running, cx);

            let wanted = [
                "noon",
                "afternoon",
                "evening",
                "first",
                "second",
                "activity",
                "last",
            ];
            let text = |id, index: usize| {
                chat.state.read(cx).conversation(id).unwrap().messages[index]
                    .text
                    .clone()
            };
            // The newest lines are chosen in this order too: late history
            // does not push recent lines out.
            let newest = super::CombinedOrders::default().rows(chat.state.read(cx), Some(d), 2);
            let newest: Vec<_> = newest
                .into_iter()
                .filter_map(|(_, row)| match row {
                    super::CombinedRow::Line(id, index) => Some(text(id, index)),
                    super::CombinedRow::System(_) => None,
                })
                .collect();
            assert_eq!(newest, wanted[5..]);
            wanted
        });
        cx.run_until_parked();
        chat.read_with(cx, |chat, cx| {
            let shown: Vec<_> = chat
                .combined_log
                .read(cx)
                .rows
                .iter()
                .filter_map(|row| match *row {
                    super::CombinedRow::Line(id, index) => Some(
                        chat.state.read(cx).conversation(id).unwrap().messages[index]
                            .text
                            .clone(),
                    ),
                    super::CombinedRow::System(_) => None,
                })
                .filter(|text| wanted.contains(&text.as_str()))
                .collect();
            assert_eq!(shown, wanted);
        });
    }
}

#[gpui::test]
fn history_inserted_later_reaches_the_combined_log(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{Event, HistoryMessage};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#b".into(),
                }),
                Event::History(cayenchat_irc_core::HistoryEvent::HistoryRequested {
                    channel: "#b".into(),
                    resumed: false,
                }),
            ],
            Worker::Running,
            cx,
        );
        let a = chat.state.read(cx).channel_id(NetworkId(1), "#a").unwrap();
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(a));
    });
    cx.run_until_parked();
    let len = |chat: &ChatWindow, cx: &gpui::App| chat.combined_log.read(cx).rows.len();
    let before = chat.read_with(cx, len);
    chat.update(cx, |chat, cx| {
        // The history is appended with an ordinary sequence; the combined
        // log must be rebuilt.
        let sequence = chat.state.read(cx).last_message_sequence();
        chat.handle_events(
            NetworkId(1),
            latest_reply(
                "#b",
                vec![HistoryMessage {
                    sender: "bob".into(),
                    text: "from yesterday".into(),
                    notice: false,
                    server_time: Some(
                        std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_790_550_000),
                    ),
                    msgid: Some("old1".into()),
                    account: None,
                }],
                false,
            ),
            Worker::Running,
            cx,
        );
        assert_eq!(chat.state.read(cx).last_message_sequence(), sequence + 1);
    });
    cx.run_until_parked();
    assert_eq!(chat.read_with(cx, len), before + 1);
}

#[gpui::test]
fn discovered_direct_messages_open_quietly_and_overlap_is_dropped(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{Event, HistoryMessage};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let line = |sender: &str, text: &str, secs: u64, msgid: &str| HistoryMessage {
        sender: sender.into(),
        text: text.into(),
        notice: false,
        server_time: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)),
        msgid: Some(msgid.into()),
        account: None,
    };
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                // A conversation we already know, with one live line.
                Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "Bob".into(),
                    text: "live".into(),
                    notice: false,
                    server_time: Some(
                        std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_790_550_100),
                    ),
                    msgid: Some("d2".into()),
                    account: None,
                    replayed: false,
                }),
                // Discovery: a new peer, and Bob again in another case.
                Event::History(cayenchat_irc_core::HistoryEvent::HistoryRequested {
                    channel: "carol".into(),
                    resumed: false,
                }),
            ]
            .into_iter()
            .chain(latest_reply(
                "carol",
                vec![
                    line("carol", "call me", 1_790_550_000, "c1"),
                    line("alice", "ok", 1_790_550_050, "c2"),
                ],
                false,
            ))
            .chain([Event::History(
                cayenchat_irc_core::HistoryEvent::HistoryRequested {
                    channel: "BOB".into(),
                    resumed: false,
                },
            )])
            .chain(latest_reply(
                "BOB",
                vec![
                    line("Bob", "missed", 1_790_550_000, "d1"),
                    line("Bob", "live", 1_790_550_100, "d2"),
                ],
                false,
            ))
            .collect(),
            Worker::Running,
            cx,
        );
        let key = |nick: &str| {
            cayenchat_irc_core::text::nickname_key(
                cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
                nick,
            )
        };
        let carol = chat
            .state
            .read(cx)
            .private_id(NetworkId(1), &key("carol"))
            .unwrap();
        let bob = chat
            .state
            .read(cx)
            .private_id(NetworkId(1), &key("bob"))
            .unwrap();
        let texts = |id| -> Vec<String> {
            chat.state
                .read(cx)
                .conversations()
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .messages
                .iter()
                .map(|m| m.text.clone())
                .collect()
        };
        assert_eq!(texts(carol), ["call me", "ok"]);
        // No second Bob conversation, and the repeated live line is dropped.
        assert_eq!(
            chat.state
                .read(cx)
                .conversations()
                .iter()
                .filter(|c| c.is_private())
                .count(),
            2
        );
        // Logs keep arrival order: the reserved block sits where the
        // request was made, after the live line that was already there.
        assert_eq!(texts(bob), ["live", "missed"]);
        // History is context: no unread mark, notification or highlight.
        assert!(!chat.state.read(cx).is_unread(carol));
        assert_eq!(chat.notifier.shown.len(), 1, "only Bob's live line");
        let messages = &chat
            .state
            .read(cx)
            .conversations()
            .iter()
            .find(|c| c.id == carol)
            .unwrap()
            .messages;
        assert!(messages.iter().all(|m| m.is_history()));
    });
}

#[gpui::test]
fn scrolling_to_the_top_loads_one_older_page_quietly(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{
        Connection, ConnectionConfig, Event, HistoryMessage, OlderHistoryStatus,
    };

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let at = |secs: u64| Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs));
    let line = |text: &str, secs: u64, msgid: &str| HistoryMessage {
        sender: "bob".into(),
        text: text.into(),
        notice: false,
        server_time: at(secs),
        msgid: Some(msgid.into()),
        account: None,
    };
    // A connection to a local listener that never registers: requests
    // can be queued on it, nothing reaches a server.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = listener.local_addr().unwrap().port();
    config.use_tls = false;
    let connection = Connection::connect(config).unwrap();
    let (b, channel_log_rows) = chat.update(cx, |chat, cx| {
        chat.sessions.get_mut(&NetworkId(1)).unwrap().irc = Some(connection);
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                Event::History(cayenchat_irc_core::HistoryEvent::HistoryAvailable(true)),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#b".into(),
                }),
                Event::History(cayenchat_irc_core::HistoryEvent::HistoryRequested {
                    channel: "#b".into(),
                    resumed: false,
                }),
            ]
            .into_iter()
            .chain(latest_reply(
                "#b",
                vec![line("recent", 1_790_550_000, "r1")],
                false,
            ))
            .collect(),
            Worker::Running,
            cx,
        );
        let b = chat.state.read(cx).channel_id(NetworkId(1), "#b").unwrap();
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(b));
        chat.sync_log_lists(cx);
        (
            b,
            chat.channel_log.read(cx).lists[&Selection::Channel(b)]
                .state
                .item_count(),
        )
    });
    cx.run_until_parked();

    let (log, a) = chat.read_with(cx, |chat, cx| {
        (
            chat.channel_log.clone(),
            chat.state.read(cx).channel_id(NetworkId(1), "#a").unwrap(),
        )
    });
    let mut events = cx.events::<crate::log_view::ChannelLogEvent, _>(&log);
    // Far from the top the log emits no request.
    log.update(cx, |log, cx| log.scrolled(b, 40, cx));
    assert!(events.try_recv().is_err());
    // A request from a previously selected conversation is ignored.
    log.update(cx, |_, cx| {
        cx.emit(crate::log_view::ChannelLogEvent::OlderHistory(a));
    });
    chat.read_with(cx, |chat, cx| {
        assert!(chat.state.read(cx).older_history_in_flight(b).is_none());
        assert!(chat.state.read(cx).older_history_in_flight(a).is_none());
    });
    // Scrolling near the top asks for one page, even across multiple events.
    log.update(cx, |log, cx| log.scrolled(b, 0, cx));
    let request = chat.read_with(cx, |chat, cx| {
        chat.state
            .read(cx)
            .older_history_in_flight(b)
            .expect("asked")
    });
    log.update(cx, |log, cx| log.scrolled(b, 1, cx));
    chat.read_with(cx, |chat, cx| {
        assert_eq!(
            chat.state.read(cx).older_history_in_flight(b),
            Some(request)
        )
    });
    chat.update(cx, |chat, cx| {
        // The user has selected text in the line that is on screen.
        let on_screen = (
            cayenchat_app::LineKind::Message,
            chat.state.read(cx).conversation(b).unwrap().messages[0].sequence,
        );
        chat.channel_log.update(cx, |log, _| {
            log.selection = Some(LogSelection {
                source: Selection::Channel(b),
                anchor: LogPosition {
                    row: on_screen,
                    byte: 0,
                },
                cursor: LogPosition {
                    row: on_screen,
                    byte: 3,
                },
            });
        });
        let before = chat.notifier.shown.len();
        chat.handle_events(
            NetworkId(1),
            vec![
                // A live line while the page is on its way.
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#b".into(),
                    sender: "carol".into(),
                    text: "live".into(),
                    notice: false,
                    server_time: at(1_790_560_000),
                    msgid: Some("l1".into()),
                    account: None,
                    replayed: false,
                }),
            ]
            .into_iter()
            .chain(older_reply(
                "#b",
                request,
                vec![
                    line("alice: older mention", 1_790_540_000, "o1"),
                    line("recent", 1_790_550_000, "r1"),
                ],
                OlderHistoryStatus::Beginning,
            ))
            .collect(),
            Worker::Running,
            cx,
        );
        assert_eq!(chat.notifier.shown.len(), before, "history never notifies");
        let texts: Vec<_> = chat.state.read(cx).conversations()[1]
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect();
        assert_eq!(texts, ["alice: older mention", "recent", "live"]);
        let older = &chat.state.read(cx).conversations()[1].messages[0];
        assert!(older.is_history());
        let marked: Vec<_> = older
            .highlights
            .as_slice()
            .iter()
            .map(|r| &older.text[r.clone()])
            .collect();
        assert_eq!(marked, ["alice"]);
        assert!(!chat.state.read(cx).is_highlighted(b));
        let selection = chat.channel_log.read(cx).selection.unwrap();
        let recent = &chat.state.read(cx).conversations()[1].messages[1];
        assert_eq!(recent.text, "recent");
        assert_eq!(
            (selection.anchor.row, selection.cursor.row),
            (
                (cayenchat_app::LineKind::Message, recent.sequence),
                (cayenchat_app::LineKind::Message, recent.sequence)
            ),
            "still on \"recent\""
        );
        chat.sync_log_lists(cx);
        assert_eq!(
            chat.channel_log.read(cx).lists[&Selection::Channel(b)]
                .state
                .item_count(),
            channel_log_rows + 2
        );
    });
    // The beginning was reached: scrolling asks nothing more.
    log.update(cx, |log, cx| log.scrolled(b, 0, cx));
    chat.update(cx, |chat, cx| {
        assert!(chat.state.read(cx).older_history_in_flight(b).is_none());
        // A page answering an old request is ignored.
        chat.handle_events(
            NetworkId(1),
            older_reply(
                "#b",
                request,
                vec![line("stale", 1_790_530_000, "s1")],
                OlderHistoryStatus::More,
            ),
            Worker::Running,
            cx,
        );
        assert_eq!(chat.state.read(cx).conversations()[1].messages.len(), 3);
    });
}

#[gpui::test]
fn sent_messages_are_confirmed_in_place_and_unconfirmed_ones_are_marked(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let accepted = |local_id, text: &str| {
        Event::Message(cayenchat_irc_core::MessageEvent::OutgoingAccepted {
            local_id,
            conversation: None,
            channel: "#a".into(),
            text: text.into(),
            notice: false,
            action: None,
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
                // Shown at once, before any confirmation.
                accepted(Some(1), "hello  world"),
                accepted(Some(2), "rejected"),
                accepted(Some(3), "never answered"),
                accepted(None, "no echo-message here"),
            ],
            Worker::Running,
            cx,
        );
        let id = chat.state.read(cx).channel_id(NetworkId(1), "#a").unwrap();
        let lines = |state: &cayenchat_app::AppState| {
            state
                .conversations()
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .messages
                .iter()
                .map(|m| (m.text.clone(), m.delivery_failed))
                .collect::<Vec<_>>()
        };
        let pending = |state: &cayenchat_app::AppState| {
            crate::session::app_session(state, NetworkId(1))
                .pending_sends
                .len()
        };
        assert_eq!(pending(chat.state.read(cx)), 3);
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingConfirmed {
                    local_id: 1,
                    text: Some("hello world".into()),
                    action: None,
                    msgid: Some("m1".into()),
                    server_time: None,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingFailed {
                    local_id: 2,
                    reason: "Cannot send to channel".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
        // Replaced in place, not added again.
        assert_eq!(
            lines(chat.state.read(cx))
                .iter()
                .filter(|(text, _)| text.starts_with("hello"))
                .collect::<Vec<_>>(),
            [&("hello world".to_owned(), false)]
        );
        assert!(lines(chat.state.read(cx)).contains(&("rejected".to_owned(), true)));
        assert_eq!(pending(chat.state.read(cx)), 1);
        // The rejection is also said in the server log.
        assert!(
            chat.state
                .read(cx)
                .server_messages(NetworkId(1))
                .iter()
                .any(|m| m.text.contains("Cannot send to channel"))
        );
        // A link that ends with a message unconfirmed marks it.
        chat.handle_events(
            NetworkId(1),
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Disconnected("gone".into()),
            )],
            Worker::Running,
            cx,
        );
        assert!(lines(chat.state.read(cx)).contains(&("never answered".to_owned(), true)));
        assert!(lines(chat.state.read(cx)).contains(&("no echo-message here".to_owned(), false)));
        assert_eq!(pending(chat.state.read(cx)), 0);
        // The channel log shows where the connection was lost, once.
        let lost = |state: &cayenchat_app::AppState| {
            lines(state)
                .iter()
                .filter(|(text, _)| text.starts_with("Disconnected"))
                .count()
        };
        assert_eq!(lost(chat.state.read(cx)), 1);
        chat.handle_events(
            NetworkId(1),
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Disconnected("still gone".into()),
            )],
            Worker::Running,
            cx,
        );
        assert_eq!(lost(chat.state.read(cx)), 1);
    });
}

#[gpui::test]
fn tracked_accounts_fill_whois_and_are_forgotten_with_the_connection(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{Event, WhoisInfo};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Roster(cayenchat_irc_core::RosterEvent::UserAccount {
                    nickname: "Bob".into(),
                    account: Some("bob-acct".into()),
                    realname: Some("Bob Builder".into()),
                }),
                Event::Roster(cayenchat_irc_core::RosterEvent::UserAccount {
                    nickname: "Eve".into(),
                    account: None,
                    realname: None,
                }),
                Event::Roster(cayenchat_irc_core::RosterEvent::UserAccountForgotten {
                    nickname: "EVE".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
        let accounts = |state: &cayenchat_app::AppState| {
            crate::session::app_session(state, NetworkId(1)).user_accounts
        };
        assert_eq!(accounts(chat.state.read(cx)).len(), 1, "casemapped removal");
        let tracked = accounts(chat.state.read(cx));
        let mut info = WhoisInfo {
            nickname: "bob".into(),
            username: Some("u".into()),
            ..WhoisInfo::default()
        };
        super::complete_whois(
            cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
            &mut info,
            &tracked,
        );
        assert_eq!(info.account.as_deref(), Some("bob-acct"));
        assert_eq!(info.realname.as_deref(), Some("Bob Builder"));
        let mut said = WhoisInfo {
            nickname: "BOB".into(),
            account: Some("server-acct".into()),
            ..WhoisInfo::default()
        };
        super::complete_whois(
            cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
            &mut said,
            &tracked,
        );
        assert_eq!(said.account.as_deref(), Some("server-acct"));
        chat.handle_events(
            NetworkId(1),
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Disconnected("gone".into()),
            )],
            Worker::Running,
            cx,
        );
        assert!(accounts(chat.state.read(cx)).is_empty());
    });
}

#[gpui::test]
fn a_reconnect_recovers_missed_lines_after_the_disconnect_line(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{ConnectionConfig, Event, HistoryMessage};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let at = |secs: u64| Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs));
    let message = |text: &str, secs: u64, msgid: &str| {
        Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
            channel: "#a".into(),
            sender: "bob".into(),
            text: text.into(),
            notice: false,
            server_time: at(secs),
            msgid: Some(msgid.into()),
            account: None,
            replayed: false,
        })
    };
    let history = |text: &str, secs: u64, msgid: &str| HistoryMessage {
        sender: "bob".into(),
        text: text.into(),
        notice: false,
        server_time: at(secs),
        msgid: Some(msgid.into()),
        account: None,
    };
    let session = |events: Vec<Event>| {
        let mut all = vec![
            Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                nickname: "alice".into(),
            }),
            Event::History(cayenchat_irc_core::HistoryEvent::HistoryAvailable(true)),
            Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                channel: "#a".into(),
            }),
        ];
        all.extend(events);
        all
    };
    chat.update(cx, |chat, cx| {
        chat.sessions.get_mut(&NetworkId(1)).unwrap().active_config = Some(ConnectionConfig::tls(
            "irc.example".into(),
            "alice".into(),
            vec!["#a".into()],
        ));
        chat.handle_events(
            NetworkId(1),
            session(vec![
                message("A", 1_790_550_000, "m1"),
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Disconnected(
                    "connection reset".into(),
                )),
            ]),
            Worker::Running,
            cx,
        );
        // The next connection resumes #a after its last line.
        let config = chat.reconnect_config(NetworkId(1), cx).unwrap();
        assert_eq!(config.resume_history.len(), 1);
        assert_eq!(config.resume_history[0].channel, "#a");
        assert_eq!(config.resume_history[0].after.msgid.as_deref(), Some("m1"));
        assert_eq!(config.resume_history[0].after.time, at(1_790_550_000));
        // The saved configuration itself is not changed.
        assert!(
            chat.sessions[&NetworkId(1)]
                .active_config
                .as_ref()
                .unwrap()
                .resume_history
                .is_empty()
        );
        let shown = chat.notifier.shown.len();
        chat.handle_events(
            NetworkId(1),
            session(
                vec![
                    Event::History(cayenchat_irc_core::HistoryEvent::HistoryRequested {
                        channel: "#a".into(),
                        resumed: true,
                    }),
                    message("D", 1_790_560_000, "m4"),
                ]
                .into_iter()
                .chain(latest_reply(
                    "#a",
                    vec![
                        history("alice: while you were away", 1_790_555_000, "m3"),
                        history("D", 1_790_560_000, "m4"),
                    ],
                    true,
                ))
                .collect::<Vec<_>>(),
            ),
            Worker::Running,
            cx,
        );
        assert_eq!(
            chat.notifier.shown.len(),
            shown,
            "recovered lines never notify"
        );
        let texts: Vec<_> = chat.state.read(cx).conversations()[0]
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect();
        assert_eq!(
            texts,
            [
                "A",
                "Disconnected: connection reset",
                "D",
                cayenchat_runtime::events::HISTORY_GAP_NOTE,
                "alice: while you were away",
            ]
        );
        assert!(chat.state.read(cx).history_resume(NetworkId(1)).is_empty());
        assert!(
            chat.reconnect_config(NetworkId(1), cx)
                .unwrap()
                .resume_history
                .is_empty()
        );
    });
}

#[gpui::test]
fn private_messages_get_their_own_conversations(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    settings.add_server("two.example");
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let pm = |sender: &str, text: &str, notice, replayed| {
        Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage {
            sender: sender.into(),
            text: text.into(),
            notice,
            server_time: None,
            msgid: None,
            account: None,
            replayed,
        })
    };
    chat.update(cx, |chat, cx| {
        let (one, two) = (
            chat.state.read(cx).networks()[0].id,
            chat.state.read(cx).networks()[1].id,
        );
        for network in [one, two] {
            chat.handle_events(
                network,
                vec![Event::Connection(
                    cayenchat_irc_core::ConnectionEvent::Registered {
                        nickname: "alice".into(),
                    },
                )],
                Worker::Running,
                cx,
            );
        }
        chat.handle_events(
            one,
            vec![
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                pm("Bob", "hello", false, false),
                pm("bob", "again", false, false),
                // Services' notices stay in the server log.
                pm("NickServ", "This nickname is registered", true, false),
                pm("carol", "old", false, true),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingAccepted {
                    local_id: None,
                    conversation: None,
                    channel: "BOB".into(),
                    text: "hi bob".into(),
                    notice: false,
                    action: None,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OwnPrivateMessage {
                    target: "bob".into(),
                    text: "from my phone".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    replayed: false,
                }),
                // A notice from someone we already talk to joins them.
                pm("bob", "psst", true, false),
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#a".into(),
                    sender: "bob".into(),
                    text: "in the channel".into(),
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
        // The same nickname on the other server is someone else.
        chat.handle_events(
            two,
            vec![pm("bob", "other server", false, false)],
            Worker::Running,
            cx,
        );

        let conversations = chat.state.read(cx).conversations();
        let names: Vec<_> = conversations
            .iter()
            .map(|c| (c.network, c.name.as_str(), c.is_private()))
            .collect();
        assert_eq!(
            names,
            [
                (one, "#a", false),
                (one, "bob", true),
                (one, "carol", true),
                (two, "bob", true),
            ]
        );
        let texts = |index: usize| -> Vec<(String, String)> {
            chat.state.read(cx).conversations()[index]
                .messages
                .iter()
                .map(|m| (m.sender.clone(), m.text.clone()))
                .collect()
        };
        assert_eq!(texts(0), [("bob".into(), "in the channel".into())]);
        assert_eq!(
            texts(1),
            [
                ("Bob".into(), "hello".into()),
                ("bob".into(), "again".into()),
                ("alice".into(), "hi bob".into()),
                ("alice".into(), "from my phone".into()),
                ("bob".into(), "[NOTICE] psst".into()),
            ]
        );
        assert!(chat.state.read(cx).conversations()[2].messages[0].is_history());
        assert!(
            chat.state
                .read(cx)
                .server_messages(one)
                .iter()
                .any(|m| m.text == "-NickServ- This nickname is registered")
        );
        assert!(
            !chat
                .state
                .read(cx)
                .server_messages(one)
                .iter()
                .any(|m| m.text.contains("hello")),
            "not duplicated in the server log"
        );
        let bob = chat.state.read(cx).conversations()[1].id;
        assert!(chat.state.read(cx).is_unread(bob) && chat.state.read(cx).is_highlighted(bob));
        // Two live PRIVMSGs from bob and one from the other server's bob;
        // the replayed one and the notices do not notify.
        assert_eq!(chat.notifier.shown.len(), 3);

        // Reading the conversation in the focused window silences it.
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(bob));
        chat.window_active = true;
        chat.handle_events(
            one,
            vec![pm("bob", "seen", false, false)],
            Worker::Running,
            cx,
        );
        assert_eq!(chat.notifier.shown.len(), 3);
        assert!(!chat.state.read(cx).is_highlighted(bob));

        // Nick changes follow the peer; a quit leaves a boundary line.
        chat.handle_event(
            one,
            Event::Roster(cayenchat_irc_core::RosterEvent::UserNickChanged {
                from: "Bob".into(),
                to: "robert".into(),
            }),
            cx,
        );
        assert_eq!(
            chat.state.read(cx).conversation(bob).unwrap().name,
            "robert"
        );
        chat.handle_events(
            one,
            vec![
                Event::Roster(cayenchat_irc_core::RosterEvent::UserNickChanged {
                    from: "Bob".into(),
                    to: "robert".into(),
                }),
                Event::Roster(cayenchat_irc_core::RosterEvent::UserQuit {
                    nickname: "robert".into(),
                    reason: Some("bye".into()),
                }),
                pm("bob", "a new bob", false, false),
            ],
            Worker::Running,
            cx,
        );
        let robert = chat
            .state
            .read(cx)
            .conversations()
            .iter()
            .find(|c| c.id == bob)
            .unwrap();
        assert_eq!(robert.name, "robert");
        let tail: Vec<_> = robert
            .messages
            .iter()
            .rev()
            .take(2)
            .map(|m| (m.activity, m.text.as_str()))
            .collect();
        assert_eq!(
            tail,
            [
                (true, "robert has quit (bye)"),
                (true, "Bob is now known as robert")
            ]
        );
        let new_bob = chat.state.read(cx).private_id(one, "bob").unwrap();
        assert_ne!(new_bob, bob);

        // Closing drops the conversation and its draft.
        chat.channel_menu = Some(crate::ChannelMenu {
            position: gpui::point(gpui::px(0.), gpui::px(0.)),
            network: one,
            conversation: new_bob,
            joined: true,
            private: true,
            grouped: false,
            groups_open: false,
        });
        chat.close_private_conversation(cx);
        assert!(chat.state.read(cx).private_id(one, "bob").is_none());
        assert!(
            chat.draft_input
                .read(cx)
                .input(Selection::Channel(new_bob))
                .is_none()
        );
    });
}

#[test]
fn shortcut_digits_follow_the_numbered_shortcuts() {
    let digits: String = (0..12)
        .filter_map(crate::tree_view::shortcut_digit)
        .collect();
    assert_eq!(digits, "1234567890");
}

#[test]
fn the_insertion_line_compares_positions_within_the_server() {
    use crate::tree_view::{TreeRow, drop_line_on_top};
    use cayenchat_model::{ConversationId, NetworkId};

    // Two servers of three channels each; ids ascend across the tree, the
    // positions restart at every server.
    let mut rows = Vec::new();
    for server in 0..2u32 {
        rows.push(TreeRow::Server(NetworkId(server), Default::default()));
        for position in 0..3 {
            rows.push(TreeRow::Channel(
                ConversationId(server * 3 + position),
                position as usize,
            ));
        }
    }
    for base in [0, 3] {
        let id = |n: u32| ConversationId(base + n);
        // Dragged downwards: the line goes below the target.
        assert_eq!(drop_line_on_top(&rows, id(0), 2), Some(false));
        // Dragged upwards: the line goes above the target.
        assert_eq!(drop_line_on_top(&rows, id(2), 0), Some(true));
    }
    assert_eq!(drop_line_on_top(&rows, ConversationId(99), 0), None);
}

#[test]
fn a_window_with_older_settings_follows_the_servers_order_in_the_file() {
    let profile = |id: &str| cayenchat_storage::ServerProfile {
        id: id.to_owned(),
        ..Default::default()
    };
    let ids = |servers: &[cayenchat_storage::ServerProfile]| -> Vec<String> {
        servers.iter().map(|p| p.id.clone()).collect()
    };
    let file = [profile("two"), profile("one")];
    let mut held = vec![profile("one"), profile("two"), profile("new")];
    assert!(crate::settings_window::follow_server_order(
        &mut held, &file
    ));
    assert_eq!(ids(&held), ["two", "one", "new"]);
    // Nothing to follow once they agree, or when the file lacks servers.
    assert!(!crate::settings_window::follow_server_order(
        &mut held, &file
    ));
    assert!(!crate::settings_window::follow_server_order(
        &mut held,
        &[profile("one")]
    ));
    assert_eq!(ids(&held), ["two", "one", "new"]);
}

#[gpui::test]
fn moving_channels_is_saved_per_server_and_restored(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a,#b,#c");
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("channel-order.json");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        let profile = chat.saved.selected_profile().unwrap().id.clone();
        let c = chat.state.read(cx).conversations()[2].id;
        // Without a path nothing is written, but the tree still moves.
        chat.move_conversation(c, cayenchat_app::MoveTo::First, cx);
        assert!(!file.exists());
        chat.order_file = Some(file.clone());
        chat.move_conversation(c, cayenchat_app::MoveTo::Last, cx);
        let names = |state: &cayenchat_app::AppState| {
            state
                .conversations()
                .iter()
                .map(|c| c.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(chat.state.read(cx)), ["#a", "#b", "#c"]);
        let a = chat.state.read(cx).conversations()[0].id;
        chat.move_conversation(a, cayenchat_app::MoveTo::Down, cx);
        assert_eq!(names(chat.state.read(cx)), ["#b", "#a", "#c"]);
        let saved = cayenchat_storage::order::load_orders_from(&file);
        assert_eq!(saved.order(&profile), ["#b", "#a", "#c"]);
    });
}

#[gpui::test]
fn colored_mentions_highlight_where_they_are_drawn(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.notifications.keywords = vec!["deploy".into()];
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                // A client that colors nicknames in replies.
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#a".into(),
                    sender: "bob".into(),
                    text: "\u{3}04alice\u{3}: \u{2}deploy\u{2}?".into(),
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
        let message = chat.state.read(cx).conversations()[0]
            .messages
            .last()
            .unwrap();
        let shown: Vec<_> = message
            .highlights
            .as_slice()
            .iter()
            .map(|range| &message.text[range.clone()])
            .collect();
        assert_eq!(shown, ["alice", "deploy"], "{:?}", message.text);
    });
}

#[gpui::test]
fn notices_are_shown_without_highlight_or_unread(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.notifications.keywords = vec!["deploy".into()];
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update(cx, |chat, cx| {
        let notice_channel = |text: &str| {
            Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                channel: "#a".into(),
                sender: "bob".into(),
                text: text.into(),
                notice: true,
                server_time: None,
                msgid: None,
                account: None,
                replayed: false,
            })
        };
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#b".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
        // Select the other channel so #a counts as unselected.
        let b = chat.state.read(cx).conversations()[1].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(b));
        chat.handle_events(
            NetworkId(1),
            vec![
                notice_channel("\u{3}04alice\u{3}: \u{2}deploy\u{2}?"),
                // A private NOTICE without a conversation goes to the
                // server log behind the sender.
                Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "bot".into(),
                    text: "alice: deploy".into(),
                    notice: true,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
            ],
            Worker::Running,
            cx,
        );
        let a = chat.state.read(cx).conversations()[0].id;
        let channel = &chat.state.read(cx).conversations()[0];
        let server = chat.state.read(cx).server_messages(NetworkId(1));
        for message in [channel.messages.last(), server.last()] {
            let message = message.unwrap();
            assert!(
                message.highlights.as_slice().is_empty(),
                "{:?}",
                message.text
            );
        }
        assert!(!chat.state.read(cx).is_unread(a) && !chat.state.read(cx).is_highlighted(a));

        // An existing private conversation shows the NOTICE without unread.
        chat.handle_events(
            NetworkId(1),
            vec![Event::Message(
                cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "carol".into(),
                    text: "hi".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                },
            )],
            Worker::Running,
            cx,
        );
        let carol = chat.state.read(cx).conversations().last().unwrap().id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(carol));
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(b));
        let before = chat
            .state
            .read(cx)
            .conversations()
            .last()
            .unwrap()
            .messages
            .len();
        chat.handle_events(
            NetworkId(1),
            vec![Event::Message(
                cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "carol".into(),
                    text: "alice: deploy".into(),
                    notice: true,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                },
            )],
            Worker::Running,
            cx,
        );
        let conversation = chat.state.read(cx).conversations().last().unwrap();
        assert_eq!(conversation.messages.len(), before + 1);
        assert!(
            conversation
                .messages
                .last()
                .unwrap()
                .highlights
                .as_slice()
                .is_empty()
        );
        assert!(
            !chat.state.read(cx).is_unread(carol) && !chat.state.read(cx).is_highlighted(carol)
        );
    });
}

#[gpui::test]
fn action_verbs_and_senders_are_not_keywords_and_old_lines_stay(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.notifications.keywords = vec!["action".into(), "bob".into(), "deploy".into()];
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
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
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                // Neither the verb nor the sender is searched.
                message("\u{1}ACTION waves\u{1}"),
                message("\u{1}ACTION deploys\u{1}"),
            ],
            Worker::Running,
            cx,
        );
        let shown = |state: &cayenchat_app::AppState, index: usize| -> Vec<String> {
            let message = &state.conversations()[0].messages[index];
            message
                .highlights
                .as_slice()
                .iter()
                .map(|range| message.text[range.clone()].to_owned())
                .collect()
        };
        let waves = chat.state.read(cx).conversations()[0].messages.len() - 2;
        assert!(shown(chat.state.read(cx), waves).is_empty());
        assert_eq!(shown(chat.state.read(cx), waves + 1), ["deploy"]);

        // New keywords and a new nickname apply to later lines only.
        chat.notification_rules.keywords = vec!["hello".into()];
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::NickChanged {
                    nickname: "carol".into(),
                }),
                message("hello carol, deploy"),
            ],
            Worker::Running,
            cx,
        );
        assert_eq!(shown(chat.state.read(cx), waves + 1), ["deploy"]);
        let last = chat.state.read(cx).conversations()[0].messages.len() - 1;
        assert_eq!(shown(chat.state.read(cx), last), ["hello", "carol"]);
    });
}

#[gpui::test]
fn a_nickname_inside_a_link_is_not_a_mention(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(crate::settings_with_channels("#a"), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
        let found = |text: &str| {
            let found = chat.incoming_context(cx).find_mentions(
                NetworkId(1),
                "bob",
                cayenchat_app::Kind::Message,
                text,
            );
            let shown: Vec<_> = found
                .ranges
                .iter()
                .map(|r| text[r.clone()].to_owned())
                .collect();
            (found.mentioned, shown)
        };
        assert_eq!(
            found("https://example.org/users/alice/profile"),
            (false, vec![])
        );
        assert_eq!(
            found("see \u{3}04https://example.org/?u=alice\u{3}"),
            (false, vec![])
        );
        assert_eq!(
            found("alice: これ見て https://example.org/users/alice/"),
            (true, vec!["alice".to_owned()])
        );
        assert_eq!(
            found("https://example.org/alice alice"),
            (true, vec!["alice".to_owned()])
        );
        // Many links, each holding the nickname, still leave only the outside one.
        let many = format!("{}alice", "https://x/alice ".repeat(1000));
        let (mentioned, shown) = found(&many);
        assert!(mentioned);
        assert_eq!(shown, vec!["alice".to_owned()]);
    });
}

#[gpui::test]
fn excluded_text_cancels_overlapping_mentions_and_keywords(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.notifications.keywords = vec!["Dalk".into(), "ビルド".into()];
    settings.notifications.exclude_keywords =
        vec!["<dalk>".into(), "[ビルド]".into(), "xビルド".into()];
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "dalk".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
        let found = |text: &str| {
            let found = chat.incoming_context(cx).find_mentions(
                NetworkId(1),
                "bob",
                cayenchat_app::Kind::Message,
                text,
            );
            let shown: Vec<_> = found
                .ranges
                .iter()
                .map(|r| text[r.clone()].to_owned())
                .collect();
            (found.mentioned, found.keyword, shown)
        };
        // An adjacent valid match survives the excluded one before it.
        assert_eq!(
            found("xビルドビルド"),
            (false, true, vec!["ビルド".to_owned()])
        );
        assert_eq!(found("Dalk、ちょっと聞いて").2, ["Dalk", "Dalk"]);
        assert_eq!(found("<dalk> こんにちは"), (false, false, vec![]));
        let (mentioned, keyword, shown) = found("<dalk> Dalk、返事して");
        assert!(mentioned && keyword);
        assert_eq!(shown, ["Dalk", "Dalk"]);
        assert_eq!(found("<DALK> Dalk!").2, ["Dalk", "Dalk"]);
        // Formatting codes do not hide the excluded text.
        assert_eq!(found("\u{2}<dalk>\u{2} \u{3}04hi"), (false, false, vec![]));
        assert_eq!(found("[ビルド] 失敗"), (false, false, vec![]));
        assert!(found("[ビルド] ビルド失敗").1);
    });
}

#[gpui::test]
fn highlights_and_private_messages_notify_unless_visible(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.language = cayenchat_storage::Language::English;
    settings.notifications.keywords = vec!["deploy".into()];
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let message = |channel: &str, text: &str| {
        Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
            channel: channel.into(),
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
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#b".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
        let id = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(id));
        chat.window_active = true;
        chat.handle_events(
            NetworkId(1),
            vec![
                message("#a", "alice: visible already"),
                message("#b", "hello"),
                message("#b", "\u{2}alice\u{2}: ping"),
                message("#b", "Deploy done"),
                message("#b", "\u{1}ACTION deploys\u{1}"),
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#b".into(),
                    sender: "bob".into(),
                    text: "alice: deploy from the backlog".into(),
                    notice: false,
                    replayed: true,
                    server_time: None,
                    msgid: None,
                    account: None,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "carol".into(),
                    text: "old psst".into(),
                    notice: false,
                    replayed: true,
                    server_time: None,
                    msgid: None,
                    account: None,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "carol".into(),
                    text: "psst".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "NickServ".into(),
                    text: "notice".into(),
                    notice: true,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
            ],
            Worker::Running,
            cx,
        );
        chat.window_active = false;
        chat.handle_events(
            NetworkId(1),
            vec![message("#a", "alice: away now")],
            Worker::Running,
            cx,
        );
        assert!(
            chat.notifier.shown.iter().all(|n| !n.sound),
            "sound is off by default"
        );
        chat.notification_rules.mentions = false;
        chat.handle_events(
            NetworkId(1),
            vec![message("#a", "alice: ignored")],
            Worker::Running,
            cx,
        );
        chat.notification_burst = cayenchat_app::notifications::BurstLimiter::default();
        chat.notification_rules.sound = true;
        chat.notification_rules.mentions = true;
        chat.handle_events(
            NetworkId(1),
            vec![message("#a", "alice: with sound")],
            Worker::Running,
            cx,
        );
        let loud = chat.notifier.shown.pop().expect("sound notification");
        assert_eq!(loud.body, "alice: with sound");
        assert!(loud.sound);
        let summaries: Vec<_> = chat
            .notifier
            .shown
            .iter()
            .map(|n| (n.summary.as_str(), n.body.as_str()))
            .collect();
        assert_eq!(
            summaries,
            [
                ("bob in #b", "alice: ping"),
                ("bob in #b", "Deploy done"),
                ("bob in #b", "* bob deploys"),
                ("carol (private message)", "psst"),
                ("bob in #a", "alice: away now"),
            ]
        );
        let (a, b) = (
            &chat.state.read(cx).conversations()[0],
            &chat.state.read(cx).conversations()[1],
        );
        assert!(!chat.state.read(cx).is_highlighted(a.id));
        assert!(chat.state.read(cx).is_highlighted(b.id));
        // The highlighted parts of each message, with their offsets.
        let highlights = |index: usize| -> Vec<(usize, &str)> {
            let message = &b.messages[index];
            let ranges = message.highlights.as_slice().iter();
            ranges
                .map(|r| (r.start, &message.text[r.clone()]))
                .collect()
        };
        assert!(highlights(0).is_empty());
        assert_eq!(highlights(1), [(1, "alice")]);
        assert_eq!(highlights(2), [(0, "Deploy")]);
        // The line holds the action's own text, which is what is searched.
        assert!(b.messages[3].action);
        assert_eq!(b.messages[3].text, "deploys");
        assert_eq!(highlights(3), [(0, "deploy")]);
        assert!(b.messages[4].is_history());
        // Replayed text is searched like live text.
        assert_eq!(highlights(4), [(0, "alice"), (7, "deploy")]);

        // Replayed history leaves an unselected channel unmarked.
        let (a, b) = (a.id, b.id);
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(b));
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(a));
        chat.handle_events(
            NetworkId(1),
            vec![Event::Message(
                cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#b".into(),
                    sender: "tiarra".into(),
                    text: "12:34 <bob> alice: deploy".into(),
                    notice: true,
                    replayed: true,
                    server_time: None,
                    msgid: None,
                    account: None,
                },
            )],
            Worker::Running,
            cx,
        );
        assert!(!chat.state.read(cx).is_highlighted(b));
    });
}

#[gpui::test]
fn old_server_times_display_locally_and_still_notify(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let old = UNIX_EPOCH + Duration::from_secs(1_319_042_451);
    let local = |time: SystemTime| {
        let time = jiff::Timestamp::try_from(time)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::system());
        cayenchat_model::TimeOfDay::new(time.hour() as u8, time.minute() as u8)
    };
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#b".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
        let id = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(id));
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#b".into(),
                    sender: "bob".into(),
                    text: "now".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: "#b".into(),
                    sender: "bob".into(),
                    text: "alice: from years ago".into(),
                    notice: false,
                    server_time: Some(old),
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
            ],
            Worker::Running,
            cx,
        );
        let b = &chat.state.read(cx).conversations()[1];
        assert_eq!(b.messages[1].text, "alice: from years ago");
        assert!(b.messages[0].sequence < b.messages[1].sequence);
        assert_eq!(b.messages[1].time, local(old));
        assert!(chat.state.read(cx).is_unread(b.id));
        assert_eq!(
            chat.notifier.shown.len(),
            1,
            "an old timestamp does not mute"
        );
    });
}

#[gpui::test]
fn safe_channel_events_keep_messages_and_members_in_the_channel(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("");
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    let channel = "!ABCDEtest";
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: channel.into(),
                }),
                Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                    channel: channel.into(),
                    users: crate::support::members(&["@alice", "bob"]),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                    channel: channel.into(),
                    sender: "bob".into(),
                    text: "hello".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingAccepted {
                    local_id: None,
                    conversation: None,
                    channel: channel.into(),
                    text: "reply".into(),
                    notice: false,
                    action: None,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingAccepted {
                    local_id: None,
                    conversation: None,
                    channel: channel.into(),
                    text: "notice".into(),
                    notice: true,
                    action: None,
                }),
            ],
            Worker::Running,
            cx,
        );
        let conversations = chat.state.read(cx).conversations();
        assert_eq!(conversations.len(), 1);
        let conversation = &conversations[0];
        assert_eq!(conversation.name, channel);
        assert!(chat.state.read(cx).is_active_channel(conversation.id));
        assert_eq!(
            crate::support::labels(&conversation.members),
            ["@alice", "bob"]
        );
        assert_eq!(conversation.messages.len(), 3);
        assert_eq!(conversation.messages[0].text, "hello");
        assert_eq!(conversation.messages[1].text, "reply");
        assert_eq!(conversation.messages[1].sender, "alice");
        assert_eq!(conversation.messages[2].text, "[NOTICE] notice");
        assert!(
            chat.draft_input
                .read(cx)
                .input(Selection::Channel(conversation.id))
                .is_some()
        );
        let id = conversation.id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(id));
        chat.handle_events(
            NetworkId(1),
            vec![Event::Channel(cayenchat_irc_core::ChannelEvent::Parted {
                channel: channel.into(),
            })],
            Worker::Running,
            cx,
        );
        assert!(!chat.state.read(cx).is_active_channel(id));
        assert!(chat.state.read(cx).conversations()[0].members.is_empty());
    });
    cx.run_until_parked();
    // The server and the joined channel.
    assert_eq!(
        chat.read_with(cx, |chat, cx| {
            chat.panes
                .as_ref()
                .unwrap()
                .channel_tree
                .read(cx)
                .list
                .state
                .item_count()
        }),
        2
    );
}

#[gpui::test]
fn events_stay_with_their_server_and_removed_servers_disappear(cx: &mut TestAppContext) {
    use cayenchat_app::ConnectionStatus;
    use cayenchat_irc_core::{Event, WireDirection};
    use std::time::Duration;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.add_server("");
    settings.selected_profile_mut().unwrap().host = "irc.example.org".into();
    settings.selected_profile_mut().unwrap().channels = "#a".into();
    let custom = settings.selected_server.clone();
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    // Tree order: the order the servers were added.
    let (ircnet, custom_net) = (NetworkId(1), NetworkId(2));
    let session_events = |channel: &str, text: &str| {
        vec![
            Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                nickname: "me".into(),
            }),
            Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                channel: channel.into(),
            }),
            Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Wire {
                at: std::time::SystemTime::now(),
                elapsed: Duration::ZERO,
                direction: WireDirection::Received,
                line: text.into(),
            }),
            Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
                channel: channel.into(),
                sender: "bob".into(),
                text: text.into(),
                notice: false,
                server_time: None,
                msgid: None,
                account: None,
                replayed: false,
            }),
        ]
    };
    chat.update(cx, |chat, cx| {
        assert_eq!(chat.state.read(cx).networks().len(), 2);
        assert_eq!(chat.sessions[&custom_net].profile_id, custom);
        chat.handle_events(
            custom_net,
            session_events("#a", "custom"),
            Worker::Running,
            cx,
        );
        chat.handle_events(ircnet, session_events("#a", "ircnet"), Worker::Running, cx);
        fn texts(state: &cayenchat_app::AppState, network: NetworkId) -> Vec<String> {
            state
                .conversations()
                .iter()
                .filter(|c| c.network == network)
                .flat_map(|c| c.messages.iter().map(|m| m.text.clone()))
                .collect()
        }
        // Same channel name on two servers: separate conversations.
        assert_eq!(texts(chat.state.read(cx), custom_net), ["custom"]);
        assert_eq!(texts(chat.state.read(cx), ircnet), ["ircnet"]);
        let wire = |network| {
            chat.state
                .read(cx)
                .server_messages(network)
                .iter()
                .filter(|message| message.sender == cayenchat_app::DIAGNOSTIC_SENDER)
                .collect::<Vec<_>>()
        };
        assert_eq!(wire(custom_net).len(), 1);
        assert_eq!(wire(ircnet).len(), 1);

        // A disconnect on one server leaves the other registered.
        chat.handle_events(
            custom_net,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Disconnected("gone".into()),
            )],
            Worker::Running,
            cx,
        );
        assert!(matches!(
            chat.state.read(cx).status(custom_net),
            Some(ConnectionStatus::Disconnected(_))
        ));
        assert_eq!(
            chat.state.read(cx).status(ircnet),
            Some(&ConnectionStatus::Online)
        );

        // Removing the server from the settings drops it and its state.
        let removed: Vec<_> = chat
            .state
            .read(cx)
            .conversations()
            .iter()
            .filter(|c| c.network == custom_net)
            .map(|c| c.id)
            .collect();
        let mut next = settings.clone();
        next.remove_selected_server();
        chat.apply_servers(next, cx);
        assert_eq!(chat.state.read(cx).networks().len(), 1);
        assert!(!chat.sessions.contains_key(&custom_net));
        assert!(removed.iter().all(|id| {
            chat.draft_input
                .read(cx)
                .input(Selection::Channel(*id))
                .is_none()
        }));
        assert_eq!(texts(chat.state.read(cx), ircnet), ["ircnet"]);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn each_server_that_rejects_a_nickname_gets_its_own_field(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.add_server("");
    settings.selected_profile_mut().unwrap().host = "irc.example.org".into();
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let (first, second) = (NetworkId(1), NetworkId(2));
    let rejected = |nickname: &str| {
        vec![Event::Connection(
            cayenchat_irc_core::ConnectionEvent::NicknameRejected {
                nickname: nickname.into(),
            },
        )]
    };
    chat.update(cx, |chat, cx| {
        chat.handle_events(first, rejected("alice"), Worker::Running, cx);
        chat.handle_events(second, rejected("bob"), Worker::Running, cx);
    });
    cx.run_until_parked();
    let rows = |chat: &ChatWindow, cx: &gpui::App| {
        chat.nick_prompts
            .iter()
            .map(|prompt| {
                (
                    prompt.network,
                    prompt.rejected.clone(),
                    prompt.input.read(cx).text().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        chat.read_with(cx, |chat, cx| rows(chat, cx)),
        [
            (first, "alice".into(), "alice_".into()),
            (second, "bob".into(), "bob_".into())
        ]
    );
    // The first new row has focus; typing goes there, not into the draft.
    cx.simulate_input("x");
    assert_eq!(
        chat.read_with(cx, |chat, cx| rows(chat, cx))[0].2,
        "alice_x"
    );

    // A second rejection on the same server updates its row.
    chat.update(cx, |chat, cx| {
        chat.handle_events(first, rejected("alice_x"), Worker::Running, cx)
    });
    let after = chat.read_with(cx, |chat, cx| rows(chat, cx));
    assert_eq!(after.len(), 2);
    assert_eq!(after[0], (first, "alice_x".into(), "alice_x_".into()));

    // Registration on one server closes only its row.
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            first,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice_x_".into(),
                },
            )],
            Worker::Running,
            cx,
        )
    });
    assert_eq!(
        chat.read_with(cx, |chat, cx| rows(chat, cx)),
        [(second, "bob".into(), "bob_".into())]
    );
}

#[gpui::test]
fn starts_without_servers_and_shows_one_once_added(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        crate::secrets::install_memory(cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(Settings::default(), None, window, cx)
    });
    cx.run_until_parked();
    chat.read_with(cx, |chat, cx| {
        assert!(chat.state.read(cx).networks().is_empty());
        assert_eq!(chat.state.read(cx).selection(), Selection::None);
        assert_eq!(
            chat.panes
                .as_ref()
                .unwrap()
                .channel_tree
                .read(cx)
                .list
                .state
                .item_count(),
            0
        );
        assert!(chat.startup_connections.is_empty());
    });
    // The draft still accepts text and Enter reports that nothing is connected.
    cx.simulate_input("hello");
    cx.dispatch_action(super::SendMessage);
    chat.read_with(cx, |chat, _| assert!(!chat.notices.all().is_empty()));

    let settings = crate::settings_with_channels("#a");
    chat.update(cx, |chat, cx| chat.apply_servers(settings, cx));
    cx.run_until_parked();
    chat.read_with(cx, |chat, cx| {
        assert_eq!(chat.state.read(cx).networks().len(), 1);
        assert_eq!(chat.state.read(cx).networks()[0].name, "irc.ircnet.com");
        assert_eq!(
            chat.panes
                .as_ref()
                .unwrap()
                .channel_tree
                .read(cx)
                .list
                .state
                .item_count(),
            2
        );
    });
}

#[gpui::test]
fn typing_reuses_panes_and_new_messages_redraw_them(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        crate::secrets::install_memory(cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ))
    });
    let settings = crate::settings_with_channels("#a,#b");
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    cx.run_until_parked();
    let (channel, input) = chat.update(cx, |chat, cx| {
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        (channel, chat.draft_for(Selection::Channel(channel), cx))
    });
    cx.update(|window, cx| {
        window.focus(&input.focus_handle(cx), cx);
        window.refresh();
    });
    cx.run_until_parked();
    let rendered = chat.read_with(cx, crate::ChatWindow::pane_renders);
    assert!(rendered >= 4, "panes rendered {rendered} times");
    // The server row and the two configured channels.
    assert_eq!(
        chat.read_with(cx, |chat, cx| {
            chat.panes
                .as_ref()
                .unwrap()
                .channel_tree
                .read(cx)
                .list
                .state
                .item_count()
        }),
        3
    );

    // The first character of a draft redraws the panes once (#1081); every
    // later one must reuse them.
    cx.simulate_input("h");
    cx.run_until_parked();
    let rendered = chat.read_with(cx, crate::ChatWindow::pane_renders);
    cx.simulate_input("ello");
    cx.run_until_parked();
    assert_eq!(
        input.read_with(cx, |input, _| input.text().to_owned()),
        "hello"
    );
    assert_eq!(
        chat.read_with(cx, crate::ChatWindow::pane_renders),
        rendered
    );

    chat.update(cx, |chat, cx| {
        let name = chat.state.read(cx).conversations()[0].name.clone();
        chat.state.as_mut(cx).append_channel_message(
            NetworkId(1),
            &name,
            "bob",
            "hi",
            cayenchat_app::Kind::Message,
            cayenchat_model::Provenance::Live,
        );
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        chat.read_with(cx, crate::ChatWindow::pane_renders),
        rendered + 1,
        "a selected conversation line redraws only its log"
    );
    let rows = chat.read_with(cx, |chat, cx| {
        chat.channel_log.read(cx).lists[&Selection::Channel(channel)]
            .state
            .item_count()
    });
    assert!(rows >= 1);

    // What only the channel log shows redraws it alone: the other three
    // panes stay cached.
    let rendered = chat.read_with(cx, crate::ChatWindow::pane_renders);
    let log = chat.read_with(cx, |chat, _| chat.channel_log.clone());
    log.update(cx, |log, cx| {
        log.url_hover = Some((channel, 0));
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        chat.read_with(cx, crate::ChatWindow::pane_renders),
        rendered + 1,
        "only the channel log redraws"
    );
}

#[gpui::test]
fn the_window_lays_out_at_its_smallest_size_and_recovers(cx: &mut TestAppContext) {
    use super::MIN_WINDOW_SIZE;
    use gpui::px;

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_resize(gpui::size(px(MIN_WINDOW_SIZE.0), px(MIN_WINDOW_SIZE.1)));
    cx.run_until_parked();
    let column = chat
        .read_with(cx, |chat, _| chat.right_column_bounds.get())
        .expect("the column was laid out");
    assert!(f32::from(column.size.width) >= 0. && f32::from(column.size.height) > 0.);
    cx.simulate_resize(gpui::size(px(960.), px(600.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("members-split").is_some());
}

/// Runs the pending work and draws the window, so that what a change put on
/// screen can be found and reached by keys.
fn settle(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

#[gpui::test]
fn quitting_asks_first_only_when_switched_on(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    assert!(!settings.confirm_quit);
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();

    // Off: closing the window opens no question. The callback itself always
    // refuses; the deferred ordinary quit ends the app (`cx.quit()` cannot be
    // observed in the test context, and the test window stays).
    assert!(!cx.simulate_close());
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    chat.read_with(cx, |chat, _| assert!(!chat.quit_prompt_open));

    chat.update(cx, |chat, _| chat.confirm_quit = true);
    let input = chat.read_with(cx, |chat, cx| {
        chat.draft_for(chat.state.read(cx).selection(), cx)
    });
    cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));
    cx.simulate_input("unsent");

    // On: the window stays and one question opens, however often asked.
    assert!(!cx.simulate_close());
    settle(cx);
    assert!(
        !cx.has_pending_prompt(),
        "the question is not a native prompt"
    );
    chat.read_with(cx, |chat, _| assert!(chat.quit_prompt_open));
    assert!(cx.debug_bounds("quit-dialog").is_some());
    assert!(!cx.simulate_close());
    cx.dispatch_action(super::Quit);
    settle(cx);
    // Escape cancels.
    cx.simulate_keystrokes("escape");
    settle(cx);
    chat.read_with(cx, |chat, _| assert!(!chat.quit_prompt_open, "asked once"));

    // Cancelled: the draft and the focus are where they were, and the next
    // request asks again.
    input.read_with(cx, |input, _| assert_eq!(input.text(), "unsent"));
    cx.update(|window, cx| assert!(input.focus_handle(cx).is_focused(window)));
    chat.read_with(cx, |chat, _| assert!(!chat.quit_prompt_open));
    cx.dispatch_action(super::Quit);
    settle(cx);
    chat.read_with(cx, |chat, _| assert!(chat.quit_prompt_open));
    cx.simulate_keystrokes("escape");
    settle(cx);
}

#[gpui::test]
fn quit_from_another_window_asks_in_the_chat_window(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    settings.confirm_quit = true;
    let app = cx.clone();
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();

    // The settings window has no Quit handler, so the action ends up here.
    app.update(crate::request_quit_anywhere);
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| assert!(chat.quit_prompt_open));
    app.update(crate::request_quit_anywhere);
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    chat.read_with(cx, |chat, _| assert!(!chat.quit_prompt_open));
}

#[gpui::test]
fn closing_another_window_during_the_question_keeps_quitting_possible(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    settings.confirm_quit = true;
    let app = cx.clone();
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    // A second window, opened last so that it is the active one, as the
    // settings window is when the user presses Ctrl+Q there.
    let other = app.update(|cx| {
        cx.open_window(gpui::WindowOptions::default(), |_, cx| {
            cx.new(|_| gpui::Empty)
        })
        .unwrap()
    });

    app.update(crate::request_quit_anywhere);
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| assert!(chat.quit_prompt_open));
    // The other window goes away before the question is answered.
    other
        .update(&mut app.clone(), |_, window, _| window.remove_window())
        .unwrap();
    app.update(|_| {});
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    chat.read_with(cx, |chat, _| assert!(!chat.quit_prompt_open));

    // The next request asks again instead of being ignored.
    app.update(crate::request_quit_anywhere);
    settle(cx);
    chat.read_with(cx, |chat, _| assert!(chat.quit_prompt_open));
    cx.simulate_keystrokes("escape");
    settle(cx);
}

#[gpui::test]
fn quit_requested_while_the_chat_window_is_busy_still_asks(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    settings.confirm_quit = true;
    let app = cx.clone();
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();

    // The global handler runs inside the chat window's own event handling
    // when the focused fallback prompt passes Quit on; the window is then
    // borrowed and cannot be updated.
    app.update(|cx| {
        let handle = cx.windows()[0].downcast::<ChatWindow>().unwrap();
        handle
            .update(cx, |_, _, cx| crate::request_quit_anywhere(cx))
            .unwrap();
    });
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| {
        assert!(chat.quit_prompt_open, "asked after the event")
    });

    // Asking again while the question is open and the window is busy neither
    // quits nor opens a second question.
    app.update(|cx| {
        let handle = cx.windows()[0].downcast::<ChatWindow>().unwrap();
        handle
            .update(cx, |_, _, cx| crate::request_quit_anywhere(cx))
            .unwrap();
    });
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    chat.read_with(cx, |chat, _| assert!(!chat.quit_prompt_open));
}

fn quit_dialog_window(
    cx: &mut TestAppContext,
) -> (gpui::Entity<ChatWindow>, &mut gpui::VisualTestContext) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    settings.confirm_quit = true;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    cx.dispatch_action(super::Quit);
    settle(cx);
    (chat, cx)
}

#[gpui::test]
fn quit_question_keeps_enter_and_space_on_cancel(cx: &mut TestAppContext) {
    let (chat, cx) = quit_dialog_window(cx);
    let input = chat.read_with(cx, |chat, cx| {
        chat.draft_for(chat.state.read(cx).selection(), cx)
    });
    // The question is already open; cancel it, then focus the input, which
    // is where the focus must come back to.
    cx.simulate_keystrokes("escape");
    settle(cx);
    cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));

    for key in ["enter", "space"] {
        cx.dispatch_action(super::Quit);
        settle(cx);
        chat.read_with(cx, |chat, _| assert!(chat.quit_prompt_open));
        cx.simulate_keystrokes(key);
        settle(cx);
        chat.read_with(cx, |chat, _| {
            assert!(!chat.quit_prompt_open, "{key} cancels")
        });
        cx.update(|window, cx| assert!(input.focus_handle(cx).is_focused(window)));
    }
}

#[gpui::test]
fn quit_question_quits_only_through_the_confirm_button(cx: &mut TestAppContext) {
    let (chat, cx) = quit_dialog_window(cx);
    let input = chat.read_with(cx, |chat, cx| {
        chat.draft_for(chat.state.read(cx).selection(), cx)
    });
    // Tab goes to the confirm button and a second Tab back to Cancel, where
    // Enter cancels.
    cx.simulate_keystrokes("tab tab enter");
    settle(cx);
    chat.read_with(cx, |chat, _| assert!(!chat.quit_prompt_open));

    // Clicking Cancel cancels; clicking the confirm button quits.
    cx.dispatch_action(super::Quit);
    settle(cx);
    let cancel = cx.debug_bounds("quit-dialog-cancel").unwrap();
    cx.simulate_click(cancel.center(), gpui::Modifiers::none());
    settle(cx);
    chat.read_with(cx, |chat, _| assert!(!chat.quit_prompt_open));
    cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));

    cx.dispatch_action(super::Quit);
    settle(cx);
    let confirm = cx.debug_bounds("quit-dialog-confirm").unwrap();
    cx.simulate_click(confirm.center(), gpui::Modifiers::none());
    settle(cx);
    chat.read_with(cx, |chat, _| assert!(!chat.quit_prompt_open));
    // The test platform ignores `quit`; the focus is the visible difference:
    // cancelling gives it back to the input, quitting does not.
    cx.update(|window, cx| assert!(!input.focus_handle(cx).is_focused(window)));
}

#[gpui::test]
fn quit_question_lays_out_confirm_and_cancel_per_os(cx: &mut TestAppContext) {
    let (_chat, cx) = quit_dialog_window(cx);
    let confirm = cx.debug_bounds("quit-dialog-confirm").unwrap();
    let cancel = cx.debug_bounds("quit-dialog-cancel").unwrap();
    // Windows and Linux: confirm left of Cancel; macOS: the other way round.
    assert_eq!(
        confirm.origin.x < cancel.origin.x,
        !crate::button_order::cancel_first()
    );

    // Both orders, whatever OS the test runs on.
    struct Row(bool);
    impl gpui::Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            crate::button_order::row_with(div().flex(), self.0)
                .child(div().debug_selector(|| "first".into()).child("first"))
                .child(div().debug_selector(|| "second".into()).child("second"))
        }
    }
    for cancel_first in [false, true] {
        let (_, cx) = cx.add_window_view(|_, _| Row(cancel_first));
        let first = cx.debug_bounds("first").unwrap();
        let second = cx.debug_bounds("second").unwrap();
        assert_eq!(first.origin.x > second.origin.x, cancel_first);
    }
}

#[gpui::test]
fn actions_are_kept_as_their_own_text_on_every_path(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{Event, HistoryMessage};

    crate::support::install_test_globals(cx);
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(crate::settings_with_channels("#a"), None, window, cx)
    });
    let channel_message = |text: &str, notice: bool| {
        Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
            channel: "#a".into(),
            sender: "bob".into(),
            text: text.into(),
            notice,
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
                    nickname: "alice".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                Event::History(cayenchat_irc_core::HistoryEvent::HistoryRequested {
                    channel: "#a".into(),
                    resumed: false,
                }),
                channel_message("\u{1}ACTION waves\u{1}", false),
                // No closing U+0001 is still an action.
                channel_message("\u{1}ACTION nods", false),
                // These are not, and keep being shown as they are.
                channel_message("\u{1}ACTION\u{1}", false),
                channel_message("\u{1}ACTIONwaves\u{1}", false),
                channel_message("\u{1}ACTION waves\u{1}", true),
                Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "carol".into(),
                    text: "\u{1}ACTION sighs\u{1}".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingAccepted {
                    local_id: Some(1),
                    conversation: None,
                    channel: "#a".into(),
                    text: "* dances".into(),
                    notice: false,
                    action: Some("dances".into()),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingConfirmed {
                    local_id: 1,
                    text: None,
                    action: Some("dances!".into()),
                    msgid: None,
                    server_time: None,
                }),
            ]
            .into_iter()
            .chain(latest_reply(
                "#a",
                vec![HistoryMessage {
                    sender: "bob".into(),
                    text: "\u{1}ACTION left\u{1}".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                }],
                false,
            ))
            .collect(),
            Worker::Running,
            cx,
        );
        let shown = |conversation: usize| -> Vec<(bool, bool, String)> {
            chat.state.read(cx).conversations()[conversation]
                .messages
                .iter()
                .filter(|message| !message.activity)
                .map(|message| (message.action, message.notice, message.text.clone()))
                .collect()
        };
        assert_eq!(
            shown(0),
            [
                (true, false, "waves".to_owned()),
                (true, false, "nods".to_owned()),
                (false, false, "\u{1}ACTION\u{1}".to_owned()),
                (false, false, "\u{1}ACTIONwaves\u{1}".to_owned()),
                (false, true, "[NOTICE] \u{1}ACTION waves\u{1}".to_owned()),
                (true, false, "dances!".to_owned()),
                (true, false, "left".to_owned()),
            ]
        );
        let private = chat.state.read(cx).conversations().len() - 1;
        assert_eq!(shown(private), [(true, false, "sighs".to_owned())]);
    });
}

#[gpui::test]
fn member_prompt_buttons_follow_the_os_order(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.run_until_parked();
    chat.update_in(cx, |chat, window, cx| {
        let network = chat.selected_network_id(cx).unwrap();
        chat.show_member_prompt(
            network,
            String::new(),
            super::MemberPromptKind::Join,
            gpui::point(gpui::px(50.), gpui::px(50.)),
            window,
            cx,
        );
    });
    settle(cx);
    let submit = cx.debug_bounds("member-prompt-submit").unwrap();
    let cancel = cx.debug_bounds("member-prompt-cancel").unwrap();
    assert_eq!(
        submit.origin.x < cancel.origin.x,
        !crate::button_order::cancel_first()
    );
}

#[gpui::test]
fn quit_question_box_is_no_wider_than_its_content(cx: &mut TestAppContext) {
    let (_chat, cx) = quit_dialog_window(cx);
    let boxed = cx.debug_bounds("quit-dialog-box").unwrap();
    let cancel = cx.debug_bounds("quit-dialog-cancel").unwrap();
    let confirm = cx.debug_bounds("quit-dialog-confirm").unwrap();
    assert!(boxed.size.width <= gpui::px(360.));
    // The short English detail is narrower than the 360 px cap, so the
    // box is narrower than the cap rather than padded out to it.
    assert!(boxed.size.width < gpui::px(360.), "{:?}", boxed.size);
    let buttons_right = cancel.right().max(confirm.right());
    assert!(buttons_right <= boxed.right());
}

#[gpui::test]
fn quit_question_keeps_wrapped_connected_text_inside_its_box(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{Connection, ConnectionConfig};

    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    settings.confirm_quit = true;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    // A connection to a local listener that never registers: only the
    // "connected" wording of the question depends on it.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = listener.local_addr().unwrap().port();
    config.use_tls = false;
    let connection = Connection::connect(config).unwrap();
    chat.update(cx, |chat, _| {
        chat.sessions.get_mut(&NetworkId(1)).unwrap().irc = Some(connection);
    });
    // Narrow enough that the long connected detail cannot stay on one line.
    cx.simulate_resize(gpui::size(gpui::px(300.), gpui::px(400.)));
    cx.run_until_parked();
    cx.dispatch_action(super::Quit);
    settle(cx);

    let boxed = cx.debug_bounds("quit-dialog-box").unwrap();
    let detail = cx.debug_bounds("quit-dialog-detail").unwrap();
    let cancel = cx.debug_bounds("quit-dialog-cancel").unwrap();
    let confirm = cx.debug_bounds("quit-dialog-confirm").unwrap();
    let overlay = cx.debug_bounds("quit-dialog").unwrap();
    assert!(
        boxed.size.width <= overlay.size.width,
        "{:?} in {:?}",
        boxed.size,
        overlay.size
    );
    // The text wrapped onto several lines, and the box grew with it.
    assert!(detail.size.height > gpui::px(30.), "{:?}", detail.size);
    for (name, inner) in [("detail", detail), ("cancel", cancel), ("confirm", confirm)] {
        assert!(
            inner.left() >= boxed.left()
                && inner.right() <= boxed.right()
                && inner.top() >= boxed.top()
                && inner.bottom() <= boxed.bottom(),
            "{name} {inner:?} outside {boxed:?}"
        );
    }
}

#[gpui::test]
fn quit_question_sits_near_the_top_of_the_window(cx: &mut TestAppContext) {
    let (_chat, cx) = quit_dialog_window(cx);
    let overlay = cx.debug_bounds("quit-dialog").unwrap();
    let boxed = cx.debug_bounds("quit-dialog-box").unwrap();
    assert!(boxed.origin.y - overlay.origin.y <= gpui::px(24.));
}

#[gpui::test]
fn the_title_leads_with_the_known_modes_of_the_selected_channel(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        let modes = |label: &str| {
            Event::Channel(cayenchat_irc_core::ChannelEvent::ChannelModes {
                channel: "#a".into(),
                label: label.into(),
            })
        };
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
        let channel = chat.state.read(cx).conversations()[0].id;
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(channel));
        // Unknown modes are left out rather than shown as `[+]`.
        assert!(chat.window_title(cx).starts_with("#a @ "));
        chat.handle_events(NetworkId(1), vec![modes("+snt")], Worker::Running, cx);
        assert!(
            chat.window_title(cx).starts_with("[+snt] #a @ "),
            "{}",
            chat.window_title(cx)
        );
        // Known and empty: no brackets.
        chat.handle_events(NetworkId(1), vec![modes("")], Worker::Running, cx);
        assert!(chat.window_title(cx).starts_with("#a @ "));
        // Leaving forgets the modes.
        chat.handle_events(NetworkId(1), vec![modes("+m")], Worker::Running, cx);
        chat.handle_events(
            NetworkId(1),
            vec![Event::Channel(cayenchat_irc_core::ChannelEvent::Parted {
                channel: "#a".into(),
            })],
            Worker::Running,
            cx,
        );
        assert!(
            !chat.window_title(cx).contains("[+"),
            "{}",
            chat.window_title(cx)
        );
        // A late reply for a channel that is no longer joined is ignored.
        chat.handle_events(NetworkId(1), vec![modes("+m")], Worker::Running, cx);
        assert!(
            !chat.window_title(cx).contains("[+"),
            "{}",
            chat.window_title(cx)
        );
    });
}

#[gpui::test]
fn server_settings_open_the_clicked_server_not_the_selected_one(cx: &mut TestAppContext) {
    use super::ServerMenu;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.add_server("two.example");
    let first = settings.servers[0].id.clone();
    let second = settings.servers[1].id.clone();
    settings.selected_server = first.clone();
    let _file = crate::settings_file::TestFile::with(&settings);
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    for (index, expected) in [(1, &second), (0, &first), (1, &second)] {
        // `cx.update` runs in the chat window; `update_in` would follow the
        // entity to the settings window drawing it.
        cx.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                let before = chat.state.read(cx).selection();
                let network = chat.state.read(cx).networks()[index].id;
                chat.server_menu = Some(ServerMenu {
                    position: gpui::point(gpui::px(10.), gpui::px(10.)),
                    network,
                });
                chat.open_server_settings(window, cx);
                assert!(chat.server_menu.is_none());
                assert_eq!(chat.state.read(cx).selection(), before);
            })
        });
        let (tab, profile) = chat.read_with(cx, |chat, cx| {
            let handle = chat.settings_window.unwrap();
            handle
                .read_with(cx, |settings, _| {
                    (
                        settings.tab,
                        settings.settings.values.selected_server.clone(),
                    )
                })
                .unwrap()
        });
        assert!(tab == crate::settings_window::SettingsTab::Connection);
        assert_eq!(&profile, expected);
    }
}

#[gpui::test]
fn the_regain_setting_reaches_an_automatic_reconnect(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{ConnectionConfig, Event};

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    let on = settings.clone();
    let mut off = settings.clone();
    off.servers[0].regain_ops = false;
    let (chat, cx) =
        cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx));
    chat.update(cx, |chat, cx| {
        let mut config = ConnectionConfig::tls("irc.example".into(), "alice".into(), Vec::new());
        config.regain_ops = true;
        chat.sessions.get_mut(&NetworkId(1)).unwrap().active_config = Some(config);
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "alice".into(),
                }),
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Disconnected(
                    "connection reset".into(),
                )),
            ],
            Worker::Running,
            cx,
        );
        let config = chat.reconnect_config(NetworkId(1), cx).unwrap();
        assert!(config.regain_ops);
        // Switched off in the settings while connected: the reconnect obeys.
        chat.apply_servers(off, cx);
        let config = chat.reconnect_config(NetworkId(1), cx).unwrap();
        assert!(!config.regain_ops);
        chat.apply_servers(on, cx);
        let config = chat.reconnect_config(NetworkId(1), cx).unwrap();
        assert!(config.regain_ops);
    });
}

#[gpui::test]
fn saved_credential_transport_policies_reach_an_automatic_reconnect(cx: &mut TestAppContext) {
    use cayenchat_irc_core::Event;

    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.add_server("irc.example.org");
    settings.language = cayenchat_storage::Language::English;
    settings.servers[0].nickname = "alice".into();
    settings.servers[0].username = "alice".into();
    settings.servers[0].use_tls = true;
    settings.servers[0].verify_tls_certificates = false;
    settings.servers[1].nickname = "bob".into();
    settings.servers[1].username = "bob".into();
    settings.servers[1].allow_plaintext_pass = true;
    let mut safer = settings.clone();
    safer.servers[0].verify_tls_certificates = true;
    safer.servers[1].allow_plaintext_pass = false;
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        for (index, nickname) in ["alice", "bob"].into_iter().enumerate() {
            let network = NetworkId(index as u32 + 1);
            let config = crate::connection_config(
                &settings.servers[index],
                cayenchat_storage::Language::English,
                None,
                None,
            )
            .unwrap();
            assert!(crate::connect_auth::matches_profile(
                &settings.servers[index],
                &config
            ));
            chat.sessions.get_mut(&network).unwrap().active_config = Some(config);
            chat.handle_events(
                network,
                vec![
                    Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                        nickname: nickname.into(),
                    }),
                    Event::Connection(cayenchat_irc_core::ConnectionEvent::Disconnected(
                        "connection reset".into(),
                    )),
                ],
                Worker::Running,
                cx,
            );
        }

        chat.apply_servers(safer.clone(), cx);
        for (index, server) in safer.servers.iter().enumerate().take(2) {
            let network = NetworkId(index as u32 + 1);
            let config = chat.reconnect_config(network, cx).unwrap();
            assert_eq!(
                config.verify_tls_certificates,
                server.verify_tls_certificates
            );
            assert_eq!(config.allow_plaintext_pass, server.allow_plaintext_pass);
            assert!(crate::connect_auth::matches_profile(server, &config));
        }
    });
}

#[gpui::test]
fn quit_question_answered_after_a_failed_settings_save_keeps_the_app_open(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::secrets::install_memory(cx);
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ));
    });
    let mut settings = crate::settings_with_channels("#a");
    settings.language = cayenchat_storage::Language::English;
    settings.confirm_quit = true;
    let file = crate::settings_file::TestFile::with(&settings);
    let app = cx.clone();
    let owner =
        cx.add_window(|window, cx| ChatWindow::with_settings(settings.clone(), None, window, cx));
    let chat = owner.root(cx).unwrap();
    let (form, cx) = cx.add_window_view(|window, cx| {
        super::SettingsWindow::new(owner, settings.clone(), window, cx)
    });
    cx.run_until_parked();

    // The question opens, then a setting is changed and cannot be written.
    app.update(crate::request_quit_anywhere);
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| assert!(chat.quit_prompt_open));
    crate::settings_file::fail_saves(true);
    form.update(cx, |form, _| {
        form.settings.values.notifications.private_messages = false;
    });

    // "Quit" neither quits nor loses the form and the error.
    owner
        .update(&mut app.clone(), |chat, window, cx| {
            chat.answer_quit_dialog(true, window, cx)
        })
        .unwrap();
    form.read_with(cx, |form, _| {
        assert!(form.autosave_error.is_some());
        assert!(!form.settings.values.notifications.private_messages);
    });
    assert_eq!(app.update(|cx| cx.windows().len()), 2);

    // With the file writable again, quitting saves first.
    crate::settings_file::fail_saves(false);
    app.update(crate::request_quit_anywhere);
    cx.run_until_parked();
    chat.read_with(cx, |chat, _| assert!(chat.quit_prompt_open));
    owner
        .update(&mut app.clone(), |chat, window, cx| {
            chat.answer_quit_dialog(true, window, cx)
        })
        .unwrap();
    assert!(
        !crate::settings_file::load()
            .unwrap()
            .unwrap()
            .notifications
            .private_messages
    );
    drop(file);
}

#[gpui::test]
fn nicknames_are_compared_under_the_networks_casemapping(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{CaseMapping, Event};

    crate::support::install_test_globals(cx);
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(crate::settings_with_channels("#a"), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me[m]".into(),
                },
            )],
            Worker::Running,
            cx,
        );
        let net = NetworkId(1);
        // RFC 1459 until the server says otherwise: `me{m}` is us.
        assert!(chat.state.read(cx).is_own_nickname(net, "ME{M}"));
        assert!(
            !chat
                .incoming_context(cx)
                .find_mentions(net, "bob", cayenchat_app::Kind::Message, "hi me{m}")
                .ranges
                .is_empty()
        );
        chat.handle_events(
            net,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::NameRule(CaseMapping::Ascii.rule()),
            )],
            Worker::Running,
            cx,
        );
        // ASCII: `me{m}` is someone else, whose line notifies and whose
        // avatar key is not ours.
        assert!(chat.state.read(cx).is_own_nickname(net, "ME[M]"));
        assert!(!chat.state.read(cx).is_own_nickname(net, "me{m}"));
        assert!(
            chat.incoming_context(cx)
                .find_mentions(net, "bob", cayenchat_app::Kind::Message, "hi me{m}")
                .ranges
                .is_empty()
        );
        assert!(
            !chat
                .incoming_context(cx)
                .find_mentions(net, "me{m}", cayenchat_app::Kind::Message, "hi me[m]")
                .ranges
                .is_empty()
        );
        assert_ne!(
            cayenchat_irc_core::text::nickname_key(chat.state.read(cx).name_rule(net), "me[m]"),
            cayenchat_irc_core::text::nickname_key(chat.state.read(cx).name_rule(net), "me{m}")
        );
    });
}

#[gpui::test]
fn quit_request_from_the_platform_flushes_deferred_work(cx: &mut TestAppContext) {
    // A Dock Quit reaches the app from outside any update, possibly while the
    // platform is idle: work the handler defers must run without another
    // update, or the confirmation would never appear.
    let ran = std::rc::Rc::new(std::cell::Cell::new(false));
    cx.update(|cx| {
        let ran = ran.clone();
        cx.on_quit_request(move |cx| {
            let ran = ran.clone();
            cx.defer(move |_| ran.set(true));
            false
        });
    });
    assert!(!cx.simulate_platform_quit_request());
    assert!(ran.get(), "deferred work runs without another update");
}

/// A channel added to the auto-join list of a server already shown gets its
/// row, and the ID it was given, before any JOIN: the JOIN keeps that ID.
#[gpui::test]
fn a_reloaded_auto_join_name_keeps_its_id_through_the_join(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let network = NetworkId(1);
    chat.update(cx, |chat, cx| {
        let mut next = settings.clone();
        next.servers[0].channels = "#a,#late".into();
        chat.apply_servers(next.clone(), cx);
        let late = chat
            .state
            .read(cx)
            .channel_id(network, "#late")
            .expect("a row");
        // The same list again adds nothing.
        chat.apply_servers(next, cx);
        assert_eq!(chat.state.read(cx).channel_id(network, "#late"), Some(late));
        chat.handle_event(
            network,
            cayenchat_irc_core::Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                channel: "#late".into(),
            }),
            cx,
        );
        assert_eq!(chat.state.read(cx).channel_id(network, "#late"), Some(late));
        assert!(chat.state.read(cx).is_active_channel(late));
    });
}
