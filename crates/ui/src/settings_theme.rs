// SPDX-License-Identifier: GPL-3.0-only
//! A narrow native-theme-gpui adapter for the settings window and dialogs.
//!
//! Switches, checkboxes and separators are the connector's `widgets` (D107);
//! buttons, tooltips and the IME-aware text input take its mapped colors and
//! raw per-widget metrics.

use std::rc::Rc;

use gpui::{prelude::*, *};
use gpui_component::setting::SettingField;
use native_theme::AccessibilityPreferences;
use native_theme_gpui::{
    ResolvedTheme, SystemTheme,
    widgets::{Checkbox, Separator, Switch},
};

/// Width of the label column of a settings row.
pub const LABEL_WIDTH: Pixels = px(150.);
/// Left margin that lines a hint or control up under the row's input: the
/// label column plus the row's `gap_2` (8 px).
pub const LABEL_INDENT: Pixels = px(150. + 8.);

/// The label column of a settings row.
pub fn label_column() -> Div {
    div().w(LABEL_WIDTH).flex_shrink_0()
}

#[derive(Default)]
struct NativeSettingsTheme {
    variants: Option<[Variant; 2]>,
    /// The accent color of the OS's own light or dark mode from the last
    /// read; `None` when it was not read or failed. #1202
    /// Where the portal gives the accent (`desktop`), it is not kept here.
    #[cfg(not(unix_desktop))]
    accent: Option<native_theme_gpui::Rgba>,
    loading: bool,
    /// Bumped each time the cache is replaced, so the Kit theme follows it.
    generation: u32,
}
impl Global for NativeSettingsTheme {}

/// What the Kit's theme global was last built from.
struct KitApplied {
    generation: u32,
    dark: bool,
}
impl Global for KitApplied {}

/// The key bindings the Kit added when it was initialised.
struct KitBindings(Vec<KeyBinding>);
impl Global for KitBindings {}

/// Binds the Kit's own keys again, then the app's Emacs-style ones for its
/// `Input`. For after the keymap was cleared; a Kit that is not set up yet
/// binds its keys itself in [`sync_kit`].
pub fn rebind_kit_keys(emacs: bool, cx: &mut App) {
    let Some(kit) = cx.try_global::<KitBindings>() else {
        return;
    };
    let bindings = kit.0.clone();
    cx.bind_keys(bindings);
    crate::input::bind_kit_keys(emacs, cx);
}

/// Makes the `gpui-component` theme the Kit's `Settings` draws with follow the
/// settings palette: the native theme when it is loaded, the Kit's own light or
/// dark colors otherwise. Cheap when nothing changed, so it runs from render.
pub fn sync_kit(cx: &mut App) {
    let bindings_before = cx.key_bindings().borrow().bindings().len();
    let dark = crate::theme::current(cx).dark;
    let generation = cx
        .try_global::<NativeSettingsTheme>()
        .map_or(0, |cache| cache.generation);
    if cx.has_global::<gpui_component::Theme>()
        && cx
            .try_global::<KitApplied>()
            .is_some_and(|applied| applied.generation == generation && applied.dark == dark)
    {
        return;
    }
    if let Some((mapped, resolved)) = variant(cx).map(|v| (v.mapped.clone(), v.resolved.clone())) {
        native_theme_gpui::apply(mapped, &resolved, &AccessibilityPreferences::DEFAULT, cx);
    } else {
        if !cx.has_global::<gpui_component::Theme>() {
            gpui_component::init(cx);
        }
        let mode = if dark {
            gpui_component::theme::ThemeMode::Dark
        } else {
            gpui_component::theme::ThemeMode::Light
        };
        gpui_component::Theme::change(mode, None, cx);
    }
    // The Kit binds its own keys when it is initialised, above. Keep a copy,
    // since rebinding the shortcuts clears the whole keymap, and put the app's
    // Emacs-style keys for its `Input` after them so they win.
    if !cx.has_global::<KitBindings>() {
        let added = cx
            .key_bindings()
            .borrow()
            .bindings()
            .skip(bindings_before)
            .cloned()
            .collect();
        cx.set_global(KitBindings(added));
        crate::input::bind_kit_keys(crate::emacs_keys_now(cx), cx);
    }
    cx.set_global(KitApplied { generation, dark });
}

