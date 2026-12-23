// SPDX-License-Identifier: GPL-3.0-only
use super::{ChatWindow, Worker};
use cayenchat_irc_core::Event;
use cayenchat_model::{ConversationId, NetworkId};
use gpui::{TestAppContext, VisualTestContext};

fn id(state: &cayenchat_app::AppState, name: &str) -> ConversationId {
    state.channel_id(NetworkId(1), name).unwrap()
}

/// Opens the channel menu on `name` and chooses Remove.
fn ask_to_remove(
    chat: &mut ChatWindow,
    name: &str,
    window: &mut gpui::Window,
    cx: &mut gpui::Context<ChatWindow>,
) {
    chat.channel_menu = Some(crate::ChannelMenu {
        position: gpui::point(gpui::px(0.), gpui::px(0.)),
        network: NetworkId(1),
        conversation: id(chat.state.read(cx), name),
        joined: false,
        private: false,
        grouped: false,
        groups_open: false,
    });
    chat.open_remove_channel_prompt(window, cx);
    assert!(chat.channel_menu.is_none());
}

fn new_chat<'a>(
    cx: &'a mut TestAppContext,
    channels: &str,
) -> (
    gpui::Entity<ChatWindow>,
    &'a mut VisualTestContext,
    crate::settings_file::TestFile,
) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels(channels);
    let file = crate::settings_file::TestFile::with(&settings);
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    (chat, cx, file)
}

fn file_channels() -> String {
    crate::settings_file::load()
        .unwrap()
        .unwrap()
        .selected_profile()
        .unwrap()
        .channels
        .clone()
}

#[gpui::test]
fn clearing_a_session_dismisses_all_its_overlapping_prompts(cx: &mut TestAppContext) {
    let (chat, cx, _file) = new_chat(cx, "#a,#b");
    chat.update_in(cx, |chat, window, cx| {
        let channel = id(chat.state.read(cx), "#a");
        let input = chat.draft_for(crate::Selection::Channel(channel), cx);
        ask_to_remove(chat, "#b", window, cx);
        // A paste request queued earlier can arrive over the confirmation.
        chat.open_paste_prompt(&input, "one\ntwo", window, cx);
        assert!(chat.paste_prompt.is_some() && chat.remove_channel_prompt.is_some());
        chat.clear_session_prompts(NetworkId(2));
        assert!(chat.paste_prompt.is_some() && chat.remove_channel_prompt.is_some());
        chat.clear_session_prompts(NetworkId(1));
        assert!(chat.paste_prompt.is_none() && chat.remove_channel_prompt.is_none());
    });
}

