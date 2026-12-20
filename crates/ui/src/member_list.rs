// SPDX-License-Identifier: GPL-3.0-only
//! The member list, a view of its own (#1509).
//!
//! It owns what only the list needs: its scroll position, which members are
//! chosen and the context menu opened on them. What a row shows of the
//! conversation (the roster, names, rank marks, avatars) stays app and window
//! state: rows are built in the [`ChatWindow`]'s context, and the list redraws
//! whenever that window is notified.
//!
//! The window reads and updates the list, so the list never updates itself
//! while the window might reach into it: row listeners are plain closures that
//! call the window, which then updates the list.

use super::*;
use member_selection::{Click, MemberSelection, Participants};

/// The context menu of a right click on a member.
#[derive(Clone)]
pub(crate) struct MemberMenu {
    pub(crate) position: Point<Pixels>,
    pub(crate) network: NetworkId,
    pub(crate) conversation: ConversationId,
    pub(crate) nickname: String,
    pub(crate) channel: String,
    /// The menu is about the peer of a private conversation: no channel
    /// actions (invite, op).
    pub(crate) private: bool,
    /// The chosen members when the menu was opened on one of two or more
    /// chosen members: it then acts on all of them (and `nickname` is the one
    /// clicked). Empty for a menu about one member.
    pub(crate) group: Vec<String>,
    /// The CTCP submenu is open.
    pub(crate) ctcp_open: bool,
}

/// The CTCP submenu items in order: the menu label key and the request tag.
pub(crate) const MEMBER_CTCP_ITEMS: [(Key, &str); 5] = [
    (Key::MemberCtcpPing, "PING"),
    (Key::MemberCtcpTime, "TIME"),
    (Key::MemberCtcpVersion, "VERSION"),
    (Key::MemberCtcpUserinfo, "USERINFO"),
    (Key::MemberCtcpClientinfo, "CLIENTINFO"),
];

#[derive(Clone, Copy)]
enum MemberMenuChoice {
    Whois,
    PrivateMessage,
    Invite,
    GiveOp,
    Deop,
}

/// The list of the selected conversation's participants.
pub(crate) struct MemberList {
    chat: WeakEntity<ChatWindow>,
    pub(crate) scroll: UniformListScrollHandle,
    avatar_visible_start: usize,
    /// Members chosen in the list of the selected channel.
    pub(crate) selection: MemberSelection,
    pub(crate) selection_revision: u64,
    pub(crate) avatar_revision: u64,
    pub(crate) menu: Option<MemberMenu>,
    drawn: Option<MemberData>,
    _theme_changed: Subscription,
}

#[derive(PartialEq)]
struct MemberData {
    selection: Selection,
    conversation: Option<ConversationId>,
    peer_name: Option<String>,
    members_revision: u64,
    network: Option<NetworkId>,
    avatar_revision: u64,
    own_nickname: Option<String>,
    name_rule: Option<names::NameRule>,
    avatars_shown: bool,
    appearance: Appearance,
    selection_revision: u64,
    menu_open: bool,
}

impl MemberData {
    fn of(
        chat: &ChatWindow,
        selection_revision: u64,
        avatar_revision: u64,
        menu_open: bool,
    ) -> Self {
        let channel = chat.state.selected_channel();
        let network = channel.map(|channel| channel.network);
        Self {
            selection: chat.state.selection(),
            conversation: channel.map(|channel| channel.id),
            peer_name: channel
                .filter(|channel| channel.is_private())
                .map(|channel| channel.name.clone()),
            members_revision: channel.map_or(0, |channel| channel.members_revision),
            network,
            avatar_revision,
            own_nickname: network
                .and_then(|network| chat.state.own_nickname(network))
                .map(str::to_owned),
            name_rule: network.map(|network| chat.state.name_rule(network)),
            avatars_shown: network.is_some_and(|network| chat.avatars_shown(network)),
            appearance: chat.appearance.clone(),
            selection_revision,
            menu_open,
        }
    }

