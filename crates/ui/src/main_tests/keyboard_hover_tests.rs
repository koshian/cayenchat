// SPDX-License-Identifier: GPL-3.0-only
//! The vendored GPUI's layout agrees with paint about hover, so that the hover
//! text color goes with the hover background: during keyboard input (#1263)
//! and when a wheel scroll moves rows under a resting pointer (#1265).

use gpui::{
    Context, Hsla, IntoElement, Modifiers, Render, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, Window, canvas, div, point, prelude::*, px,
};
use std::{cell::Cell, rc::Rc};

/// Draws what is pending, including a frame that a paint asked for because it
/// found the stored hover state off. Returns how many such requests there were.
fn next_frame(cx: &mut VisualTestContext) -> usize {
    cx.run_until_parked();
    let requested = cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    requested
}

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
        next_frame(cx);
        assert_eq!(color.get(), gpui::white(), "hovered");

        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        assert_eq!(color.get(), gpui::black(), "key pressed");

        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(color.get(), gpui::white(), "mouse again");
    }
}

/// Two rows in a container that shows one of them at a time.
struct Scrolled {
    group: bool,
    seen: [Rc<Cell<Hsla>>; 2],
}

impl Render for Scrolled {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let group = self.group;
        div()
            .id("list")
            .w(px(100.))
            .h(px(20.))
            .overflow_y_scroll()
            .text_color(gpui::black())
            .children(self.seen.iter().enumerate().map(|(index, seen)| {
                let row = div().id(index).flex_none().w(px(100.)).h(px(20.));
                if group {
                    let name = gpui::SharedString::from(format!("row-{index}"));
                    row.group(name.clone()).child(
                        div()
                            .id("label")
                            .size_full()
                            .group_hover(name, |style| style.text_color(gpui::white()))
                            .child(probe(seen.clone())),
                    )
                } else {
                    row.hover(|style| style.text_color(gpui::white()))
                        .child(probe(seen.clone()))
                }
            }))
    }
}

#[gpui::test]
fn a_wheel_scroll_moves_the_hover_text_color_to_the_row_under_a_resting_pointer(
    cx: &mut TestAppContext,
) {
    for group in [false, true] {
        let seen: [Rc<Cell<Hsla>>; 2] = Default::default();
        let (_, cx) = cx.add_window_view(|_, _| Scrolled {
            group,
            seen: seen.clone(),
        });
        let at = point(px(10.), px(5.));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        next_frame(cx);
        assert_eq!(seen[0].get(), gpui::white(), "hovered, group {group}");

        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(-20.))),
            ..Default::default()
        });
        next_frame(cx);
        assert_eq!(seen[0].get(), gpui::black(), "scrolled away, group {group}");
        assert_eq!(seen[1].get(), gpui::white(), "scrolled in, group {group}");
        // Nothing left to correct, so no more frames are asked for.
        assert_eq!(next_frame(cx), 0, "settled, group {group}");
    }
}
