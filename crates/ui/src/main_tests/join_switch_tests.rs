// SPDX-License-Identifier: GPL-3.0-only
use super::{ChatWindow, Worker};
use cayenchat_irc_core::{ChannelActivityKind, Event};
use cayenchat_model::NetworkId;
use gpui::{TestAppContext, VisualTestContext};

fn install_globals(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
}

fn joined(channel: &str) -> Event {
    Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
        channel: channel.into(),
    })
}

fn events(
    chat: &gpui::Entity<ChatWindow>,
    cx: &mut VisualTestContext,
    network: NetworkId,
    batch: Vec<Event>,
) {
    chat.update(cx, |chat, cx| {
        chat.handle_events(network, batch, Worker::Running, cx);
    });
    cx.run_until_parked();
}

fn typed(
    chat: &gpui::Entity<ChatWindow>,
    cx: &mut VisualTestContext,
    network: NetworkId,
    command: &str,
) -> Option<u64> {
    chat.update_in(cx, |chat, window, cx| {
        use cayenchat_runtime::send;
        let selection = chat.state.update(cx, |state, _| {
            send::reserve_joins(
                state,
                cayenchat_app::ViewId::PRIMARY,
                &chat.conversation_ids,
                network,
                send::join_command_channels(command),
            )
        });
        if let Some(id) = selection.select {
            chat.dispatch(cayenchat_app::Command::SelectChannel(id), window, cx);
        }
        selection.request_id
    })
}

fn selected_name(chat: &gpui::Entity<ChatWindow>, cx: &mut VisualTestContext) -> Option<String> {
    chat.update(cx, |chat, cx| {
        chat.state
            .read(cx)
            .selected_channel()
            .map(|c| c.name.clone())
    })
}

fn setup<'a>(
    cx: &'a mut TestAppContext,
    channels: &'a str,
) -> (gpui::Entity<ChatWindow>, &'a mut VisualTestContext) {
    install_globals(cx);
    let settings = crate::settings_with_channels(channels);
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    events(&chat, cx, NetworkId(1), vec![joined("#a")]);
    chat.update(cx, |chat, cx| {
        let a = chat.state.read(cx).channel_id(NetworkId(1), "#a").unwrap();
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(a));
    });
    (chat, cx)
}