    fn matches(
        &self,
        chat: &ChatWindow,
        selection_revision: u64,
        avatar_revision: u64,
        menu_open: bool,
    ) -> bool {
        let channel = chat.state.selected_channel();
        let network = channel.map(|channel| channel.network);
        self.selection == chat.state.selection()
            && self.conversation == channel.map(|channel| channel.id)
            && self.peer_name.as_deref()
                == channel
                    .filter(|channel| channel.is_private())
                    .map(|channel| channel.name.as_str())
            && self.members_revision == channel.map_or(0, |channel| channel.members_revision)
            && self.network == network
            && self.avatar_revision == avatar_revision
            && self.own_nickname.as_deref()
                == network.and_then(|network| chat.state.own_nickname(network))
            && self.name_rule == network.map(|network| chat.state.name_rule(network))
            && self.avatars_shown == network.is_some_and(|network| chat.avatars_shown(network))
            && self.appearance == chat.appearance
            && self.selection_revision == selection_revision
            && self.menu_open == menu_open
    }
}

impl MemberList {
    pub(crate) fn new(chat: &Entity<ChatWindow>, cx: &mut Context<Self>) -> Self {
        Self {
            chat: chat.downgrade(),
            scroll: UniformListScrollHandle::new(),
            avatar_visible_start: 0,
            selection: MemberSelection::default(),
            selection_revision: 0,
            avatar_revision: 0,
            menu: None,
            drawn: None,
            _theme_changed: cx.observe_global::<Theme>(|_, cx| cx.notify()),
        }
    }

    pub(crate) fn needs_redraw(&self, chat: &ChatWindow) -> bool {
        self.drawn.as_ref().is_none_or(|data| {
            !data.matches(
                chat,
                self.selection_revision,
                self.avatar_revision,
                self.menu.is_some(),
            )
        })
    }

    pub(crate) fn avatar_event_affects(
        &self,
        chat: &ChatWindow,
        network: NetworkId,
        event: &cayenchat_irc_core::Event,
    ) -> bool {
        let Some(channel) = chat.state.selected_channel() else {
            return false;
        };
        if channel.network != network || !chat.avatars_shown(network) {
            return false;
        }
        let mapping = chat.state.name_rule(network);
        let listed = |nickname: &str| {
            chat.avatars
                .pane_shows_nickname(avatars::Pane::MemberList, mapping, nickname)
        };
        match event {
            cayenchat_irc_core::Event::Metadata(
                cayenchat_irc_core::MetadataEvent::UserAvatar { nickname, .. }
                | cayenchat_irc_core::MetadataEvent::PeerAvatar { nickname, .. },
            ) => listed(nickname),
            cayenchat_irc_core::Event::Metadata(
                cayenchat_irc_core::MetadataEvent::AvatarMoved { from, to },
            ) => listed(from) || listed(to),
            cayenchat_irc_core::Event::Metadata(
                cayenchat_irc_core::MetadataEvent::AvatarsReset,
            ) => chat
                .avatars
                .pane_has_avatar_sources(avatars::Pane::MemberList),
            _ => false,
        }
    }

    /// Applies a click on row `index` of the selected channel's list.
    fn click(&mut self, state: &AppState, index: usize, click: Click) {
        let Some(channel) = state.selected_channel() else {
            return;
        };
        let members = selected_participants(state);
        self.selection.click(
            state.name_rule(channel.network),
            channel.id,
            &members,
            index,
            click,
        );
    }