#[gpui::test]
fn the_auto_join_choice_is_offered_only_for_listed_channels(cx: &mut TestAppContext) {
    let (chat, cx, _file) = new_chat(cx, "#a,-#B,#c");
    chat.update_in(cx, |chat, window, cx| {
        chat.state
            .as_mut(cx)
            .set_status(NetworkId(1), cayenchat_app::ConnectionStatus::Online);
        // A switched-off entry is not in the tree until joined by hand.
        // Through the Adapter, which names each conversation's settings.
        let events = ["#B", "#d"]
            .into_iter()
            .flat_map(|name| {
                [
                    Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                        channel: name.into(),
                    }),
                    Event::Channel(cayenchat_irc_core::ChannelEvent::Parted {
                        channel: name.into(),
                    }),
                ]
            })
            .collect();
        chat.handle_events(NetworkId(1), events, Worker::Running, cx);
        // Listed off counts as listed.
        ask_to_remove(chat, "#B", window, cx);
        let prompt = chat.remove_channel_prompt.as_ref().unwrap();
        assert!(prompt.listed && !prompt.drop_auto_join);
        chat.close_remove_channel_prompt(window, cx);
        assert!(chat.state.read(cx).channel_id(NetworkId(1), "#B").is_some());

        ask_to_remove(chat, "#d", window, cx);
        assert!(!chat.remove_channel_prompt.as_ref().unwrap().listed);
        // The tick of an unlisted channel cannot change the list.
        chat.toggle_remove_channel_auto_join(cx);
        chat.confirm_remove_channel_prompt(window, cx);
        assert!(chat.remove_channel_prompt.is_none());
        assert!(chat.state.read(cx).channel_id(NetworkId(1), "#d").is_none());
    });
    assert_eq!(file_channels(), "#a,-#B,#c");

    chat.update_in(cx, |chat, window, cx| {
        // Unticked: the channel leaves the tree but stays listed.
        ask_to_remove(chat, "#a", window, cx);
        chat.confirm_remove_channel_prompt(window, cx);
        assert!(chat.state.read(cx).channel_id(NetworkId(1), "#a").is_none());
        // Ticked: the entry is taken out, not switched off.
        ask_to_remove(chat, "#B", window, cx);
        chat.toggle_remove_channel_auto_join(cx);
        chat.confirm_remove_channel_prompt(window, cx);
        assert!(chat.state.read(cx).channel_id(NetworkId(1), "#B").is_none());
        assert_eq!(chat.saved.selected_profile().unwrap().channels, "#a,#c");
    });
    assert_eq!(file_channels(), "#a,#c");

    // A failed save keeps the question and the channel.
    crate::settings_file::fail_saves(true);
    chat.update_in(cx, |chat, window, cx| {
        ask_to_remove(chat, "#c", window, cx);
        chat.toggle_remove_channel_auto_join(cx);
        chat.confirm_remove_channel_prompt(window, cx);
        assert!(chat.remove_channel_prompt.as_ref().unwrap().error.is_some());
        assert!(chat.state.read(cx).channel_id(NetworkId(1), "#c").is_some());
        chat.close_remove_channel_prompt(window, cx);
    });
    crate::settings_file::fail_saves(false);
}

#[gpui::test]
fn removing_a_joined_channel_parts_it_and_forgets_its_place(cx: &mut TestAppContext) {
    let (chat, cx, _file) = new_chat(cx, "#a,#b");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config =
        cayenchat_irc_core::ConnectionConfig::tls("127.0.0.1".into(), "me".into(), Vec::new());
    config.port = listener.local_addr().unwrap().port();
    config.use_tls = false;
    let connection = cayenchat_irc_core::Connection::connect(config.clone()).unwrap();
    chat.update(cx, |chat, cx| {
        let session = chat.sessions.get_mut(&NetworkId(1)).unwrap();
        session.irc = Some(connection);
        session.active_config = Some(config);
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
                    channel: "#c".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
    });
    chat.update_in(cx, |chat, window, cx| {
        let c = id(chat.state.read(cx), "#c");
        chat.state
            .as_mut(cx)
            .move_conversation(c, cayenchat_app::MoveTo::First);
        let group = chat.state.as_mut(cx).create_group("g").unwrap();
        assert!(chat.state.as_mut(cx).move_to_group(c, group, None));
        chat.state
            .as_mut(cx)
            .dispatch(cayenchat_app::Command::SelectChannel(c));
        chat.save_channel_layout(Some(NetworkId(1)), cx);
        assert!(
            chat.state
                .read(cx)
                .channel_order(NetworkId(1))
                .contains(&"#c".to_owned())
        );

        ask_to_remove(chat, "#c", window, cx);
        chat.confirm_remove_channel_prompt(window, cx);
        // PART was sent; the row is gone from the tree, its order and group.
        assert!(
            chat.sessions[&NetworkId(1)]
                .pending_parts
                .contains_key("#c")
        );
        assert!(chat.state.read(cx).channel_id(NetworkId(1), "#c").is_none());
        assert!(
            !chat
                .state
                .read(cx)
                .channel_order(NetworkId(1))
                .contains(&"#c".to_owned())
        );
        assert!(chat.state.read(cx).group(group).unwrap().members.is_empty());
        assert!(chat.channel_orders.groups[0].members.is_empty());
        assert_eq!(
            chat.state.read(cx).selection(),
            cayenchat_app::Selection::Server(NetworkId(1))
        );
        assert!(
            chat.draft_input
                .read(cx)
                .input(cayenchat_app::Selection::Channel(c))
                .is_none()
        );

        // A channel not joined is removed without a PART.
        ask_to_remove(chat, "#b", window, cx);
        chat.confirm_remove_channel_prompt(window, cx);
        assert!(
            !chat.sessions[&NetworkId(1)]
                .pending_parts
                .contains_key("#b")
        );
        assert!(chat.state.read(cx).channel_id(NetworkId(1), "#b").is_none());
    });
    // The server's answer to the PART does not bring the row back.
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![Event::Channel(cayenchat_irc_core::ChannelEvent::Parted {
                channel: "#c".into(),
            })],
            Worker::Running,
            cx,
        );
        assert!(chat.state.read(cx).channel_id(NetworkId(1), "#c").is_none());
    });
}

