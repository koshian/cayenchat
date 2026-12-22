// SPDX-License-Identifier: GPL-3.0-only
use cayenchat_app::{Command, MoveTo, Parent, Selection};
use gpui::{App, Entity, TestAppContext, VisualTestContext};

use super::ChatWindow;
use crate::tree_view::TreeRow;

fn open_chat(cx: &mut TestAppContext) -> (Entity<ChatWindow>, &mut VisualTestContext) {
    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a,#b");
    settings
        .add_server(cayenchat_storage::PRESETS[1].host)
        .channels = "#a,#c".into();
    cx.add_window_view(|window, cx| ChatWindow::with_settings(settings, None, window, cx))
}

fn open_menu(
    chat: &mut ChatWindow,
    cx: &App,
    name: &str,
    network: u32,
) -> cayenchat_model::ConversationId {
    let id = chat
        .state
        .read(cx)
        .channel_id(cayenchat_model::NetworkId(network), name)
        .unwrap();
    chat.channel_menu = Some(crate::ChannelMenu {
        position: gpui::point(gpui::px(0.), gpui::px(0.)),
        network: cayenchat_model::NetworkId(network),
        conversation: id,
        joined: true,
        private: false,
        grouped: false,
        groups_open: true,
    });
    id
}

fn channel_rows(chat: &ChatWindow, cx: &App) -> Vec<String> {
    chat.panes
        .as_ref()
        .unwrap()
        .channel_tree
        .read(cx)
        .data
        .rows
        .iter()
        .map(|row| match *row {
            TreeRow::Server(..) => "server".into(),
            TreeRow::Group(..) => "group".into(),
            TreeRow::NewGroup => "new".into(),
            TreeRow::Channel(id, at) => {
                format!(
                    "{}@{at}",
                    chat.state.read(cx).conversation(id).unwrap().name
                )
            }
        })
        .collect()
}

#[gpui::test]
fn a_new_group_is_named_in_the_tree_and_cancel_changes_nothing(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let a = open_menu(chat, cx, "#a", 1);
        chat.begin_new_group(window, cx);
        // Nothing exists before Enter.
        assert!(chat.state.read(cx).groups().is_empty());
        assert!(
            chat.panes
                .as_ref()
                .unwrap()
                .channel_tree
                .read(cx)
                .group_edit
                .is_some()
        );
        chat.cancel_group_edit(window, cx);
        assert!(
            chat.panes
                .as_ref()
                .unwrap()
                .channel_tree
                .read(cx)
                .group_edit
                .is_none()
        );
        assert!(chat.state.read(cx).groups().is_empty());
        assert_eq!(
            chat.state.read(cx).display_parent(a),
            Some(Parent::Server(cayenchat_model::NetworkId(1)))
        );

        open_menu(chat, cx, "#a", 1);
        chat.begin_new_group(window, cx);
        // An empty name keeps the field open.
        chat.commit_group_edit(window, cx);
        assert!(
            chat.panes
                .as_ref()
                .unwrap()
                .channel_tree
                .read(cx)
                .group_edit
                .is_some()
        );
        let input = chat
            .panes
            .as_ref()
            .unwrap()
            .channel_tree
            .read(cx)
            .group_edit
            .as_ref()
            .unwrap()
            .input
            .clone();
        input.update(cx, |input, cx| input.set_text("daily", cx));
        chat.commit_group_edit(window, cx);
        assert!(
            chat.panes
                .as_ref()
                .unwrap()
                .channel_tree
                .read(cx)
                .group_edit
                .is_none()
        );
        assert_eq!(chat.state.read(cx).groups()[0].name, "daily");
        assert!(matches!(
            chat.state.read(cx).display_parent(a),
            Some(Parent::Group(_))
        ));
    });
}