#[gpui::test]
fn a_typed_join_selects_the_channel_once_the_join_is_confirmed(cx: &mut TestAppContext) {
    let (chat, cx) = setup(cx, "#a");
    typed(&chat, cx, NetworkId(1), "/join #new");
    // Sending alone changes nothing.
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#a"));
    events(&chat, cx, NetworkId(1), vec![joined("#NEW")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#NEW"));
}

#[gpui::test]
fn a_refused_join_keeps_the_view(cx: &mut TestAppContext) {
    let (chat, cx) = setup(cx, "#a");
    typed(&chat, cx, NetworkId(1), "/join #full");
    events(
        &chat,
        cx,
        NetworkId(1),
        vec![Event::Roster(
            cayenchat_irc_core::RosterEvent::ChannelActivity {
                channel: "#full".into(),
                actor: String::new(),
                kind: ChannelActivityKind::JoinFailed {
                    reason: "full".into(),
                    bad_key: false,
                    banned: false,
                },
                server_time: None,
                replayed: false,
                members: Vec::new(),
            },
        )],
    );
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#a"));
    // A later confirmation (say, an auto-join) no longer selects it.
    events(&chat, cx, NetworkId(1), vec![joined("#full")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#a"));
}

#[gpui::test]
fn joins_nobody_asked_for_never_switch(cx: &mut TestAppContext) {
    let (chat, cx) = setup(cx, "#a");
    events(&chat, cx, NetworkId(1), vec![joined("#auto")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#a"));
    // A command that is not a join does not arm anything either.
    typed(&chat, cx, NetworkId(1), "/part #a");
    typed(&chat, cx, NetworkId(1), "hello #b");
    events(&chat, cx, NetworkId(1), vec![joined("#b")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#a"));
}

#[gpui::test]
fn a_join_of_a_channel_already_joined_selects_it_at_once(cx: &mut TestAppContext) {
    let (chat, cx) = setup(cx, "#a,#b");
    events(&chat, cx, NetworkId(1), vec![joined("#b")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#a"));
    typed(&chat, cx, NetworkId(1), "/join #B");
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#b"));
    assert!(chat.update(cx, |chat, cx| {
        chat.state.read(cx).join_switch(NetworkId(1)).is_none()
    }));
}

#[gpui::test]
fn several_channels_end_on_the_last_one_joined(cx: &mut TestAppContext) {
    let (chat, cx) = setup(cx, "#a");
    typed(&chat, cx, NetworkId(1), "/join #x,#y,#z");
    events(&chat, cx, NetworkId(1), vec![joined("#x"), joined("#y")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#y"));
    // #z is refused: the view stays on the last one that worked.
    events(
        &chat,
        cx,
        NetworkId(1),
        vec![Event::Roster(
            cayenchat_irc_core::RosterEvent::ChannelActivity {
                channel: "#z".into(),
                actor: String::new(),
                kind: ChannelActivityKind::JoinFailed {
                    reason: "banned".into(),
                    bad_key: false,
                    banned: false,
                },
                server_time: None,
                replayed: false,
                members: Vec::new(),
            },
        )],
    );
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#y"));
    assert!(chat.update(cx, |chat, cx| {
        chat.state.read(cx).join_switch(NetworkId(1)).is_none()
    }));
}

#[gpui::test]
fn a_view_the_user_chose_meanwhile_is_kept(cx: &mut TestAppContext) {
    let (chat, cx) = setup(cx, "#a,#b");
    typed(&chat, cx, NetworkId(1), "/join #new");
    chat.update(cx, |chat, cx| {
        let b = chat.state.read(cx).channel_id(NetworkId(1), "#b").unwrap();
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(b));
    });
    events(&chat, cx, NetworkId(1), vec![joined("#new")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#b"));
}

#[gpui::test]
fn a_command_without_parsed_join_channels_does_not_reuse_an_earlier_request_id(
    cx: &mut TestAppContext,
) {
    let (chat, cx) = setup(cx, "#a");
    typed(&chat, cx, NetworkId(1), "/join #earlier");
    let earlier = chat.update(cx, |chat, cx| {
        chat.state
            .read(cx)
            .join_switch(NetworkId(1))
            .unwrap()
            .request_id
    });

    assert_eq!(typed(&chat, cx, NetworkId(1), "/part #other"), None);
    chat.update(cx, |chat, cx| {
        assert_eq!(
            chat.state
                .read(cx)
                .join_switch(NetworkId(1))
                .unwrap()
                .request_id,
            earlier
        );
    });
}

#[gpui::test]
fn a_reconnect_forgets_the_request(cx: &mut TestAppContext) {
    let (chat, cx) = setup(cx, "#a");
    typed(&chat, cx, NetworkId(1), "/join #new");
    events(
        &chat,
        cx,
        NetworkId(1),
        vec![Event::Connection(
            cayenchat_irc_core::ConnectionEvent::Registered {
                nickname: "me".into(),
            },
        )],
    );
    events(&chat, cx, NetworkId(1), vec![joined("#new")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#a"));
}

#[gpui::test]
fn the_same_channel_name_on_another_network_is_not_confused(cx: &mut TestAppContext) {
    install_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.add_server("irc.example.org").channels = "#a".into();
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    events(&chat, cx, NetworkId(1), vec![joined("#a")]);
    events(&chat, cx, NetworkId(2), vec![joined("#a")]);
    let before = chat.update(cx, |chat, cx| chat.state.read(cx).selection());
    typed(&chat, cx, NetworkId(1), "/join #shared");
    // The other network joining a channel of that name is not our request.
    events(&chat, cx, NetworkId(2), vec![joined("#shared")]);
    assert_eq!(
        chat.update(cx, |chat, cx| chat.state.read(cx).selection()),
        before
    );
    events(&chat, cx, NetworkId(1), vec![joined("#shared")]);
    let (network, name) = chat.update(cx, |chat, cx| {
        let channel = chat.state.read(cx).selected_channel().unwrap();
        (channel.network, channel.name.clone())
    });
    assert_eq!((network, name.as_str()), (NetworkId(1), "#shared"));
}

fn replayed(channel: &str) -> Vec<Event> {
    vec![Event::Roster(
        cayenchat_irc_core::RosterEvent::ChannelActivity {
            channel: channel.into(),
            actor: "me".into(),
            kind: ChannelActivityKind::Joined { mask: None },
            server_time: None,
            replayed: true,
            members: Vec::new(),
        },
    )]
}

fn refused(channel: &str) -> Event {
    Event::Roster(cayenchat_irc_core::RosterEvent::ChannelActivity {
        channel: channel.into(),
        actor: String::new(),
        kind: ChannelActivityKind::JoinFailed {
            reason: "banned".into(),
            bad_key: false,
            banned: false,
        },
        server_time: None,
        replayed: false,
        members: Vec::new(),
    })
}

#[gpui::test]
fn a_replayed_join_neither_switches_nor_uses_up_the_request(cx: &mut TestAppContext) {
    let (chat, cx) = setup(cx, "#a");
    typed(&chat, cx, NetworkId(1), "/join #replay");
    events(&chat, cx, NetworkId(1), replayed("#replay"));
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#a"));
    // The server then refuses: the view stays where it was.
    events(&chat, cx, NetworkId(1), vec![refused("#replay")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#a"));

    // History first, then the real success: only the real one switches.
    typed(&chat, cx, NetworkId(1), "/join #real");
    events(&chat, cx, NetworkId(1), replayed("#real"));
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#a"));
    events(&chat, cx, NetworkId(1), vec![joined("#real")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#real"));
}

#[gpui::test]
fn a_replayed_join_on_another_network_does_not_disturb_a_real_one(cx: &mut TestAppContext) {
    install_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.add_server("irc.example.org").channels = "#a".into();
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    events(&chat, cx, NetworkId(1), vec![joined("#a")]);
    events(&chat, cx, NetworkId(2), vec![joined("#a")]);
    chat.update(cx, |chat, cx| {
        let a = chat.state.read(cx).channel_id(NetworkId(1), "#a").unwrap();
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(a));
    });
    typed(&chat, cx, NetworkId(1), "/join #x");
    typed(&chat, cx, NetworkId(2), "/join #y");
    // Network 1's history join, network 2's real join, then more history of
    // network 1: events of different networks interleave freely.
    events(&chat, cx, NetworkId(1), replayed("#x"));
    events(&chat, cx, NetworkId(2), vec![joined("#y")]);
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#y"));
    events(&chat, cx, NetworkId(1), replayed("#x"));
    assert_eq!(selected_name(&chat, cx).as_deref(), Some("#y"));
}