struct Variant {
    resolved: ResolvedTheme,
    mapped: gpui_component::Theme,
}

impl Variant {
    fn new(resolved: ResolvedTheme, name: &str, dark: bool, reduce_transparency: bool) -> Self {
        // Only the transparency preference, as before: the text scale is
        // not applied twice (the platform reports it separately).
        let mut prefs = AccessibilityPreferences::DEFAULT;
        prefs.reduce_transparency = reduce_transparency;
        let mapped = native_theme_gpui::to_theme(&resolved, name, dark, &prefs);
        Self { resolved, mapped }
    }
}

/// Reload on opening settings or a GPUI appearance change, never per frame.
/// macOS's AppKit reader stays on the main thread. D-Bus/registry work on
/// other platforms runs in the background; controls use the old palette
/// (or the app fallback) while it is pending. No polling or watcher thread.
pub fn refresh(cx: &mut App) {
    // GPUI's test dispatcher runs "background" tasks on the test thread, so a
    // D-Bus read with no answering portal would hang the test (#741), and the
    // host's real theme must not decide test results. Tests install the
    // cache themselves.
    if cfg!(test) {
        return;
    }
    if !cx.has_global::<NativeSettingsTheme>() {
        cx.set_global(NativeSettingsTheme::default());
    }
    if cx.global::<NativeSettingsTheme>().loading {
        return;
    }
    cx.global_mut::<NativeSettingsTheme>().loading = true;
    #[cfg(target_os = "macos")]
    finish(SystemTheme::from_system(), cx);
    #[cfg(not(target_os = "macos"))]
    {
        // The tests never run `main`, so take the MTA here too (idempotent).
        #[cfg(target_os = "windows")]
        crate::process_mta::keep();
        let read = cx.background_spawn(async { SystemTheme::from_system() });
        cx.spawn(async move |cx| {
            let result = read.await;
            cx.update(|cx| finish(result, cx));
        })
        .detach();
    }
}

/// Sets the Kit up if nothing has yet, for the translation window (#1188) and
/// the questions in the chat window (#1237): the Kit reads the system's
/// reduced-motion setting into `App::reduce_motion` when it starts
/// (`gpui_base::init`), and that is the only writer of the flag. The settings
/// window does the same on opening (`sync_kit`).
pub fn ensure_kit(cx: &mut App) {
    sync_kit(cx);
    // The native theme is read once if nothing has read it yet, after the
    // caller's update (it may be drawing a frame). Later reads are the existing
    // ones (appearance change, opening settings), so a change of the accent
    // alone shows from the next of those (D105).
    if !cx.has_global::<NativeSettingsTheme>() {
        cx.defer(refresh);
    }
}

fn finish(result: native_theme::Result<SystemTheme>, cx: &mut App) {
    let cache = cx.global_mut::<NativeSettingsTheme>();
    cache.loading = false;
    cache.generation = cache.generation.wrapping_add(1);
    #[cfg(not(unix_desktop))]
    {
        // The OS mode's accent as resolved; a failed read (`Err`) leaves none.
        // The resolved value may be the preset's where the reader found none
        // (accepted, D105).
        cache.accent = result
            .as_ref()
            .ok()
            .map(|system| system.pick(system.mode).defaults.accent_color);
    }
    cache.variants = match result {
        Ok(system) => Some([
            Variant::new(
                system.light,
                &system.name,
                false,
                system.accessibility.reduce_transparency,
            ),
            Variant::new(
                system.dark,
                &system.name,
                true,
                system.accessibility.reduce_transparency,
            ),
        ]),
        Err(error) => {
            log::warn!("Could not load native settings theme; using app colors: {error}");
            None
        }
    };
    cx.refresh_windows();
}