#[test]
fn auto_join_entries_are_matched_under_the_case_mapping_and_taken_out() {
    use crate::channel_settings_dialog::{auto_join_listed, remove_auto_join};
    use cayenchat_irc_core::CaseMapping;
    let mut profile = crate::settings_with_channels("#a,-#Foo[1],#b")
        .selected_profile()
        .unwrap()
        .clone();
    let rfc = CaseMapping::Rfc1459.rule();
    let same = |rule: cayenchat_model::names::NameRule, channel: &'static str| {
        move |name: &str| rule.same(name, channel)
    };
    assert!(auto_join_listed(&profile, same(rfc, "#foo{1}")));
    assert!(!auto_join_listed(
        &profile,
        same(CaseMapping::Ascii.rule(), "#foo{1}")
    ));
    assert!(!remove_auto_join(&mut profile, same(rfc, "#c")));
    assert_eq!(profile.channels, "#a,-#Foo[1],#b");
    assert!(remove_auto_join(&mut profile, same(rfc, "#FOO{1}")));
    assert_eq!(profile.channels, "#a,#b");
    assert!(remove_auto_join(&mut profile, same(rfc, "#A")));
    assert!(remove_auto_join(&mut profile, same(rfc, "#b")));
    assert_eq!(profile.channels, "");
}

/// Joins `#room{` under RFC1459 and then `#room[` under ASCII, so the two
/// conversations share the configured name `#room[` (D128). Returns their IDs.
fn join_a_and_b(
    chat: &mut ChatWindow,
    cx: &mut gpui::Context<ChatWindow>,
) -> (ConversationId, ConversationId) {
    use cayenchat_irc_core::{CaseMapping, ChannelEvent, ConnectionEvent};
    let joined = |channel: &str| {
        Event::Channel(ChannelEvent::Joined {
            channel: channel.into(),
        })
    };
    let rule = |mapping: CaseMapping| Event::Connection(ConnectionEvent::NameRule(mapping.rule()));
    chat.state
        .as_mut(cx)
        .set_status(NetworkId(1), cayenchat_app::ConnectionStatus::Online);
    let events = vec![
        rule(CaseMapping::Rfc1459),
        joined("#room{"),
        rule(CaseMapping::Ascii),
        joined("#room["),
    ];
    chat.handle_events(NetworkId(1), events, Worker::Running, cx);
    let network = NetworkId(1);
    let a = chat
        .conversation_ids
        .joined_channel(chat.state.read(cx), network, "#room{");
    let b = chat
        .conversation_ids
        .joined_channel(chat.state.read(cx), network, "#room[");
    (a.unwrap(), b.unwrap())
}

fn ask_to_remove_id(
    chat: &mut ChatWindow,
    conversation: ConversationId,
    window: &mut gpui::Window,
    cx: &mut gpui::Context<ChatWindow>,
) {
    chat.channel_menu = Some(crate::ChannelMenu {
        position: gpui::point(gpui::px(0.), gpui::px(0.)),
        network: NetworkId(1),
        conversation,
        joined: false,
        private: false,
        grouped: false,
        groups_open: false,
    });
    chat.open_remove_channel_prompt(window, cx);
}

