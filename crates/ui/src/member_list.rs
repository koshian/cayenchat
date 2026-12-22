// SPDX-License-Identifier: GPL-3.0-only
//! Desktop state and interactions for the shared member pane (#1509).
//!
//! The list observes the selected conversation of its view. It owns the
//! scroll position and selection. The host supplies avatar inputs and opens
//! context menus in response to row actions.

use super::*;
use cayenchat_app::ViewId;
use cayenchat_panes::members::{MemberPane, MemberSource, Participants, conversation_participants};
use member_selection::{Click, MemberSelection};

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

pub(crate) struct MenuRequest {
    conversation: ConversationId,
    index: usize,
    nickname: SharedString,
    position: Point<Pixels>,
}

impl EventEmitter<MenuRequest> for MemberList {}

/// The list of the selected conversation's participants.
pub(crate) struct MemberList {
    state: Entity<AppState>,
    view: ViewId,
    focus: FocusHandle,
    avatars: Rc<avatars::AvatarRows>,
    pub(crate) avatar_draw: Option<avatars::AvatarDraw>,
    pub(crate) scroll: UniformListScrollHandle,
    avatar_visible_start: usize,
    /// Members chosen in the list of the selected channel.
    pub(crate) selection: MemberSelection,
    pub(crate) menu: Option<MemberMenu>,
    drawn: Option<MemberData<'static>>,
    _state_changed: Subscription,
    _theme_changed: Subscription,
    #[cfg(test)]
    pub(crate) checks: usize,
    #[cfg(test)]
    pub(crate) renders: usize,
}

/// Compare borrowed data on notification. Only a draw saves owned strings.
#[derive(PartialEq)]
struct MemberData<'a> {
    conversation: Option<ConversationId>,
    peer_name: Option<Cow<'a, str>>,
    members_revision: u64,
    network: Option<NetworkId>,
    own_nickname: Option<Cow<'a, str>>,
    name_rule: Option<names::NameRule>,
}

impl<'a> MemberData<'a> {
    fn of(state: &'a AppState, view: ViewId) -> Self {
        let channel = state.selected_channel_in(view);
        let network = channel.map(|channel| channel.network);
        MemberData {
            conversation: channel.map(|channel| channel.id),
            peer_name: channel
                .filter(|channel| channel.is_private())
                .map(|channel| Cow::Borrowed(channel.name.as_str())),
            members_revision: channel.map_or(0, |channel| channel.members_revision),
            network,
            own_nickname: network
                .and_then(|network| state.own_nickname(network))
                .map(Cow::Borrowed),
            name_rule: network.map(|network| state.name_rule(network)),
        }
    }
}

impl MemberData<'_> {
    fn into_owned(self) -> MemberData<'static> {
        MemberData {
            peer_name: self.peer_name.map(|name| Cow::Owned(name.into_owned())),
            own_nickname: self.own_nickname.map(|name| Cow::Owned(name.into_owned())),
            ..self
        }
    }
}

impl EventEmitter<avatars::Queued> for MemberList {}

impl MemberList {
    pub(crate) fn new(
        state: Entity<AppState>,
        view: ViewId,
        focus: FocusHandle,
        avatars: Rc<avatars::AvatarRows>,
        cx: &mut Context<Self>,
    ) -> Self {
        let changed = cx.observe(&state, |this, state, cx| {
            #[cfg(test)]
            {
                this.checks += 1;
            }
            let data = MemberData::of(state.read(cx), this.view);
            if this.drawn.as_ref() != Some(&data) {
                cx.notify();
            }
        });
        Self {
            state,
            view,
            focus,
            _state_changed: changed,
            avatar_draw: None,
            avatars,
            scroll: UniformListScrollHandle::new(),
            avatar_visible_start: 0,
            selection: MemberSelection::default(),
            #[cfg(test)]
            checks: 0,
            #[cfg(test)]
            renders: 0,
            menu: None,
            drawn: None,
            _theme_changed: cx.observe_global::<Theme>(|_, cx| cx.notify()),
        }
    }

