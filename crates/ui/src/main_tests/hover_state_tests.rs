// SPDX-License-Identifier: GPL-3.0-only
//! The vendored GPUI keeps tracking the pointer over an element drawn without a
//! hover style (#1261), as the selected item of the settings sidebar is.

use gpui::{
    Context, Hsla, IntoElement, Modifiers, MouseButton, Render, TestAppContext, VisualTestContext,
    Window, canvas, div, point, prelude::*, px,
};
use std::{cell::Cell, rc::Rc};

struct Rows {
    /// The selected rows have no hover style.
    selected: bool,
    /// The text colors the rows were laid out with.
    clickable: Rc<Cell<Hsla>>,
    bare: Rc<Cell<Hsla>>,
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
        let row = |id: &'static str, seen: &Rc<Cell<Hsla>>| {
            div()
                .id(id)
                .w(px(100.))
                .h(px(20.))
                .when(hoverable, |row| {
                    row.hover(|style| style.text_color(gpui::white()))
                })
                .child(probe(seen.clone()))
        };
        div()
            .size_full()
            .text_color(gpui::black())
            .child(row("clickable", &self.clickable).on_click(|_, _, _| {}))
            // Nothing but the hover style asks for this row's hitbox.
            .child(row("bare", &self.bare))
    }
}

#[gpui::test]
fn a_returning_hover_style_agrees_with_where_the_pointer_is(cx: &mut TestAppContext) {
    let (rows, cx) = cx.add_window_view(|_, _| Rows {
        selected: false,
        clickable: Rc::default(),
        bare: Rc::default(),
    });
    let (clickable, bare) =
        rows.read_with(cx, |rows, _| (rows.clickable.clone(), rows.bare.clone()));
    let select = |selected: bool, cx: &mut VisualTestContext| {
        rows.update(cx, |rows, cx| {
            rows.selected = selected;
            cx.notify();
        });
        cx.run_until_parked();
    };
    let move_to = |y: f32, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(point(px(10.), px(y)), None, Modifiers::none());
        cx.run_until_parked();
    };

    for (y, color) in [(5., clickable), (25., bare)] {
        move_to(y, cx);
        assert_eq!(color.get(), gpui::white(), "hovered");
        // Selected under the pointer, which then leaves.
        select(true, cx);
        move_to(200., cx);
        select(false, cx);
        assert_eq!(
            color.get(),
            gpui::black(),
            "deselected away from the pointer"
        );

        // Selected under the pointer, which rests while a key deselects, then
        // clicks without moving.
        move_to(y, cx);
        select(true, cx);
        cx.simulate_keystrokes("escape");
        select(false, cx);
        let at = point(px(10.), px(y));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(color.get(), gpui::white(), "clicked without moving");

        // The pointer arrives while the row is selected, and rests.
        move_to(200., cx);
        select(true, cx);
        move_to(y, cx);
        select(false, cx);
        assert_eq!(color.get(), gpui::white(), "deselected under the pointer");

        move_to(200., cx);
        assert_eq!(color.get(), gpui::black(), "left");
    }
}