/// A and B share the registered name `#room[`. Removing A with its
/// auto-join entry ticked must not take B's, which is the only one listed.
#[gpui::test]
fn removing_a_leaves_the_only_entry_which_belongs_to_b(cx: &mut TestAppContext) {
    let (chat, cx, _file) = new_chat(cx, "#room[");
    chat.update_in(cx, |chat, window, cx| {
        let (a, b) = join_a_and_b(chat, cx);
        assert_ne!(a, b);
        ask_to_remove_id(chat, a, window, cx);
        // A's name matches no entry, so no checkbox is offered.
        assert!(!chat.remove_channel_prompt.as_ref().unwrap().listed);
        chat.toggle_remove_channel_auto_join(cx);
        chat.confirm_remove_channel_prompt(window, cx);
        assert!(chat.state.read(cx).conversation(a).is_none());
        assert!(chat.state.read(cx).conversation(b).is_some());
    });
    assert_eq!(file_channels(), "#room[");
}

/// With both names listed, removing A takes `#room{` only.
#[gpui::test]
fn removing_a_takes_only_its_own_entry_when_both_are_listed(cx: &mut TestAppContext) {
    let (chat, cx, _file) = new_chat(cx, "#room[,#room{");
    chat.update_in(cx, |chat, window, cx| {
        let (a, b) = join_a_and_b(chat, cx);
        ask_to_remove_id(chat, a, window, cx);
        assert!(chat.remove_channel_prompt.as_ref().unwrap().listed);
        chat.toggle_remove_channel_auto_join(cx);
        chat.confirm_remove_channel_prompt(window, cx);
        assert!(chat.state.read(cx).conversation(a).is_none());
        assert!(chat.state.read(cx).conversation(b).is_some());
    });
    assert_eq!(file_channels(), "#room[");
}

/// `/charset` and the channel settings window of A write A's own entry, not
/// the `#room[` entry B holds, and read B's values for B only.
#[gpui::test]
fn channel_settings_of_a_never_touch_the_entry_of_b(cx: &mut TestAppContext) {
    use crate::channel_settings_dialog::{Choices, apply_auto_join, apply_charsets};
    let (chat, cx, _file) = new_chat(cx, "#room[");
    chat.update_in(cx, |chat, _window, cx| {
        let (a, b) = join_a_and_b(chat, cx);
        let network = NetworkId(1);
        let (a_name, a_rule) = chat.channel_settings_target(network, a, cx).unwrap();
        let (b_name, _) = chat.channel_settings_target(network, b, cx).unwrap();
        assert_eq!(a_name, "#room{");
        assert_eq!(b_name, "#room[");
        // Under ASCII the two spellings differ already; once the server's
        // rule makes them equal, their entries are matched exactly.
        assert_ne!(a_rule, cayenchat_model::names::NameRule::EXACT);
        let rfc = cayenchat_irc_core::CaseMapping::Rfc1459.rule();
        chat.handle_events(
            network,
            vec![Event::Connection(
                cayenchat_irc_core::ConnectionEvent::NameRule(rfc),
            )],
            Worker::Running,
            cx,
        );
        let (a2, a_rule) = chat.channel_settings_target(network, a, cx).unwrap();
        let (b2, b_rule) = chat.channel_settings_target(network, b, cx).unwrap();
        assert_eq!((a2.as_str(), b2.as_str()), ("#room{", "#room["));
        assert_eq!(a_rule, cayenchat_model::names::NameRule::EXACT);
        assert_eq!(b_rule, cayenchat_model::names::NameRule::EXACT);
        let mut profile = crate::settings_with_channels("#room[")
            .selected_profile()
            .unwrap()
            .clone();
        let utf8 = Some(cayenchat_storage::TextEncoding::Utf8);
        let choices = Choices {
            enabled: true,
            decode: utf8,
            encode: utf8,
            char_refs: None,
        };
        // A starts with nothing of B's; its auto-join choice is its own.
        assert!(!Choices::of(&profile, &a_name, a_rule).enabled);
        assert!(Choices::of(&profile, &b_name, b_rule).enabled);
        apply_charsets(&mut profile, &a_name, a_rule, choices, false, &chat.i18n).unwrap();
        assert!(Choices::of(&profile, &b_name, b_rule).decode.is_none());
        assert_eq!(Choices::of(&profile, &a_name, a_rule).decode, utf8);
        apply_auto_join(&mut profile, &a_name, a_rule, true);
        assert_eq!(profile.channels, "#room[,#room{");
        apply_auto_join(&mut profile, &a_name, a_rule, false);
        assert!(Choices::of(&profile, &b_name, b_rule).enabled);
    });
}

