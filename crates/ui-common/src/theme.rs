// SPDX-License-Identifier: GPL-3.0-only
//! Theme tokens shared by GPUI front ends. Product-specific surfaces and
//! appearance settings stay in each host's adapter.

use gpui::{App, Global, Hsla, Rgba};

/// Colors for common text, controls, and selection states.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiTheme {
    pub dark: bool,
    pub text: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub placeholder: Hsla,
    pub link: Rgba,
    pub warning: Rgba,
    pub border: Rgba,
    pub separator: Rgba,
    pub window: Rgba,
    pub surface: Rgba,
    pub tab_inactive: Rgba,
    pub selected: Rgba,
    pub hover_strong: Rgba,
    pub hover: Rgba,
    pub text_selection: Rgba,
}

impl Global for UiTheme {}

pub fn current(cx: &App) -> UiTheme {
    cx.try_global::<UiTheme>().copied().unwrap_or(UiTheme {
        dark: false,
        text: gpui::rgb(0x20262d),
        text_secondary: gpui::rgb(0x52606c),
        text_muted: gpui::rgb(0x8a9097),
        placeholder: gpui::hsla(0., 0., 0., 0.2),
        link: gpui::rgb(0x0645ad),
        warning: gpui::rgb(0x9a4b28),
        border: gpui::rgb(0xb7bdc4),
        separator: gpui::rgb(0xd8dde3),
        window: gpui::rgb(0xf5f6f8),
        surface: gpui::rgb(0xffffff),
        tab_inactive: gpui::rgb(0xe8ebef),
        selected: gpui::rgb(0xcbdbea),
        hover_strong: gpui::rgb(0xdce5ee),
        hover: gpui::rgb(0xe8eff6),
        text_selection: gpui::rgba(0x3311ff30),
    })
}
