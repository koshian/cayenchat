// SPDX-License-Identifier: GPL-3.0-only
use std::sync::Arc;

use cayenchat_app::{Command, Selection};
use cayenchat_storage::{CredentialBackendKind, CredentialStore, credentials::MemoryBackend};
use gpui::{Entity, TestAppContext, VisualTestContext, px};

use super::{ChatWindow, secrets, settings_with_channels};

const CHANNELS: usize = 150;

fn open_chat(cx: &mut TestAppContext) -> (Entity<ChatWindow>, &mut VisualTestContext) {
    let store =
        CredentialStore::with_backend(Arc::new(MemoryBackend::new(CredentialBackendKind::System)));
    cx.update(|cx| {
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(secrets::Credentials(store));
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ))
    });
    let channels = (0..CHANNELS)
        .map(|n| format!("#c{n:03}"))
        .collect::<Vec<_>>()
        .join(",");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings_with_channels(&channels), None, window, cx)
    });
    settle(cx);
    (chat, cx)
}

fn settle(cx: &mut VisualTestContext) {
    // One draw only: further frames must come from the implementation.
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

/// Whether the selected row lies fully inside the tree's viewport.
fn selection_visible(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> bool {
    chat.read_with(cx, |chat, cx| {
        let selection = chat.state.read(cx).selection();
        let tree = chat.panes.as_ref().unwrap().channel_tree.read(cx);
        let at = tree
            .data
            .rows
            .iter()
            .position(|row| match *row {
                crate::tree_view::TreeRow::Server(id, _) => selection == Selection::Server(id),
                crate::tree_view::TreeRow::Channel(id, _) => selection == Selection::Channel(id),
                crate::tree_view::TreeRow::Group(..) | crate::tree_view::TreeRow::NewGroup => false,
            })
            .expect("selected row");
        let view = tree.list.state.viewport_bounds();
        tree.list.state.bounds_for_item(at).is_some_and(|b| {
            b.top() >= view.top() - px(0.5) && b.bottom() <= view.bottom() + px(0.5)
        })
    })
}

fn select(chat: &Entity<ChatWindow>, command: Command, cx: &mut VisualTestContext) {
    chat.update(cx, |chat, cx| {
        chat.state.as_mut(cx).dispatch(command);
        cx.notify();
    });
    settle(cx);
}

fn top(chat: &Entity<ChatWindow>, cx: &mut VisualTestContext) -> usize {
    chat.read_with(cx, |chat, cx| {
        chat.panes
            .as_ref()
            .unwrap()
            .channel_tree
            .read(cx)
            .list
            .state
            .logical_scroll_top()
            .item_ix
    })
}

/// A shortcut to a row beyond the laid-out rows still ends with that row in
/// view, and so does the way back.
#[gpui::test]
fn shortcut_reveals_a_row_that_was_never_laid_out(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    select(&chat, Command::SelectChannelAt(CHANNELS - 1), cx);
    assert!(selection_visible(&chat, cx), "last channel");
    assert!(top(&chat, cx) > 0);
    select(&chat, Command::SelectChannelAt(0), cx);
    assert!(selection_visible(&chat, cx), "first channel");
}

/// A selection that is already in view does not move the list, and scrolling
/// by hand is not undone while the selection stays.
#[gpui::test]
fn visible_selection_and_manual_scroll_are_left_alone(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    let start = top(&chat, cx);
    select(&chat, Command::SelectChannelAt(1), cx);
    assert_eq!(top(&chat, cx), start);
    select(&chat, Command::SelectChannelAt(CHANNELS - 1), cx);
    let before = top(&chat, cx);
    chat.read_with(cx, |chat, cx| {
        chat.panes
            .as_ref()
            .unwrap()
            .channel_tree
            .read(cx)
            .list
            .state
            .scroll_by(px(-100.))
    });
    settle(cx);
    let scrolled = top(&chat, cx);
    assert!(scrolled < before);
    settle(cx);
    assert_eq!(top(&chat, cx), scrolled);
}

/// A row right after a row taller than the viewport still gets revealed, and
/// the follow-up passes stop.
#[gpui::test]
fn reveal_stops_behind_a_row_taller_than_the_viewport(cx: &mut TestAppContext) {
    let store =
        CredentialStore::with_backend(Arc::new(MemoryBackend::new(CredentialBackendKind::System)));
    cx.update(|cx| {
        crate::apply_shortcuts(crate::ShortcutPrefs::default(), cx);
        cx.set_global(secrets::Credentials(store));
        cx.set_global(crate::theme::Theme::new(
            cayenchat_storage::ThemeMode::Light,
            gpui::WindowAppearance::Light,
            &cayenchat_storage::Appearance::default(),
        ))
    });
    let channels = format!("#{},#last", "abcdefghij".repeat(200));
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings_with_channels(&channels), None, window, cx)
    });
    settle(cx);
    select(&chat, Command::SelectChannelAt(1), cx);
    assert!(selection_visible(&chat, cx), "row after the tall one");
    assert!(chat.read_with(cx, |chat, cx| {
        !chat
            .panes
            .as_ref()
            .unwrap()
            .channel_tree
            .read(cx)
            .reveal_pending
    }));
}

/// Naming a new group while the tree is scrolled down brings the name field
/// into view; a field that is not laid out would lose the typed text.
#[gpui::test]
fn new_group_field_is_revealed_in_a_scrolled_tree(cx: &mut TestAppContext) {
    let (chat, cx) = open_chat(cx);
    select(&chat, Command::SelectChannelAt(CHANNELS - 1), cx);
    assert!(top(&chat, cx) > 0);
    chat.update_in(cx, |chat, window, cx| {
        let network = cayenchat_model::NetworkId(1);
        let name = format!("#c{:03}", CHANNELS - 1);
        let conversation = chat.state.read(cx).channel_id(network, &name).unwrap();
        chat.channel_menu = Some(crate::ChannelMenu {
            position: gpui::point(px(0.), px(0.)),
            network,
            conversation,
            joined: true,
            private: false,
            grouped: false,
            groups_open: true,
        });
        chat.begin_new_group(window, cx);
    });
    settle(cx);
    cx.run_until_parked();
    chat.read_with(cx, |chat, cx| {
        let tree = chat.panes.as_ref().unwrap().channel_tree.read(cx);
        let at = tree
            .data
            .rows
            .iter()
            .position(|row| matches!(row, crate::tree_view::TreeRow::NewGroup))
            .expect("name row");
        let view = tree.list.state.viewport_bounds();
        let bounds = tree.list.state.bounds_for_item(at).expect("laid out");
        assert!(bounds.top() >= view.top() - px(0.5) && bounds.bottom() <= view.bottom() + px(0.5));
        assert!(!tree.group_edit_reveal);
    });
}
