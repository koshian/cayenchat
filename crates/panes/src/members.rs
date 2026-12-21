// SPDX-License-Identifier: GPL-3.0-only
//! The virtual member list and the order used by both drawing and selection.

use cayenchat_model::{Conversation, Member, display, names::NameRule};
use gpui::{
    AnyElement, App, Context, Div, ElementId, Render, Rgba, Stateful, UniformListScrollHandle,
    Window, div, prelude::*, px, uniform_list,
};
use std::{borrow::Cow, ops::Range};

/// What the member list shows: the roster with our own row moved to the top.
/// The roster is borrowed as it is, so drawing never copies it; a row's
/// index here is its position on screen.
#[derive(Default)]
pub struct Participants<'a> {
    rows: Cow<'a, [Member]>,
    /// Index in `rows` of the row shown first, when it is not row 0.
    first: Option<usize>,
    /// A missing roster and a known empty roster have different headings.
    complete: bool,
}

impl<'a> Participants<'a> {
    pub fn heading(&self, label: &str) -> String {
        if self.complete {
            format!("{label}: {}", self.len())
        } else {
            label.to_owned()
        }
    }

    /// `members` with our own entry (`own`, compared as IRC nicknames)
    /// first and the others in their order. Unchanged when we
    /// are not listed.
    fn own_first(mapping: NameRule, members: &'a [Member], own: Option<&str>) -> Self {
        let first = own.and_then(|own| {
            members
                .iter()
                .position(|member| mapping.same(&member.nickname, own))
        });
        Self {
            rows: Cow::Borrowed(members),
            first: first.filter(|&at| at != 0),
            complete: true,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn get(&self, index: usize) -> Option<&Member> {
        let at = match self.first {
            Some(first) if index == 0 => first,
            Some(first) if index <= first => index - 1,
            _ => index,
        };
        self.rows.get(at)
    }
}

/// The rows of the right-hand list for `conversation`: a channel's members
/// with our own row first (borrowed, as this runs on every draw), or for a
/// private conversation us followed by the peer, once when both are the same
/// nickname.
pub fn conversation_participants<'a>(
    mapping: NameRule,
    conversation: &'a Conversation,
    own_nickname: Option<&str>,
) -> Participants<'a> {
    if !conversation.is_private() {
        return Participants::own_first(mapping, &conversation.members, own_nickname);
    }
    let mut participants = Vec::with_capacity(2);
    if let Some(own) = own_nickname
        && !mapping.same(own, &conversation.name)
    {
        participants.push(Member::plain(own));
    }
    participants.push(Member::plain(conversation.name.clone()));
    Participants {
        rows: Cow::Owned(participants),
        first: None,
        complete: own_nickname.is_some(),
    }
}

/// Only the current data and optional host interactions cross this boundary.
/// The pane owns layout, list construction and visible-range rendering.
pub trait MemberSource: Clone + 'static {
    fn id(&self) -> ElementId {
        "members".into()
    }
    fn heading(&self) -> Option<(&'static str, Rgba)> {
        None
    }
    fn participants<'a>(&'a self, cx: &'a App) -> Participants<'a>;

    fn name_limit(&self) -> Option<usize> {
        None
    }
    fn rows(&self, range: Range<usize>, _: &mut Window, cx: &mut App) -> Vec<AnyElement> {
        self.participants(cx).draw(range, self.name_limit())
    }

    /// A stable source may cache its view until a notification.
    fn cache_key(&self) -> Option<gpui::EntityId> {
        None
    }
    fn observe(&self, _: &mut Context<MemberPane<Self>>) -> Option<gpui::Subscription> {
        None
    }

    fn begin_draw(&self, _: &mut Window, _: &mut App) {}

    fn scrollbar(&self, _: &App) -> Option<(UniformListScrollHandle, AnyElement)> {
        None
    }
}

pub struct MemberPane<S> {
    source: S,
    _changes: Option<gpui::Subscription>,
}

impl<S: MemberSource> MemberPane<S> {
    pub fn new(source: S, cx: &mut Context<Self>) -> Self {
        Self {
            _changes: source.observe(cx),
            source,
        }
    }
}

impl<S: MemberSource> Render for MemberPane<S> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Self::draw(&self.source, window, cx)
    }
}

impl<S: MemberSource> MemberPane<S> {
    pub(crate) fn draw(data: &S, window: &mut Window, cx: &mut App) -> Div {
        data.begin_draw(window, cx);
        let participants = data.participants(cx);
        let source = data.clone();
        let mut list = uniform_list(data.id(), participants.len(), move |range, window, cx| {
            source.rows(range, window, cx)
        });
        let scrollbar = data.scrollbar(cx);
        if let Some((handle, _)) = &scrollbar {
            list = list.track_scroll(handle);
        }
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .when_some(data.heading(), |pane, (text, color)| {
                pane.child(
                    div()
                        .px_2()
                        .flex_none()
                        .text_sm()
                        .text_color(color)
                        .child(participants.heading(text)),
                )
            })
            .child(list.flex_1().min_h_0().w_full())
            .children(scrollbar.map(|(_, bar)| bar))
    }
}

impl Participants<'_> {
    pub fn draw(&self, range: Range<usize>, limit: Option<usize>) -> Vec<AnyElement> {
        self.draw_with(range, limit, |_| None, |_, _, row| row)
    }

    /// A host may supply avatars and attach its actions to the same rows.
    /// The roster can shrink between layout and paint.
    pub fn draw_with(
        &self,
        range: Range<usize>,
        limit: Option<usize>,
        avatar: impl Fn(&Member) -> Option<Div>,
        decorate: impl Fn(usize, &Member, Stateful<Div>) -> Stateful<Div>,
    ) -> Vec<AnyElement> {
        range
            .map_while(|index| {
                let member = self.get(index)?;
                let row = member_row(index, member, limit, avatar(member));
                Some(decorate(index, member, row).into_any_element())
            })
            .collect()
    }
}

fn member_row(
    index: usize,
    member: &Member,
    limit: Option<usize>,
    avatar: Option<Div>,
) -> Stateful<Div> {
    let has_avatar = avatar.is_some();
    div()
        .id(("member", index))
        .debug_selector(move || format!("member-row-{index}"))
        .px_2()
        .py(px(1.))
        .when_some(avatar, |row, avatar| {
            row.flex().items_center().gap_1().child(avatar)
        })
        // UniformList measures the first row only. A name must never wrap.
        .child(
            div()
                .when(has_avatar, |name| name.flex_1())
                .min_w_0()
                .truncate()
                .child(display::shown_line(&member.label(), limit)),
        )
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::rc::Rc;

    #[derive(Clone)]
    struct Roster(Rc<Vec<Member>>);

    impl MemberSource for Roster {
        fn participants<'a>(&'a self, _: &'a App) -> Participants<'a> {
            Participants::own_first(NameRule::EXACT, &self.0, Some("me"))
        }
    }

    #[gpui::test]
    fn member_pane_runs_on_a_roster_alone(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut rows: Vec<_> = (0..500)
                .map(|i| Member::plain(format!("nick{i}")))
                .collect();
            rows.push(Member::plain("me"));
            MemberPane::new(Roster(Rc::new(rows)), cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("member-row-0").is_some());
        assert!(cx.debug_bounds("member-row-1").is_some());
        assert!(cx.debug_bounds("member-row-500").is_none());
        view.update(cx, |view, cx| {
            assert_eq!(view.source.participants(cx).get(0).unwrap().nickname, "me");
            Rc::make_mut(&mut view.source.0).truncate(1);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("member-row-0").is_some());
        assert!(cx.debug_bounds("member-row-1").is_none());
    }
}
