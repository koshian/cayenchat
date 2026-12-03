// SPDX-License-Identifier: GPL-3.0-only
//! The sliders of the settings (#950, #1237): a whole number from 0 to a
//! maximum. `native_theme_gpui::widgets::Slider` draws it in the OS's look and
//! owns the pointer's values. This adds only what it lacks: the Page keys, the
//! focus on a press on the thumb (which the thumb swallows), no step on an
//! arrow, Home or End held with a modifier, and, where it falls back to
//! gpui-component's slider (which takes no keyboard focus), the focus and the
//! other keys.

use std::rc::Rc;

use gpui::{prelude::*, *};
use gpui_component::slider::{SliderEvent, SliderState};
use native_theme_gpui::{
    ActiveNativeTheme as _,
    widgets::{Slider, SliderLook},
};

/// Pages move by this many steps.
const PAGE: u32 = 10;

/// The value after `key` from `value`, or `None` when the key is not one a
/// slider handles.
fn after_key(key: &str, value: u32, max: u32) -> Option<u32> {
    Some(match key {
        "left" | "down" => value.saturating_sub(1),
        "right" | "up" => (value + 1).min(max),
        "pagedown" => value.saturating_sub(PAGE),
        "pageup" => (value + PAGE).min(max),
        "home" => 0,
        "end" => max,
        _ => return None,
    })
}

/// The keys the native widget answers, whatever is held with them.
fn widget_key(key: &str) -> bool {
    matches!(key, "left" | "down" | "right" | "up" | "home" | "end")
}

/// Whether the slider is drawn from the native theme; its thumb then takes the
/// keyboard focus itself.
fn native(cx: &App) -> bool {
    cx.native()
        .is_some_and(|native| SliderLook::of(native.resolved, false).is_some())
}

/// Moves the focus to the slider that was given `handle`, for a window that
/// walks its controls by their handles. The widget takes no handle of ours,
/// so a native one is the next tab stop inside the element holding `handle`.
pub(crate) fn focus(handle: &FocusHandle, window: &mut Window, cx: &mut App) {
    window.focus(handle, cx);
    if native(cx) {
        window.focus_next(cx);
    }
}

type Change = Rc<dyn Fn(u32, &mut App)>;

/// What a slider keeps between frames: the library's state, which owns the
/// pointer, its own focus handle, and the value it was last drawn with.
struct Bridge {
    state: Entity<SliderState>,
    focus: FocusHandle,
    value: u32,
    on_change: Change,
    _subscription: Subscription,
}

impl Bridge {
    /// Passes `new` on, only when it differs from the value shown: a press
    /// where the thumb already is changes nothing.
    fn change(&mut self, new: u32, cx: &mut App) {
        if new != self.value {
            self.value = new;
            let on_change = self.on_change.clone();
            on_change(new, cx);
        }
    }
}

#[derive(IntoElement)]
pub(crate) struct ValueSlider {
    id: &'static str,
    label: SharedString,
    value: u32,
    max: u32,
    disabled: bool,
    focus: Option<FocusHandle>,
    on_change: Change,
}

impl ValueSlider {
    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// The handle to reach the slider with, for a window that walks its
    /// controls by their handles ([`focus`]).
    pub(crate) fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus = Some(handle.clone());
        self
    }
}

/// A slider showing `value` of 0 to `max`, named `label` to assistive
/// technology. `on_change` gets each new value, from the pointer and from the
/// keys, and the view is redrawn after it.
pub(crate) fn slider<V: 'static>(
    id: &'static str,
    label: impl Into<SharedString>,
    value: u32,
    max: u32,
    cx: &Context<V>,
    on_change: impl Fn(&mut V, u32, &mut Context<V>) + 'static,
) -> ValueSlider {
    let view = cx.weak_entity();
    ValueSlider {
        id,
        label: label.into(),
        value: value.min(max),
        max,
        disabled: false,
        focus: None,
        on_change: Rc::new(move |new, cx| {
            let _ = view.update(cx, |view, cx| {
                on_change(view, new, cx);
                cx.notify();
            });
        }),
    }
}

