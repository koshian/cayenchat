// SPDX-License-Identifier: GPL-3.0-only
//! The two folding settings of the channel tree (#2129).
use cayenchat_app::{Command, Selection};
use cayenchat_model::{ConversationId, NetworkId};
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::ChatWindow;
use crate::tree_view::TreeRow;

const ONE: NetworkId = NetworkId(1);
const TWO: NetworkId = NetworkId(2);

/// Two servers with `#a,#b` and `#c,#d`.
fn open_chat(
    hide_selected: bool,
    only_selected_server: bool,
    cx: &mut TestAppContext,
) -> (Entity<ChatWindow>, &mut VisualTestContext) {
    let mut settings = crate::settings_with_channels("#a,#b");
    settings
        .add_server(cayenchat_storage::PRESETS[1].host)
        .channels = "#c,#d".into();
    settings.collapse_selected_channel = hide_selected;
    settings.expand_selected_server_only = only_selected_server;
    crate::support::window(&settings, cx)
}

fn channel(
    chat: &Entity<ChatWindow>,
    network: NetworkId,
    name: &str,
    cx: &mut VisualTestContext,
) -> ConversationId {
    chat.read_with(cx, |chat, cx| {
        chat.state.read(cx).channel_id(network, name).unwrap()
    })
}

fn dispatch(chat: &Entity<ChatWindow>, command: Command<'static>, cx: &mut VisualTestContext) {
    chat.update_in(cx, |chat, window, cx| chat.dispatch(command, window, cx));
    cx.run_until_parked();
}

fn toggle(chat: &Entity<ChatWindow>, network: NetworkId, cx: &mut VisualTestContext) {
    chat.update(cx, |chat, cx| chat.toggle_server(network, cx));
    cx.run_until_parked();
}

/// The rows of the tree: `S` a server, `G` a group, else the channel's name.
fn rows(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> String {
    chat.read_with(cx, |chat, cx| {
        let tree = chat.panes.as_ref().unwrap().channel_tree.read(cx);
        tree.data
            .rows
            .iter()
            .map(|row| match *row {
                TreeRow::Server(..) => "S".into(),
                TreeRow::Group(..) => "G".into(),
                TreeRow::NewGroup => "new".into(),
                TreeRow::Channel(id, _) => {
                    chat.state.read(cx).conversation(id).unwrap().name.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    })
}

fn collapsed(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> [bool; 2] {
    chat.read_with(cx, |chat, _| {
        [ONE, TWO].map(|network| chat.server_collapsed(network))
    })
}

#[gpui::test]
fn folding_a_server_hides_the_selected_channel_only_when_asked(cx: &mut TestAppContext) {
    for hide in [false, true] {
        for only in [false, true] {
            let (chat, cx) = open_chat(hide, only, cx);
            let b = channel(&chat, ONE, "#b", cx);
            dispatch(&chat, Command::SelectChannel(b), cx);
            toggle(&chat, ONE, cx);
            let expected = if hide { "S S #c #d" } else { "S #b S #c #d" };
            assert_eq!(rows(&chat, cx), expected, "{hide} {only}");
            // Folding neither moves the selection nor reopens.
            chat.read_with(cx, |chat, cx| {
                assert_eq!(chat.state.read(cx).selection(), Selection::Channel(b));
            });
            toggle(&chat, ONE, cx);
            assert_eq!(rows(&chat, cx), "S #a #b S #c #d");
        }
    }
}

#[gpui::test]
fn a_selection_moving_elsewhere_follows_both_settings(cx: &mut TestAppContext) {
    for (hide, only, expected) in [
        (false, false, "S S #c"),
        (true, false, "S S #c #d"),
        (false, true, "S S #c #d"),
        (true, true, "S S #c #d"),
    ] {
        let (chat, cx) = open_chat(hide, only, cx);
        let b = channel(&chat, ONE, "#b", cx);
        dispatch(&chat, Command::SelectChannel(b), cx);
        chat.update(cx, |chat, cx| chat.set_all_headings_collapsed(true, cx));
        cx.run_until_parked();
        let c = channel(&chat, TWO, "#c", cx);
        dispatch(&chat, Command::SelectChannel(c), cx);
        assert_eq!(rows(&chat, cx), expected, "{hide} {only}");

        // A move within the server opens it only to show a hidden row.
        toggle(&chat, TWO, cx);
        if !collapsed(&chat, cx)[1] {
            toggle(&chat, TWO, cx);
        }
        dispatch(&chat, Command::SelectChannelAt(1), cx);
        assert_eq!(collapsed(&chat, cx)[1], !hide, "{hide} {only}");
    }
}

#[gpui::test]
fn only_a_server_switch_folds_the_other_servers(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(false, true, cx);
    // At the start nothing has switched.
    assert_eq!(collapsed(&chat, cx), [false, false]);
    dispatch(&chat, Command::SelectServer(TWO), cx);
    assert_eq!(collapsed(&chat, cx), [true, false]);
    // A server opened by hand stays open until the next switch.
    toggle(&chat, ONE, cx);
    let d = channel(&chat, TWO, "#d", cx);
    dispatch(&chat, Command::SelectChannel(d), cx);
    chat.update(cx, |chat, cx| {
        let a = chat.state.read(cx).channel_id(ONE, "#a").unwrap();
        chat.state.as_mut(cx).mark_unread(a);
    });
    cx.run_until_parked();
    assert_eq!(collapsed(&chat, cx), [false, false]);
    dispatch(&chat, Command::SelectServer(ONE), cx);
    assert_eq!(collapsed(&chat, cx), [false, true]);
}

#[gpui::test]
fn a_grouped_channel_switches_by_its_own_server(cx: &mut TestAppContext) {
    for hide in [false, true] {
        let (chat, cx) = open_chat(hide, true, cx);
        let a = channel(&chat, ONE, "#a", cx);
        chat.update(cx, |chat, cx| {
            chat.run_command(
                Command::CreateGroup {
                    name: "g",
                    first: a,
                },
                cx,
            );
            chat.set_all_headings_collapsed(true, cx);
        });
        dispatch(&chat, Command::SelectServer(TWO), cx);
        dispatch(&chat, Command::SelectChannel(a), cx);
        assert_eq!(collapsed(&chat, cx), [false, true]);
        assert_eq!(rows(&chat, cx), "G #a S #b S", "{hide}");
        let folded = chat.read_with(cx, |chat, cx| chat.state.read(cx).groups()[0].collapsed);
        assert_eq!(folded, !hide);
    }
}

#[gpui::test]
fn list_keys_start_from_the_heading_that_hides_the_selection(cx: &mut TestAppContext) {
    use crate::tree_view::KeyCommand;
    use cayenchat_ui_common::list_keys::ListKey;

    let (chat, cx) = open_chat(true, false, cx);
    let b = channel(&chat, ONE, "#b", cx);
    dispatch(&chat, Command::SelectChannel(b), cx);
    toggle(&chat, ONE, cx);
    let tree = chat.read_with(cx, |chat, _| {
        chat.panes.as_ref().unwrap().channel_tree.clone()
    });
    let command = |key, cx: &mut VisualTestContext| {
        tree.read_with(cx, |tree, _| {
            tree.key_command(key)
                .map(|KeyCommand { command, .. }| command)
        })
    };
    assert!(matches!(
        command(ListKey::Activate, cx),
        Some(Command::SelectChannel(id)) if id == b
    ));
    assert!(matches!(
        command(ListKey::Next, cx),
        Some(Command::SelectServer(TWO))
    ));
    assert!(command(ListKey::Previous, cx).is_none());
}