#[gpui::test]
fn groups_mix_servers_and_the_numbers_follow_the_rows(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("channel-order.json");
    chat.update_in(cx, |chat, _, cx| {
        chat.order_file = Some(file.clone());
        let group = chat.state.as_mut(cx).create_group("daily").unwrap();
        let c = chat
            .state
            .read(cx)
            .channel_id(cayenchat_model::NetworkId(2), "#c")
            .unwrap();
        let a = chat
            .state
            .read(cx)
            .channel_id(cayenchat_model::NetworkId(1), "#a")
            .unwrap();
        chat.state.as_mut(cx).move_to_group(c, group, None);
        chat.state.as_mut(cx).move_to_group(a, group, None);
        chat.save_channel_layout(None, cx);

        chat.state.as_mut(cx).dispatch(Command::SelectChannel(c));
        chat.state.as_mut(cx).dispatch(Command::SelectChannelAt(1));
        assert_eq!(chat.state.read(cx).selection(), Selection::Channel(a));
        chat.move_conversation(a, MoveTo::First, cx);
        chat.state.as_mut(cx).dispatch(Command::SelectChannelAt(0));
        assert_eq!(chat.state.read(cx).selection(), Selection::Channel(a));
    });
    cx.update(|window, _| window.refresh());
    chat.read_with(cx, |chat, cx| {
        assert_eq!(
            channel_rows(chat, cx),
            ["group", "#a@0", "#c@1", "server", "#b@0", "server", "#a@0"]
        );
    });
    // A restart reads the same place back, for the channel of either server.
    chat.update(cx, |chat, cx| {
        let saved = cayenchat_storage::order::load_orders_from(&file);
        assert_eq!(saved.groups.len(), 1);
        assert_eq!(saved.groups[0].members.len(), 2);
        chat.channel_orders = saved;
        chat.state.as_mut(cx).set_groups(Vec::new());
        chat.restore_channel_groups(cx);
        let group = &chat.state.read(cx).groups()[0];
        assert_eq!(group.name, "daily");
        assert_eq!(group.members.len(), 2);
        assert_eq!(group.members[0].key, "#a");
    });
}

#[gpui::test]
fn deleting_a_group_asks_when_it_holds_channels_and_returns_them(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    chat.update_in(cx, |chat, window, cx| {
        let group = chat.state.as_mut(cx).create_group("g").unwrap();
        let a = chat
            .state
            .read(cx)
            .channel_id(cayenchat_model::NetworkId(1), "#a")
            .unwrap();
        // An empty group goes at once.
        chat.open_group_menu(group, gpui::point(gpui::px(0.), gpui::px(0.)), window, cx);
        chat.delete_group_from_menu(cx);
        assert!(chat.state.read(cx).groups().is_empty());

        let group = chat.state.as_mut(cx).create_group("g").unwrap();
        chat.state.as_mut(cx).move_to_group(a, group, None);
        chat.open_group_menu(group, gpui::point(gpui::px(0.), gpui::px(0.)), window, cx);
        chat.delete_group_from_menu(cx);
        assert!(chat.group_menu.as_ref().unwrap().confirming);
        assert_eq!(chat.state.read(cx).groups().len(), 1);
        chat.delete_group_from_menu(cx);
        assert!(chat.state.read(cx).groups().is_empty());
        assert_eq!(
            chat.state.read(cx).display_parent(a),
            Some(Parent::Server(cayenchat_model::NetworkId(1)))
        );
    });
}

/// `storage` cannot depend on `app`, so each keeps its own group limits; they
/// must stay equal.
#[test]
fn storage_and_app_share_the_group_limits() {
    assert_eq!(
        cayenchat_storage::order::MAX_GROUPS,
        cayenchat_app::groups::MAX_GROUPS
    );
    assert_eq!(
        cayenchat_storage::order::MAX_GROUP_MEMBERS,
        cayenchat_app::groups::MAX_GROUP_MEMBERS
    );
    assert_eq!(
        cayenchat_storage::order::MAX_GROUP_NAME_CHARS,
        cayenchat_app::groups::MAX_GROUP_NAME_CHARS
    );
}

#[gpui::test]
fn a_server_folds_its_channels_and_the_state_survives_a_restart(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("channel-order.json");
    let (one, two) = (cayenchat_model::NetworkId(1), cayenchat_model::NetworkId(2));
    let group = chat.update_in(cx, |chat, _, cx| {
        chat.order_file = Some(file.clone());
        let group = chat.state.as_mut(cx).create_group("daily").unwrap();
        let c = chat.state.read(cx).channel_id(two, "#c").unwrap();
        chat.state.as_mut(cx).move_to_group(c, group, None);
        chat.state.as_mut(cx).dispatch(Command::SelectServer(one));
        chat.toggle_server(one, cx);
        group
    });
    cx.update(|window, _| window.refresh());
    chat.read_with(cx, |chat, cx| {
        // Only the server's rows go; the group and the other server stay.
        assert_eq!(
            channel_rows(chat, cx),
            ["group", "#c@0", "server", "server", "#a@0"]
        );
        assert!(chat.server_collapsed(one) && !chat.server_collapsed(two));
        assert!(!chat.state.read(cx).group(group).unwrap().collapsed);
    });
    // The numbers, the selection and the channels themselves are unchanged.
    chat.update_in(cx, |chat, _, cx| {
        chat.state.as_mut(cx).dispatch(Command::SelectChannelAt(1));
        let b = chat.state.read(cx).channel_id(one, "#b").unwrap();
        assert_eq!(chat.state.read(cx).selection(), Selection::Channel(b));
    });
    cx.update(|window, _| window.refresh());
    chat.read_with(cx, |chat, cx| {
        // The selected channel stays visible in the folded server.
        assert_eq!(
            channel_rows(chat, cx),
            ["group", "#c@0", "server", "#b@1", "server", "#a@0"]
        );
    });
    // A restart folds the same server; a profile that is gone is forgotten.
    chat.update_in(cx, |chat, _, cx| {
        let saved = cayenchat_storage::order::load_orders_from(&file);
        assert_eq!(saved.collapsed_servers.len(), 1);
        chat.channel_orders = Default::default();
        assert!(!chat.server_collapsed(one));
        chat.channel_orders = saved;
        assert!(chat.server_collapsed(one) && !chat.server_collapsed(two));
        chat.toggle_server(one, cx);
        assert!(!chat.server_collapsed(one));
    });
    let saved = cayenchat_storage::order::load_orders_from(&file);
    assert!(saved.collapsed_servers.is_empty());
}