impl RenderOnce for ValueSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            label,
            value,
            max,
            disabled,
            focus,
            on_change,
        } = self;
        let bridge = window.use_keyed_state(id, cx, |_, cx| {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(0.)
                    .max(max as f32)
                    .step(1.)
                    .default_value(value as f32)
            });
            let subscription = cx.subscribe(&state, |this: &mut Bridge, _, event, cx| {
                if let SliderEvent::Change(new) = event {
                    this.change(new.end().round() as u32, cx);
                }
            });
            Bridge {
                state,
                focus: cx.focus_handle(),
                value,
                on_change: Rc::new(|_, _| {}),
                _subscription: subscription,
            }
        });
        let (state, focus) = bridge.update(cx, |bridge, _| {
            bridge.value = value;
            bridge.on_change = on_change;
            let focus = focus.unwrap_or_else(|| bridge.focus.clone());
            (bridge.state.clone(), focus)
        });
        if state.read(cx).value().end() != value as f32 {
            state.update(cx, |state, cx| state.set_value(value as f32, window, cx));
        }
        let ring = crate::settings_theme::palette(cx).text;
        let native = native(cx);
        div()
            .id((id, 0usize))
            .debug_selector(|| id.into())
            .w_full()
            .min_h(px(22.))
            // Room for the fallback's thumb, which overhangs its track.
            .px(px(7.))
            .flex()
            .items_center()
            .border_1()
            .border_color(transparent_black())
            .rounded(px(4.))
            .when(!disabled, |d| {
                let pressed = focus.clone();
                d.track_focus(&focus.tab_stop(!native))
                    .focus(move |style| style.border_color(ring))
                    // A press anywhere on the slider focuses it. On the way
                    // down, since the thumb lets nothing see it on the way up.
                    .capture_any_mouse_down(move |event, window, cx| {
                        if event.button == MouseButton::Left {
                            self::focus(&pressed, window, cx);
                            window.prevent_default();
                        }
                    })
                    // The widget would step on these with a modifier held.
                    .capture_key_down(|event: &KeyDownEvent, _, cx| {
                        let keystroke = &event.keystroke;
                        if keystroke.modifiers.modified() && widget_key(&keystroke.key) {
                            cx.stop_propagation();
                        }
                    })
                    // The keys the widget answers never get here.
                    .on_key_down(move |event: &KeyDownEvent, _, cx| {
                        let keystroke = &event.keystroke;
                        if keystroke.modifiers.modified() {
                            return;
                        }
                        bridge.update(cx, |bridge, cx| {
                            if let Some(new) = after_key(&keystroke.key, bridge.value, max) {
                                cx.stop_propagation();
                                bridge.change(new, cx);
                            }
                        });
                    })
            })
            .child(
                Slider::new(&state)
                    .accessibility_label(label)
                    .disabled(disabled)
                    .w_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it brings in `gpui::test`, which shadows `#[test]`.
    use super::{after_key, slider};
    use cayenchat_storage::{Appearance, ThemeMode};
    use gpui::{
        Context, IntoElement, Keystroke, Modifiers, ParentElement, Render, Styled, TestAppContext,
        VisualTestContext, Window, WindowAppearance, div, px,
    };

    /// Two sliders, the second one disabled when asked.
    struct Sliders {
        values: [u32; 2],
        disabled: bool,
    }

    impl Render for Sliders {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(300.))
                .child(slider(
                    "first",
                    "First",
                    self.values[0],
                    100,
                    cx,
                    |this: &mut Self, value, _| this.values[0] = value,
                ))
                .child(
                    slider(
                        "second",
                        "Second",
                        self.values[1],
                        100,
                        cx,
                        |this: &mut Self, value, _| this.values[1] = value,
                    )
                    .disabled(self.disabled),
                )
        }
    }

    fn press(cx: &mut VisualTestContext, key: &'static str) {
        cx.update(|window, cx| {
            window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
        });
        cx.run_until_parked();
    }

    /// Two sliders at 50 in a window, drawn from a native theme or as the
    /// fallback.
    fn open(
        cx: &mut TestAppContext,
        native: bool,
        disabled: bool,
    ) -> (gpui::Entity<Sliders>, &mut VisualTestContext) {
        cx.update(|cx| {
            cx.set_global(crate::theme::Theme::new(
                ThemeMode::Light,
                WindowAppearance::Light,
                &Appearance::default(),
            ));
            if native {
                let prefs = native_theme::AccessibilityPreferences::DEFAULT;
                let (theme, resolved) =
                    native_theme_gpui::from_preset("adwaita", false, &prefs).unwrap();
                native_theme_gpui::apply(theme, &resolved, &prefs, cx);
            } else {
                gpui_component::init(cx);
            }
        });
        let (view, cx) = cx.add_window_view(|_, _| Sliders {
            values: [50, 50],
            disabled,
        });
        cx.run_until_parked();
        (view, cx)
    }

    /// A press on a thumb moves the focus to its slider, so the arrows do not
    /// keep moving the one that had it, and a key with a modifier moves none.
    #[gpui::test]
    fn a_press_on_a_thumb_focuses_its_slider_and_modified_keys_step_none(cx: &mut TestAppContext) {
        for native in [false, true] {
            for disabled in [false, true] {
                let (view, cx) = open(cx, native, disabled);
                let values = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.values);
                cx.update(|window, cx| window.focus_next(cx));
                cx.run_until_parked();
                // Beside the middle of the thumb: the rail there would move.
                let second = cx.debug_bounds("second").expect("drawn");
                let thumb = gpui::point(second.center().x + px(4.), second.center().y);
                cx.simulate_click(thumb, Modifiers::default());
                cx.run_until_parked();
                assert_eq!(values(cx), [50, 50], "native={native}");
                press(cx, "left");
                let after = if disabled { [49, 50] } else { [50, 49] };
                assert_eq!(values(cx), after, "native={native}");
                for key in ["ctrl-left", "shift-right", "alt-home", "ctrl-end"] {
                    press(cx, key);
                    assert_eq!(values(cx), after, "{key} native={native}");
                }
                // The same after a press on the rail.
                let first = cx.debug_bounds("first").expect("drawn");
                cx.simulate_click(
                    gpui::point(first.left() + px(60.), first.center().y),
                    Modifiers::default(),
                );
                cx.run_until_parked();
                let pressed = values(cx);
                assert!(pressed[0] < 40, "{pressed:?} native={native}");
                press(cx, "ctrl-left");
                assert_eq!(values(cx), pressed, "native={native}");
                press(cx, "right");
                assert_eq!(values(cx)[0], pressed[0] + 1, "native={native}");
            }
        }
    }

    /// Drawn from a native theme and as the fallback, each slider is one tab
    /// stop that the arrows, Home, End and the Page keys move, a click on it
    /// sets the value, and a disabled one takes neither.
    #[gpui::test]
    fn keys_and_clicks_move_a_slider_unless_it_is_disabled(cx: &mut TestAppContext) {
        for native in [false, true] {
            for disabled in [false, true] {
                let (view, cx) = open(cx, native, disabled);
                let values = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.values);
                cx.update(|window, cx| window.focus_next(cx));
                cx.run_until_parked();
                for (key, expected) in [
                    ("right", 51),
                    ("down", 50),
                    ("pageup", 60),
                    ("pagedown", 50),
                    ("end", 100),
                    ("home", 0),
                ] {
                    press(cx, key);
                    assert_eq!(values(cx), [expected, 50], "{key} native={native}");
                }
                // The next stop is the second slider, or the first again
                // while that one is disabled.
                cx.update(|window, cx| window.focus_next(cx));
                cx.run_until_parked();
                press(cx, "right");
                let after = if disabled { [1, 50] } else { [0, 51] };
                assert_eq!(values(cx), after, "native={native}");
                let second = cx.debug_bounds("second").expect("drawn");
                let right = gpui::point(second.right() - px(10.), second.center().y);
                cx.simulate_click(right, Modifiers::default());
                cx.run_until_parked();
                let clicked = values(cx)[1];
                if disabled {
                    assert_eq!(clicked, 50, "native={native}");
                } else {
                    assert!(clicked > 90, "{clicked} native={native}");
                }
            }
        }
    }

    #[test]
    fn keys_step_and_stop_at_the_ends() {
        assert_eq!(after_key("left", 5, 20), Some(4));
        assert_eq!(after_key("left", 0, 20), Some(0));
        assert_eq!(after_key("right", 20, 20), Some(20));
        assert_eq!(after_key("pageup", 15, 20), Some(20));
        assert_eq!(after_key("pagedown", 4, 20), Some(0));
        assert_eq!(after_key("home", 7, 20), Some(0));
        assert_eq!(after_key("end", 7, 20), Some(20));
        assert_eq!(after_key("tab", 7, 20), None);
    }
}