    /// Nicknames can be reused before the next draw, even on a reconnect.
    pub(crate) fn forget_if(&mut self, removed: impl Fn(ConversationId) -> bool) -> bool {
        let changed = self.selection.forget_if(&removed);
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| removed(menu.conversation))
        {
            self.menu = None;
            return true;
        }
        changed
    }

    fn row_is_current(
        &self,
        conversation: ConversationId,
        index: usize,
        nickname: &str,
        cx: &App,
    ) -> bool {
        let state = self.state.read(cx);
        state.selection_in(self.view) == Selection::Channel(conversation)
            && selected_participants(state, self.view)
                .get(index)
                .is_some_and(|member| member.nickname == nickname)
    }

    /// Whoever left (or renamed) is no longer chosen, and the menu opened on
    /// them alone closes, so a later user of that nickname is not acted on.
    /// Called with every roster of a channel, including ones never applied.
    /// A group menu stays open: it acts on who is still chosen.
    pub(crate) fn retain_present(
        &mut self,
        mapping: names::NameRule,
        conversation: ConversationId,
        members: &[Member],
    ) -> bool {
        let unchosen = self
            .selection
            .retain_present(mapping, conversation, members);
        let closed = self.menu.take_if(|menu| {
            menu.conversation == conversation
                && menu.group.is_empty()
                && !members
                    .iter()
                    .any(|member| mapping.same(&member.nickname, &menu.nickname))
        });
        unchosen || closed.is_some()
    }

    /// Applies a click on row `index` of the selected channel's list.
    fn click(&mut self, state: &AppState, index: usize, click: Click) {
        let Some(channel) = state.selected_channel_in(self.view) else {
            return;
        };
        let members = selected_participants(state, self.view);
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
        let Some(channel) = state.selected_channel_in(self.view) else {
            return false;
        };
        let conversation = channel.id;
        let mapping = state.name_rule(channel.network);
        let members = selected_participants(state, self.view);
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
        let track_avatar_inputs =
            !(range == (0..1) && self.scroll.0.borrow().base_handle.logical_scroll_top().0 > 0);
        let Some(drawn) = &self.drawn else {
            return Vec::new();
        };
        let theme = theme::current(cx);
        let state = self.state.read(cx);
        let Some(channel) = state.selected_channel_in(self.view) else {
            return Vec::new();
        };
        if drawn.conversation != Some(channel.id) {
            return Vec::new();
        }
        let participants = selected_participants(state, self.view);
        let network = channel.network;
        let conversation = channel.id;
        let mapping = state.name_rule(network);

        let queued = self.avatars.queued();
        let rows = participants.draw_with(
            range,
            None,
            |member| {
                if track_avatar_inputs {
                    self.avatars.record_nickname(
                        avatars::Pane::MemberList,
                        mapping,
                        &member.nickname,
                    );
                }
                let nickname = member.nickname.as_str();
                self.avatar_draw.as_ref().map(|draw| {
                    let url = draw.url(state, network, nickname, None);
                    self.avatars.slot(
                        url.as_deref()
                            .filter(|_| track_avatar_inputs)
                            .and_then(|url| {
                                draw.lookups
                                    .read(cx)
                                    .avatar_request(network, nickname, url, state)
                            }),
                        url.as_deref(),
                        nickname,
                        avatars::Pane::MemberList,
                        avatars::SLOT,
                        window.scale_factor(),
                        track_avatar_inputs,
                    )
                })
            },
            |index, member, row| {
                let selected = selection.contains(mapping, conversation, member);
                let nickname: SharedString = member.nickname.clone().into();
                let clicked = nickname.clone();
                exclusive_row(row)
                    .when(selected, |d| d.bg(theme.selected))
                    .when(!selected, |d| d.hover(|d| d.bg(theme.hover)))
                    // A shortened name is read in full on hover.
                    .when(!member_menu_open, |row| {
                        row.tooltip({
                            let member = member.clone();
                            move |_, cx| {
                                let full = display::shown_line(&member.label(), None).into();
                                cx.new(|_| tooltip::TextTooltip(full)).into()
                            }
                        })
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |list, event: &MouseDownEvent, window, cx| {
                            window.focus(&list.focus, cx);
                            if list.row_is_current(conversation, index, &clicked, cx) {
                                let click = if event.modifiers.secondary(cx) {
                                    Click::Toggle
                                } else if event.modifiers.shift {
                                    Click::Range
                                } else {
                                    Click::Only
                                };
                                list.click(list.state.read(cx), index, click);
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            cx.emit(MenuRequest {
                                conversation,
                                index,
                                nickname: nickname.clone(),
                                position: event.position,
                            });
                        }),
                    )
            },
        );
        self.avatars.finish_rows(queued, window, cx);
        rows
    }
}

