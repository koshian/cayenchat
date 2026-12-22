// SPDX-License-Identifier: GPL-3.0-only
//! The channel tree, a view of its own (#1508).
//!
//! It owns what only the tree needs: the list and its scroll position, the
//! guides of a channel drag and the group name field. Selecting, moving and
//! grouping go to the [`ChatWindow`] as app commands; which headings are
//! folded is saved state and stays there too.
//!
//! The tree observes the chat state, the window's presentation settings and
//! the theme, which picks the fonts. It compares the resulting rows once,
//! then draws directly from that copy.

use super::*;
use cayenchat_app::ViewId;
use cayenchat_panes::tree;
use channel_groups::{GroupEditTarget, highlight_icon, tree_icon};

pub(crate) use tree::TreeRow;

/// What a row shows besides what its [`TreeRow`] says.
#[derive(Clone, PartialEq)]
enum RowLook {
    Server {
        label: String,
        status: Option<ConnectionStatus>,
        status_tip: SharedString,
        collapsed: bool,
    },
    Group {
        name: String,
        collapsed: bool,
    },
    NewGroup,
    Channel {
        /// As received; neutralized where it is drawn.
        name: String,
        network: NetworkId,
        private: bool,
        /// The server's name, shown after a channel listed in a group.
        server_label: Option<String>,
        unread: bool,
        highlighted: bool,
        joined: bool,
    },
}

/// The window state the tree shows (see the module documentation).
#[derive(Default, PartialEq)]
pub(crate) struct TreeData {
    pub(crate) rows: Vec<TreeRow>,
    /// One per row.
    looks: Vec<RowLook>,
    /// Where each channel is listed, folded away or not.
    parents: HashMap<ConversationId, Parent>,
    selection: Option<Selection>,
    font: String,
    font_size: u16,
}

impl TreeData {
    /// `naming_new_group` adds the row where a new group is named.
    fn of(chat: &ChatWindow, view: ViewId, naming_new_group: bool, cx: &App) -> Self {
        let state = chat.state.read(cx);
        let selection = state.selection_in(view);
        let fonts = chat.appearance.fonts(theme::current(cx).dark);
        let mut data = Self {
            selection: Some(selection),
            font: fonts.channel_tree_font.clone(),
            font_size: fonts.channel_tree_font_size,
            ..Self::default()
        };
        // One order for the rows, the shortcuts and the drag guides (D075):
        // the groups first, then each server with what is left under it.
        let display = state.display_tree();
        let conversations: HashMap<ConversationId, _> =
            state.conversations().iter().map(|c| (c.id, c)).collect();
        let labels: HashMap<NetworkId, String> = state
            .networks()
            .iter()
            .map(|network| (network.id, chat.network_label(network)))
            .collect();
        let channel = |id: ConversationId, grouped: bool| {
            let conversation = conversations.get(&id)?;
            Some(RowLook::Channel {
                name: chat.channel_tree_name(
                    conversation.network,
                    conversation.id,
                    &conversation.name,
                ),
                network: conversation.network,
                private: conversation.is_private(),
                // Channels of one name on several servers are told apart by
                // the server shown after the name.
                server_label: grouped.then(|| {
                    labels
                        .get(&conversation.network)
                        .cloned()
                        .unwrap_or_default()
                }),
                unread: state.is_unread_in(view, id),
                highlighted: state.is_highlighted_in(view, id),
                joined: state.is_active_channel(id),
            })
        };
        data.rows =
            tree::visible_rows(&display, selection, naming_new_group, |parent, children| {
                data.parents.extend(children.iter().map(|&id| (id, parent)));
                let folded = match parent {
                    Parent::Server(id) => chat.server_collapsed(id),
                    Parent::Group(id) => state.group(id).is_some_and(|g| g.collapsed),
                };
                (state.heading_marks_in(view, children), folded)
            });
        data.rows.retain(|&row| {
            let look = match row {
                TreeRow::Group(id, _) => {
                    let Some(group) = state.group(id) else {
                        return false;
                    };
                    RowLook::Group {
                        name: group.name.clone(),
                        collapsed: group.collapsed,
                    }
                }
                TreeRow::NewGroup => RowLook::NewGroup,
                TreeRow::Server(id, _) => {
                    let Some(label) = labels.get(&id) else {
                        return false;
                    };
                    let status = state.status(id);
                    RowLook::Server {
                        label: label.clone(),
                        status: status.cloned(),
                        status_tip: match status {
                            None => chat.i18n.text(Key::StatusNotConnected).into(),
                            status => chat.status_text(status).into(),
                        },
                        collapsed: chat.server_collapsed(id),
                    }
                }
                TreeRow::Channel(id, _) => {
                    let grouped = matches!(data.parents.get(&id), Some(Parent::Group(_)));
                    let Some(look) = channel(id, grouped) else {
                        return false;
                    };
                    look
                }
            };
            data.looks.push(look);
            true
        });
        data
    }

