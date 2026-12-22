// SPDX-License-Identifier: GPL-3.0-only
//! Channel groups in the channel tree (D075): display-only parents that hold
//! channels of several servers.
//!
//! Everything here changes where a channel row is shown and in which order.
//! Nothing sends to a server, so no JOIN, PART or QUIT leaves from a group
//! operation, and the connection, the log and the unread state of a channel
//! stay with its real server.

use crate::localization::Key;
use cayenchat_app::{Command, GroupId, GroupMember, GroupSpec, Parent};
use cayenchat_model::{ConversationId, NetworkId, display};
use cayenchat_storage::order::{StoredGroup, StoredMember};
use gpui::{prelude::*, *};

use crate::{ChatWindow, DraggedChannel, button_order, theme};

/// The menu of a right click on a group heading.
pub(crate) struct GroupMenu {
    pub(crate) position: Point<Pixels>,
    pub(crate) group: GroupId,
    /// Deleting a group that holds channels asks first and says what happens.
    pub(crate) confirming: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum GroupEditTarget {
    /// A group being created for a channel; nothing exists until Enter.
    New(ConversationId),
    Rename(GroupId),
}

impl ChatWindow {
    /// Gives the groups saved for the configured servers back to the tree.
    pub(crate) fn restore_channel_groups(&mut self, cx: &mut App) {
        let profiles: Vec<(NetworkId, String)> = self
            .sessions
            .iter()
            .map(|(id, session)| (*id, session.profile_id.clone()))
            .collect();
        let specs = self
            .channel_orders
            .groups
            .iter()
            .map(|group| GroupSpec {
                name: group.name.clone(),
                collapsed: group.collapsed,
                members: group
                    .members
                    .iter()
                    .filter_map(|member| {
                        let (network, _) = profiles.iter().find(|(_, id)| *id == member.server)?;
                        Some(GroupMember {
                            network: *network,
                            key: member.channel.clone(),
                        })
                    })
                    .collect(),
            })
            .collect();
        self.state.as_mut(cx).set_groups(specs);
    }

