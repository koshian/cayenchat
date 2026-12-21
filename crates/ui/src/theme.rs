// SPDX-License-Identifier: GPL-3.0-only
//! Light and dark color themes.
//!
//! The effective theme follows the saved preference: the system appearance
//! (macOS/Windows appearance, or the XDG desktop portal `color-scheme` on
//! Linux, all reported by GPUI) or an explicit light or dark choice. It lives
//! in a GPUI global so every window reads the same colors.

use cayenchat_panes::palette::{DARK, LIGHT};
use cayenchat_storage::{Appearance, ThemeMode, color_value};
use cayenchat_ui_common::theme::UiTheme;
use gpui::{App, Global, Rgba, WindowAppearance, hsla, rgb, rgba};
use std::ops::{Deref, DerefMut};

/// Log pane colors chosen in the Appearance settings for the active theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneColors {
    pub member_list: Rgba,
    pub channel_tree: Rgba,
    pub channel_log: Rgba,
    pub channel_alternate: Rgba,
    pub channel_event: Rgba,
    pub notice: Rgba,
    pub highlight: Rgba,
    pub combined_log: Rgba,
    pub combined_alternate: Rgba,
    /// Background of the hover popups (full URL, character reference
    /// original), with its opacity as alpha; their text stays opaque.
    pub url_tooltip: Rgba,
    /// Text and underline of URLs in the channel logs only; `Theme::link`
    /// stays for the rest of the UI.
    pub log_link: Rgba,
    /// Background behind URLs in the channel logs; `None` is automatic.
    pub log_link_background: Option<Rgba>,
    /// Link text color in the hover popups only.
    pub url_tooltip_link: Rgba,
    /// Plain text color in the hover popups.
    pub url_tooltip_text: Rgba,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    ui: UiTheme,
    pub time: Rgba,
    pub nickname: Rgba,
    pub status_connected: Rgba,
    pub panes: PaneColors,
}

impl Global for Theme {}

impl Deref for Theme {
    type Target = UiTheme;

    fn deref(&self) -> &Self::Target {
        &self.ui
    }
}

impl DerefMut for Theme {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.ui
    }
}

impl Theme {
    pub(crate) fn log_colors(&self) -> cayenchat_panes::log::LogColors {
        cayenchat_panes::log::LogColors {
            nickname: self.nickname,
            log_link: self.panes.log_link,
            log_link_background: self.panes.log_link_background,
            highlight: self.panes.highlight,
            selected: self.selected,
            event: self.panes.channel_event,
            warning: self.warning,
            notice: self.panes.notice,
        }
    }

