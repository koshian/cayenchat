// SPDX-License-Identifier: GPL-3.0-only
//! The GPUI Kit parts the translation settings of both products are drawn
//! with (#1689): rows for the Kit's `Settings`, the buttons in the OS's look
//! and the loader of the native theme the Kit is painted with.
//!
//! The hosts keep their settings, files and credentials; this module only
//! draws. CayenChat reads the native theme through its own settings theme
//! (it shares the accent and the chat colors); Cayenslate uses [`sync`] and
//! [`refresh`] here.

use std::rc::Rc;

use cayenchat_storage::CredentialBackendKind;
use cayenchat_ui_common::{
    input::{SettingsInputAppearance, TextInput},
    theme::UiTheme,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _,
    setting::{SettingField, SettingGroup, SettingItem, SettingPage},
};
use native_theme::AccessibilityPreferences;
use native_theme_gpui::{ResolvedTheme, SystemTheme};

use crate::settings::{
    ModelActionHandler, ModelButtonRenderer, ServerField, ServerKeyStatus, ServerSettings,
};

/// A native color as GPUI's.
pub fn color(value: native_theme_gpui::Rgba) -> Rgba {
    let [r, g, b, a] = value.to_f32_array();
    Rgba { r, g, b, a }
}

/// A button in the OS's look when the native theme is known, else in the
/// colors of `fallback`. Callers keep their click handlers, labels and ids.
/// There is always a border, so a caller's focus border color shows.
pub fn native_button(
    id: impl Into<ElementId>,
    primary: bool,
    native: Option<&ResolvedTheme>,
    fallback: &UiTheme,
) -> Stateful<Div> {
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
    if let Some(native) = native {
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
        // A theme may give buttons no border (Adwaita), which would leave the
        // focus color nothing to draw on (#2103): a clear one as wide as the
        // focus ring then, taken out of the padding.
        let line = b.border.line_width;
        let (width, line_color): (f32, Hsla) = if line > 0.0 {
            let shown = if primary {
                background
            } else {
                color(b.border.color)
            };
            (line, shown.into())
        } else {
            let ring = native.defaults.focus_ring_width.max(1.0);
            (ring, transparent_black())
        };
        let inset = move |padding: f32| px((padding - (width - line)).max(0.0));
        button = button
            .bg(background)
            .text_color(foreground)
            .font_family(b.font.family.clone())
            .text_size(px(b.font.size))
            .min_w(px(b.min_width))
            .min_h(px(b.min_height))
            .rounded(px(b.border.corner_radius))
            .border(px(width))
            .border_color(line_color)
            .when_some(b.border.padding.left, |d, left| d.pl(inset(left)))
            .when_some(b.border.padding.right, |d, right| d.pr(inset(right)))
            .when_some(b.border.padding.top, |d, top| d.pt(inset(top)))
            .when_some(b.border.padding.bottom, |d, bottom| d.pb(inset(bottom)))
            .hover(move |d| d.bg(hover).text_color(hover_text))
            .active(move |d| d.bg(active).text_color(active_text));
    }
    button.style().align_self = Some(AlignSelf::FlexStart);
    button
}

/// The metrics a settings text field takes from the native theme.
pub fn input_appearance_of(native: &ResolvedTheme) -> SettingsInputAppearance {
    SettingsInputAppearance {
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
    }
}

// ----- rows -----

/// A Kit row whose control `build` draws, with `description` under the name.
/// `build` runs with the window, so it may use `cx.listener`.
pub fn field_item<V: 'static>(
    this: &WeakEntity<V>,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    build: impl Fn(&mut V, &mut Window, &mut Context<V>) -> AnyElement + 'static,
) -> SettingItem {
    row(this, title, description, build, false)
}

/// Like [`field_item`], but with the control under the name and as wide as
/// the window leaves it: a text field of a fixed width gives way when the
/// window is narrower than that, instead of running out of it.
pub fn wide_field_item<V: 'static>(
    this: &WeakEntity<V>,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    build: impl Fn(&mut V, &mut Window, &mut Context<V>) -> AnyElement + 'static,
) -> SettingItem {
    row(this, title, description, build, true)
}

