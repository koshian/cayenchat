// SPDX-License-Identifier: GPL-3.0-only
//! The colors of the windows: the system's light or dark appearance.

use cayenchat_ui_common::theme::UiTheme;
use gpui::{App, WindowAppearance, hsla, rgb, rgba};

const LIGHT: fn() -> UiTheme = || UiTheme {
    dark: false,
    text: rgb(0x20262d),
    text_secondary: rgb(0x52606c),
    text_muted: rgb(0x6b7480),
    placeholder: hsla(0., 0., 0., 0.35),
    link: rgb(0x0645ad),
    warning: rgb(0x9a4b28),
    border: rgb(0xb7bdc4),
    separator: rgb(0xd8dde3),
    window: rgb(0xf5f6f8),
    surface: rgb(0xffffff),
    tab_inactive: rgb(0xe8ebef),
    selected: rgb(0xcbdbea),
    hover_strong: rgb(0xdce5ee),
    hover: rgb(0xe8eff6),
    text_selection: rgba(0x3311ff30),
};

const DARK: fn() -> UiTheme = || UiTheme {
    dark: true,
    text: rgb(0xe6e8eb),
    text_secondary: rgb(0xb4bac1),
    text_muted: rgb(0x9aa2ab),
    placeholder: hsla(0., 0., 1., 0.35),
    link: rgb(0x7aa7ff),
    warning: rgb(0xe0a070),
    border: rgb(0x4a5058),
    separator: rgb(0x363b41),
    window: rgb(0x1f2226),
    surface: rgb(0x2a2e33),
    tab_inactive: rgb(0x2f343a),
    selected: rgb(0x35506b),
    hover_strong: rgb(0x3d4650),
    hover: rgb(0x343a41),
    text_selection: rgba(0x5a8dff55),
};

/// The theme for an appearance of the system.
pub fn for_appearance(appearance: WindowAppearance) -> UiTheme {
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => LIGHT(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark => DARK(),
    }
}

/// Makes the theme of the system's appearance the one every shared part
/// draws with.
pub fn apply(cx: &mut App) {
    let theme = for_appearance(cx.window_appearance());
    cx.set_global(theme);
}