fn server_marks(chat: &ChatWindow, cx: &App) -> Vec<(bool, bool)> {
    chat.panes
        .as_ref()
        .unwrap()
        .channel_tree
        .read(cx)
        .data
        .rows
        .iter()
        .filter_map(|row| match *row {
            TreeRow::Server(_, marks) => Some((marks.unread, marks.highlighted)),
            _ => None,
        })
        .collect()
}

fn server_unread_flags(chat: &ChatWindow, cx: &App) -> Vec<bool> {
    server_marks(chat, cx).into_iter().map(|(u, _)| u).collect()
}

#[gpui::test]
fn only_unread_headings_are_bold(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    let (one, two) = (cayenchat_model::NetworkId(1), cayenchat_model::NetworkId(2));
    let (a, c, group) = chat.update_in(cx, |chat, _, cx| {
        let a = chat.state.read(cx).channel_id(one, "#a").unwrap();
        let c = chat.state.read(cx).channel_id(two, "#c").unwrap();
        chat.state.as_mut(cx).dispatch(Command::SelectServer(one));
        (a, c, chat.state.as_mut(cx).create_group("daily").unwrap())
    });
    let refresh = |cx: &mut VisualTestContext| cx.update(|window, _| window.refresh());
    refresh(cx);
    chat.read_with(cx, |chat, cx| {
        assert_eq!(server_unread_flags(chat, cx), [false, false])
    });
    // Unread under a server makes only that heading bold, even folded.
    chat.update_in(cx, |chat, _, cx| {
        chat.state.as_mut(cx).mark_unread(a);
        chat.toggle_server(one, cx);
    });
    refresh(cx);
    chat.read_with(cx, |chat, cx| {
        assert_eq!(server_unread_flags(chat, cx), [true, false])
    });
    // Reading it puts the weight back.
    chat.update_in(cx, |chat, _, cx| {
        chat.state.as_mut(cx).dispatch(Command::SelectChannelAt(0))
    });
    refresh(cx);
    chat.read_with(cx, |chat, cx| {
        assert_eq!(server_unread_flags(chat, cx), [false, false])
    });
    // Unread in a group leaves the origin server alone; the group shows it.
    chat.update_in(cx, |chat, _, cx| {
        chat.state.as_mut(cx).move_to_group(c, group, None);
        chat.state.as_mut(cx).mark_unread(c);
    });
    refresh(cx);
    chat.read_with(cx, |chat, cx| {
        assert_eq!(server_unread_flags(chat, cx), [false, false]);
        assert!(chat.state.read(cx).heading_marks(&[c]).unread);
    });
}

#[gpui::test]
fn a_folded_server_heading_shows_a_mention_under_it(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    let (one, two) = (cayenchat_model::NetworkId(1), cayenchat_model::NetworkId(2));
    let (c, group) = chat.update_in(cx, |chat, _, cx| {
        let c = chat.state.read(cx).channel_id(two, "#c").unwrap();
        chat.state.as_mut(cx).dispatch(Command::SelectServer(one));
        (c, chat.state.as_mut(cx).create_group("daily").unwrap())
    });
    let refresh = |cx: &mut VisualTestContext| cx.update(|window, _| window.refresh());
    // Unread alone is bold, not highlighted, even folded.
    chat.update_in(cx, |chat, _, cx| {
        chat.state.as_mut(cx).mark_unread(c);
        chat.toggle_server(two, cx);
    });
    refresh(cx);
    chat.read_with(cx, |chat, cx| {
        assert_eq!(server_marks(chat, cx), [(false, false), (true, false)])
    });
    // A mention highlights the folded heading.
    chat.update_in(cx, |chat, _, cx| {
        chat.state.as_mut(cx).mark_highlighted(two, "#c")
    });
    refresh(cx);
    chat.read_with(cx, |chat, cx| {
        assert_eq!(server_marks(chat, cx), [(false, false), (true, true)])
    });
    // Moved into a group, the mention is counted on the group heading only.
    chat.update_in(cx, |chat, _, cx| {
        chat.state.as_mut(cx).move_to_group(c, group, None);
    });
    refresh(cx);
    chat.read_with(cx, |chat, cx| {
        assert_eq!(server_marks(chat, cx), [(false, false), (false, false)]);
        let group_marks = chat
            .panes
            .as_ref()
            .unwrap()
            .channel_tree
            .read(cx)
            .data
            .rows
            .iter()
            .find_map(|row| match *row {
                TreeRow::Group(_, marks) => Some(marks),
                _ => None,
            });
        let marks = group_marks.unwrap();
        assert!(marks.unread && marks.highlighted);
    });
}