fn row<V: 'static>(
    this: &WeakEntity<V>,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    build: impl Fn(&mut V, &mut Window, &mut Context<V>) -> AnyElement + 'static,
    wide: bool,
) -> SettingItem {
    let this = this.clone();
    let (title, description) = (title.into(), description.into());
    let item = SettingItem::new(
        title,
        SettingField::render(move |_, window, cx| {
            let control = this
                .update(cx, |this, cx| build(this, window, cx))
                .unwrap_or_else(|_| div().into_any_element());
            if wide {
                div().w_full().child(control).into_any_element()
            } else {
                // The Kit's field box may shrink; a long description would
                // squeeze the control, so it keeps its own width.
                div().flex_none().child(control).into_any_element()
            }
        }),
    )
    .description(description);
    if wide {
        item.layout(Axis::Vertical)
    } else {
        item
    }
}

/// A Kit row that is drawn whole by `build` (no name of its own).
pub fn element_item<V: 'static>(
    this: &WeakEntity<V>,
    build: impl Fn(&mut V, &mut Window, &mut Context<V>) -> AnyElement + 'static,
) -> SettingItem {
    let this = this.clone();
    SettingItem::render(move |_, window, cx| {
        this.update(cx, |this, cx| build(this, window, cx))
            .unwrap_or_else(|_| div().into_any_element())
    })
}

/// A Kit row choosing one of `options` (value, label) from a dropdown. `set`
/// gets the chosen value.
pub fn choice_item(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    options: Vec<(SharedString, SharedString)>,
    value: impl Fn(&App) -> SharedString + 'static,
    set: impl Fn(SharedString, &mut App) + 'static,
) -> SettingItem {
    SettingItem::new(title, SettingField::dropdown(options, value, set))
        .description(description.into())
}

/// A Kit row with an on/off switch.
pub fn switch_item(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    value: impl Fn(&App) -> bool + 'static,
    set: impl Fn(bool, &mut App) + 'static,
) -> SettingItem {
    SettingItem::new(title, SettingField::switch(value, set)).description(description.into())
}

/// Reads what the server rows show, each time they are drawn.
pub type ServerStateReader<V> = Rc<dyn Fn(&mut V, &App) -> ServerState>;

/// Draws the key field and buttons of the server rows.
pub type KeyControlsBuilder<V> =
    Rc<dyn Fn(&mut V, &ServerSettings, &mut Window, &mut Context<V>) -> AnyElement>;

/// What the server rows show, read each time they are drawn.
pub struct ServerState {
    pub settings: ServerSettings,
    /// What keeps the address or the model from being used.
    pub warning: Option<SharedString>,
}

/// Localized presentation of the external-server rows, and the host's parts:
/// the input entities and the controls that write the key.
pub struct ServerRows<V> {
    pub url: ServerField,
    pub model: ServerField,
    pub key_missing: SharedString,
    pub key_current: SharedString,
    pub key_other: SharedString,
    pub key_unavailable: SharedString,
    pub field_width: Pixels,
    pub state: ServerStateReader<V>,
    /// The key field and its buttons. The key is the host's to write; the
    /// status passed in is the safe snapshot.
    pub key_controls: KeyControlsBuilder<V>,
}

/// The rows of the external server: its address, its model, and below them
/// what is wrong, the state of the API key and the key's controls. Exactly
/// three items, in that order.
pub fn server_items<V: 'static>(this: &WeakEntity<V>, rows: ServerRows<V>) -> Vec<SettingItem> {
    let ServerRows {
        url,
        model,
        key_missing,
        key_current,
        key_other,
        key_unavailable,
        field_width,
        state,
        key_controls,
    } = rows;
    let field = |field: ServerField| {
        let ServerField {
            id,
            label,
            hint,
            input,
        } = field;
        let selector = format!("translation-server-{id}-field");
        wide_field_item(this, label, hint, move |_, _, _| {
            let selector = selector.clone();
            div()
                .id(selector.clone())
                .debug_selector(move || selector.clone())
                .w(field_width)
                .max_w_full()
                .child(input.clone())
                .into_any_element()
        })
    };
    let terms = server_search_terms(&url, &model);
    let status = element_item(this, move |this, window, cx| {
        let ServerState { settings, warning } = state(this, cx);
        let theme = cx.theme();
        let (muted, warn) = (theme.muted_foreground, theme.warning);
        let key_status = match settings.key_status() {
            ServerKeyStatus::Missing => key_missing.clone(),
            ServerKeyStatus::ForCurrentUrl => key_current.clone(),
            ServerKeyStatus::ForOtherUrl => key_other.clone(),
            ServerKeyStatus::Unavailable => key_unavailable.clone(),
        };
        let controls = key_controls(this, &settings, window, cx);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .when_some(warning, |d, warning| {
                d.child(div().text_color(warn).child(warning))
            })
            .child(div().text_color(muted).child(key_status))
            .child(controls)
            .into_any_element()
    })
    .keywords(terms);
    vec![field(url), field(model), status]
}