    /// Moves the one chosen member by a list key; whether it moved.
    fn move_by_key(&mut self, state: &AppState, key: list_keys::ListKey) -> bool {
        let Some(channel) = state.selected_channel() else {
            return false;
        };
        let conversation = channel.id;
        let mapping = state.name_rule(channel.network);
        let members = selected_participants(state);
        let current = self.selection.anchor_index(mapping, conversation, &members);
        // The measured row height and the pixel range now in view.
        let (row_height, view_top, view_bottom) = {
            let scroll = self.scroll.0.borrow();
            let row_height = scroll
                .last_item_size
                .map_or(22., |size| {
                    f32::from(size.contents.height) / members.len() as f32
                })
                .max(1.);
            let top = -f32::from(scroll.base_handle.offset().y);
            let height = f32::from(scroll.base_handle.bounds().size.height);
            (row_height, top, top + height)
        };
        let page = ((view_bottom - view_top) / row_height) as usize;
        let Some(index) = list_keys::target(current, members.len(), key, page) else {
            return false;
        };
        self.selection
            .click(mapping, conversation, &members, index, Click::Only);
        // Scrolls only when the row is out of view, by the least amount:
        // a row above the view lands at the top, one below at the bottom.
        let (row_top, row_bottom) = (index as f32 * row_height, (index + 1) as f32 * row_height);
        if row_top < view_top {
            self.scroll.scroll_to_item(index, ScrollStrategy::Top);
        } else if row_bottom > view_bottom {
            self.scroll.scroll_to_item(index, ScrollStrategy::Bottom);
        }
        self.selection_revision = self.selection_revision.wrapping_add(1);
        true
    }

    fn rows(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let selection = &self.selection;
        let member_menu_open = self.menu.is_some();
        // UniformList also builds row zero to measure its height. Skip that
        // call when the list is scrolled away from the top.
        let track_avatar_inputs = !(range.start == 0
            && range.end == 1
            && self.scroll.0.borrow().base_handle.logical_scroll_top().0 > 0);
        self.chat
            .update(cx, |chat, cx| {
                chat.render_member_rows(
                    selection,
                    member_menu_open,
                    range,
                    track_avatar_inputs,
                    window,
                    cx,
                )
            })
            .unwrap_or_default()
    }
}

impl Render for MemberList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(chat) = self.chat.upgrade() else {
            return div().into_any_element();
        };
        #[cfg(test)]
        chat.update(cx, |chat, _| chat.pane_renders += 1);
        self.avatar_visible_start = self.scroll.0.borrow().base_handle.logical_scroll_top().0;
        self.drawn = Some(MemberData::of(
            chat.read(cx),
            self.selection_revision,
            self.avatar_revision,
            self.menu.is_some(),
        ));
        chat.update(cx, |chat, cx| {
            chat.avatars
                .release(avatars::Pane::MemberList, window, chat, cx);
            chat.avatars.begin_pane_render(avatars::Pane::MemberList);
        });
        let member_count = selected_participants(&chat.read(cx).state).len();
        let theme = theme::current(cx);
        div()
            .relative()
            .size_full()
            .child(
                uniform_list("members", member_count, cx.processor(Self::rows))
                    .track_scroll(&self.scroll)
                    .size_full(),
            )
            .child(scrollbar::scrollbar(
                "scrollbar-members",
                &self.scroll,
                theme.text_muted,
            ))
            .into_any_element()
    }
}

/// [`conversation_participants`] of the selected conversation. Takes the app
/// state alone so the rows can be held while the selection is changed.
fn selected_participants(state: &AppState) -> Participants<'_> {
    let Some(conversation) = state.selected_channel() else {
        return Participants::plain(Cow::Borrowed(&[]));
    };
    let own = state.own_nickname(conversation.network);
    conversation_participants(state.name_rule(conversation.network), conversation, own)
}

/// The rows of the right-hand list for `conversation`: a channel's members
/// with our own row first (borrowed, as this runs on every draw), or for a
/// private conversation us followed by the peer, once when both are the same
/// nickname.
pub(crate) fn conversation_participants<'a>(
    mapping: names::NameRule,
    conversation: &'a cayenchat_model::Conversation,
    own_nickname: Option<&str>,
) -> Participants<'a> {
    if !conversation.is_private() {
        return Participants::own_first(mapping, &conversation.members, own_nickname);
    }
    let mut participants = Vec::with_capacity(2);
    if let Some(own) = own_nickname
        && !cayenchat_irc_core::text::same_nickname(mapping, own, &conversation.name)
    {
        participants.push(Member::plain(own));
    }
    participants.push(Member::plain(conversation.name.clone()));
    Participants::plain(Cow::Owned(participants))
}