    #[cfg(test)]
    pub(crate) fn server_status(&self, network: NetworkId) -> Option<&ConnectionStatus> {
        let at = self
            .rows
            .iter()
            .position(|row| matches!(row, TreeRow::Server(id, _) if *id == network))?;
        match &self.looks[at] {
            RowLook::Server { status, .. } => status.as_ref(),
            _ => None,
        }
    }

    fn selected_row(&self) -> Option<usize> {
        let selection = self.selection?;
        self.rows
            .iter()
            .position(|row| row.selection() == Some(selection))
    }
}

/// The name field in the tree: a new group's row, or a renamed heading.
pub(crate) struct GroupEdit {
    pub(crate) target: GroupEditTarget,
    pub(crate) input: Entity<TextInput>,
    /// Leaving the field cancels the edit.
    _blur: Subscription,
}

/// A heading a dragged channel would be dropped on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HeadingTarget {
    Group(GroupId),
    Server(NetworkId),
}

/// What a drag in the channel tree carries: the conversation and the place
/// it may be dropped (same server, same kind).
pub(crate) fn shortcut_digit(index: usize) -> Option<char> {
    "1234567890".chars().nth(index)
}

/// Whether the insertion line of a drop on the channel at `index` of its
/// server goes above the row: the dragged channel comes from below it. Both
/// positions are within the server, as the move itself is. `None` when the
/// dragged channel has no row.
pub(crate) fn drop_line_on_top(
    rows: &[TreeRow],
    dragged: ConversationId,
    index: usize,
) -> Option<bool> {
    rows.iter().find_map(|row| match *row {
        TreeRow::Channel(id, from) if id == dragged => Some(from > index),
        _ => None,
    })
}

/// The command of a list key, and whether it activates the row (which hands
/// the keyboard back to the draft).
pub(crate) struct KeyCommand {
    pub(crate) command: Command<'static>,
    pub(crate) activate: bool,
}

/// The tree of servers, groups and conversations.
pub(crate) struct ChannelTree {
    chat: WeakEntity<ChatWindow>,
    view: ViewId,
    _changes: [Subscription; 3],
    refresh_queued: bool,
    #[cfg(test)]
    projections: usize,
    #[cfg(test)]
    pub(crate) renders: usize,
    pub(crate) list: LogList<tree::TreeKey>,
    /// The projection shared by change detection, drawing and navigation.
    pub(crate) data: TreeData,
    /// The selection the tree last scrolled to; a different one is revealed.
    revealed: Option<Selection>,
    /// The reveal waits for the rows up to the selection to be laid out.
    pub(crate) reveal_pending: bool,
    /// The group name field was just opened; its row is scrolled into view.
    pub(crate) group_edit_reveal: bool,
    /// The name field of a group being created or renamed.
    pub(crate) group_edit: Option<GroupEdit>,
    /// The channel being dragged, while its numbers are shown.
    dragging_channel: Option<ConversationId>,
    /// The channel row under the pointer during that drag.
    drop_target: Option<ConversationId>,
    /// Whether the pointer is in the lower half of that row.
    drop_lower: bool,
    /// The group or server heading under the pointer during that drag.
    drop_heading: Option<HeadingTarget>,
}