/// Where the service keeps the API key, shared by both products, and the
/// host's ends of choosing it.
pub struct KeyStoreRows<V> {
    pub title: SharedString,
    pub hint: SharedString,
    pub system: SharedString,
    pub local: SharedString,
    /// The service's store; `None` when the running service does not say.
    pub current: Option<CredentialBackendKind>,
    /// Shown in place of the choice then.
    pub old_service: SharedString,
    /// That a copy of a moved key may remain somewhere.
    pub left: Option<SharedString>,
    /// While a choice is asked about: the warning, "go on", "cancel".
    pub confirm: Option<[SharedString; 3]>,
    pub choose: fn(&mut V, CredentialBackendKind, &mut Context<V>),
    pub answer: fn(&mut V, bool, &mut Context<V>),
    pub button: ModelButtonRenderer,
}

/// The rows of [`KeyStoreRows`]. The plain file is never chosen without the
/// question below the choice being answered.
pub fn key_store_items<V: 'static>(
    this: &WeakEntity<V>,
    rows: KeyStoreRows<V>,
) -> Vec<SettingItem> {
    let KeyStoreRows {
        title,
        hint,
        system,
        local,
        current,
        old_service,
        left,
        confirm,
        choose,
        answer,
        button,
    } = rows;
    let terms = [title.clone(), hint.clone()];
    let warning = |text: SharedString, terms: [SharedString; 2]| {
        element_item(this, move |_, _, cx| {
            div()
                .debug_selector(|| "translation-server-key-store-warning".into())
                .text_color(cx.theme().warning)
                .child(text.clone())
                .into_any_element()
        })
        .keywords(terms)
    };
    let Some(current) = current else {
        return vec![warning(old_service, terms)];
    };
    let code = |kind| match kind {
        CredentialBackendKind::System => SharedString::from("system"),
        CredentialBackendKind::LocalFile => SharedString::from("local"),
    };
    let target = this.clone();
    let mut items = vec![choice_item(
        title,
        hint,
        vec![
            (code(CredentialBackendKind::System), system),
            (code(CredentialBackendKind::LocalFile), local),
        ],
        move |_| code(current),
        move |chosen, cx| {
            let kind = if chosen.as_ref() == "local" {
                CredentialBackendKind::LocalFile
            } else {
                CredentialBackendKind::System
            };
            let _ = target.update(cx, |this, cx| choose(this, kind, cx));
        },
    )];
    items.extend(left.map(|left| warning(left, terms.clone())));
    if let Some([text, yes, no]) = confirm {
        items.push(
            element_item(this, move |_, _, cx| {
                let (yes_click, no_click) = (
                    cx.listener(move |this, _: &ClickEvent, _, cx| answer(this, true, cx)),
                    cx.listener(move |this, _: &ClickEvent, _, cx| answer(this, false, cx)),
                );
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_color(cx.theme().warning).child(text.clone()))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(button(
                                "translation-server-key-store-confirm".into(),
                                yes.clone(),
                                Box::new(yes_click),
                                cx,
                            ))
                            .child(button(
                                "translation-server-key-store-cancel".into(),
                                no.clone(),
                                Box::new(no_click),
                                cx,
                            )),
                    )
                    .into_any_element()
            })
            .keywords(terms),
        );
    }
    items
}

