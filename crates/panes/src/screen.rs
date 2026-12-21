// SPDX-License-Identifier: GPL-3.0-only
//! Shared chat screen. Hosts provide data, capabilities and layout preferences.

use std::ops::RangeInclusive;

use crate::header::InlineHeader;
use crate::input::InputPane;
use crate::log_pane::{LogFrame, LogPane, LogSource};
use crate::members::{MemberPane, MemberSource};
use crate::tree::{ChannelTreePane, TreeSource};
use cayenchat_ui_common::splitter::{self, Anchor, Axis};
use gpui::{
    AnyElement, App, Context, Div, Entity, Render, Rgba, Stateful, StyleRefinement, Window, div,
    prelude::*, px,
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

// Keep a pane across frames without observing it from its parent: the
// parent already routes notifications to the sources of cached panes.
fn cached_pane<P: Render + 'static>(
    key: (&'static str, gpui::EntityId),
    window: &mut Window,
    cx: &mut App,
    new: impl FnOnce(&mut Context<P>) -> P,
) -> AnyElement {
    window.with_global_id(key.into(), |id, window| {
        window.with_element_state(id, |pane: Option<Entity<P>>, _| {
            let pane = pane.unwrap_or_else(|| cx.new(new));
            let element = pane
                .clone()
                .cached(StyleRefinement::default().flex_1().min_h_0().w_full());
            (element.into_any_element(), pane)
        })
    })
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

fn log_view<L: LogSource>(source: L, window: &mut Window, cx: &mut App) -> AnyElement {
    match source.cache_key() {
        Some(key) => cached_pane(("log", key), window, cx, |cx| LogPane::new(source, cx)),
        None => LogPane::draw(&source, window, cx).into_any_element(),
    }
}

/// An optional second log below the editor. The drag handle straddles the
/// border, outside the log's clipped surface.
pub struct Combined<L> {
    pub log: L,
    pub surface: Stateful<Div>,
    pub grow: f32,
    pub split_handle: AnyElement,
}

/// Both columns may carry extra host listeners and measurements. The
/// combined log is optional. Input can be an editor or a read-only notice.
pub struct ChatScreen<'a, S, T, L> {
    pub header: Option<InlineHeader<'a>>,
    pub left: Div,
    pub right: Div,
    pub log_frame: LogFrame,
    pub log: L,
    pub input: InputPane,
    pub combined: Option<Combined<L>>,
    /// Host focus, key bindings and wallpaper behind the roster.
    pub member_frame: Div,
    pub members: S,
    pub tree_frame: Div,
    pub tree: Entity<T>,
}

impl<S: MemberSource, T: TreeSource, L: LogSource> ChatScreen<'_, S, T, L> {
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

        let log = log_view(self.log, window, cx);
        let combined = self.combined.map(|combined| {
            let mut frame = div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .border_t_1()
                .border_color(border)
                .child(combined.surface.child(log_view(combined.log, window, cx)))
                .child(combined.split_handle);
            frame.style().flex_grow = Some(combined.grow);
            frame
        });
        let mut log_frame = div()
            .debug_selector(|| "pane-log".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                self.log_frame
                    .surface
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(log)
                    .children(self.log_frame.overlay),
            );
        log_frame.style().flex_grow = Some(self.log_frame.grow);
        let left = self
            .left
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(self.header.map(|h| h.draw(border)))
            .child(log_frame)
            .child(self.input.draw(border))
            .children(combined);
        let members = match self.members.cache_key() {
            Some(key) => cached_pane(("roster", key), window, cx, |cx| {
                MemberPane::new(self.members, cx)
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
            .child(
                side_frame(self.tree_frame, "channel-tree-pane")
                    .debug_selector(|| "pane-tree".into())
                    .child(if T::CACHED {
                        cached_pane(("tree", self.tree.entity_id()), window, cx, |cx| {
                            ChannelTreePane::new(&self.tree, cx)
                        })
                    } else {
                        ChannelTreePane::draw(&self.tree.downgrade(), window, cx)
                    }),
            );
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