fn variant(cx: &App) -> Option<&Variant> {
    let index = usize::from(crate::theme::current(cx).dark);
    cx.try_global::<NativeSettingsTheme>()?
        .variants
        .as_ref()
        .map(|variants| &variants[index])
}

pub fn current(cx: &App) -> Option<&ResolvedTheme> {
    variant(cx).map(|v| &v.resolved)
}

/// The accent color the OS reported, whether the app is light or dark. `None`
/// before it is known or when reading it failed: use the theme's selection
/// color then. On Linux and FreeBSD it is the portal's (`desktop`, which
/// follows its change signal, `None` when unset); elsewhere the native theme's
/// as last read, which may hold the preset's accent where the reader found none.
pub fn accent(cx: &App) -> Option<Hsla> {
    #[cfg(unix_desktop)]
    {
        let [r, g, b] = crate::desktop::current(cx).accent?;
        Some(color(native_theme_gpui::Rgba::rgb(r, g, b)).into())
    }
    #[cfg(not(unix_desktop))]
    {
        let accent = cx.try_global::<NativeSettingsTheme>()?.accent?;
        Some(color(accent).into())
    }
}

pub fn color(value: native_theme_gpui::Rgba) -> Rgba {
    let [r, g, b, a] = value.to_f32_array();
    Rgba { r, g, b, a }
}

/// Settings-only palette: never changes user-configured chat/log colors.
pub fn palette(cx: &App) -> crate::theme::Theme {
    let mut palette = crate::theme::current(cx);
    if let Some(variant) = variant(cx) {
        let defaults = &variant.resolved.defaults;
        let mapped = &variant.mapped;
        palette.window = mapped.background.into();
        // Dialogs and lists float on this fill, and Windows 11's is a
        // translucent card color: flatten it over the window (#1241).
        palette.surface = palette.window.blend(color(defaults.surface_color));
        palette.text = mapped.foreground.into();
        palette.text_secondary = mapped.muted_foreground.into();
        palette.text_muted = color(defaults.disabled_text_color);
        palette.border = mapped.border.into();
        palette.tab_inactive = palette.window;
        palette.hover = mapped.list_hover.into();
        // Existing selection rows inherit normal text; use the inactive
        // highlight instead of the saturated accent that needs white text.
        palette.selected = color(defaults.selection_inactive_background);
    }
    palette
}

pub fn input_palette(cx: &App) -> crate::theme::Theme {
    let mut palette = palette(cx);
    if let Some(native) = current(cx) {
        palette.surface = color(native.input.background_color);
        palette.text = color(native.input.font.color);
        palette.placeholder = color(native.input.placeholder_color).into();
        palette.text_selection = color(native.input.selection_background);
    }
    palette
}

/// Shared editor adapter: keep the retained field's palette and native
/// metrics tied to the current settings theme rather than its creation time.
pub fn input_palette_shared(cx: &App) -> cayenchat_ui_common::theme::UiTheme {
    *input_palette(cx)
}

pub fn input_appearance(cx: &App) -> Option<cayenchat_ui_common::input::SettingsInputAppearance> {
    let native = current(cx)?;
    Some(cayenchat_ui_common::input::SettingsInputAppearance {
        font_family: native.input.font.family.clone().into(),
        font_size: native.input.font.size,
        min_height: native.input.min_height,
        corner_radius: native.input.border.corner_radius,
        border_width: native.input.border.line_width,
        border_color: color(native.input.border.color),
        focus_border_color: color(
            native
                .input
                .focus_border_color
                .unwrap_or(native.defaults.focus_ring_color),
        ),
        caret_color: color(native.input.caret_color).into(),
    })
}