/// What a search for the address or the model of the external server finds
/// the rest of its rows by. The Kit drops a row without keywords while
/// searching, so what is edited there stays together with what it does.
pub fn server_search_terms(url: &ServerField, model: &ServerField) -> Vec<SharedString> {
    [url, model]
        .into_iter()
        .flat_map(|field| [field.label.clone(), field.hint.clone()])
        .collect()
}

/// A page of groups. Every group after the first gets a line above it, in the
/// Kit theme's border color, so that where one group ends and the next begins
/// shows (the first one sits under the page title's own line).
pub fn page(
    title: impl Into<SharedString>,
    groups: impl IntoIterator<Item = SettingGroup>,
    cx: &App,
) -> SettingPage {
    let border = cx.theme().border;
    let groups: Vec<SettingGroup> = groups
        .into_iter()
        .enumerate()
        .map(|(at, group)| {
            if at == 0 {
                group
            } else {
                group.border_t_1().border_color(border)
            }
        })
        .collect();
    SettingPage::new(title).groups(groups)
}

/// The field for a new API key and its buttons.
pub struct KeyControls {
    pub input: Entity<TextInput>,
    pub width: Pixels,
    pub save: SharedString,
    /// `Some` where a key is saved: the key can be deleted then.
    pub delete: Option<SharedString>,
    pub hint: Option<SharedString>,
    pub save_action: ModelActionHandler,
    pub delete_action: ModelActionHandler,
    pub button: ModelButtonRenderer,
}

/// The field for a new API key with its Save and Delete buttons. The key is
/// the host's to write and to keep; the field never shows a saved one.
pub fn key_controls(controls: KeyControls, cx: &App) -> AnyElement {
    let KeyControls {
        input,
        width,
        save,
        delete,
        hint,
        save_action,
        delete_action,
        button,
    } = controls;
    let muted = cx.theme().muted_foreground;
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(div().w(width).max_w_full().child(input))
                .child(button(
                    "translation-server-key-save".into(),
                    save,
                    save_action,
                    cx,
                ))
                .when_some(delete, |row, label| {
                    row.child(button(
                        "translation-server-key-delete".into(),
                        label,
                        delete_action,
                        cx,
                    ))
                }),
        )
        .when_some(hint, |d, hint| {
            d.child(
                div()
                    .debug_selector(|| "translation-server-key-hint".into())
                    .max_w(width)
                    .text_color(muted)
                    .child(hint),
            )
        })
        .into_any_element()
}

// ----- the native theme of a product that has no theme of its own -----

struct Variant {
    resolved: ResolvedTheme,
    mapped: gpui_component::Theme,
}

#[derive(Default)]
struct Native {
    variants: Option<[Variant; 2]>,
    loading: bool,
    /// Bumped each time the cache is replaced, so the Kit theme follows it.
    generation: u32,
}
impl Global for Native {}

/// What the Kit's theme global was last built from.
struct Applied {
    generation: u32,
    dark: bool,
}
impl Global for Applied {}

fn is_dark(cx: &App) -> bool {
    matches!(
        cx.window_appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// The native theme in the system's current appearance, once read.
pub fn current(cx: &App) -> Option<&ResolvedTheme> {
    let variants = cx.try_global::<Native>()?.variants.as_ref()?;
    Some(&variants[usize::from(is_dark(cx))].resolved)
}

/// A failure with the button that copies the whole of it, to report it
/// (#2016). The text takes the color around it; `message` holds no secret.
pub fn copyable_error(
    message: String,
    copy: SharedString,
    theme: &UiTheme,
    cx: &App,
) -> AnyElement {
    let copied = message.clone();
    let focus_border = theme.text;
    div()
        .flex()
        .items_start()
        .gap_2()
        .w_full()
        .child(div().flex_1().min_w_0().child(message))
        .child(
            native_button("copy-error", false, current(cx), theme)
                .debug_selector(|| "copy-error".into())
                .flex_none()
                .tab_index(0)
                .focus(move |style| style.border_color(focus_border))
                .text_color(theme.text)
                .child(copy)
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                }),
        )
        .into_any_element()
}

/// For [`SettingsInputAppearance`] of a text field: the native metrics.
pub fn input_appearance(cx: &App) -> Option<SettingsInputAppearance> {
    current(cx).map(input_appearance_of)
}

