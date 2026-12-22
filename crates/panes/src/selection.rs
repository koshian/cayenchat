// SPDX-License-Identifier: GPL-3.0-only
//! Plain chat data for screens without local groups or roster actions.

use crate::header::{ConversationHeader, InlineHeader, Notice};
use crate::input::InputPane;
use crate::log::{LogColors, TimeColumn};
use crate::log_pane::{BoundedLog, LogFrame, ReadLog, details_unavailable};
use crate::members::{MemberSource, Participants, conversation_participants};
use crate::screen::ChatScreen;
use crate::tree::{self, TreeKey};
use cayenchat_app::{ChatState, DisplayTree, Selection};
use cayenchat_model::{ConversationId, NetworkId, names::NameRule};
use cayenchat_ui_common::log_list::LogList;
use gpui::{AppContext, Context, Entity, Pixels, SharedString, Size, Window, div, prelude::*, px};
use std::rc::Rc;

type SelectChannel = Rc<dyn Fn(ConversationId, &str, &mut gpui::App)>;

/// Virtual rows and the selection action for a plain server/channel tree.
pub struct ConversationTree {
    // Keeping a strong owner between draws would force a copy of the
    // entire chat history for each incoming change.
    chat: std::rc::Weak<ChatState>,
    selected: Option<ConversationId>,
    scope: String,
    muted: gpui::Rgba,
    highlight: gpui::Rgba,
    tree: LogList<TreeKey>,
    select: SelectChannel,
}

impl ConversationTree {
    /// Keep scroll anchors in the same ID space. Presses capture the scope
    /// they were drawn in; the receiver checks it again at delivery time.
    pub fn for_screen<V: 'static>(
        tree: &mut Option<Entity<Self>>,
        data: &ChatSelection,
        cx: &mut Context<V>,
        select: fn(&mut V, ConversationId, &str, &mut Context<V>),
    ) -> Entity<Self> {
        if let Some(source) = tree {
            source.update(cx, |source, _| {
                if source.scope != data.scope {
                    source.tree = LogList::new_top();
                }
                if source.scope != data.scope || !source.chat.ptr_eq(&Rc::downgrade(&data.chat)) {
                    source.sync(data);
                }
                source.chat = Rc::downgrade(&data.chat);
                source.scope.clone_from(&data.scope);
                source.selected = data.selected;
                source.muted = data.muted;
                source.highlight = data.highlight;
            });
            return source.clone();
        }
        let host = cx.weak_entity();
        let source = cx.new(|_| {
            let mut source = Self {
                chat: Rc::downgrade(&data.chat),
                scope: data.scope.clone(),
                selected: data.selected,
                muted: data.muted,
                highlight: data.highlight,
                tree: LogList::new_top(),
                select: Rc::new(move |id, scope, cx| {
                    let _ = host.update(cx, |this, cx| select(this, id, scope, cx));
                }),
            };
            source.sync(data);
            source
        });
        *tree = Some(source.clone());
        source
    }

    fn sync(&mut self, data: &ChatSelection) {
        let display = DisplayTree {
            servers: data.chat.server_channels(),
            ..Default::default()
        };
        let rows = tree::visible_rows(
            &display,
            data.selected.map_or(Selection::None, Selection::Channel),
            false,
            |_, _| Default::default(),
        );
        tree::sync(&mut self.tree, &rows);
    }
}

impl tree::TreeSource for ConversationTree {
    fn tree(&self) -> &LogList<TreeKey> {
        &self.tree
    }
    fn scope(&self) -> &str {
        &self.scope
    }
    fn name_limit(&self) -> Option<usize> {
        Some(1024)
    }

    fn item(&self, index: usize, _: &mut Context<Self>) -> Option<tree::Item<'_>> {
        let chat = self.chat.upgrade()?;
        match self.tree.key_at(index)? {
            TreeKey::Server(id) => {
                let id = NetworkId(id);
                let info = ConversationHeader::new(&chat, Selection::Server(id));
                Some(tree::Item::Server {
                    id,
                    label: info.network_name().to_owned().into(),
                    status: Some((info.status_text(), self.muted)),
                })
            }
            TreeKey::Channel(id) => {
                let id = ConversationId(id);
                Some(tree::Item::Channel {
                    id,
                    name: chat.conversation(id)?.name.clone().into(),
                    unread: false,
                    dragging: false,
                    selection: (self.selected == Some(id)).then_some(self.highlight),
                })
            }
            TreeKey::Group(_) | TreeKey::NewGroup => None,
        }
    }

    fn on_channel(
        &self,
        id: ConversationId,
        _: &Context<Self>,
    ) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
        // A new snapshot may already have arrived before the next frame.
        let scope = self.scope.clone();
        let select = self.select.clone();
        move |_, _, cx| select(id, &scope, cx)
    }
}

/// A screen's current conversation, borrowing all chat data through one
/// shared handle. A new set of values has a new handle.
#[derive(Clone)]
pub struct ChatSelection {
    pub chat: Rc<ChatState>,
    pub selected: Option<ConversationId>,
    pub scope: String,
    pub muted: gpui::Rgba,
    pub highlight: gpui::Rgba,
}

impl MemberSource for ChatSelection {
    fn id(&self) -> gpui::ElementId {
        let id = self.selected.map_or(0, |id| id.0);
        SharedString::from(format!("members-{}-{id}", self.scope)).into()
    }
    fn heading(&self) -> Option<(&'static str, gpui::Rgba)> {
        Some(("Members", self.muted))
    }
    fn participants<'a>(&'a self, _: &'a gpui::App) -> Participants<'a> {
        self.members()
    }
    fn name_limit(&self) -> Option<usize> {
        Some(256)
    }
}

impl ChatSelection {
    fn header(&self) -> ConversationHeader<'_> {
        let selection = self
            .selected
            .map(Selection::Channel)
            .or_else(|| {
                self.chat
                    .networks()
                    .first()
                    .map(|n| Selection::Server(n.id))
            })
            .unwrap_or(Selection::None);
        ConversationHeader::new(&self.chat, selection)
    }

    pub fn members(&self) -> Participants<'_> {
        self.selected
            .filter(|id| !details_unavailable(&self.chat, *id))
            .and_then(|id| self.chat.conversation(id))
            .map(|c| conversation_participants(NameRule::EXACT, c, None))
            .unwrap_or_default()
    }
}

impl<'a> ChatScreen<'a, ChatSelection, ConversationTree, ReadLog> {
    /// Populate all four panes from one selection. Hosts with additional
    /// actions can supply their own sources to the same screen, or add the
    /// combined log.
    pub fn from_selection(
        data: &'a ChatSelection,
        tree: Entity<ConversationTree>,
        log: &LogList,
        (time, colors): (TimeColumn, LogColors),
        column: Size<Pixels>,
        notices: Vec<Notice>,
        input: InputPane,
    ) -> Self {
        let padding = px(8.);
        Self {
            header: Some(InlineHeader {
                info: data.header(),
                max_height: column.height / 3.,
                muted: data.muted,
                notices,
            }),
            left: div(),
            right: div(),
            log_frame: LogFrame {
                surface: div().id("channel-log").px(padding),
                grow: 1.,
                overlay: None,
            },
            log: ReadLog::Channel(BoundedLog {
                chat: data.chat.clone(),
                selected: data.selected,
                state: log.state.clone(),
                line_width: (column.width - padding * 2.).max(px(0.)),
                time,
                colors,
            }),
            input,
            combined: None,
            member_frame: div(),
            members: data.clone(),
            tree_frame: div(),
            tree,
        }
    }
}