    /// Saves the channel order of `network` (when it changed) and the groups.
    pub(crate) fn save_channel_layout(
        &mut self,
        network: Option<NetworkId>,
        cx: &mut Context<Self>,
    ) {
        if let Some(network) = network
            && let Some(profile_id) = self.sessions.get(&network).map(|s| s.profile_id.clone())
        {
            self.channel_orders
                .set(&profile_id, self.state.read(cx).channel_order(network));
        }
        self.channel_orders.groups = self
            .state
            .read(cx)
            .groups()
            .iter()
            .map(|group| StoredGroup {
                name: group.name.clone(),
                collapsed: group.collapsed,
                members: group
                    .members
                    .iter()
                    .filter_map(|member| {
                        Some(StoredMember {
                            server: self.sessions.get(&member.network)?.profile_id.clone(),
                            channel: member.key.clone(),
                        })
                    })
                    .collect(),
            })
            .collect();
        self.channel_orders
            .retain_servers(|id| self.sessions.values().any(|s| s.profile_id == id));
        if let Some(path) = &self.order_file
            && let Err(error) = cayenchat_storage::order::save_orders_to(path, &self.channel_orders)
        {
            self.raise_error(network, error, crate::notices::Origin::User, cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_group(&mut self, id: GroupId, cx: &mut Context<Self>) {
        let collapsed = self
            .state
            .read(cx)
            .group(id)
            .is_some_and(|group| group.collapsed);
        self.run_command(
            Command::SetGroupCollapsed {
                id,
                collapsed: !collapsed,
            },
            cx,
        );
    }

    /// Whether the user folded the channels of `network` away (#866).
    pub(crate) fn server_collapsed(&self, network: NetworkId) -> bool {
        self.sessions.get(&network).is_some_and(|s| {
            self.channel_orders
                .collapsed_servers
                .contains(&s.profile_id)
        })
    }

    /// Folds or opens one server's channels. Only the tree changes.
    pub(crate) fn toggle_server(&mut self, network: NetworkId, cx: &mut Context<Self>) {
        let Some(profile_id) = self.sessions.get(&network).map(|s| s.profile_id.clone()) else {
            return;
        };
        if !self.channel_orders.collapsed_servers.remove(&profile_id) {
            self.channel_orders.collapsed_servers.insert(profile_id);
        }
        self.save_channel_layout(None, cx);
    }

    /// The heading the selection sits under: its group, else its server.
    pub(crate) fn selected_heading(&self, cx: &App) -> Option<Parent> {
        let state = self.state.read(cx);
        match state.selection() {
            cayenchat_app::Selection::Server(network) => Some(Parent::Server(network)),
            cayenchat_app::Selection::Channel(id) => state.display_parent(id),
            cayenchat_app::Selection::None => None,
        }
    }

    /// Folds or opens the heading of the selection (#943). The selection and
    /// the shown pane stay, as when the heading is clicked.
    pub(crate) fn toggle_selected_heading(&mut self, cx: &mut Context<Self>) {
        match self.selected_heading(cx) {
            Some(Parent::Group(id)) => self.toggle_group(id, cx),
            Some(Parent::Server(network)) => self.toggle_server(network, cx),
            None => {}
        }
    }

    /// Folds (or opens) every server and group heading, saving once (#943).
    pub(crate) fn set_all_headings_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        let mut changed = self.state.update(cx, |state, cx| {
            let groups: Vec<GroupId> = state.groups().iter().map(|g| g.id).collect();
            let mut changed = false;
            for id in groups {
                // Save the layout once below, not for each effect.
                changed |= !state
                    .dispatch(Command::SetGroupCollapsed { id, collapsed })
                    .is_empty();
            }
            if changed {
                cx.notify();
            }
            changed
        });
        let profiles: Vec<String> = self
            .sessions
            .values()
            .map(|s| s.profile_id.clone())
            .collect();
        for profile_id in profiles {
            changed |= if collapsed {
                self.channel_orders.collapsed_servers.insert(profile_id)
            } else {
                self.channel_orders.collapsed_servers.remove(&profile_id)
            };
        }
        if changed {
            self.save_channel_layout(None, cx);
        }
    }

    /// The channel menu's "Move to group": an existing group.
    pub(crate) fn move_menu_channel_to_group(&mut self, group: GroupId, cx: &mut Context<Self>) {
        let Some(menu) = self.channel_menu.take() else {
            return;
        };
        self.run_command(
            Command::MoveToGroup {
                id: menu.conversation,
                group,
            },
            cx,
        );
        cx.notify();
    }

    pub(crate) fn return_menu_channel_to_server(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.channel_menu.take() else {
            return;
        };
        self.run_command(Command::ReturnToServer(menu.conversation), cx);
        cx.notify();
    }

    /// Drop of a channel on a group heading: to the end of the group.
    pub(crate) fn drop_on_group(
        &mut self,
        dragged: &DraggedChannel,
        group: GroupId,
        cx: &mut Context<Self>,
    ) {
        self.run_command(
            Command::MoveToGroup {
                id: dragged.id,
                group,
            },
            cx,
        );
        cx.notify();
    }

    /// Drop of a channel on a server heading: back to its own server only.
    pub(crate) fn drop_on_server(
        &mut self,
        dragged: &DraggedChannel,
        server: NetworkId,
        cx: &mut Context<Self>,
    ) {
        if dragged.network == server {
            self.run_command(Command::ReturnToServer(dragged.id), cx);
        }
        cx.notify();
    }

    /// Opens the name field for a group that will be created for the channel.
    pub(crate) fn begin_new_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.channel_menu.take() else {
            return;
        };
        self.begin_group_edit(GroupEditTarget::New(menu.conversation), "", window, cx);
    }

    pub(crate) fn begin_rename_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.group_menu.take() else {
            return;
        };
        let name = self
            .state
            .read(cx)
            .group(menu.group)
            .map(|group| group.name.clone())
            .unwrap_or_default();
        self.begin_group_edit(GroupEditTarget::Rename(menu.group), &name, window, cx);
    }

    fn begin_group_edit(
        &mut self,
        target: GroupEditTarget,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = self.i18n.text(Key::GroupNamePlaceholder);
        if let Some(tree) = self.panes.as_ref().map(|panes| panes.channel_tree.clone()) {
            tree.update(cx, |tree, cx| {
                tree.begin_group_edit(target, initial, &placeholder, window, cx)
            });
        }
    }

    /// Whether the group name field has the keyboard focus.
    pub(crate) fn group_edit_focused(&self, window: &Window, cx: &App) -> bool {
        self.panes
            .as_ref()
            .is_some_and(|panes| panes.channel_tree.read(cx).group_edit_focused(window, cx))
    }

    /// Enter in the name field. An unusable or taken name keeps the field.
    pub(crate) fn commit_group_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self
            .panes
            .as_ref()
            .and_then(|panes| panes.channel_tree.read(cx).group_edit_snapshot(cx))
        else {
            return;
        };
        let (target, text, composing) = edit;
        if composing {
            return;
        }
        let command = match target {
            GroupEditTarget::New(conversation) => Command::CreateGroup {
                name: &text,
                first: conversation,
            },
            GroupEditTarget::Rename(group) => Command::RenameGroup {
                id: group,
                name: &text,
            },
        };
        let done = self.run_command(command, cx);
        if done {
            if let Some(tree) = self.panes.as_ref().map(|panes| panes.channel_tree.clone()) {
                tree.update(cx, |tree, cx| {
                    tree.end_group_edit(cx);
                });
            }
            self.focus_draft(window, cx);
        }
        cx.notify();
    }