/// A text field of the settings, in the native look when it is known.
pub fn settings_field(
    placeholder: &str,
    value: &str,
    secret: bool,
    cx: &mut Context<TextInput>,
) -> TextInput {
    let mut input = TextInput::new_settings_field(placeholder, value, secret, cx);
    input.set_palette_resolver(input_palette);
    input.set_settings_appearance(input_appearance);
    input
}

/// The colors of a settings text field: the product's, with the native
/// theme's input colors where they are known.
fn input_palette(cx: &App) -> UiTheme {
    let mut palette = cayenchat_ui_common::theme::current(cx);
    if let Some(native) = current(cx) {
        palette.surface = color(native.input.background_color);
        palette.text = color(native.input.font.color);
        palette.placeholder = color(native.input.placeholder_color).into();
        palette.text_selection = color(native.input.selection_background);
    }
    palette
}

/// Makes the Kit's theme global follow the system: the native theme when it
/// is loaded, the Kit's own light or dark colors until then. Cheap when
/// nothing changed, so it runs from render.
pub fn sync(cx: &mut App) {
    let dark = is_dark(cx);
    let generation = cx.try_global::<Native>().map_or(0, |n| n.generation);
    if cx.has_global::<gpui_component::Theme>()
        && cx
            .try_global::<Applied>()
            .is_some_and(|a| a.generation == generation && a.dark == dark)
    {
        return;
    }
    let native = cx
        .try_global::<Native>()
        .and_then(|n| n.variants.as_ref())
        .map(|variants| &variants[usize::from(dark)])
        .map(|v| (v.mapped.clone(), v.resolved.clone()));
    if let Some((mapped, resolved)) = native {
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
    cx.set_global(Applied { generation, dark });
}

/// Reads the native theme: on the main thread on macOS, elsewhere in the
/// background. Until it arrives the Kit has its own colors. Not per frame.
pub fn refresh(cx: &mut App) {
    if !cx.has_global::<Native>() {
        cx.set_global(Native::default());
    }
    if cx.global::<Native>().loading {
        return;
    }
    cx.global_mut::<Native>().loading = true;
    #[cfg(target_os = "macos")]
    finish(SystemTheme::from_system(), cx);
    #[cfg(not(target_os = "macos"))]
    {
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

fn finish(result: native_theme::Result<SystemTheme>, cx: &mut App) {
    let native = cx.global_mut::<Native>();
    native.loading = false;
    native.generation = native.generation.wrapping_add(1);
    native.variants = match result {
        Ok(system) => {
            let reduce_transparency = system.accessibility.reduce_transparency;
            let variant = |resolved: ResolvedTheme, dark: bool| {
                // Only the transparency preference: the text scale is not
                // applied twice (the platform reports it separately).
                let mut prefs = AccessibilityPreferences::DEFAULT;
                prefs.reduce_transparency = reduce_transparency;
                let mapped = native_theme_gpui::to_theme(&resolved, &system.name, dark, &prefs);
                Variant { resolved, mapped }
            };
            Some([
                variant(system.light.clone(), false),
                variant(system.dark.clone(), true),
            ])
        }
        Err(error) => {
            log::warn!("Could not load the native theme; using the Kit's colors: {error}");
            None
        }
    };
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    // Not `super::*`: `gpui::*` would shadow `#[test]` with GPUI's own.
    use super::native_button;
    use gpui::{Styled as _, px};
    use native_theme::AccessibilityPreferences;

    /// A focus color on a button needs a border to draw on, also where the
    /// theme has none (Adwaita, #2103).
    #[gpui::test]
    fn buttons_keep_a_border_for_the_focus_color(cx: &mut gpui::TestAppContext) {
        let prefs = AccessibilityPreferences::DEFAULT;
        let theme = cx.update(|cx| cayenchat_ui_common::theme::current(cx));
        for name in ["adwaita", "kde-breeze", "windows-11", "macos-tahoe"] {
            let (_, native) = native_theme_gpui::from_preset(name, false, &prefs).unwrap();
            for primary in [false, true] {
                let mut button = native_button("button", primary, Some(&native), &theme);
                let width = button.style().border_widths.left;
                assert!(width.is_some_and(|width| width != px(0.).into()), "{name}");
            }
        }
    }
}
