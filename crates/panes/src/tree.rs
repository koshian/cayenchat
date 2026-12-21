// SPDX-License-Identifier: GPL-3.0-only
//! Channel tree rows. Hosts add status, marks, drag guides and actions.

use cayenchat_app::{DisplayTree, GroupId, HeadingMarks, Parent, Selection};
use cayenchat_model::{ConversationId, NetworkId, display};
use cayenchat_ui_common::log_list::LogList;
use gpui::{Div, FontWeight, Rgba, Stateful, div, prelude::*, px};

/// A row of the channel tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeRow {
    /// With the marks of the conversations listed under it, which a
    /// collapsed heading shows.
    Server(NetworkId, HeadingMarks),
    /// The heading of a group (D075).
    /// With the marks of its channels, which a collapsed heading shows.
    Group(GroupId, HeadingMarks),
    /// The row where the name of a group being created is typed.
    NewGroup,
    /// The conversation and its position within its server's channels (D009).
    Channel(ConversationId, usize),
}

/// Scroll anchors follow the item across moves. The ID spaces are independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TreeKey {
    Server(u32),
    Group(u32),
    NewGroup,
    Channel(u32),
}

impl TreeRow {
    pub fn selection(self) -> Option<Selection> {
        match self {
            Self::Server(id, _) => Some(Selection::Server(id)),
            Self::Channel(id, _) => Some(Selection::Channel(id)),
            Self::Group(..) | Self::NewGroup => None,
        }
    }

    fn key(self) -> TreeKey {
        match self {
            Self::Server(id, _) => TreeKey::Server(id.0),
            Self::Group(id, _) => TreeKey::Group(id.0),
            Self::NewGroup => TreeKey::NewGroup,
            Self::Channel(id, _) => TreeKey::Channel(id.0),
        }
    }
}

/// Groups precede servers. Folding keeps the selected conversation visible
/// at its original shortcut and drag position within the heading.
pub fn visible_rows(
    display: &DisplayTree,
    selection: Selection,
    naming_new_group: bool,
    mut heading: impl FnMut(Parent, &[ConversationId]) -> (HeadingMarks, bool),
) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    let mut section = |rows: &mut Vec<TreeRow>, parent, children: &[ConversationId]| {
        let (marks, folded) = heading(parent, children);
        rows.push(match parent {
            Parent::Group(id) => TreeRow::Group(id, marks),
            Parent::Server(id) => TreeRow::Server(id, marks),
        });
        for (index, &id) in children.iter().enumerate() {
            if !folded || selection == Selection::Channel(id) {
                rows.push(TreeRow::Channel(id, index));
            }
        }
    };
    for (id, children) in &display.groups {
        section(&mut rows, Parent::Group(*id), children);
    }
    if naming_new_group {
        rows.push(TreeRow::NewGroup);
    }
    for (id, children) in &display.servers {
        section(&mut rows, Parent::Server(*id), children);
    }
    rows
}

pub fn sync(list: &mut LogList<TreeKey>, rows: &[TreeRow]) {
    let keys: Vec<_> = rows.iter().map(|row| row.key()).collect();
    list.sync_unordered(0, &keys);
}

pub fn server_row(id: NetworkId) -> Stateful<Div> {
    div()
        .id(("server", id.0))
        .w_full()
        .px_2()
        .pt_2()
        .pb_1()
        .flex()
}

pub fn server_name(label: String) -> Div {
    div().min_w_0().truncate().child(label)
}

pub fn channel_row(id: ConversationId, dragging: bool, selection: Option<Rgba>) -> Stateful<Div> {
    div()
        .id(("channel", id.0))
        .debug_selector(move || format!("conversation-{}", id.0))
        .relative()
        // The full row remains a drop target with a drag digit in the gutter.
        .w_full()
        .flex()
        .items_center()
        .when(dragging, |d| d.pl_1())
        .when(!dragging, |d| d.pl_4())
        .pr_2()
        .py(px(2.))
        .cursor_pointer()
        .when_some(selection, |d, color| d.bg(color))
}

pub fn channel_name(name: &str, unread: bool, limit: Option<usize>) -> Div {
    // Only the name is bold when unread. The browser uses a single line.
    div()
        .min_w_0()
        .when(unread, |d| d.font_weight(FontWeight::BOLD))
        .when(limit.is_some(), |d| d.truncate())
        .child(display::shown_line(name, limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_keeps_the_selected_channel_and_its_position() {
        let selected = ConversationId(7);
        let tree = DisplayTree {
            groups: vec![(GroupId(7), vec![ConversationId(4), selected])],
            servers: vec![(NetworkId(7), vec![ConversationId(9)])],
        };
        let marks = HeadingMarks {
            unread: true,
            highlighted: false,
        };
        let rows = visible_rows(&tree, Selection::Channel(selected), true, |_, _| {
            (marks, true)
        });
        assert_eq!(
            rows,
            [
                TreeRow::Group(GroupId(7), marks),
                TreeRow::Channel(selected, 1),
                TreeRow::NewGroup,
                TreeRow::Server(NetworkId(7), marks),
            ]
        );
        assert_eq!(rows[0].selection(), None);
        assert_eq!(rows[1].selection(), Some(Selection::Channel(selected)));
    }

    #[test]
    fn the_anchor_follows_the_channel_when_servers_change_places() {
        let mut tree = DisplayTree {
            servers: vec![
                (NetworkId(7), vec![ConversationId(7)]),
                (NetworkId(3), vec![]),
            ],
            ..Default::default()
        };
        let rows = |tree: &DisplayTree| {
            visible_rows(tree, Selection::None, false, |_, _| Default::default())
        };
        let mut list = LogList::new_top();
        sync(&mut list, &rows(&tree));
        list.state.scroll_to(gpui::ListOffset {
            item_ix: 1,
            offset_in_item: px(3.),
        });
        tree.servers.swap(0, 1);
        sync(&mut list, &rows(&tree));
        let top = list.state.logical_scroll_top();
        assert_eq!(list.key_at(top.item_ix), Some(TreeKey::Channel(7)));
        assert_eq!(top.offset_in_item, px(3.));
    }
}