impl ChannelTree {
    pub(crate) fn new(
        chat: &Entity<ChatWindow>,
        state: &Entity<AppState>,
        view: ViewId,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            chat: chat.downgrade(),
            view,
            _changes: [
                cx.observe(state, |tree, _, cx| tree.queue_refresh(cx)),
                cx.observe(chat, |tree, _, cx| tree.queue_refresh(cx)),
                cx.observe_global::<theme::Theme>(|tree, cx| tree.queue_refresh(cx)),
            ],
            refresh_queued: false,
            #[cfg(test)]
            projections: 0,
            #[cfg(test)]
            renders: 0,
            list: LogList::new_top(),
            data: TreeData::default(),
            revealed: None,
            reveal_pending: false,
            group_edit_reveal: false,
            group_edit: None,
            dragging_channel: None,
            drop_target: None,
            drop_lower: false,
            drop_heading: None,
        }
    }

    // A command often changes both the state and the window (e.g. folding
    // all headings). Wait for both notifications before projecting the rows.
    fn queue_refresh(&mut self, cx: &mut Context<Self>) {
        if self.refresh_queued {
            return;
        }
        self.refresh_queued = true;
        let tree = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = tree.update(cx, |tree, cx| {
                tree.refresh_queued = false;
                if let Some(chat) = tree.chat.upgrade()
                    && tree.refresh(chat.read(cx), cx)
                {
                    cx.notify();
                }
            });
        });
    }

    fn refresh(&mut self, chat: &ChatWindow, cx: &App) -> bool {
        #[cfg(test)]
        {
            self.projections += 1;
        }
        let data = TreeData::of(chat, self.view, self.naming_new_group(), cx);
        if self.data == data {
            return false;
        }
        self.data = data;
        true
    }

    fn naming_new_group(&self) -> bool {
        self.group_edit
            .as_ref()
            .is_some_and(|edit| matches!(edit.target, GroupEditTarget::New(_)))
    }

    pub(crate) fn group_edit_focused(&self, window: &Window, cx: &App) -> bool {
        self.group_edit
            .as_ref()
            .is_some_and(|edit| edit.input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(crate) fn group_edit_snapshot(&self, cx: &App) -> Option<(GroupEditTarget, String, bool)> {
        self.group_edit.as_ref().map(|edit| {
            (
                edit.target,
                edit.input.read(cx).text().to_owned(),
                edit.input.read(cx).is_composing(),
            )
        })
    }

    pub(crate) fn group_edit_composing(&self, cx: &App) -> bool {
        self.group_edit
            .as_ref()
            .is_some_and(|edit| edit.input.read(cx).is_composing())
    }

    /// Opens the name field and gives it the keyboard.
    pub(crate) fn begin_group_edit(
        &mut self,
        target: GroupEditTarget,
        initial: &str,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| TextInput::new_field(placeholder, initial, false, cx));
        input.update(cx, |input, cx| input.select_everything(cx));
        let handle = input.focus_handle(cx);
        let blur = cx.on_blur(&handle, window, |tree, _, cx| {
            tree.end_group_edit(cx);
        });
        self.group_edit = Some(GroupEdit {
            target,
            input,
            _blur: blur,
        });
        window.focus(&handle, cx);
        self.group_edit_reveal = true;
        self.queue_refresh(cx);
        cx.notify();
    }

    /// Closes the name field; whether it was open.
    pub(crate) fn end_group_edit(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.group_edit.take().is_some();
        if open {
            self.queue_refresh(cx);
            cx.notify();
        }
        open
    }

    /// What a list key does with the rows last drawn: `None` when the key
    /// selects nothing.
    pub(crate) fn key_command(&self, key: list_keys::ListKey) -> Option<KeyCommand> {
        use list_keys::ListKey;
        let rows = &self.data.rows;
        let current = self.data.selected_row();
        let target = match (key, current) {
            // A channel's parent is its server; one shown in a group has no
            // selectable parent row.
            (ListKey::Parent, Some(at)) => rows[..at]
                .iter()
                .rposition(|row| !matches!(row, TreeRow::Channel(..)))
                .filter(|&parent| matches!(rows[parent], TreeRow::Server(..)))
                .filter(|_| matches!(rows[at], TreeRow::Channel(..))),
            (ListKey::Child, Some(at)) => (at + 1 < rows.len()
                && matches!(rows[at], TreeRow::Server(..))
                && matches!(rows[at + 1], TreeRow::Channel(..)))
            .then_some(at + 1),
            (ListKey::Activate, at) => at,
            (ListKey::Parent | ListKey::Child, None) => None,
            _ => {
                let page =
                    (f32::from(self.list.state.viewport_bounds().size.height) / 22.) as usize;
                list_keys::target(current, rows.len(), key, page)
            }
        };
        // Group headings are not selectable: the movement goes on to the
        // next row that is, in the direction of the key.
        let forward = matches!(key, ListKey::Next | ListKey::PageDown | ListKey::Last);
        let selectable = |row: &TreeRow| row.selection().is_some();
        let at = target.and_then(|at| match key {
            ListKey::Activate => Some(at),
            _ if forward => (at..rows.len()).find(|&i| selectable(&rows[i])),
            _ => (0..=at).rev().find(|&i| selectable(&rows[i])),
        })?;
        let command = match *rows.get(at)? {
            TreeRow::Server(id, _) => Command::SelectServer(id),
            TreeRow::Channel(id, _) => Command::SelectChannel(id),
            TreeRow::Group(..) | TreeRow::NewGroup => return None,
        };
        Some(KeyCommand {
            command,
            activate: key == ListKey::Activate,
        })
    }

    /// Ends the guides of a drag.
    fn clear_drag(&mut self, cx: &mut Context<Self>) {
        self.dragging_channel = None;
        self.drop_target = None;
        self.drop_heading = None;
        cx.notify();
    }

    /// Follows the pointer over a heading during a channel drag.
    fn set_heading_target(&mut self, target: HeadingTarget, inside: bool, cx: &mut Context<Self>) {
        if inside && self.drop_heading != Some(target) {
            self.drop_heading = Some(target);
            cx.notify();
        } else if !inside && self.drop_heading == Some(target) {
            self.drop_heading = None;
            cx.notify();
        }
    }

    /// Follows the pointer over channel row `id` during a channel drag.
    fn set_drop_target(
        &mut self,
        id: ConversationId,
        inside: bool,
        lower: bool,
        cx: &mut Context<Self>,
    ) {
        if inside && (self.drop_target != Some(id) || self.drop_lower != lower) {
            self.drop_target = Some(id);
            self.drop_lower = lower;
            cx.notify();
        } else if !inside && self.drop_target == Some(id) {
            self.drop_target = None;
            cx.notify();
        }
    }

    /// Scrolls the row of the selection (or of the group name field) into
    /// view.
    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Whatever changed the selection (shortcut, tree key, click), bring
        // its row into view once, by the row order just built; scrolling the
        // tree by hand later is left alone.
        let selection = self.data.selection;
        let changed = self.revealed != selection;
        if self.group_edit_reveal {
            // The name field takes keys only while it is laid out, so its row
            // goes into view first, with the same follow-up passes.
            let at = self.group_edit.as_ref().and_then(|edit| {
                self.data
                    .rows
                    .iter()
                    .position(|row| match (row, &edit.target) {
                        (TreeRow::NewGroup, GroupEditTarget::New(_)) => true,
                        (TreeRow::Group(id, _), GroupEditTarget::Rename(target)) => id == target,
                        _ => false,
                    })
            });
            self.group_edit_reveal = at.is_some_and(|at| self.list.reveal(at));
            if self.group_edit_reveal {
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        } else if changed || self.reveal_pending {
            self.revealed = selection;
            self.reveal_pending = false;
            // Rows far from the viewport are not laid out yet; the list
            // then needs further passes, each after a layout.
            if let Some(at) = self.data.selected_row()
                && self.list.reveal(at)
            {
                self.reveal_pending = true;
                // Notifying while drawing does not schedule another
                // frame; the next one is requested explicitly.
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        }
    }
}

impl tree::TreeSource for ChannelTree {
    const CACHED: bool = true;
    fn tree(&self) -> &LogList<tree::TreeKey> {
        &self.list
    }

    fn item(&self, index: usize, cx: &mut Context<Self>) -> Option<tree::Item<'_>> {
        Some(
            match (*self.data.rows.get(index)?, self.data.looks.get(index)?) {
                (TreeRow::Server(id, _), RowLook::Server { label, .. }) => tree::Item::Server {
                    id,
                    label: label.as_str().into(),
                    status: None,
                },
                (TreeRow::Channel(id, _), RowLook::Channel { name, unread, .. }) => {
                    tree::Item::Channel {
                        id,
                        name: name.as_str().into(),
                        unread: *unread,
                        dragging: self.dragging_channel.is_some(),
                        selection: (self.data.selection == Some(Selection::Channel(id)))
                            .then(|| theme::current(cx).selected),
                    }
                }
                (TreeRow::Group(id, marks), RowLook::Group { name, collapsed }) => {
                    tree::Item::Extra(self.group_row(id, marks, name, *collapsed, cx))
                }
                (TreeRow::NewGroup, _) => tree::Item::Extra(self.new_group_row(cx)),
                _ => return None,
            },
        )
    }

    fn on_channel(
        &self,
        id: ConversationId,
        _: &Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let chat = self.chat.clone();
        move |event, window, cx| {
            let _ = chat.update(cx, |chat, cx| {
                chat.dispatch_keeping_focus(Command::SelectChannel(id), window, cx);
                if event.click_count() == 2 {
                    chat.activate_channel_row(id, window, cx);
                }
            });
        }
    }

    fn decorate(
        &self,
        index: usize,
        row: Stateful<Div>,
        label: Div,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match (self.data.rows[index], self.data.looks[index].clone()) {
            (
                TreeRow::Server(id, marks),
                RowLook::Server {
                    status,
                    status_tip,
                    collapsed,
                    ..
                },
            ) => self.server_row(row, id, marks, label, status, status_tip, collapsed, cx),
            (
                TreeRow::Channel(id, index),
                RowLook::Channel {
                    name,
                    network,
                    private,
                    server_label,
                    unread: _,
                    highlighted,
                    joined,
                },
            ) => {
                let theme = theme::current(cx);
                let parent = self.data.parents.get(&id).copied();
                let grouped = matches!(parent, Some(Parent::Group(_)));
                // While a channel is dragged, every row shows the digit that
                // reaches it, and the row under the pointer shows where the
                // drop would put the dragged channel.
                let dragging = self.dragging_channel.is_some();
                let digit = shortcut_digit(index).filter(|_| dragging);
                let drop_line_on_top = self
                    .dragging_channel
                    .zip(self.drop_target)
                    .filter(|(dragged, target)| dragged != target && *target == id)
                    .and_then(|(dragged, _)| {
                        // From another parent the dragged channel goes
                        // before the row, or after it from its lower half.
                        if self.data.parents.get(&dragged) != parent.as_ref() {
                            return Some(!self.drop_lower);
                        }
                        drop_line_on_top(&self.data.rows, dragged, index)
                    });
                let dragged = DraggedChannel {
                    id,
                    network,
                    private,
                    name,
                };
                // Into a group from anywhere, but a server row takes only
                // channels of that server.
                let accepts = move |dragged: &DraggedChannel| {
                    if grouped {
                        !dragged.private && !private
                    } else {
                        dragged.network == network && dragged.private == private
                    }
                };
                let tree = cx.weak_entity();
                let (drop_chat, menu_chat) = (self.chat.clone(), self.chat.clone());
                row.when(!joined, |d| d.text_color(theme.text_muted))
                    .when(highlighted, |d| d.text_color(theme.panes.highlight))
                    .hover(|d| d.bg(theme.hover_strong))
                    .when(dragging, |d| {
                        d.child(
                            div()
                                .w(px(12.))
                                .flex_none()
                                .text_color(theme.text_muted)
                                .children(digit.map(|digit| digit.to_string())),
                        )
                    })
                    .when(highlighted, |d| {
                        d.child(highlight_icon(theme.panes.highlight))
                    })
                    .child(label)
                    .when_some(server_label, |d, label| {
                        d.child(
                            div()
                                .ml_2()
                                .flex_none()
                                .text_color(theme.text_muted)
                                .child(label),
                        )
                    })
                    .when_some(drop_line_on_top, |d, on_top| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .h(px(3.))
                                .bg(theme.text)
                                .when(on_top, |line| line.top_0())
                                .when(!on_top, |line| line.bottom_0()),
                        )
                    })
                    .on_drag(dragged, move |dragged, _, _, cx| {
                        let (id, label) = (dragged.id, dragged.name.clone());
                        let _ = tree.update(cx, |tree, cx| {
                            tree.dragging_channel = Some(id);
                            tree.drop_target = None;
                            cx.notify();
                        });
                        cx.new(|_| ChannelDragPreview::new(&label))
                    })
                    .on_drag_move(cx.listener(
                        move |tree, event: &DragMoveEvent<DraggedChannel>, _, cx| {
                            let inside = event.bounds.contains(&event.event.position)
                                && accepts(event.drag(cx));
                            let lower = event.event.position.y
                                > event.bounds.origin.y + event.bounds.size.height / 2.;
                            tree.set_drop_target(id, inside, lower, cx);
                        },
                    ))
                    .on_drop({
                        let tree = cx.weak_entity();
                        move |dragged: &DraggedChannel, _, cx| {
                            // The half the pointer was in at the last move.
                            let Ok(after) = tree.update(cx, |tree, cx| {
                                let after = tree.drop_target == Some(id)
                                    && tree.drop_lower
                                    && tree.data.parents.get(&dragged.id) != parent.as_ref();
                                tree.clear_drag(cx);
                                after
                            }) else {
                                return;
                            };
                            if !accepts(dragged) {
                                return;
                            }
                            let _ = drop_chat.update(cx, |chat, cx| {
                                if after {
                                    chat.run_command(
                                        Command::MoveAfter {
                                            id: dragged.id,
                                            other: id,
                                        },
                                        cx,
                                    );
                                } else {
                                    chat.move_conversation(dragged.id, MoveTo::Place(id), cx);
                                }
                                cx.notify();
                            });
                        }
                    })
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        let viewport = window.viewport_size();
                        let menu = ChannelMenu {
                            position: point(
                                event
                                    .position
                                    .x
                                    .min((viewport.width - px(176.)).max(px(0.))),
                                event
                                    .position
                                    .y
                                    .min((viewport.height - px(110.)).max(px(0.))),
                            ),
                            network,
                            conversation: id,
                            joined,
                            private,
                            grouped,
                            groups_open: false,
                        };
                        cx.stop_propagation();
                        let _ = menu_chat.update(cx, |chat, cx| {
                            chat.server_menu = None;
                            chat.close_member_menu(cx);
                            chat.channel_menu = Some(menu);
                            chat.group_menu = None;
                            chat.log_menu = None;
                            chat.member_prompt = None;
                            cx.notify();
                        });
                    })
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    fn prepare(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Div, Option<AnyElement>) {
        let Some(chat) = self.chat.upgrade() else {
            return (div(), None);
        };
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let theme = theme::current(cx);
        if !cx.has_active_drag() {
            self.dragging_channel = None;
            self.drop_target = None;
            self.drop_heading = None;
        }
        // The tree is virtualized like the logs: it builds only the rows near
        // the viewport. Stable row keys preserve the scroll anchor across
        // moves, even when a server's position changes.
        if self.data.selection.is_none() {
            self.refresh(chat.read(cx), cx);
        }
        tree::sync(&mut self.list, &self.data.rows);
        self.reveal(window, cx);
        // The background is the pane's own (see `ChatWindow::render_chat`),
        // so the wallpaper behind this view shows.
        let frame = div()
            .when(!self.data.font.is_empty(), |d| {
                d.font_family(self.data.font.clone())
            })
            .when_some(
                pane_text_size(self.data.font_size, Some(LIST_PANE_TEXT_SIZE)),
                |d, size| d.text_size(size),
            )
            .border_t_1()
            .border_color(theme.border);
        let bar = scrollbar::scrollbar("scrollbar-channels", &self.list.state, theme.text_muted);
        (frame, Some(bar.into_any_element()))
    }
}

