// SPDX-License-Identifier: GPL-3.0-only
//! The vendored GPUI suppresses hover during keyboard input in layout as in
//! paint (#1263): otherwise only the hover background goes away and the hover
//! text color stays.

use gpui::{
    Context, Hsla, IntoElement, Modifiers, Render, TestAppContext, Window, canvas, div, point,
    prelude::*, px,
};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
struct Rows {
    /// The text colors the rows were laid out with.
    hovered: Rc<Cell<Hsla>>,
    grouped: Rc<Cell<Hsla>>,
}

fn probe(seen: Rc<Cell<Hsla>>) -> impl IntoElement {
    canvas(
        move |_, window, _| seen.set(window.text_style().color),
        |_, _, _, _| {},
    )
}

impl Render for Rows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let row = || div().w(px(100.)).h(px(20.));
        div()
            .size_full()
            .text_color(gpui::black())
            .child(
                row()
                    .id("hover")
                    .hover(|style| style.text_color(gpui::white()))
                    .child(probe(self.hovered.clone())),
            )
            .child(
                row().group("group").child(
                    row()
                        .id("group-hover")
                        .group_hover("group", |style| style.text_color(gpui::white()))
                        .child(probe(self.grouped.clone())),
                ),
            )
    }
}

#[gpui::test]
fn a_key_press_removes_the_hover_text_color_under_a_resting_pointer(cx: &mut TestAppContext) {
    let (rows, cx) = cx.add_window_view(|_, _| Rows::default());
    let (hovered, grouped) =
        rows.read_with(cx, |rows, _| (rows.hovered.clone(), rows.grouped.clone()));

    for (y, color) in [(5., hovered), (25., grouped)] {
        let at = point(px(10.), px(y));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(color.get(), gpui::white(), "hovered");

        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        assert_eq!(color.get(), gpui::black(), "key pressed");

        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(color.get(), gpui::white(), "mouse again");
    }
}