/// The fill of a primary button, for controls that should look as active.
pub fn primary_color(cx: &App) -> Hsla {
    match current(cx) {
        Some(native) => color(native.button.primary_background).into(),
        None => crate::theme::current(cx).selected.into(),
    }
}

/// Preserve each caller's click handler, labels and stable element IDs.
pub fn button(id: impl Into<ElementId>, primary: bool, cx: &App) -> Stateful<Div> {
    let fallback = crate::theme::current(cx);
    let mut button = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .px_3()
        .py_1()
        .border_1()
        .border_color(fallback.border)
        .bg(if primary {
            fallback.selected
        } else {
            fallback.surface
        })
        .text_color(fallback.text)
        .cursor_pointer();
    if let Some(native) = current(cx) {
        let b = &native.button;
        let background = color(if primary {
            b.primary_background
        } else {
            b.background_color
        });
        let foreground = color(if primary {
            b.primary_text_color
        } else {
            b.font.color
        });
        // Primary states retain the matching foreground/accent pair. The
        // reader's hover/active pair describes a secondary button only.
        let hover = if primary {
            background
        } else {
            color(b.hover_background)
        };
        let active = if primary {
            background
        } else {
            color(b.active_background.unwrap_or(b.hover_background))
        };
        let hover_text = if primary {
            foreground
        } else {
            color(b.hover_text_color)
        };
        let active_text = if primary {
            foreground
        } else {
            color(b.active_text_color)
        };
        button = button
            .bg(background)
            .text_color(foreground)
            .font_family(b.font.family.clone())
            .text_size(px(b.font.size))
            .min_w(px(b.min_width))
            .min_h(px(b.min_height))
            .rounded(px(b.border.corner_radius))
            .border(px(b.border.line_width))
            .border_color(if primary {
                background
            } else {
                color(b.border.color)
            })
            .when_some(b.border.padding.left, |d, left| d.pl(px(left)))
            .when_some(b.border.padding.right, |d, right| d.pr(px(right)))
            .when_some(b.border.padding.top, |d, top| d.pt(px(top)))
            .when_some(b.border.padding.bottom, |d, bottom| d.pb(px(bottom)))
            .hover(move |d| d.bg(hover).text_color(hover_text))
            .active(move |d| d.bg(active).text_color(active_text));
    }
    button.style().align_self = Some(AlignSelf::FlexStart);
    button
}

/// A tooltip in the platform's tooltip style (small text, tooltip fill,
/// thin border, rounded corners, shadow), or a neutral fallback.
pub fn tooltip(text: SharedString, cx: &App) -> Div {
    let fallback = crate::theme::current(cx);
    let tip = div()
        .max_w(px(280.))
        .px(px(6.))
        .py(px(3.))
        .rounded(px(4.))
        .border_1()
        .border_color(fallback.border)
        .bg(fallback.surface)
        .text_color(fallback.text)
        .text_size(px(11.))
        .line_height(relative(1.3))
        .shadow_md();
    let Some(native) = current(cx) else {
        return tip.child(text);
    };
    let t = &native.tooltip;
    tip.bg(color(t.background_color))
        .text_color(color(t.font.color))
        .font_family(t.font.family.clone())
        .text_size(px(t.font.size))
        .max_w(px(t.max_width))
        .rounded(px(t.border.corner_radius))
        .border(px(t.border.line_width))
        .border_color(color(t.border.color))
        .when_some(t.border.padding.left, |d, left| d.pl(px(left)))
        .when_some(t.border.padding.right, |d, right| d.pr(px(right)))
        .when_some(t.border.padding.top, |d, top| d.pt(px(top)))
        .when_some(t.border.padding.bottom, |d, bottom| d.pb(px(bottom)))
        .child(text)
}