impl ChannelTree {
    #[allow(clippy::too_many_arguments)] // What the row shows.
    fn server_row(
        &self,
        row: Stateful<Div>,
        server_id: NetworkId,
        marks: HeadingMarks,
        label: Div,
        status: Option<ConnectionStatus>,
        status_tip: SharedString,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::current(cx);
        let (status_icon, status_color) = match status {
            Some(ConnectionStatus::Online) => ("link", theme.status_connected),
            Some(ConnectionStatus::Connecting | ConnectionStatus::SigningIn) => {
                ("ellipsis", theme.text_secondary)
            }
            _ => ("unlink", theme.text_muted),
        };
        let (fold_chat, drop_chat, menu_chat, click_chat) = (
            self.chat.clone(),
            self.chat.clone(),
            self.chat.clone(),
            self.chat.clone(),
        );
        let tree = cx.weak_entity();
        row.when(marks.unread, |d| d.font_weight(FontWeight::BOLD))
            .cursor_pointer()
            .when(
                self.data.selection == Some(Selection::Server(server_id)),
                |d| d.bg(theme.selected),
            )
            .hover(|d| d.bg(theme.hover_strong))
            .when(
                self.drop_heading == Some(HeadingTarget::Server(server_id)),
                |d| d.bg(theme.selected),
            )
            .when(marks.highlighted, |d| d.text_color(theme.panes.highlight))
            .items_center()
            .child(
                // The arrow alone folds the server; a click on it
                // does not reach the heading (select, double click).
                div()
                    .id(("server-fold", server_id.0))
                    .pr_1()
                    .child(tree_icon(
                        if collapsed {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        },
                        if marks.highlighted {
                            theme.panes.highlight
                        } else {
                            theme.text
                        },
                    ))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = fold_chat.update(cx, |chat, cx| chat.toggle_server(server_id, cx));
                    }),
            )
            .child(
                // State only: it takes no click of its own.
                div()
                    .id(("server-status", server_id.0))
                    .flex_shrink_0()
                    .pr_1()
                    .child(
                        svg()
                            .path(format!("icons/ui/{status_icon}.svg"))
                            .size(px(13.))
                            .text_color(status_color),
                    )
                    .tooltip(move |_, cx| {
                        let tip = status_tip.clone();
                        cx.new(|_| tooltip::TextTooltip(tip)).into()
                    }),
            )
            .when(marks.highlighted, |d| {
                d.child(highlight_icon(theme.panes.highlight))
            })
            .child(label)
            .on_drag_move(
                cx.listener(move |tree, event: &DragMoveEvent<DraggedChannel>, _, cx| {
                    let dragged = event.drag(cx);
                    let grouped =
                        matches!(tree.data.parents.get(&dragged.id), Some(Parent::Group(_)));
                    let inside = event.bounds.contains(&event.event.position)
                        && channel_groups::server_accepts(dragged, server_id, grouped);
                    tree.set_heading_target(HeadingTarget::Server(server_id), inside, cx);
                }),
            )
            .on_drop(move |dragged: &DraggedChannel, _, cx| {
                let _ = tree.update(cx, |tree, cx| tree.clear_drag(cx));
                let _ =
                    drop_chat.update(cx, |chat, cx| chat.drop_on_server(dragged, server_id, cx));
            })
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                let viewport = window.viewport_size();
                let position = point(
                    event
                        .position
                        .x
                        .min((viewport.width - px(176.)).max(px(0.))),
                    event
                        .position
                        .y
                        .min((viewport.height - px(76.)).max(px(0.))),
                );
                cx.stop_propagation();
                let _ = menu_chat.update(cx, |chat, cx| {
                    chat.server_menu = Some(ServerMenu {
                        position,
                        network: server_id,
                    });
                    chat.close_member_menu(cx);
                    chat.channel_menu = None;
                    chat.group_menu = None;
                    chat.log_menu = None;
                    chat.member_prompt = None;
                    cx.notify();
                });
            })
            .on_click(move |event, window, cx| {
                let _ = click_chat.update(cx, |chat, cx| {
                    chat.dispatch_keeping_focus(Command::SelectServer(server_id), window, cx);
                    // The double click is one gesture: only its second
                    // click acts, so it cannot connect and then disconnect.
                    if event.click_count() == 2 {
                        chat.activate_server_row(server_id, window, cx);
                    }
                });
            })
            .into_any_element()
    }

    /// A group heading, or the heading of the group being renamed.
    fn group_row(
        &self,
        id: GroupId,
        HeadingMarks {
            unread,
            highlighted,
        }: HeadingMarks,
        name: &str,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::current(cx);
        let renaming = self
            .group_edit
            .as_ref()
            .filter(|edit| matches!(edit.target, GroupEditTarget::Rename(group) if group == id));
        let target = self.drop_heading == Some(HeadingTarget::Group(id));
        let row = div()
            .id(("group", id.0))
            .px_2()
            .pt_2()
            .pb_1()
            .when(unread, |d| d.font_weight(FontWeight::BOLD))
            .cursor_pointer()
            .hover(|d| d.bg(theme.hover_strong))
            .when(target, |d| d.bg(theme.selected))
            .when(highlighted, |d| d.text_color(theme.panes.highlight));
        if let Some(edit) = renaming {
            return self.group_edit_row(row, edit.input.clone());
        }
        let color = if highlighted {
            theme.panes.highlight
        } else {
            theme.text
        };
        let tree = cx.weak_entity();
        let (drop_chat, menu_chat, click_chat) =
            (self.chat.clone(), self.chat.clone(), self.chat.clone());
        row.flex()
            .items_center()
            .child(
                tree_icon(
                    if collapsed {
                        "chevron-right"
                    } else {
                        "chevron-down"
                    },
                    color,
                )
                .mr_1(),
            )
            .when(highlighted, |d| d.child(highlight_icon(color)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(display::neutralize_bidi(name).into_owned()),
            )
            .on_drag_move(
                cx.listener(move |tree, event: &DragMoveEvent<DraggedChannel>, _, cx| {
                    let inside =
                        event.bounds.contains(&event.event.position) && !event.drag(cx).private;
                    tree.set_heading_target(HeadingTarget::Group(id), inside, cx);
                }),
            )
            .on_drop(move |dragged: &DraggedChannel, _, cx| {
                let _ = tree.update(cx, |tree, cx| tree.clear_drag(cx));
                if !dragged.private {
                    let _ = drop_chat.update(cx, |chat, cx| chat.drop_on_group(dragged, id, cx));
                }
            })
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                let _ = menu_chat.update(cx, |chat, cx| {
                    chat.open_group_menu(id, event.position, window, cx);
                    cx.notify();
                });
            })
            .on_click(move |_, _, cx| {
                let _ = click_chat.update(cx, |chat, cx| chat.toggle_group(id, cx));
            })
            .into_any_element()
    }

    /// The row of a group being created, with its name field.
    fn new_group_row(&self, _: &mut Context<Self>) -> AnyElement {
        let Some(input) = self
            .group_edit
            .as_ref()
            .filter(|edit| matches!(edit.target, GroupEditTarget::New(_)))
            .map(|edit| edit.input.clone())
        else {
            return div().into_any_element();
        };
        let row = div().id("group-new").px_2().pt_2().pb_1();
        self.group_edit_row(row, input)
    }

    /// Enter commits and Escape cancels, wherever the field's key goes.
    fn group_edit_row(&self, row: Stateful<Div>, input: Entity<TextInput>) -> AnyElement {
        let chat = self.chat.clone();
        row.child(input)
            .on_key_down(move |event, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = chat.update(cx, |chat, cx| chat.cancel_group_edit(window, cx));
                    cx.stop_propagation();
                }
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{ChannelTree, Command, NetworkId, Selection, tree};
    use gpui::{AppContext as _, Entity};

    #[gpui::test]
    fn folded_trees_project_each_selection_once_and_track_state_without_a_window_notification(
        cx: &mut gpui::TestAppContext,
    ) {
        let (chat, cx) = crate::support::window(&crate::settings_with_channels("#a,#b"), cx);
        let network = NetworkId(1);
        let (first, second, other, a, b) = chat.update(cx, |chat, cx| {
            let other = chat.state.as_mut(cx).open_view();
            let first = chat.panes.as_ref().unwrap().channel_tree.clone();
            let host = cx.entity();
            let second = cx.new(|cx| ChannelTree::new(&host, &chat.state, other, cx));
            let state = chat.state.read(cx);
            let [a, b] = ["#a", "#b"].map(|name| state.channel_id(network, name).unwrap());
            (first, second, other, a, b)
        });
        cx.add_window_view(|_, cx| tree::ChannelTreePane::new(&second, cx));
        cx.run_until_parked();
        let counts = |cx: &gpui::TestAppContext| {
            cx.read(|cx| [first.read(cx).projections, second.read(cx).projections])
        };
        let before = counts(cx);
        chat.update(cx, |chat, cx| {
            chat.state.as_mut(cx).dispatch(Command::SelectChannel(a));
            chat.state
                .as_mut(cx)
                .dispatch_in(other, Command::SelectChannel(b));
            chat.toggle_server(network, cx);
        });
        cx.run_until_parked();
        assert_eq!(counts(cx), before.map(|n| n + 1));
        let visible = |tree: &Entity<ChannelTree>, cx: &gpui::TestAppContext| {
            cx.read(|cx| {
                let tree = tree.read(cx);
                assert_eq!(tree.list.state.item_count(), 2);
                tree.data.rows[1].selection()
            })
        };
        assert_eq!(visible(&first, cx), Some(Selection::Channel(a)));
        assert_eq!(visible(&second, cx), Some(Selection::Channel(b)));

        chat.update(cx, |chat, cx| {
            chat.state
                .as_mut(cx)
                .dispatch_in(other, Command::SelectChannel(a));
        });
        cx.run_until_parked();
        assert_eq!(visible(&second, cx), Some(Selection::Channel(a)));
        assert_eq!(visible(&first, cx), Some(Selection::Channel(a)));
    }

    #[gpui::test]
    fn a_theme_change_alone_switches_the_tree_fonts(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = crate::support::window(&crate::settings_with_channels("#a"), cx);
        let appearance = chat.update(cx, |chat, _| {
            chat.appearance.fonts.channel_tree_font_size = 12;
            let mut dark = chat.appearance.fonts.clone();
            dark.channel_tree_font = "Dark Tree".into();
            dark.channel_tree_font_size = 25;
            chat.appearance.dark_fonts = Some(dark);
            chat.appearance.split_fonts = true;
            chat.appearance.clone()
        });
        let tree = chat.read_with(cx, |chat, _| {
            chat.panes.as_ref().unwrap().channel_tree.clone()
        });
        for (mode, font, size) in [
            (cayenchat_storage::ThemeMode::Dark, "Dark Tree", 25),
            (cayenchat_storage::ThemeMode::Light, "", 12),
        ] {
            cx.update(|_, cx| crate::theme::apply(mode, &appearance, cx));
            cx.run_until_parked();
            tree.read_with(cx, |tree, _| {
                assert_eq!((tree.data.font.as_str(), tree.data.font_size), (font, size));
            });
        }
    }
}
