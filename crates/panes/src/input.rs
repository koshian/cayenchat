// SPDX-License-Identifier: GPL-3.0-only
//! The editor belongs to its conversation. A read-only pane has no input
//! target or upload handlers.

use cayenchat_ui_common::input::TextInput;
use gpui::{
    AnyElement, App, ClickEvent, Entity, ExternalPaths, Pixels, Rgba, SharedString, Window, div,
    prelude::*,
};

pub type Handler<E> = Box<dyn Fn(&E, &mut Window, &mut App)>;

pub struct Upload {
    pub status: String,
    pub color: Rgba,
    pub cancel_label: String,
    pub cancel: Handler<ClickEvent>,
}

pub enum InputPane {
    ReadOnly {
        muted: Rgba,
    },
    Editor {
        input: Entity<TextInput>,
        height: Pixels,
        background: Rgba,
        font: Option<SharedString>,
        size: Option<Pixels>,
        drop_files: Option<(Rgba, Handler<ExternalPaths>)>,
        upload: Option<Upload>,
    },
}

impl InputPane {
    pub fn draw(self, border: Rgba) -> AnyElement {
        let pane = div().debug_selector(|| "pane-input".into());
        match self {
            Self::ReadOnly { muted } => pane
                .flex_none()
                .m_1()
                .px_2()
                .py_1()
                .border_1()
                .border_color(border)
                .rounded_md()
                .text_sm()
                .text_color(muted)
                .truncate()
                .child("Read-only: messages cannot be sent from this page.")
                .into_any_element(),
            Self::Editor {
                input,
                height,
                background,
                font,
                size,
                drop_files,
                upload,
            } => pane
                .flex()
                .items_center()
                .h(height)
                .flex_shrink_0()
                .px_1()
                .border_t_1()
                .border_b_1()
                .border_color(border)
                .bg(background)
                .when_some(font, |d, font| d.font_family(font))
                .when_some(size, |d, size| d.text_size(size))
                .id("draft-row")
                .when_some(drop_files, |d, (color, handler)| {
                    d.drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(color))
                        .on_drop(handler)
                })
                .child(div().flex_1().min_w_0().child(input))
                .when_some(upload, |d, upload| {
                    d.child(
                        div()
                            .flex()
                            .gap_2()
                            .px_1()
                            .text_color(upload.color)
                            .child(upload.status)
                            .child(
                                div()
                                    .id("cancel-upload")
                                    .px_1()
                                    .border_1()
                                    .border_color(border)
                                    .cursor_pointer()
                                    .child(upload.cancel_label)
                                    .on_click(upload.cancel),
                            ),
                    )
                })
                .into_any_element(),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use gpui::{Context, Modifiers, TestAppContext, px, rgb};

    struct Standalone(Entity<TextInput>);

    impl Render for Standalone {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            InputPane::Editor {
                input: self.0.clone(),
                height: px(36.),
                background: rgb(0xffffff),
                font: None,
                size: None,
                drop_files: None,
                upload: None,
            }
            .draw(rgb(0))
        }
    }

    #[gpui::test]
    fn the_pane_edits_the_supplied_input_without_a_chat_window(cx: &mut TestAppContext) {
        let input = cx.new(|cx| TextInput::new_live("Draft", cx));
        let (_, view) = cx.add_window_view(|_, _| Standalone(input.clone()));
        view.run_until_parked();
        let center = view.debug_bounds("pane-input").unwrap().center();
        view.simulate_click(center, Modifiers::none());
        view.simulate_input("hello");
        input.read_with(view, |editor, _| assert_eq!(editor.text(), "hello"));
    }
}