/// How many of the member menu's choices apply: a private conversation's
/// peer gets only WHOIS and a private message, no channel operations.
pub(crate) fn member_menu_choice_count(private: bool, total: usize) -> usize {
    if private { 2.min(total) } else { total }
}

/// What the window does with its member list.
impl ChatWindow {
    pub(crate) fn clear_member_selection(&mut self, cx: &mut Context<Self>) {
        self.member_list.update(cx, |list, _| {
            list.selection.clear();
            list.selection_revision = list.selection_revision.wrapping_add(1);
        });
        cx.notify();
    }

    /// Applies a click on row `index` of the selected channel's member list.
    pub(crate) fn click_member(&mut self, index: usize, click: Click, cx: &mut Context<Self>) {
        self.member_list.update(cx, |list, _| {
            list.click(&self.state, index, click);
            list.selection_revision = list.selection_revision.wrapping_add(1);
        });
    }

    /// Closes the member menu; whether one was open.
    pub(crate) fn close_member_menu(&mut self, cx: &mut Context<Self>) -> bool {
        self.take_member_menu(cx).is_some()
    }

    pub(crate) fn take_member_menu(&mut self, cx: &mut Context<Self>) -> Option<MemberMenu> {
        self.member_list.update(cx, |list, _| list.menu.take())
    }

    /// The standard list keys while the member list has focus: they move
    /// the one chosen member.
    pub(crate) fn members_key_down(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let Some(key) = list_keys::ListKey::from_key(event.keystroke.key.as_str()) else {
            return;
        };
        if self.state.selected_channel().is_none() {
            return;
        }
        cx.stop_propagation();
        if self
            .member_list
            .update(cx, |list, _| list.move_by_key(&self.state, key))
        {
            cx.notify();
        }
    }

    /// Whether row `index` still shows `nickname` of `conversation`. A row's
    /// listener belongs to the drawn frame, while the selected conversation
    /// or its roster may have changed since; acting then would mix the two.
    fn member_row_is_current(
        &self,
        conversation: ConversationId,
        index: usize,
        nickname: &str,
    ) -> bool {
        self.state.selected_channel().map(|channel| channel.id) == Some(conversation)
            && selected_participants(&self.state)
                .get(index)
                .is_some_and(|member| member.nickname == nickname)
    }

    /// A right click on row `index`, showing `nickname`.
    fn open_member_menu(
        &mut self,
        index: usize,
        nickname: String,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(channel) = self.state.selected_channel() else {
            return;
        };
        let (network, conversation, name, private) = (
            channel.network,
            channel.id,
            channel.name.clone(),
            channel.is_private(),
        );
        let mapping = self.state.name_rule(network);
        // A menu for a member outside the chosen ones acts on that member
        // alone.
        if !self.member_list.read(cx).selection.contains(
            mapping,
            conversation,
            &Member::plain(nickname.as_str()),
        ) {
            self.click_member(index, Click::Only, cx);
        }
        // Nothing to offer on ourselves in a private conversation.
        if self.right_click_on_self(private, network, &nickname, cx) {
            cx.notify();
            return;
        }
        // On one of several chosen members the menu acts on all of them;
        // participants of a private conversation have no channel modes to
        // give.
        let group = if private {
            Vec::new()
        } else {
            Some(self.member_list.read(cx).selection.nicknames(
                mapping,
                conversation,
                &selected_participants(&self.state),
            ))
            .filter(|chosen| chosen.len() >= 2)
            .unwrap_or_default()
        };
        let viewport = window.viewport_size();
        self.server_menu = None;
        self.channel_menu = None;
        self.log_menu = None;
        self.member_prompt = None;
        let menu = MemberMenu {
            position: point(
                position.x.min((viewport.width - px(210.)).max(px(0.))),
                position.y.min((viewport.height - px(220.)).max(px(0.))),
            ),
            network,
            conversation,
            nickname,
            channel: name,
            private,
            group,
            ctcp_open: false,
        };
        self.member_list
            .update(cx, |list, _| list.menu = Some(menu));
        cx.notify();
    }