#[gpui::test]
fn the_heading_shortcuts_fold_what_the_mouse_folds(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("channel-order.json");
    let (one, two) = (cayenchat_model::NetworkId(1), cayenchat_model::NetworkId(2));
    chat.update_in(cx, |chat, _, cx| {
        chat.order_file = Some(file.clone());
        let group = chat.state.as_mut(cx).create_group("daily").unwrap();
        let c = chat.state.read(cx).channel_id(two, "#c").unwrap();
        chat.state.as_mut(cx).move_to_group(c, group, None);
        // A channel in a group: the group is the heading.
        chat.state.as_mut(cx).dispatch(Command::SelectChannel(c));
        assert_eq!(chat.selected_heading(cx), Some(Parent::Group(group)));
        chat.toggle_selected_heading(cx);
        assert!(chat.state.read(cx).group(group).unwrap().collapsed);
        assert!(!chat.server_collapsed(two));
        // The selection stays on the channel inside the folded group.
        assert_eq!(chat.state.read(cx).selection(), Selection::Channel(c));
        chat.toggle_selected_heading(cx);
        assert!(!chat.state.read(cx).group(group).unwrap().collapsed);
        // A channel directly under a server: that server.
        let a = chat.state.read(cx).channel_id(one, "#a").unwrap();
        chat.state.as_mut(cx).dispatch(Command::SelectChannel(a));
        assert_eq!(chat.selected_heading(cx), Some(Parent::Server(one)));
        chat.toggle_selected_heading(cx);
        assert!(chat.server_collapsed(one) && !chat.server_collapsed(two));
        assert_eq!(chat.state.read(cx).selection(), Selection::Channel(a));
        chat.toggle_selected_heading(cx);
        assert!(!chat.server_collapsed(one));
        // The server itself.
        chat.state.as_mut(cx).dispatch(Command::SelectServer(two));
        assert_eq!(chat.selected_heading(cx), Some(Parent::Server(two)));
        chat.toggle_selected_heading(cx);
        assert!(chat.server_collapsed(two));
        chat.toggle_selected_heading(cx);
        // Fold all, then open all; both are saved.
        chat.set_all_headings_collapsed(true, cx);
        assert!(chat.server_collapsed(one) && chat.server_collapsed(two));
        assert!(chat.state.read(cx).group(group).unwrap().collapsed);
        assert_eq!(chat.state.read(cx).selection(), Selection::Server(two));
        let saved = cayenchat_storage::order::load_orders_from(&file);
        assert_eq!(saved.collapsed_servers.len(), 2);
        assert!(saved.groups[0].collapsed);
        chat.set_all_headings_collapsed(false, cx);
        assert!(!chat.server_collapsed(one) && !chat.server_collapsed(two));
        assert!(!chat.state.read(cx).group(group).unwrap().collapsed);
        let saved = cayenchat_storage::order::load_orders_from(&file);
        assert!(saved.collapsed_servers.is_empty() && !saved.groups[0].collapsed);
    });
}

#[gpui::test]
fn folding_all_notifies_state_once_only_when_groups_change(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    chat.update(cx, |chat, cx| {
        let mut state = chat.state.as_mut(cx);
        state.create_group("daily").unwrap();
        state.create_group("weekly").unwrap();
    });
    cx.run_until_parked();
    let changes = std::rc::Rc::new(std::cell::Cell::new(0));
    let _watch = chat.update(cx, |chat, cx| {
        let changes = changes.clone();
        cx.observe(&chat.state, move |_, _, _| changes.set(changes.get() + 1))
    });
    for (collapsed, expected) in [(true, 1), (true, 1), (false, 2), (false, 2)] {
        chat.update(cx, |chat, cx| {
            chat.set_all_headings_collapsed(collapsed, cx)
        });
        cx.run_until_parked();
        assert_eq!(changes.get(), expected);
    }
}