    pub fn new(mode: ThemeMode, system: WindowAppearance, appearance: &Appearance) -> Self {
        let dark = match mode {
            ThemeMode::System => matches!(
                system,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
        };
        if dark {
            Self::dark(appearance)
        } else {
            Self::light(appearance)
        }
    }

    fn light(appearance: &Appearance) -> Self {
        Self {
            ui: UiTheme {
                dark: false,
                text: rgb(LIGHT.text),
                text_secondary: rgb(0x52606c),
                text_muted: rgb(LIGHT.text_muted),
                placeholder: hsla(0., 0., 0., 0.2),
                link: rgb(0x0645ad),
                warning: rgb(LIGHT.warning),
                border: rgb(LIGHT.border),
                separator: rgb(0xd8dde3),
                window: rgb(LIGHT.window),
                surface: rgb(0xffffff),
                tab_inactive: rgb(0xe8ebef),
                selected: rgb(LIGHT.selected),
                hover_strong: rgb(0xdce5ee),
                hover: rgb(LIGHT.hover),
                text_selection: rgba(0x3311ff30),
            },
            time: rgb(LIGHT.time),
            nickname: rgb(LIGHT.nickname),
            status_connected: rgb(0x3d8a4f),
            panes: PaneColors {
                member_list: pane_color(
                    &appearance.member_list_background,
                    LIGHT.member_list,
                    appearance.member_list_opacity,
                ),
                channel_tree: pane_color(
                    &appearance.channel_tree_background,
                    LIGHT.channel_tree,
                    appearance.channel_tree_opacity,
                ),
                channel_log: pane_color(
                    &appearance.channel_log_background,
                    LIGHT.channel_log,
                    appearance.channel_log_opacity,
                ),
                channel_alternate: pane_color(
                    &appearance.channel_log_alternate,
                    LIGHT.channel_alternate,
                    appearance.channel_log_opacity,
                ),
                channel_event: color(&appearance.channel_event_color, LIGHT.channel_event),
                notice: color(&appearance.notice_color, LIGHT.notice),
                highlight: color(&appearance.highlight_color, LIGHT.highlight),
                combined_log: pane_color(
                    &appearance.combined_log_background,
                    LIGHT.combined_log,
                    appearance.combined_log_opacity,
                ),
                combined_alternate: pane_color(
                    &appearance.combined_log_alternate,
                    LIGHT.combined_alternate,
                    appearance.combined_log_opacity,
                ),
                url_tooltip: translucent(
                    color(&appearance.url_tooltip_color, 0x1b1d20),
                    appearance.url_tooltip_opacity,
                ),
                log_link: color(&appearance.link_color, LIGHT.log_link),
                log_link_background: color_value(&appearance.link_background).map(rgb),
                url_tooltip_link: color(&appearance.url_tooltip_link_color, 0x78aaff),
                url_tooltip_text: color(&appearance.url_tooltip_text_color, 0xe3e6ea),
            },
        }
    }

    fn dark(appearance: &Appearance) -> Self {
        let colors = &appearance.dark;
        Self {
            ui: UiTheme {
                dark: true,
                text: rgb(DARK.text),
                text_secondary: rgb(0xa3acb6),
                text_muted: rgb(DARK.text_muted),
                placeholder: hsla(0., 0., 1., 0.25),
                link: rgb(0x78aaff),
                warning: rgb(DARK.warning),
                border: rgb(DARK.border),
                separator: rgb(0x353a41),
                window: rgb(DARK.window),
                surface: rgb(0x2a2d32),
                tab_inactive: rgb(0x25282c),
                selected: rgb(DARK.selected),
                hover_strong: rgb(0x2d3b4a),
                hover: rgb(DARK.hover),
                text_selection: rgba(0x5a8dee55),
            },
            time: rgb(DARK.time),
            nickname: rgb(DARK.nickname),
            status_connected: rgb(0x6cb67c),
            panes: PaneColors {
                member_list: pane_color(
                    &colors.member_list_background,
                    DARK.member_list,
                    appearance.member_list_opacity,
                ),
                channel_tree: pane_color(
                    &colors.channel_tree_background,
                    DARK.channel_tree,
                    appearance.channel_tree_opacity,
                ),
                channel_log: pane_color(
                    &colors.channel_log_background,
                    DARK.channel_log,
                    appearance.channel_log_opacity,
                ),
                channel_alternate: pane_color(
                    &colors.channel_log_alternate,
                    DARK.channel_alternate,
                    appearance.channel_log_opacity,
                ),
                channel_event: color(&colors.channel_event_color, DARK.channel_event),
                notice: color(&colors.notice_color, DARK.notice),
                highlight: color(&colors.highlight_color, DARK.highlight),
                combined_log: pane_color(
                    &colors.combined_log_background,
                    DARK.combined_log,
                    appearance.combined_log_opacity,
                ),
                combined_alternate: pane_color(
                    &colors.combined_log_alternate,
                    DARK.combined_alternate,
                    appearance.combined_log_opacity,
                ),
                url_tooltip: translucent(
                    color(&colors.url_tooltip_color, 0x1b1d20),
                    appearance.url_tooltip_opacity,
                ),
                log_link: color(&colors.link_color, DARK.log_link),
                log_link_background: color_value(&colors.link_background).map(rgb),
                url_tooltip_link: color(&colors.url_tooltip_link_color, 0x78aaff),
                url_tooltip_text: color(&colors.url_tooltip_text_color, 0xe3e6ea),
            },
        }
    }
}

fn color(value: &str, fallback: u32) -> Rgba {
    rgb(color_value(value).unwrap_or(fallback))
}

/// A pane background at its opacity; a settings file may hold a value
/// outside the range, which is clamped here.
fn pane_color(value: &str, fallback: u32, percent: u8) -> Rgba {
    translucent(
        color(value, fallback),
        percent.clamp(cayenchat_storage::MIN_PANE_OPACITY, 100),
    )
}

/// `color` at `percent` opacity.
fn translucent(color: Rgba, percent: u8) -> Rgba {
    Rgba {
        a: f32::from(percent.min(100)) / 100.,
        ..color
    }
}

pub fn current(cx: &App) -> Theme {
    *cx.global::<Theme>()
}

/// Recomputes the theme and redraws every window when it changes.
pub fn apply(mode: ThemeMode, appearance: &Appearance, cx: &mut App) {
    let theme = Theme::new(mode, cx.window_appearance(), appearance);
    if cx.try_global::<Theme>() != Some(&theme) {
        cx.set_global(theme);
        // Re-read native settings colors on light/dark changes, after the
        // app palette is installed so explicit mode overrides stay effective.
        if crate::settings_theme::current(cx).is_some() {
            crate::settings_theme::refresh(cx);
        }
        cx.refresh_windows();
    }
    let ui_theme = cx.global::<Theme>().ui;
    if cx.try_global::<UiTheme>() != Some(&ui_theme) {
        cx.set_global(ui_theme);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_selects_light_or_dark_and_uses_each_themes_pane_colors() {
        let appearance = Appearance {
            channel_log_background: "#FAFAFA".into(),
            dark: cayenchat_storage::DarkColors {
                channel_log_background: "#101010".into(),
                ..Default::default()
            },
            ..Default::default()
        };

        let light = Theme::new(ThemeMode::System, WindowAppearance::Light, &appearance);
        assert!(!light.dark);
        assert_eq!(light.panes.channel_log, rgb(0xfafafa));

        let dark = Theme::new(
            ThemeMode::System,
            WindowAppearance::VibrantDark,
            &appearance,
        );
        assert!(dark.dark);
        assert_eq!(dark.panes.channel_log, rgb(0x101010));

        assert!(Theme::new(ThemeMode::Dark, WindowAppearance::Light, &appearance).dark);
        assert!(!Theme::new(ThemeMode::Light, WindowAppearance::Dark, &appearance).dark);
    }

    #[test]
    fn pane_opacity_applies_to_background_and_alternate_of_that_pane_only() {
        let appearance = Appearance {
            channel_log_opacity: 40,
            member_list_opacity: 0,
            ..Default::default()
        };
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let panes = Theme::new(mode, WindowAppearance::Light, &appearance).panes;
            assert_eq!(panes.channel_log.a, 0.4);
            assert_eq!(panes.channel_alternate.a, 0.4);
            // Out of range values are clamped to the lower limit.
            assert_eq!(panes.member_list.a, 0.1);
            assert_eq!(panes.channel_tree.a, 1.);
            assert_eq!(panes.combined_log.a, 1.);
            assert_eq!(panes.combined_alternate.a, 1.);
        }
    }

    #[test]
    fn url_tooltip_link_color_is_per_theme_and_leaves_the_log_link_alone() {
        let defaults = Appearance::default();
        let light = Theme::new(ThemeMode::Light, WindowAppearance::Light, &defaults);
        let dark = Theme::new(ThemeMode::Dark, WindowAppearance::Dark, &defaults);
        assert_eq!(light.panes.url_tooltip_link, rgb(0x78aaff));
        assert_eq!(dark.panes.url_tooltip_link, rgb(0x78aaff));

        let appearance = Appearance {
            url_tooltip_link_color: "#FFEE00".into(),
            dark: cayenchat_storage::DarkColors {
                url_tooltip_link_color: "#102030".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let light = Theme::new(ThemeMode::Light, WindowAppearance::Light, &appearance);
        let dark = Theme::new(ThemeMode::Dark, WindowAppearance::Dark, &appearance);
        assert_eq!(light.panes.url_tooltip_link, rgb(0xffee00));
        assert_eq!(dark.panes.url_tooltip_link, rgb(0x102030));
        assert_eq!(light.link, rgb(0x0645ad));
        assert_eq!(dark.link, rgb(0x78aaff));
    }
}