    /// Opens or closes the CTCP submenu of the open member menu; nothing is
    /// sent.
    pub(crate) fn set_member_ctcp_open(&mut self, open: bool, cx: &mut Context<Self>) {
        let changed = self.member_list.update(cx, |list, _| {
            list.menu
                .as_mut()
                .filter(|menu| menu.ctcp_open != open)
                .map(|menu| menu.ctcp_open = open)
                .is_some()
        });
        if changed {
            cx.notify();
        }
    }

    fn member_command(&mut self, command: MemberCommand, cx: &mut Context<Self>) {
        let Some(menu) = self.take_member_menu(cx) else {
            return;
        };
        if command == MemberCommand::Whois {
            let result = self.request_whois(menu.network, &menu.nickname, cx);
            self.report_sent(menu.network, result, cx);
            cx.notify();
            return;
        }
        let command = match command {
            MemberCommand::GiveOp { .. } => self
                .conversation_ids
                .send_channel_name(menu.network, menu.conversation)
                .map(|channel| MemberCommand::GiveOp {
                    channel: channel.to_owned(),
                }),
            MemberCommand::Deop { .. } => self
                .conversation_ids
                .send_channel_name(menu.network, menu.conversation)
                .map(|channel| MemberCommand::Deop {
                    channel: channel.to_owned(),
                }),
            command => Some(command),
        };
        let Some(command) = command else {
            self.report_sent(menu.network, Err(self.i18n.text(Key::WaitJoin)), cx);
            cx.notify();
            return;
        };
        let result = self
            .registered_connection(menu.network)
            .and_then(|connection| connection.send_member_command(&menu.nickname, command.clone()));
        self.report_sent(menu.network, result, cx);
        cx.notify();
    }

    /// The members of a group menu who are still chosen, now. The menu keeps
    /// the nicknames it was opened with, but while it is open someone may have
    /// left and someone else taken the nickname; the choice is trimmed with
    /// every roster, so a newcomer is not among the chosen.
    pub(crate) fn menu_group_now(&self, menu: &MemberMenu, cx: &App) -> Vec<String> {
        let id = menu.conversation;
        let Some(conversation) = self.state.conversation(id) else {
            return Vec::new();
        };
        let mapping = self.state.name_rule(menu.network);
        let chosen = self
            .member_list
            .read(cx)
            .selection
            .nicknames(mapping, id, &conversation.members)
            .iter()
            .map(|nickname| cayenchat_irc_core::text::nickname_key(mapping, nickname))
            .collect::<Vec<_>>();
        menu.group
            .iter()
            .filter(|nickname| {
                chosen.contains(&cayenchat_irc_core::text::nickname_key(
                    mapping,
                    nickname.as_str(),
                ))
            })
            .cloned()
            .collect()
    }

    /// Gives or takes op or voice for every member the open menu acts on, as
    /// chosen at the moment of the click.
    pub(crate) fn member_modes(
        &mut self,
        mode: cayenchat_irc_core::MemberMode,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.take_member_menu(cx) else {
            return;
        };
        let group = self.menu_group_now(&menu, cx);
        // Nobody left to act on: nothing is sent.
        if !group.is_empty() {
            let result = self
                .conversation_ids
                .send_channel_name(menu.network, menu.conversation)
                .ok_or_else(|| self.i18n.text(Key::WaitJoin))
                .and_then(|channel| {
                    self.registered_connection(menu.network)
                        .and_then(|connection| connection.send_member_modes(channel, mode, &group))
                });
            self.report_sent(menu.network, result, cx);
        }
        cx.notify();
    }

