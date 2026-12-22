// SPDX-License-Identifier: GPL-3.0-only
use super::{ChatWindow, Worker};
use crate::member_list::{MEMBER_CTCP_ITEMS, MemberMenu};
use cayenchat_irc_core::Event;
use cayenchat_model::NetworkId;
use gpui::{App, TestAppContext, point, px};

fn open(chat: &ChatWindow, menu: MemberMenu, cx: &mut App) {
    chat.member_list
        .update(cx, |list, _| list.menu = Some(menu));
}

fn menu(chat: &ChatWindow, cx: &App) -> Option<MemberMenu> {
    chat.member_list.read(cx).menu.clone()
}

#[gpui::test]
fn right_click_on_self_closes_the_peer_menu(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let network = NetworkId(1);
    chat.update(cx, |chat, cx| {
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
        let peer = MemberMenu {
            position: point(px(0.), px(0.)),
            network,
            conversation: chat.state.read(cx).channel_id(network, "#a").unwrap(),
            nickname: "bob".into(),
            channel: "bob".into(),
            private: true,
            group: Vec::new(),
            ctcp_open: false,
        };
        open(chat, peer, cx);
        // The peer keeps their menu; a channel is never ours to refuse.
        assert!(!chat.right_click_on_self(true, network, "bob", cx));
        assert!(!chat.right_click_on_self(false, network, "alice", cx));
        assert!(menu(chat, cx).is_some());
        // Our own row closes it.
        assert!(chat.right_click_on_self(true, network, "Alice", cx));
        assert!(menu(chat, cx).is_none());
    });
}

#[gpui::test]
fn ctcp_submenu_opens_and_closes_without_closing_the_menu(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        let channel = MemberMenu {
            position: point(px(0.), px(0.)),
            network: NetworkId(1),
            conversation: chat.state.read(cx).channel_id(NetworkId(1), "#a").unwrap(),
            nickname: "bob".into(),
            channel: "#a".into(),
            private: false,
            group: Vec::new(),
            ctcp_open: false,
        };
        open(chat, channel, cx);
        chat.set_member_ctcp_open(true, cx);
        assert!(menu(chat, cx).unwrap().ctcp_open);
        chat.set_member_ctcp_open(false, cx);
        assert!(!menu(chat, cx).unwrap().ctcp_open);
    });
    assert_eq!(
        MEMBER_CTCP_ITEMS.map(|(_, tag)| tag),
        ["PING", "TIME", "VERSION", "USERINFO", "CLIENTINFO"]
    );
}