impl MemberList {
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        self.avatar_visible_start = self.scroll.0.borrow().base_handle.logical_scroll_top().0;
        self.drawn = Some(MemberData::of(self.state.read(cx), self.view).into_owned());
        self.avatars
            .begin_draw(avatars::Pane::MemberList, window, cx);
    }
}

#[derive(Clone)]
pub(crate) struct DesktopMembers(pub Entity<MemberList>);

impl MemberSource for DesktopMembers {
    fn cache_key(&self) -> Option<gpui::EntityId> {
        Some(self.0.entity_id())
    }

    fn observe(&self, cx: &mut Context<MemberPane<Self>>) -> Option<Subscription> {
        Some(cx.observe(&self.0, |_, _, cx| cx.notify()))
    }

    fn begin_draw(&self, window: &mut Window, cx: &mut App) {
        self.0.update(cx, |list, cx| list.prepare(window, cx));
    }

    fn participants<'a>(&'a self, cx: &'a App) -> Participants<'a> {
        let list = self.0.read(cx);
        selected_participants(list.state.read(cx), list.view)
    }

    fn rows(
        &self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        self.0.update(cx, |list, cx| list.rows(range, window, cx))
    }

    fn scrollbar(&self, cx: &App) -> Option<(UniformListScrollHandle, AnyElement)> {
        let scroll = &self.0.read(cx).scroll;
        Some((
            scroll.clone(),
            scrollbar::scrollbar("scrollbar-members", scroll, theme::current(cx).text_muted)
                .into_any_element(),
        ))
    }
}

/// [`conversation_participants`] of the selected conversation. Takes the app
/// state alone so the rows can be held while the selection is changed.
fn selected_participants(state: &AppState, view: ViewId) -> Participants<'_> {
    let Some(conversation) = state.selected_channel_in(view) else {
        return Participants::default();
    };
    let own = state.own_nickname(conversation.network);
    conversation_participants(state.name_rule(conversation.network), conversation, own)
}

/// How many of the member menu's choices apply: a private conversation's
/// peer gets only WHOIS and a private message, no channel operations.
pub(crate) fn member_menu_choice_count(private: bool, total: usize) -> usize {
    if private { 2.min(total) } else { total }
}

/// What the window does with its member list.
impl ChatWindow {
    pub(crate) fn clear_member_selection(&mut self, cx: &mut Context<Self>) {
        self.member_list.update(cx, |list, cx| {
            list.selection.clear();
            cx.notify();
        });
        cx.notify();
    }

    /// Applies a click on row `index` of the selected channel's member list.
    pub(crate) fn click_member(&mut self, index: usize, click: Click, cx: &mut Context<Self>) {
        self.member_list.update(cx, |list, cx| {
            list.click(self.state.read(cx), index, click);
            cx.notify();
        });
    }

    /// Closes the member menu; whether one was open.
    pub(crate) fn close_member_menu(&mut self, cx: &mut Context<Self>) -> bool {
        self.take_member_menu(cx).is_some()
    }

    pub(crate) fn take_member_menu(&mut self, cx: &mut Context<Self>) -> Option<MemberMenu> {
        self.member_list.update(cx, |list, cx| {
            let menu = list.menu.take()?;
            cx.notify();
            Some(menu)
        })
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
        if self.state.read(cx).selected_channel().is_none() {
            return;
        }
        cx.stop_propagation();
        if self.member_list.update(cx, |list, cx| {
            let moved = list.move_by_key(self.state.read(cx), key);
            if moved {
                cx.notify();
            }
            moved
        }) {
            cx.notify();
        }
    }