    /// Whether `whois_target` has someone, without walking the member list,
    /// which this runs for on every chat notification.
    pub(crate) fn can_whois_selected(&self, cx: &App) -> bool {
        let Some(conversation) = self.state.selected_channel() else {
            return false;
        };
        if conversation.is_private() {
            self.conversation_ids
                .peer_name(conversation.network, conversation.id)
                .is_some()
        } else {
            self.member_list.read(cx).selection.count(conversation.id) == 1
        }
    }

    /// Whom the toolbar's WHOIS asks about: the peer of a private
    /// conversation, or the one member chosen in the member list.
    pub(crate) fn whois_target(&self, cx: &App) -> Option<String> {
        let conversation = self.state.selected_channel()?;
        if conversation.is_private() {
            return self
                .conversation_ids
                .peer_name(conversation.network, conversation.id)
                .map(str::to_owned);
        }
        let mut chosen = self.member_list.read(cx).selection.nicknames(
            self.state.name_rule(conversation.network),
            conversation.id,
            &conversation.members,
        );
        (chosen.len() == 1).then(|| chosen.remove(0))
    }

    /// The rows in `range` with `selection` marked.
    fn render_member_rows(
        &mut self,
        selection: &MemberSelection,
        member_menu_open: bool,
        range: std::ops::Range<usize>,
        track_avatar_inputs: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = theme::current(cx);
        let Some(channel) = self.state.selected_channel() else {
            return Vec::new();
        };
        let participants = selected_participants(&self.state);
        let end = range.end.min(participants.len());
        let start = range.start.min(end);
        let network = channel.network;
        let conversation = channel.id;
        let avatars_shown = self.avatars_shown(network);
        let chat = cx.weak_entity();
        (start..end)
            .map(|index| {
                let member = participants.get(index).cloned().unwrap_or_default();
                if track_avatar_inputs {
                    self.avatars.record_nickname(
                        avatars::Pane::MemberList,
                        self.state.name_rule(network),
                        &member.nickname,
                    );
                }
                let selected =
                    selection.contains(self.state.name_rule(network), conversation, &member);
                let nickname: SharedString = member.nickname.clone().into();
                let label: SharedString = display::neutralize_bidi(&member.label())
                    .into_owned()
                    .into();
                let avatar = avatars_shown.then(|| {
                    self.own_avatar_for(network, &nickname).unwrap_or_else(|| {
                        self.state
                            .avatars()
                            .current(
                                network,
                                &cayenchat_irc_core::text::nickname_key(
                                    self.state.name_rule(network),
                                    &nickname,
                                ),
                            )
                            .cloned()
                    })
                });
                let has_avatar = avatar.is_some();
                let (click_chat, menu_chat) = (chat.clone(), chat.clone());
                let clicked = nickname.clone();
                exclusive_row(div().id(("member", index)))
                    .debug_selector(move || format!("member-row-{index}"))
                    .px_2()
                    .py(px(1.))
                    .when(selected, |d| d.bg(theme.selected))
                    .when(!selected, |d| d.hover(|d| d.bg(theme.hover)))
                    .when_some(avatar, |row, avatar| {
                        row.flex().items_center().gap_1().child(self.avatar_slot(
                            network,
                            avatar,
                            &nickname,
                            avatars::Pane::MemberList,
                            avatars::SLOT,
                            window.scale_factor(),
                            track_avatar_inputs,
                            window,
                            cx,
                        ))
                    })
                    // The list gives every row the height of the first, so a
                    // nickname that wrapped would overlap the next row.
                    // Beside an avatar the row is a flex row and the name
                    // takes what is left of it; without one the row is a
                    // block and the name is as wide as the row.
                    .child(
                        div()
                            .when(has_avatar, |name| name.flex_1())
                            .min_w_0()
                            .truncate()
                            .child(label.clone()),
                    )
                    // A shortened name is read in full on hover.
                    .when(!member_menu_open, |row| {
                        row.tooltip({
                            move |_, cx| {
                                let full = label.clone();
                                cx.new(|_| tooltip::TextTooltip(full)).into()
                            }
                        })
                    })
                    .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                        let click = if event.modifiers.secondary(cx) {
                            Click::Toggle
                        } else if event.modifiers.shift {
                            Click::Range
                        } else {
                            Click::Only
                        };
                        let _ = click_chat.update(cx, |chat, cx| {
                            // The row blocks the pane's own handler below it.
                            window.focus(&chat.members_focus, cx);
                            if chat.member_row_is_current(conversation, index, &clicked) {
                                chat.click_member(index, click, cx);
                            }
                            cx.notify();
                        });
                    })
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        cx.stop_propagation();
                        let _ = menu_chat.update(cx, |chat, cx| {
                            if !chat.member_row_is_current(conversation, index, &nickname) {
                                return;
                            }
                            chat.open_member_menu(
                                index,
                                nickname.to_string(),
                                event.position,
                                window,
                                cx,
                            );
                        });
                    })
                    .into_any_element()
            })
            .collect()
    }

    /// The open member menu and where it goes.
    pub(crate) fn render_member_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(Point<Pixels>, AnyElement)> {
        let menu = self.member_list.read(cx).menu.as_ref()?;
        let theme = theme::current(cx);
        let border = theme.border;
        let mut popup = div()
            .id("member-context-menu")
            .occlude()
            .w(px(210.))
            .p_1()
            .bg(theme.surface)
            .border_1()
            .border_color(border)
            .shadow_md();
        let enabled = self.registered_connection(menu.network).is_ok();
        if !menu.group.is_empty() {
            use cayenchat_irc_core::MemberMode;
            popup = popup
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .text_color(theme.text_secondary)
                        .child(self.i18n.member_group_title(&menu.group.len().to_string())),
                )
                .child(div().my_1().border_t_1().border_color(theme.separator));
            for (index, (mode, key)) in [
                (MemberMode::Op, Key::MemberGiveOp),
                (MemberMode::Deop, Key::MemberDeop),
                (MemberMode::Voice, Key::MemberGiveVoice),
                (MemberMode::Devoice, Key::MemberDevoice),
            ]
            .into_iter()
            .enumerate()
            {
                popup = popup.child(
                    div()
                        .id(("member-group-action", index))
                        .px_2()
                        .py_1()
                        .child(self.i18n.text(key))
                        .when(enabled, |d| {
                            d.cursor_pointer()
                                .hover(|d| d.bg(theme.hover_strong))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.member_modes(mode, cx)),
                                )
                        })
                        .when(!enabled, |d| d.text_color(theme.text_muted)),
                );
            }
            return Some((menu.position, popup.into_any_element()));
        }
        let choices = [
            (MemberMenuChoice::Whois, Key::MemberWhois),
            (MemberMenuChoice::PrivateMessage, Key::MemberPrivateMessage),
            (MemberMenuChoice::Invite, Key::MemberInvite),
            (MemberMenuChoice::GiveOp, Key::MemberGiveOp),
            (MemberMenuChoice::Deop, Key::MemberDeop),
        ];
        let shown = member_menu_choice_count(menu.private, choices.len());
        for (index, (choice, key)) in choices.into_iter().take(shown).enumerate() {
            if index == 3 {
                popup = popup.child(div().my_1().border_t_1().border_color(theme.separator));
            }
            let channel = menu.channel.clone();
            popup = popup.child(
                div()
                    .id(("member-menu-action", index))
                    .px_2()
                    .py_1()
                    .child(self.i18n.text(key))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.set_member_ctcp_open(false, cx);
                        }
                    }))
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(theme.hover_strong))
                            .on_click(cx.listener(move |this, _, window, cx| match choice {
                                MemberMenuChoice::Whois => {
                                    this.member_command(MemberCommand::Whois, cx)
                                }
                                MemberMenuChoice::PrivateMessage => this.open_member_prompt(
                                    MemberPromptKind::PrivateMessage,
                                    window,
                                    cx,
                                ),
                                MemberMenuChoice::Invite => {
                                    this.open_member_prompt(MemberPromptKind::Invite, window, cx)
                                }
                                MemberMenuChoice::GiveOp => this.member_command(
                                    MemberCommand::GiveOp {
                                        channel: channel.clone(),
                                    },
                                    cx,
                                ),
                                MemberMenuChoice::Deop => this.member_command(
                                    MemberCommand::Deop {
                                        channel: channel.clone(),
                                    },
                                    cx,
                                ),
                            }))
                    })
                    .when(!enabled, |d| d.text_color(theme.text_muted)),
            );
        }
        // The CTCP submenu opens to the right, or to the left when the
        // window has no room there. Opening it sends nothing.
        let submenu_left = menu.position.x + px(210. * 2.) > window.viewport_size().width;
        let mut ctcp_row = div()
            .id("member-menu-ctcp")
            .relative()
            .flex()
            .justify_between()
            .px_2()
            .py_1()
            .child(self.i18n.text(Key::MemberCtcp))
            .child(channel_groups::tree_icon(
                "chevron-right",
                if enabled {
                    theme.text
                } else {
                    theme.text_muted
                },
            ))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(theme.hover_strong))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.set_member_ctcp_open(true, cx);
                        }
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let open = this
                            .member_list
                            .read(cx)
                            .menu
                            .as_ref()
                            .is_some_and(|menu| !menu.ctcp_open);
                        this.set_member_ctcp_open(open, cx);
                    }))
            })
            .when(!enabled, |d| d.text_color(theme.text_muted));
        if enabled && menu.ctcp_open {
            let mut submenu = div()
                .id("member-menu-ctcp-items")
                .occlude()
                .absolute()
                .top(px(-4.))
                .w(px(130.))
                .p_1()
                .bg(theme.surface)
                .border_1()
                .border_color(border)
                .shadow_md();
            submenu = if submenu_left {
                submenu.right(px(210. - 8.))
            } else {
                submenu.left(px(210. - 8.))
            };
            for (index, (key, tag)) in MEMBER_CTCP_ITEMS.into_iter().enumerate() {
                submenu = submenu.child(
                    div()
                        .id(("member-menu-ctcp-item", index))
                        .px_2()
                        .py_1()
                        .child(self.i18n.text(key))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.hover_strong))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.member_command(
                                MemberCommand::Ctcp {
                                    tag: tag.to_owned(),
                                },
                                cx,
                            )
                        })),
                );
            }
            ctcp_row = ctcp_row.child(submenu);
        }
        popup = popup
            .child(div().my_1().border_t_1().border_color(theme.separator))
            .child(ctcp_row);
        // On our own row in a channel, changing the nickname comes last.
        if !menu.private && self.is_own_nickname(menu.network, &menu.nickname) {
            popup = popup
                .child(div().my_1().border_t_1().border_color(theme.separator))
                .child(
                    div()
                        .id("member-menu-nick")
                        .px_2()
                        .py_1()
                        .child(self.i18n.text(Key::ServerMenuNick))
                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                            if *hovered {
                                this.set_member_ctcp_open(false, cx);
                            }
                        }))
                        .when(enabled, |d| {
                            d.cursor_pointer()
                                .hover(|d| d.bg(theme.hover_strong))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_member_prompt(MemberPromptKind::Nick, window, cx)
                                }))
                        })
                        .when(!enabled, |d| d.text_color(theme.text_muted)),
                );
        }
        Some((menu.position, popup.into_any_element()))
    }
}
