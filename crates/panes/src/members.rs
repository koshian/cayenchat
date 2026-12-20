// SPDX-License-Identifier: GPL-3.0-only
//! Uniform-height member rows. Only the host knows about pictures, selection
//! and commands. The browser may cap the displayed name.

use cayenchat_model::{Member, display};
use gpui::{Div, Stateful, div, prelude::*, px};

pub fn member_row(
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
