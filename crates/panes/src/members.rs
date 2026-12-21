// SPDX-License-Identifier: GPL-3.0-only
//! The virtual member list and the order used by both drawing and selection.

use cayenchat_model::{Conversation, Member, display, names::NameRule};
use gpui::{
    AnyElement, App, Div, ElementId, Rgba, Stateful, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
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

/// A member pane, with an optional heading and an optional external scrollbar.
/// GPUI borrows the visible rows later, so even a large roster stays in place.
pub struct MemberPane<'a> {
    pub id: ElementId,
    pub heading: Option<(&'a str, Rgba)>,
    pub scroll: Option<&'a UniformListScrollHandle>,
}

impl MemberPane<'_> {
    pub fn draw(
        self,
        participants: &Participants<'_>,
        render: impl Fn(Range<usize>, &mut Window, &mut App) -> Vec<AnyElement> + 'static,
    ) -> Div {
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .when_some(self.heading, |pane, (text, color)| {
                pane.child(
                    div()
                        .px_2()
                        .flex_none()
                        .text_sm()
                        .text_color(color)
                        .child(participants.heading(text)),
                )
            })
            .child(
                uniform_list(self.id, participants.len(), render)
                    .when_some(self.scroll, |list, scroll| list.track_scroll(scroll))
                    .flex_1()
                    .min_h_0()
                    .w_full(),
            )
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
    use gpui::{Context, Render, TestAppContext};

    struct Roster(Vec<Member>);

    impl Roster {
        fn participants(&self) -> Participants<'_> {
            Participants::own_first(NameRule::EXACT, &self.0, Some("me"))
        }
    }

    impl Render for Roster {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            MemberPane {
                id: "members".into(),
                heading: None,
                scroll: None,
            }
            .draw(
                &self.participants(),
                cx.processor(|this, range, _, _| this.participants().draw(range, None)),
            )
        }
    }

    #[gpui::test]
    fn member_pane_runs_on_a_roster_alone(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| {
            let mut rows: Vec<_> = (0..500)
                .map(|i| Member::plain(format!("nick{i}")))
                .collect();
            rows.push(Member::plain("me"));
            Roster(rows)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("member-row-0").is_some());
        assert!(cx.debug_bounds("member-row-1").is_some());
        assert!(cx.debug_bounds("member-row-500").is_none());
        view.update(cx, |view, cx| {
            assert_eq!(view.participants().get(0).unwrap().nickname, "me");
            view.0.truncate(1);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("member-row-0").is_some());
        assert!(cx.debug_bounds("member-row-1").is_none());
    }
}