/// A message or invite prompt opened on a channel member stops sending once
/// they are gone, even when someone else has taken the nickname since.
#[gpui::test]
fn a_member_prompt_does_not_reach_a_later_holder_of_the_nickname(cx: &mut TestAppContext) {
    use super::MemberPromptKind::{Invite, PrivateMessage};
    use crate::localization::Key;
    use cayenchat_irc_core::{ChannelActivityKind, ChannelEvent, RosterEvent};
    use cayenchat_model::MemberChange;
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let network = NetworkId(1);
    let names = |users: &[&str]| {
        Event::Roster(RosterEvent::Names {
            channel: "#a".into(),
            users: crate::support::members(users),
        })
    };
    let activity = |actor: &str, kind, change| {
        Event::Roster(RosterEvent::ChannelActivity {
            channel: "#a".into(),
            actor: actor.into(),
            kind,
            server_time: None,
            replayed: false,
            members: vec![change],
        })
    };
    let left = |nickname: &str| {
        activity(
            nickname,
            ChannelActivityKind::Left { reason: None },
            MemberChange::Left {
                nickname: nickname.into(),
            },
        )
    };
    let joined = || {
        activity(
            "alice",
            ChannelActivityKind::Joined { mask: None },
            MemberChange::Joined {
                nickname: "alice".into(),
            },
        )
    };
    let renamed = activity(
        "alice",
        ChannelActivityKind::NickChanged { to: "carol".into() },
        MemberChange::Renamed {
            from: "alice".into(),
            to: "carol".into(),
        },
    );
    chat.update_in(cx, |chat, window, cx| {
        chat.handle_events(
            network,
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                names(&["me", "alice", "bob"]),
            ],
            Worker::Running,
            cx,
        );
        let conversation = chat.state.read(cx).channel_id(network, "#a").unwrap();
        let member = MemberMenu {
            position: point(px(0.), px(0.)),
            network,
            conversation,
            nickname: "alice".into(),
            channel: "#a".into(),
            private: false,
            group: Vec::new(),
            ctcp_open: false,
        };
        let gone = chat.i18n.text(Key::MemberLeft);
        let lost = || {
            use cayenchat_irc_core::ConnectionEvent;
            vec![
                Event::Connection(ConnectionEvent::Disconnected("lost".into())),
                Event::Connection(ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
            ]
        };
        let cases = [
            (PrivateMessage, vec![left("bob")], false),
            (PrivateMessage, vec![left("alice"), joined()], true),
            (Invite, vec![left("alice"), joined()], true),
            (PrivateMessage, vec![renamed], true),
            // The roster in between is never applied, but alice was gone from it.
            (
                Invite,
                vec![names(&["me", "bob"]), names(&["me", "alice", "bob"])],
                true,
            ),
            // We left: who is listed on a rejoin is not known to be the same.
            (
                PrivateMessage,
                vec![Event::Channel(ChannelEvent::OwnParted {
                    channel: "#a".into(),
                    actor: "me".into(),
                    reason: None,
                    server_time: None,
                })],
                true,
            ),
            // The next connection's rosters may list someone else as alice.
            (PrivateMessage, lost(), true),
            (Invite, lost(), true),
        ];
        for (kind, batch, refused) in cases {
            open(chat, member.clone(), cx);
            chat.open_member_prompt(kind, window, cx);
            let input = chat.member_prompt.as_ref().unwrap().input.clone();
            input.update(cx, |input, cx| input.set_text("#other", cx));
            chat.handle_events(network, batch, Worker::Running, cx);
            chat.handle_events(
                network,
                vec![names(&["me", "alice", "bob"])],
                Worker::Running,
                cx,
            );
            chat.submit_member_prompt(window, cx);
            let prompt = chat.member_prompt.as_ref().expect("the prompt stays open");
            assert_eq!(prompt.member_left, refused);
            assert_eq!(chat.prompt_feedback.as_ref() == Some(&gone), refused);
        }

        open(chat, member.clone(), cx);
        chat.open_member_prompt(PrivateMessage, window, cx);
        // Another network's connection ending says nothing about this roster.
        chat.handle_events(NetworkId(2), lost(), Worker::Running, cx);
        assert!(!chat.member_prompt.as_ref().unwrap().member_left);
        // A reconnect asked for while connected drops the old connection
        // without its end being reported. Port 0 fails at validation.
        let mut config =
            cayenchat_irc_core::ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec![]);
        config.port = 0;
        chat.start_reconnect_with(network, config, false, cx);
        chat.submit_member_prompt(window, cx);
        assert!(
            chat.member_prompt
                .as_ref()
                .is_some_and(|prompt| prompt.member_left)
        );
        assert_eq!(chat.prompt_feedback.as_ref(), Some(&gone));
    });
}

