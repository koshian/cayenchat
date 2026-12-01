// SPDX-License-Identifier: GPL-3.0-only
//! A narrow native-theme-gpui adapter for existing settings controls.
//!
//! Pin the last GPUI 0.2.2 connector (0.5.7). Use its mapped colors and raw
//! per-widget metrics without replacing the IME-aware text input.

use gpui::{prelude::*, *};
use native_theme::AccessibilityPreferences;
use native_theme_gpui::{ResolvedTheme, SystemTheme};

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

/// Reads the system theme once if nothing has yet, for what is drawn outside
/// the settings (the translation window's accent color and the OS's reduced
/// motion setting, #1188). A later change of appearance reloads it as before.
pub fn ensure_loaded(cx: &mut App) {
    if !cx.has_global::<NativeSettingsTheme>() {
        refresh(cx);
    }
    load_accessibility(cx);
}

/// Whether the system's accessibility settings were read yet.
#[derive(Default)]
struct Accessibility {
    known: bool,
}
impl Global for Accessibility {}

/// Reads the OS's reduced-motion setting once, apart from the theme (the
/// theme read may fail or come from a build without an OS backend, and the
/// setting must not depend on it). Until it is known `known` is false.
fn load_accessibility(cx: &mut App) {
    // The tests install the settings themselves (see `refresh`).
    if cfg!(test) || cx.has_global::<Accessibility>() {
        return;
    }
    cx.set_global(Accessibility::default());
    #[cfg(target_os = "windows")]
    crate::process_mta::keep();
    let read = cx.background_spawn(async { native_theme::AccessibilityPreferences::from_system() });
    cx.spawn(async move |cx| {
        let preferences = read.await;
        cx.update(|cx| {
            cx.set_reduce_motion(preferences.reduce_motion);
            cx.global_mut::<Accessibility>().known = true;
        });
    })
    .detach();
}

/// Whether the reduced-motion setting of the system is known, so an effect
/// may be shown (before that the answer would be a guess).
pub fn accessibility_known(cx: &App) -> bool {
    cfg!(test) || cx.try_global::<Accessibility>().is_some_and(|a| a.known)
}

fn finish(result: native_theme::Result<SystemTheme>, cx: &mut App) {
    let variants = match result {
        Ok(system) => {
            // What the system asks for, for every animation of the app.
            cx.set_reduce_motion(system.accessibility.reduce_motion);
            Some([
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
            ])
        }
        Err(error) => {
            log::warn!("Could not load native settings theme; using app colors: {error}");
            None
        }
    };
    let cache = cx.global_mut::<NativeSettingsTheme>();
    cache.loading = false;
    cache.generation = cache.generation.wrapping_add(1);
    cache.variants = variants;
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
        palette.surface = color(defaults.surface_color);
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

/// The system's accent color, or the app theme's selection color where the
/// system gives none. `native-theme` is built without its OS backends (see
/// `Cargo.toml`), so what `current` holds there is a preset, not the
/// system's: it is not taken for the accent.
pub fn accent_color(cx: &App) -> Hsla {
    const OS_COLORS: bool = false;
    if OS_COLORS {
        primary_color(cx)
    } else {
        crate::theme::current(cx).selected.into()
    }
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

pub fn checkbox(checked: bool, enabled: bool, cx: &App) -> Div {
    let fallback = crate::theme::current(cx);
    let mut indicator = div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(16.))
        .text_size(px(13.))
        .line_height(px(14.))
        .border_1()
        .border_color(fallback.border)
        .bg(if checked {
            fallback.selected
        } else {
            fallback.surface
        })
        .text_color(fallback.text);
    if let Some(native) = current(cx) {
        let c = &native.checkbox;
        indicator = indicator
            .size(px(c.indicator_width.max(14.)))
            .rounded(px(c.border.corner_radius))
            .border(px(c.border.line_width))
            .border_color(color(if checked {
                c.checked_background
            } else {
                c.unchecked_border_color.unwrap_or(c.border.color)
            }))
            .bg(color(if checked {
                c.checked_background
            } else {
                c.unchecked_background.unwrap_or(c.background_color)
            }))
            .text_color(color(c.indicator_color))
            .when(!enabled, |d| d.opacity(c.disabled_opacity));
    } else if !enabled {
        indicator = indicator.opacity(0.5);
    }
    indicator.when(checked, |d| d.child("✓"))
}

#[cfg(test)]
mod tests {
    use super::{
        NativeSettingsTheme, Variant, button, checkbox, color, current, finish, input_palette,
        palette,
    };
    use crate::input::TextInput;
    use cayenchat_storage::{Appearance, ThemeMode};
    use gpui::{
        Context, Entity, Focusable, Modifiers, Render, TestAppContext, Window, WindowAppearance,
        div, prelude::*,
    };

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
            loading: false,
            generation: 0,
        }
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
                    .child(checkbox(true, true, cx))
                    .child(checkbox(false, true, cx))
                    .child(checkbox(true, false, cx))
                    .child(self.input.clone())
            }
        }
        cx.update(|cx| {
            cx.set_global(app_theme(false));
            crate::input::bind_keys(false, cx);
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            let input = cx.new(|cx| TextInput::new_settings_field("Host", "", false, cx));
            window.focus(&input.focus_handle(cx), cx);
            Controls { input, clicks: 0 }
        });
        cx.simulate_input("irc.example.org");
        for name in ["macos-tahoe", "windows-11", "adwaita", "kde-breeze"] {
            cx.update(|_, cx| cx.set_global(preset(name)));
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
}