    /// Reject input from a frame that showed a different conversation or roster.
    pub(crate) fn open_member_menu(
        &mut self,
        request: &MenuRequest,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let index = request.index;
        let position = request.position;
        if !self.member_list.read(cx).row_is_current(
            request.conversation,
            index,
            &request.nickname,
            cx,
        ) {
            return;
        }
        let nickname = request.nickname.to_string();
        let Some(channel) = self.state.read(cx).selected_channel() else {
            return;
        };
        let (network, conversation, name, private) = (
            channel.network,
            channel.id,
            channel.name.clone(),
            channel.is_private(),
        );
        let mapping = self.state.read(cx).name_rule(network);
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
                &selected_participants(self.state.read(cx), ViewId::PRIMARY),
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
        self.member_list.update(cx, |list, cx| {
            list.menu = Some(menu);
            cx.notify();
        });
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
            .registered_connection(menu.network, cx)
            .and_then(|connection| connection.send_member_command(&menu.nickname, command.clone()));
        self.report_sent(menu.network, result, cx);
        cx.notify();
    }

    /// The members of a group menu who are still chosen, now. The menu keeps
    /// the nicknames it was opened with, but while it is open someone may have
    /// left and someone else taken the nickname; the choice is trimmed with
    /// every roster, so a newcomer is not among the chosen.
    pub(crate) fn menu_group_now(&self, menu: &MemberMenu, cx: &App) -> Vec<String> {
        let state = self.state.read(cx);
        let id = menu.conversation;
        let Some(conversation) = state.conversation(id) else {
            return Vec::new();
        };
        let mapping = state.name_rule(menu.network);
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
                    self.registered_connection(menu.network, cx)
                        .and_then(|connection| connection.send_member_modes(channel, mode, &group))
                });
            self.report_sent(menu.network, result, cx);
        }
        cx.notify();
    }

    /// Whether `whois_target` has someone, without walking the member list,
    /// which this runs for on every chat notification.
    pub(crate) fn can_whois_selected(&self, cx: &App) -> bool {
        let Some(conversation) = self.state.read(cx).selected_channel() else {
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
        let state = self.state.read(cx);
        let conversation = state.selected_channel()?;
        if conversation.is_private() {
            return self
                .conversation_ids
                .peer_name(conversation.network, conversation.id)
                .map(str::to_owned);
        }
        let mut chosen = self.member_list.read(cx).selection.nicknames(
            state.name_rule(conversation.network),
            conversation.id,
            &conversation.members,
        );
        (chosen.len() == 1).then(|| chosen.remove(0))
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
        let enabled = self.registered_connection(menu.network, cx).is_ok();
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
        if !menu.private
            && self
                .state
                .read(cx)
                .is_own_nickname(menu.network, &menu.nickname)
        {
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

#[cfg(test)]
mod tests {
    use super::{Member, NetworkId};
    #[gpui::test]
    fn two_member_panes_follow_their_own_view_without_a_chat_window(cx: &mut gpui::TestAppContext) {
        use super::{
            AppState, DesktopMembers, MemberList, MemberPane, MemberSource, ViewId, avatars,
        };
        use cayenchat_app::{Command, Missing, NetworkConfig};
        use gpui::AppContext as _;

        crate::support::install_test_globals(cx);
        let network = NetworkId(1);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "test".into(),
            channels: vec!["#a".into()],
            name_rule: cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
        }]);
        let second = state.open_view();
        let a = state.channel_id(network, "#a").unwrap();
        let dm = state
            .private_conversation(network, "bob", "Bob", Missing::Create)
            .unwrap();
        state.dispatch(Command::SelectChannel(a));
        state.dispatch_in(second, Command::SelectChannel(dm));
        let state = cx.new(|_| state);
        // Just the cached view boundary used by ChatScreen. An uncached
        // window root always draws when any entity it reads changes.
        struct Frame(gpui::Entity<MemberPane<DesktopMembers>>);
        impl gpui::Render for Frame {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                use gpui::Styled as _;
                self.0
                    .clone()
                    .cached(gpui::StyleRefinement::default().size_full())
            }
        }
        let pane = |view, cx: &mut gpui::TestAppContext| {
            let slot = cx.reserve_entity();
            let avatars = avatars::Avatars::new(false, state.entity_id(), slot.entity_id());
            let list = cx.insert_entity(slot, |cx| {
                MemberList::new(state.clone(), view, cx.focus_handle(), avatars.rows, cx)
            });
            cx.add_window_view(|_, cx| {
                Frame(cx.new(|cx| MemberPane::new(DesktopMembers(list.clone()), cx)))
            });
            list
        };
        let primary = pane(ViewId::PRIMARY, cx);
        let other = pane(second, cx);
        let first = |list: &gpui::Entity<MemberList>, cx: &gpui::TestAppContext| {
            cx.read(|cx| {
                DesktopMembers(list.clone())
                    .participants(cx)
                    .get(0)
                    .map(|m| m.nickname.clone())
            })
        };
        let renders = |cx: &gpui::TestAppContext| {
            cx.read(|cx| (primary.read(cx).renders, other.read(cx).renders))
        };
        assert_eq!(first(&primary, cx), None);
        assert_eq!(first(&other, cx).as_deref(), Some("Bob"));
        let before = renders(cx);
        cx.update(|cx| {
            state
                .as_mut(cx)
                .set_members(network, "#a", vec![Member::plain("alice")]);
        });
        cx.run_until_parked();
        assert_eq!(first(&primary, cx).as_deref(), Some("alice"));
        assert_eq!(renders(cx), (before.0 + 1, before.1));
        cx.update(|cx| {
            state
                .as_mut(cx)
                .rename_private(network, "bob", "bob", "BOB");
        });
        cx.run_until_parked();
        assert_eq!(first(&other, cx).as_deref(), Some("BOB"));
        assert_eq!(renders(cx), (before.0 + 1, before.1 + 1));
        cx.update(|cx| {
            state
                .as_mut(cx)
                .dispatch_in(second, Command::SelectChannel(a));
        });
        cx.run_until_parked();
        assert_eq!(first(&other, cx).as_deref(), Some("alice"));
        assert_eq!(renders(cx), (before.0 + 1, before.1 + 2));
        cx.update(|cx| {
            state.as_mut(cx).set_members(network, "#a", Vec::new());
        });
        cx.run_until_parked();
        assert_eq!(first(&primary, cx), None);
        assert_eq!(first(&other, cx), None);
        assert_eq!(renders(cx), (before.0 + 2, before.1 + 3));
    }

    #[gpui::test]
    fn member_rows_can_draw_while_the_window_is_borrowed(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = crate::support::window(&crate::settings_with_channels("#a,#b"), cx);
        let network = NetworkId(1);
        chat.update(cx, |chat, cx| {
            chat.state.update(cx, |state, cx| {
                cx.notify();
                for name in ["#a", "#b"] {
                    state.joined_channel(network, name);
                    state.set_members(network, name, vec![Member::plain("alice")]);
                }
                let id = state.channel_id(network, "#a").unwrap();
                state.dispatch(cayenchat_app::Command::SelectChannel(id));
            });
            cx.notify();
        });
        cx.run_until_parked();
        chat.update_in(cx, |chat, window, cx| {
            chat.member_list.update(cx, |list, cx| {
                assert_eq!(list.rows(0..2, window, cx).len(), 1);
            });
            // A late callback for #a must not draw #b with the old inputs.
            chat.state.update(cx, |state, _| {
                let id = state.channel_id(network, "#b").unwrap();
                state.dispatch(cayenchat_app::Command::SelectChannel(id));
            });
            chat.member_list.update(cx, |list, cx| {
                assert!(list.rows(0..1, window, cx).is_empty());
            });
        });
    }
}