/// The private-message prompt of a peer menu goes only to the person the
/// conversation still means: after a rename collision the old row is history
/// only, and the nickname now belongs to someone else.
#[gpui::test]
fn a_member_menu_message_is_refused_once_a_rename_took_the_peer_name(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{MessageEvent, RosterEvent};
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let network = NetworkId(1);
    let pm = |sender: &str| {
        Event::Message(MessageEvent::PrivateMessage {
            sender: sender.into(),
            text: "hi".into(),
            notice: false,
            server_time: None,
            msgid: None,
            account: None,
            replayed: false,
        })
    };
    chat.update_in(cx, |chat, window, cx| {
        chat.handle_events(
            network,
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                pm("bob"),
                pm("alice"),
            ],
            Worker::Running,
            cx,
        );
        let old_bob = chat.state.read(cx).private_id(network, "bob").unwrap();
        let peer = MemberMenu {
            position: point(px(0.), px(0.)),
            network,
            conversation: old_bob,
            nickname: "bob".into(),
            channel: "bob".into(),
            private: true,
            group: Vec::new(),
            ctcp_open: false,
        };
        open(chat, peer, cx);
        chat.open_member_prompt(super::MemberPromptKind::PrivateMessage, window, cx);
        assert_eq!(chat.member_prompt.as_ref().unwrap().peer, Some(old_bob));
        // Alice takes the nickname; the old bob's row is history only.
        chat.handle_event(
            network,
            Event::Roster(RosterEvent::UserNickChanged {
                from: "alice".into(),
                to: "bob".into(),
            }),
            cx,
        );
        assert_eq!(chat.conversation_ids.peer_name(network, old_bob), None);
        chat.member_prompt
            .as_ref()
            .unwrap()
            .input
            .update(cx, |input, cx| input.set_text("secret", cx));
        chat.submit_member_prompt(window, cx);
        assert!(chat.member_prompt.is_some(), "the prompt stays open");
        assert!(chat.prompt_feedback.is_some());

        // The same menu opened after the collision must also keep the old ID;
        // dropping it would disable the send-time check.
        chat.member_prompt = None;
        open(
            chat,
            MemberMenu {
                position: point(px(0.), px(0.)),
                network,
                conversation: old_bob,
                nickname: "bob".into(),
                channel: "bob".into(),
                private: true,
                group: Vec::new(),
                ctcp_open: false,
            },
            cx,
        );
        chat.open_member_prompt(super::MemberPromptKind::PrivateMessage, window, cx);
        assert_eq!(chat.member_prompt.as_ref().unwrap().peer, Some(old_bob));
        chat.submit_member_prompt(window, cx);
        assert!(chat.member_prompt.is_some());
        assert!(chat.prompt_feedback.is_some());
    });
}

/// A menu about one member ends when they leave: someone else taking the
/// nickname must not receive what the old menu does.
#[gpui::test]
fn a_member_menu_closes_when_its_member_leaves(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{ChannelActivityKind, ChannelEvent, RosterEvent};
    use cayenchat_model::MemberChange;
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let network = NetworkId(1);
    let names = |users: &[&str]| {
        Event::Roster(RosterEvent::Names {
            channel: "#a".into(),
            users: crate::support::members(users),
        })
    };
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
    let left = |nickname: &str| {
        activity(
            ChannelActivityKind::Left { reason: None },
            MemberChange::Left {
                nickname: nickname.into(),
            },
        )
    };
    let joined = || {
        activity(
            ChannelActivityKind::Joined { mask: None },
            MemberChange::Joined {
                nickname: "alice".into(),
            },
        )
    };
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            network,
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(ChannelEvent::Joined {
                    channel: "#a".into(),
                }),
                names(&["me", "alice", "bob"]),
            ],
            Worker::Running,
            cx,
        );
        let conversation = chat.state.read(cx).channel_id(network, "#a").unwrap();
        let single = MemberMenu {
            position: point(px(0.), px(0.)),
            network,
            conversation,
            nickname: "alice".into(),
            channel: "#a".into(),
            private: false,
            group: Vec::new(),
            ctcp_open: false,
        };
        let mut run = |chat: &mut ChatWindow, menu: &MemberMenu, batch: Vec<Event>| {
            open(chat, menu.clone(), cx);
            chat.handle_events(network, batch, Worker::Running, cx);
            let open = self::menu(chat, cx).is_some();
            chat.handle_events(
                network,
                vec![names(&["me", "alice", "bob"])],
                Worker::Running,
                cx,
            );
            open
        };

        assert!(run(chat, &single, vec![left("bob")]), "someone else left");
        assert!(!run(chat, &single, vec![left("alice"), joined()]));
        // The roster in between is never applied, but she was gone from it.
        assert!(!run(
            chat,
            &single,
            vec![names(&["me", "bob"]), names(&["me", "alice", "bob"])],
        ));
        // A group menu acts on whoever is still chosen instead.
        let group = MemberMenu {
            group: vec!["alice".into(), "bob".into()],
            ..single.clone()
        };
        assert!(run(chat, &group, vec![left("alice"), joined()]));
        // We left: who is listed on a rejoin is not known to be the same.
        assert!(!run(
            chat,
            &single,
            vec![Event::Channel(ChannelEvent::OwnParted {
                channel: "#a".into(),
                actor: "me".into(),
                reason: None,
                server_time: None,
            })],
        ));
    });
}