    /// Escape in the name field: no group is created, nothing moves.
    pub(crate) fn cancel_group_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let closed = self.panes.as_ref().is_some_and(|panes| {
            panes
                .channel_tree
                .update(cx, |tree, cx| tree.end_group_edit(cx))
        });
        if closed {
            self.focus_draft(window, cx);
            cx.notify();
        }
    }

    fn focus_draft(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(
            &self
                .draft_for(self.state.read(cx).selection(), cx)
                .focus_handle(cx),
            cx,
        );
    }

    pub(crate) fn open_group_menu(
        &mut self,
        group: GroupId,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = window.viewport_size();
        self.server_menu = None;
        self.close_member_menu(cx);
        self.channel_menu = None;
        self.log_menu = None;
        self.member_prompt = None;
        self.group_menu = Some(GroupMenu {
            position: point(
                position.x.min((viewport.width - px(240.)).max(px(0.))),
                position.y.min((viewport.height - px(110.)).max(px(0.))),
            ),
            group,
            confirming: false,
        });
    }

    /// Delete in the group menu: at once for an empty group, otherwise the
    /// menu first says what happens to the channels.
    pub(crate) fn delete_group_from_menu(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.group_menu.as_mut() else {
            return;
        };
        let group = menu.group;
        let holds_channels = self
            .state
            .read(cx)
            .group(group)
            .is_some_and(|group| !group.members.is_empty());
        if holds_channels && !menu.confirming {
            menu.confirming = true;
        } else {
            self.group_menu = None;
            self.run_command(Command::DeleteGroup(group), cx);
        }
        cx.notify();
    }

    /// The group menu: Rename and Delete, or the question before a delete.
    pub(crate) fn render_group_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.group_menu.as_ref()?;
        let group = self.state.read(cx).group(menu.group)?;
        let theme = theme::current(cx);
        let popup = div()
            .id("group-context-menu")
            .occlude()
            .w(px(240.))
            .p_1()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .shadow_md();
        if menu.confirming {
            let message = self.i18n.group_delete_message(
                &display::neutralize_bidi(&group.name),
                &group.members.len().to_string(),
            );
            return Some(
                popup
                    .child(div().id("group-delete-message").p_2().child(message))
                    .child(
                        button_order::row(div().flex().gap_2().p_2())
                            .child(
                                div()
                                    .id("group-delete-confirm")
                                    .px_2()
                                    .py_1()
                                    .bg(theme.selected)
                                    .cursor_pointer()
                                    .child(self.i18n.text(Key::GroupDeleteConfirm))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.delete_group_from_menu(cx)
                                    })),
                            )
                            .child(
                                div()
                                    .id("group-delete-cancel")
                                    .px_2()
                                    .py_1()
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .child(self.i18n.text(Key::Cancel))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.group_menu = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element(),
            );
        }
        Some(
            popup
                .child(
                    div()
                        .id("group-menu-rename")
                        .px_2()
                        .py_1()
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.hover_strong))
                        .child(self.i18n.text(Key::GroupRename))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.begin_rename_group(window, cx)),
                        ),
                )
                .child(
                    div()
                        .id("group-menu-delete")
                        .px_2()
                        .py_1()
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.hover_strong))
                        .child(self.i18n.text(Key::GroupDelete))
                        .on_click(cx.listener(|this, _, _, cx| this.delete_group_from_menu(cx))),
                )
                .into_any_element(),
        )
    }

    /// The channel menu once "Move to group" is open: the groups, the group
    /// the channel is in marked, and a new group.
    pub(crate) fn render_group_choices(
        &self,
        popup: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::current(cx);
        let current = self
            .channel_menu
            .as_ref()
            .and_then(|menu| self.state.read(cx).display_parent(menu.conversation));
        let mut popup = popup;
        for group in self.state.read(cx).groups() {
            let id = group.id;
            let here = current == Some(Parent::Group(id));
            popup = popup.child(
                div()
                    .id(("channel-menu-group", id.0))
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.hover_strong))
                    .child(format!(
                        "{}{}",
                        if here { "✓ " } else { "" },
                        display::neutralize_bidi(&group.name)
                    ))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.move_menu_channel_to_group(id, cx)),
                    ),
            );
        }
        popup
            .child(div().my_1().border_t_1().border_color(theme.separator))
            .child(
                div()
                    .id("channel-menu-new-group")
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.hover_strong))
                    .child(self.i18n.text(Key::GroupNew))
                    .on_click(cx.listener(|this, _, window, cx| this.begin_new_group(window, cx))),
            )
            .into_any_element()
    }
}

/// A Lucide icon in a channel tree row (chevron, bell-dot), the size of the
/// connection state icon (#903) and in the row's text color.
pub(crate) fn tree_icon(name: &str, color: Rgba) -> Svg {
    svg()
        .path(format!("icons/ui/{name}.svg"))
        .size(px(13.))
        .flex_none()
        .text_color(color)
}

/// The icon of a row with a keyword notification, before its name.
pub(crate) fn highlight_icon(color: Rgba) -> Svg {
    tree_icon("bell-dot", color).mr_1()
}

/// The server a conversation belongs to, as the tree row of a server heading
/// accepts a drop: only a channel of that server that a group holds.
pub(crate) fn server_accepts(dragged: &DraggedChannel, server: NetworkId, grouped: bool) -> bool {
    dragged.network == server && !dragged.private && grouped
}
