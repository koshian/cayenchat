// SPDX-License-Identifier: GPL-3.0-only
//! Theme tokens shared by GPUI front ends. Product-specific surfaces and
//! appearance settings stay in each host's adapter.

use gpui::{Hsla, Rgba};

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