/// A topic prompt opened on A, which was then left while B came to answer to
/// the same spelling, is refused instead of reaching B.
#[gpui::test]
fn a_topic_prompt_opened_on_a_is_refused_after_a_left(cx: &mut TestAppContext) {
    use cayenchat_irc_core::{CaseMapping, ChannelEvent, ConnectionEvent};
    let (chat, cx, _file) = new_chat(cx, "#room[");
    chat.update_in(cx, |chat, window, cx| {
        let (a, _b) = join_a_and_b(chat, cx);
        let shown = chat
            .conversation_ids
            .send_channel_name(NetworkId(1), a)
            .unwrap()
            .to_owned();
        chat.show_member_prompt(
            NetworkId(1),
            shown,
            crate::MemberPromptKind::Topic,
            gpui::point(gpui::px(0.), gpui::px(0.)),
            window,
            cx,
        );
        chat.member_prompt.as_mut().unwrap().channel = Some(a);
        let events = vec![
            Event::Channel(ChannelEvent::Parted {
                channel: "#room{".into(),
            }),
            Event::Connection(ConnectionEvent::NameRule(CaseMapping::Rfc1459.rule())),
        ];
        chat.handle_events(NetworkId(1), events, Worker::Running, cx);
        chat.member_prompt
            .as_ref()
            .unwrap()
            .input
            .update(cx, |input, cx| input.set_text("stale topic", cx));
        chat.submit_member_prompt(window, cx);
        assert_eq!(
            chat.prompt_feedback.as_deref(),
            Some(chat.i18n.text(crate::localization::Key::WaitJoin).as_str())
        );
        assert!(chat.member_prompt.is_some());
    });
}

/// A settings window opened on A no longer saves once B has taken the entry
/// A was opened with, and A keeps its own entry after it left.
#[gpui::test]
fn a_settings_window_opened_on_a_is_stale_once_b_exists_and_a_keeps_its_name_after_leaving(
    cx: &mut TestAppContext,
) {
    use cayenchat_irc_core::{CaseMapping, ChannelEvent, ConnectionEvent};
    let (chat, cx, _file) = new_chat(cx, "#room[");
    chat.update_in(cx, |chat, _window, cx| {
        let network = NetworkId(1);
        let joined = |channel: &str| {
            Event::Channel(ChannelEvent::Joined {
                channel: channel.into(),
            })
        };
        let rule =
            |mapping: CaseMapping| Event::Connection(ConnectionEvent::NameRule(mapping.rule()));
        chat.state
            .as_mut(cx)
            .set_status(network, cayenchat_app::ConnectionStatus::Online);
        chat.handle_events(
            network,
            vec![rule(CaseMapping::Rfc1459), joined("#room{")],
            Worker::Running,
            cx,
        );
        let a = chat
            .conversation_ids
            .joined_channel(chat.state.read(cx), network, "#room{")
            .unwrap();
        let (name, mapping) = chat.channel_settings_target(network, a, cx).unwrap();
        let opened = Some((network, a));
        assert!(chat.channel_settings_current(&name, mapping, opened, cx));
        // B appears under another rule; the window's entry is not A's alone.
        chat.handle_events(
            network,
            vec![rule(CaseMapping::Ascii), joined("#room[")],
            Worker::Running,
            cx,
        );
        assert!(!chat.channel_settings_current(&name, mapping, opened, cx));
        // A window opened from the settings list names no conversation.
        assert!(chat.channel_settings_current(&name, mapping, None, cx));

        // After A leaves, its settings still resolve to its own spelling.
        chat.handle_events(
            network,
            vec![Event::Channel(ChannelEvent::Parted {
                channel: "#room{".into(),
            })],
            Worker::Running,
            cx,
        );
        let (left, _) = chat.channel_settings_target(network, a, cx).unwrap();
        assert_eq!(left, "#room{");
    });
}
