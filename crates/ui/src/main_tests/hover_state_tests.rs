// SPDX-License-Identifier: GPL-3.0-only
//! A hover style that returns agrees with the pointer in the vendored GPUI
//! (#1261), as when an item of the settings sidebar is deselected.

use gpui::{
    Context, Hsla, IntoElement, Modifiers, MouseButton, MouseExitEvent, Render, TestAppContext,
    VisualTestContext, Window, canvas, div, point, prelude::*, px,
};
use std::{cell::Cell, rc::Rc};

struct Rows {
    /// The selected rows have no hover style.
    selected: bool,
    /// The height above the rows.
    top: f32,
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
            .child(div().h(px(self.top)))
            .child(row("clickable", &self.clickable).on_click(|_, _, _| {}))
            // Nothing but the hover style asks for this row's hitbox.
            .child(row("bare", &self.bare))
    }
}

/// Draws the frames a change asks for, which must come to an end.
fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    assert_eq!(cx.update(|window, cx| window.simulate_next_frame(cx)), 0);
}

#[gpui::test]
fn a_returning_hover_style_agrees_with_where_the_pointer_is(cx: &mut TestAppContext) {
    let (rows, cx) = cx.add_window_view(|_, _| Rows {
        selected: false,
        top: 0.,
        clickable: Rc::default(),
        bare: Rc::default(),
    });
    let (clickable, bare) =
        rows.read_with(cx, |rows, _| (rows.clickable.clone(), rows.bare.clone()));
    let change = |selected: bool, top: f32, cx: &mut VisualTestContext| {
        rows.update(cx, |rows, cx| {
            rows.selected = selected;
            rows.top = top;
            cx.notify();
        });
        settle(cx);
    };
    let move_to = |y: f32, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(point(px(10.), px(y)), None, Modifiers::none());
        settle(cx);
    };
    let click = |y: f32, cx: &mut VisualTestContext| {
        let at = point(px(10.), px(y));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        settle(cx);
    };

    for (y, color) in [(5., clickable), (25., bare)] {
        move_to(y, cx);
        assert_eq!(color.get(), gpui::white(), "hovered");
        // Selected under the pointer, which then leaves.
        change(true, 0., cx);
        move_to(200., cx);
        change(false, 0., cx);
        assert_eq!(
            color.get(),
            gpui::black(),
            "deselected away from the pointer"
        );

        // Selected under the pointer, which rests while a key deselects, then
        // clicks without moving.
        move_to(y, cx);
        change(true, 0., cx);
        cx.simulate_keystrokes("escape");
        change(false, 0., cx);
        click(y, cx);
        assert_eq!(color.get(), gpui::white(), "clicked without moving");

        // The selected row moves away from under the resting pointer, which
        // then deselects it without moving.
        change(true, 0., cx);
        cx.simulate_keystrokes("enter");
        change(true, 100., cx);
        click(y, cx);
        change(false, 100., cx);
        assert_eq!(color.get(), gpui::black(), "moved away");

        // And back under it while selected.
        change(true, 100., cx);
        change(true, 0., cx);
        change(false, 0., cx);
        assert_eq!(color.get(), gpui::white(), "moved under the pointer");

        // The pointer arrives while the row is selected, and rests.
        move_to(200., cx);
        change(true, 0., cx);
        move_to(y, cx);
        change(false, 0., cx);
        assert_eq!(color.get(), gpui::white(), "deselected under the pointer");

        move_to(200., cx);
        assert_eq!(color.get(), gpui::black(), "left");
    }
}

/// A pointer that left the window hovers nothing: neither what it crossed on
/// the way out, nor the top-left corner the platform answers when it does not
/// know the position, as Wayland did (#2105). The test platform answers that
/// corner too.
#[cfg(not(target_os = "windows"))]
#[gpui::test]
fn a_pointer_outside_the_window_hovers_nothing(cx: &mut TestAppContext) {
    let (rows, cx) = cx.add_window_view(|_, _| Rows {
        selected: false,
        top: 0.,
        clickable: Rc::default(),
        bare: Rc::default(),
    });
    let clickable = rows.read_with(cx, |rows, _| rows.clickable.clone());
    let at = point(px(10.), px(5.));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    settle(cx);
    assert_eq!(clickable.get(), gpui::white(), "hovered");

    cx.simulate_event(MouseExitEvent {
        position: at,
        pressed_button: None,
        modifiers: Modifiers::none(),
    });
    // The platforms then report the hover change, which draws again.
    cx.update(|window, _| window.refresh());
    settle(cx);
    assert_eq!(clickable.get(), gpui::black(), "left the window");

    // Losing the focus asks for the bounds, and draws again.
    cx.deactivate_window();
    settle(cx);
    assert_eq!(clickable.get(), gpui::black(), "deactivated");

    cx.simulate_mouse_move(at, None, Modifiers::none());
    settle(cx);
    assert_eq!(clickable.get(), gpui::white(), "back");
}