/// The switch of a Kit settings row, drawn by the library in the OS's look
/// (#1237) where the Kit's own `SettingField::switch` has fixed sizes. `title`
/// is the row's, the switch's accessible name; the row says whether it is
/// disabled.
pub fn switch_field(
    title: impl Into<SharedString>,
    on: bool,
    set: impl Fn(bool, &mut App) + 'static,
) -> SettingField<SharedString> {
    let title = title.into();
    let set = Rc::new(set);
    SettingField::render(move |options, _, _| {
        let set = set.clone();
        Switch::new("switch")
            .accessibility_label(title.clone())
            .checked(on)
            .disabled(options.is_disabled())
            .on_change(move |next, _, cx| set(*next, cx))
    })
}

/// Makes a checkbox row reachable with `focus`, by Tab and by a press anywhere
/// on it. The press is taken here because the box keeps one on itself from
/// moving the focus, and Space would then go to whatever had it before.
pub fn checkbox_row(row: Stateful<Div>, focus: &FocusHandle) -> Stateful<Div> {
    let pressed = focus.clone();
    row.track_focus(focus)
        .capture_any_mouse_down(move |event, window, cx| {
            if event.button == MouseButton::Left {
                window.focus(&pressed, cx);
            }
        })
}

/// The box of a checkbox row, drawn by the library in the OS's look. The row
/// around it takes the click and the keyboard focus and shows `label`, so the
/// box is no tab stop of its own. Sets the Kit up first: the questions in the
/// chat window can be the first thing that needs it.
pub fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    cx: &mut App,
) -> Checkbox {
    ensure_kit(cx);
    Checkbox::new(id)
        .accessibility_label(label)
        .checked(checked)
        .tab_stop(false)
}

