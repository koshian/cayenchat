// SPDX-License-Identifier: GPL-3.0-only
//! The vendored GPUI forgets the hover state of an element drawn without a
//! hover style (#1261), as the selected item of the settings sidebar is.

use gpui::{
    Context, Hsla, IntoElement, Modifiers, Render, TestAppContext, Window, canvas, div, point,
    prelude::*, px,
};
use std::{cell::Cell, rc::Rc};

struct Rows {
    /// The selected row has no hover styles.
    selected: bool,
    /// The text color the row and its group member were laid out with.
    own: Rc<Cell<Hsla>>,
    member: Rc<Cell<Hsla>>,
}

fn probe(seen: Rc<Cell<Hsla>>) -> impl IntoElement {
    canvas(
        move |_, window, _| seen.set(window.text_style().color),
        |_, _, _, _| {},
    )
}

impl Render for Rows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let hoverable = !self.selected;
        div().size_full().text_color(gpui::black()).child(
            div()
                .id("row")
                .w(px(100.))
                .h(px(20.))
                .group("row")
                .on_click(|_, _, _| {})
                .when(hoverable, |row| {
                    row.hover(|style| style.text_color(gpui::white()))
                })
                .child(probe(self.own.clone()))
                .child(
                    div()
                        .id("member")
                        .on_click(|_, _, _| {})
                        .when(hoverable, |member| {
                            member.group_hover("row", |style| style.text_color(gpui::white()))
                        })
                        .child(probe(self.member.clone())),
                ),
        )
    }
}

#[gpui::test]
fn a_returning_hover_style_does_not_see_the_hover_from_before_it_left(cx: &mut TestAppContext) {
    let (rows, cx) = cx.add_window_view(|_, _| Rows {
        selected: false,
        own: Rc::default(),
        member: Rc::default(),
    });
    let colors = rows.read_with(cx, |rows, _| (rows.own.clone(), rows.member.clone()));
    let colors = move || (colors.0.get(), colors.1.get());
    let select = |selected: bool, cx: &mut gpui::VisualTestContext| {
        rows.update(cx, |rows, cx| {
            rows.selected = selected;
            cx.notify();
        });
        cx.run_until_parked();
    };
    let move_to = |y: f32, cx: &mut gpui::VisualTestContext| {
        cx.simulate_mouse_move(point(px(10.), px(y)), None, Modifiers::none());
        cx.run_until_parked();
    };

    move_to(5., cx);
    assert_eq!(colors(), (gpui::white(), gpui::white()), "hovered");
    // Selected under the pointer, which then leaves; nothing listens for that.
    select(true, cx);
    move_to(200., cx);
    select(false, cx);
    assert_eq!(colors(), (gpui::black(), gpui::black()), "deselected");

    // The row still follows the pointer afterwards.
    move_to(5., cx);
    assert_eq!(colors(), (gpui::white(), gpui::white()), "hovered again");
    move_to(200., cx);
    assert_eq!(colors(), (gpui::black(), gpui::black()), "left again");
}
