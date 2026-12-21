// SPDX-License-Identifier: GPL-3.0-only
//! Shared chat screen. Hosts provide member data, the remaining panes,
//! size limits and persistence policy.

use std::ops::RangeInclusive;

use crate::members::{MemberPane, MemberSource};
use cayenchat_ui_common::splitter::{self, Anchor, Axis};
use gpui::{
    AnyElement, Context, Div, Rgba, Stateful, StyleRefinement, Window, div, prelude::*, px,
};

/// Sizes for one frame. Desktop may not yet know the column's height when
/// it first renders. Until the user drags, equal flex panes split it evenly.
pub struct Layout {
    right_width: f32,
    widths: RangeInclusive<f32>,
    members_height: Option<f32>,
    heights: RangeInclusive<f32>,
    column_height: Option<f32>,
}

impl Layout {
    pub fn new(
        right_width: f32,
        widths: RangeInclusive<f32>,
        members_height: Option<f32>,
        column_height: Option<f32>,
        min_height: f32,
    ) -> Self {
        let max_height =
            column_height.map_or(min_height, |height| (height - min_height).max(min_height));
        Self {
            right_width: right_width.clamp(*widths.start(), *widths.end()),
            widths,
            members_height: members_height.map(|height| height.clamp(min_height, max_height)),
            heights: min_height..=max_height,
            column_height,
        }
    }

    /// Available width for hosts that need to wrap log rows explicitly.
    pub fn left_width(&self, viewport: f32) -> f32 {
        (viewport - self.right_width - splitter::HANDLE_THICKNESS).max(0.)
    }
}

/// The member list and tree split the right column and clip their contents
/// at the boundary, even in a narrow window.
pub fn side_pane(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    side_frame(div(), id)
}

fn side_frame(frame: Div, id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    frame
        .id(id)
        .relative()
        .overflow_hidden()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
}

/// Both columns may carry extra host listeners and measurements. The
/// combined log is optional. Input can be an editor or a read-only notice.
pub struct ChatScreen<S> {
    pub left: Div,
    pub right: Div,
    pub log: Div,
    pub input: AnyElement,
    pub combined: Option<Div>,
    /// Host focus, key bindings and wallpaper behind the roster.
    pub member_frame: Div,
    pub members: S,
    pub tree: Stateful<Div>,
}

impl<S: MemberSource> ChatScreen<S> {
    pub fn draw<V: 'static>(
        self,
        layout: Layout,
        border: Rgba,
        window: &mut Window,
        cx: &mut Context<V>,
        resize_right: fn(&mut V, f32, &mut Context<V>),
        resize_members: fn(&mut V, f32, &mut Context<V>),
    ) -> Div {
        let right_split = splitter::splitter(
            "right-split",
            Axis::Horizontal,
            Anchor::After,
            layout.right_width,
            layout.widths,
            border,
            cx,
            move |host, width, _, cx| resize_right(host, width, cx),
        );
        let height = layout
            .members_height
            .or(layout.column_height.map(|height| height / 2.))
            .unwrap_or(*layout.heights.start());
        let members_split = splitter::splitter(
            "members-split",
            Axis::Vertical,
            Anchor::Before,
            height,
            layout.heights,
            border,
            cx,
            move |host, height, _, cx| resize_members(host, height, cx),
        );

        let left = self
            .left
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.log)
            .child(self.input)
            .children(self.combined);
        let members = match self.members.cache_key() {
            // Keep the entity across frames without observing it from the parent:
            // the parent already notifies the list when the roster changes.
            Some(key) => window.with_global_id(("roster", key).into(), |id, window| {
                window.with_element_state(id, |pane: Option<gpui::Entity<MemberPane<S>>>, _| {
                    let pane =
                        pane.unwrap_or_else(|| cx.new(|cx| MemberPane::new(self.members, cx)));
                    let element = pane
                        .clone()
                        .cached(StyleRefinement::default().flex_1().min_h_0());
                    (element.into_any_element(), pane)
                })
            }),
            None => MemberPane::draw(&self.members, window, cx).into_any_element(),
        };
        let right = self
            .right
            .relative()
            .flex()
            .flex_col()
            .w(px(layout.right_width))
            .flex_shrink_0()
            .h_full()
            // A plain height would lose to the list's zero flex basis.
            .child(
                side_frame(self.member_frame, "member-list-pane")
                    .debug_selector(|| "pane-members".into())
                    .child(members)
                    .when_some(layout.members_height, |d, height| {
                        d.flex_none().flex_basis(px(height)).h(px(height))
                    }),
            )
            .child(members_split)
            .child(self.tree);
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(left)
            .child(right_split)
            .child(right)
    }
}