/// A line between the parts of a dialog, in the OS's look.
pub fn separator(cx: &mut App) -> Separator {
    ensure_kit(cx);
    Separator::horizontal()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{
        NativeSettingsTheme, Variant, button, checkbox, color, current, finish, input_palette,
        palette,
    };
    use crate::input::TextInput;
    use cayenchat_storage::{Appearance, ThemeMode};
    use gpui::{
        Context, Entity, Focusable, Modifiers, Render, TestAppContext, VisualTestContext, Window,
        WindowAppearance, div, prelude::*,
    };
    use gpui_component::setting::{SettingGroup, SettingItem, SettingPage, Settings};
    use native_theme_gpui::widgets::SwitchLook;
    use std::{cell::Cell, rc::Rc};

    const PRESETS: [&str; 4] = ["macos-tahoe", "windows-11", "adwaita", "kde-breeze"];

    fn app_theme(dark: bool) -> crate::theme::Theme {
        crate::theme::Theme::new(
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            WindowAppearance::Light,
            &Appearance::default(),
        )
    }

    fn preset(name: &str) -> NativeSettingsTheme {
        NativeSettingsTheme {
            variants: Some([false, true].map(|dark| {
                let (mapped, resolved) = native_theme_gpui::from_preset(
                    name,
                    dark,
                    &native_theme::AccessibilityPreferences::DEFAULT,
                )
                .unwrap();
                Variant { resolved, mapped }
            })),
            #[cfg(not(unix_desktop))]
            accent: None,
            loading: false,
            generation: 0,
        }
    }

    /// Draws from the Adwaita preset from the next frame on.
    pub(crate) fn use_native_preset(cx: &mut gpui::App) {
        let mut theme = preset("adwaita");
        // Not the generation of the Kit's fallback, so the Kit follows.
        theme.generation = 1;
        cx.set_global(theme);
    }

    #[cfg(unix_desktop)]
    #[gpui::test]
    fn accent_is_the_portals_in_either_app_mode_and_none_when_unset(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(preset("adwaita"));
            cx.set_global(crate::desktop::DesktopSettings::default());
            cx.set_global(app_theme(false));
            // The preset alone is no reported accent.
            assert!(super::accent(cx).is_none());
            // Adwaita's own blue, when the portal reports it, is used, in the
            // app's mode whichever it is.
            cx.global_mut::<crate::desktop::DesktopSettings>().accent = Some([0x35, 0x84, 0xe4]);
            let blue = native_theme_gpui::Rgba::rgb(0x35, 0x84, 0xe4);
            for dark in [false, true] {
                cx.set_global(app_theme(dark));
                assert_eq!(super::accent(cx), Some(color(blue).into()));
            }
        });
    }

    #[cfg(not(unix_desktop))]
    #[gpui::test]
    fn accent_is_the_reported_one_in_either_app_mode_and_none_otherwise(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let red = native_theme_gpui::Rgba::rgb(200, 30, 30);
            cx.set_global(preset("adwaita"));
            cx.set_global(app_theme(false));
            assert!(super::accent(cx).is_none());
            cx.global_mut::<NativeSettingsTheme>().accent = Some(red);
            for dark in [false, true] {
                cx.set_global(app_theme(dark));
                assert_eq!(super::accent(cx), Some(color(red).into()));
            }
            // A failed read drops it.
            finish(
                Err(native_theme_gpui::Error::PlatformUnsupported { platform: "test" }),
                cx,
            );
            assert!(super::accent(cx).is_none());
        });
    }

    #[gpui::test]
    fn native_modes_preserve_chat_colors_and_errors_fall_back(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(app_theme(false));
            assert_eq!(palette(cx), crate::theme::current(cx));
            cx.set_global(preset("macos-tahoe"));
            for dark in [false, true] {
                cx.set_global(app_theme(dark));
                let original = crate::theme::current(cx);
                assert_eq!(palette(cx).panes, original.panes);
                assert_eq!(palette(cx).dark, dark);
                assert_eq!(crate::theme::current(cx), original);
                assert_eq!(
                    input_palette(cx).surface,
                    color(current(cx).unwrap().input.background_color)
                );
            }
            finish(
                Err(native_theme_gpui::Error::PlatformUnsupported { platform: "test" }),
                cx,
            );
            assert!(current(cx).is_none());
            assert_eq!(palette(cx), crate::theme::current(cx));
            assert!(!cx.global::<NativeSettingsTheme>().loading);
        });
    }

    /// Dialogs and lists are filled with `surface`, so what is under them
    /// must not show through. #1241
    #[gpui::test]
    fn settings_surface_is_opaque_in_every_platform_preset(cx: &mut TestAppContext) {
        cx.update(|cx| {
            for name in PRESETS {
                cx.set_global(preset(name));
                for dark in [false, true] {
                    cx.set_global(app_theme(dark));
                    assert_eq!(palette(cx).surface.a, 1., "{name} dark={dark}");
                }
            }
        });
    }

    /// Render every platform preset in both modes with actual text input and
    /// click handlers. This checks the GPUI type boundary and retained input,
    /// not whether a non-host OS reader works on its real desktop.
    #[gpui::test]
    fn controls_render_and_keep_input_across_platform_palettes(cx: &mut TestAppContext) {
        struct Controls {
            input: Entity<TextInput>,
            clicks: usize,
        }
        impl Render for Controls {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        button("primary", true, cx)
                            .debug_selector(|| "primary".into())
                            .child("Save 保存")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clicks += 1;
                                cx.notify();
                            })),
                    )
                    .child(button("secondary", false, cx).child("Cancel キャンセル"))
                    .child(checkbox("on", "On", true, cx))
                    .child(checkbox("off", "Off", false, cx))
                    .child(super::separator(cx))
                    .child(self.input.clone())
            }
        }
        cx.update(|cx| {
            cx.set_global(app_theme(false));
            crate::input::bind_keys(false, cx);
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            let input = cx.new(|cx| crate::input::settings_field("Host", "", false, cx));
            window.focus(&input.focus_handle(cx), cx);
            Controls { input, clicks: 0 }
        });
        cx.simulate_input("irc.example.org");
        for (generation, name) in PRESETS.into_iter().enumerate() {
            cx.update(|_, cx| {
                // A new generation, so the Kit theme follows the preset.
                let mut theme = preset(name);
                theme.generation = generation as u32 + 1;
                cx.set_global(theme);
            });
            for dark in [false, true] {
                cx.update(|_, cx| {
                    cx.set_global(app_theme(dark));
                    cx.refresh_windows();
                });
                cx.run_until_parked();
                let bounds = cx.debug_bounds("primary").expect("button must render");
                cx.simulate_click(bounds.center(), Modifiers::default());
                assert_eq!(
                    view.read_with(cx, |view, cx| view.input.read(cx).text().to_owned()),
                    "irc.example.org"
                );
            }
        }
        assert_eq!(view.read_with(cx, |view, _| view.clicks), 8);
    }

    /// The four states of a switch look different in every preset and mode, so
    /// that an off switch that can be flipped does not pass for a disabled one.
    #[test]
    fn the_four_switch_states_differ_in_every_preset() {
        for name in PRESETS {
            for dark in [false, true] {
                let (_, resolved) = native_theme_gpui::from_preset(
                    name,
                    dark,
                    &native_theme::AccessibilityPreferences::DEFAULT,
                )
                .unwrap();
                let ground = color(resolved.defaults.background_color).into();
                let looks = [(false, false), (false, true), (true, false), (true, true)].map(
                    |(checked, disabled)| {
                        let look = SwitchLook::of(&resolved, checked, disabled)
                            .expect("a preset's lengths are finite")
                            .faded_over(ground);
                        (
                            look.thumb_left(checked),
                            look.track,
                            look.track_border,
                            look.thumb_color,
                        )
                    },
                );
                for (at, look) in looks.iter().enumerate() {
                    assert!(!looks[at + 1..].contains(look), "{name} dark={dark}");
                }
            }
        }
    }

    /// A row's switch flips by the pointer and by Space, and a disabled row's
    /// by neither, both drawn from a native theme and as the Kit's fallback.
    #[gpui::test]
    fn a_disabled_row_switch_takes_neither_pointer_nor_key(cx: &mut TestAppContext) {
        struct Row {
            disabled: bool,
            flips: Rc<Cell<usize>>,
        }
        impl Render for Row {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                super::sync_kit(cx);
                let flips = self.flips.clone();
                let field = super::switch_field("Row", false, move |_, _| {
                    flips.set(flips.get() + 1);
                });
                div().size_full().child(
                    Settings::new("switches").page(
                        SettingPage::new("Page").group(
                            SettingGroup::new()
                                .item(SettingItem::new("Row", field).disabled(self.disabled)),
                        ),
                    ),
                )
            }
        }
        for native in [false, true] {
            for disabled in [false, true] {
                let flips = Rc::new(Cell::new(0));
                cx.update(|cx| {
                    cx.set_global(app_theme(false));
                    if native {
                        let mut theme = preset("adwaita");
                        theme.generation = 1;
                        cx.set_global(theme);
                    }
                });
                let (_, cx) = cx.add_window_view({
                    let flips = flips.clone();
                    move |_, _| Row { disabled, flips }
                });
                cx.run_until_parked();
                // Every tab stop of the page, the switch among them if it is one.
                for _ in 0..8 {
                    cx.update(|window, cx| window.focus_next(cx));
                    cx.run_until_parked();
                    press(cx, "space");
                }
                let by_key = flips.get();
                assert_eq!(by_key > 0, !disabled, "native={native}");
                if native {
                    let track = cx.debug_bounds("native-switch-track").expect("drawn");
                    cx.simulate_click(track.center(), Modifiers::default());
                    cx.run_until_parked();
                    assert_eq!(flips.get() > by_key, !disabled);
                }
            }
        }
    }

    fn press(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
    }
}
