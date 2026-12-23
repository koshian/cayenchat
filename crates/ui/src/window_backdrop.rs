// SPDX-License-Identifier: GPL-3.0-only
//! Transparency and blur behind a chat window: what the native window was
//! last given, and so whether the panes show the desktop through.

use cayenchat_storage::{Appearance, MAX_BACKGROUND_BLUR_RADIUS, MIN_BACKGROUND_BLUR_RADIUS};
use gpui::{Window, WindowBackgroundAppearance};

#[derive(Default)]
pub(crate) struct WindowBackdrop {
    /// The background appearance last set on the native window: transparent
    /// while a pane background is see-through, blurred when the background
    /// blur is on as well (#1018).
    background: WindowBackgroundAppearance,
    /// The blur radius last given to the native window, where the platform
    /// lets the app choose it (macOS, #1018); 0 before the first `apply`.
    blur_radius: u8,
    /// Whether a pane was see-through when the window last asked the platform
    /// whether it composites; asked again when this changes (#930).
    translucent_seen: bool,
    /// The platform's answer, read only while a pane is see-through.
    compositing: bool,
}

impl WindowBackdrop {
    /// Brings the native window in line with the settings. Called on every
    /// render: the platform is told only what changed.
    pub(crate) fn apply(&mut self, settings: &Appearance, window: &mut Window) {
        // A see-through pane needs a window without an opaque base. Where the
        // platform cannot show the desktop through (X11 without a
        // compositor, which would compose it over black), the window keeps
        // its base and the pane shows over it.
        let translucent = settings.has_translucent_pane();
        if translucent != self.translucent_seen {
            self.translucent_seen = translucent;
            self.compositing = !translucent || window.is_compositing();
        }
        // The platform blurs the whole window, not the panes, so the blur
        // asks for a see-through pane and a platform that can (#1018).
        let background = if !(translucent && self.compositing) {
            WindowBackgroundAppearance::Opaque
        } else if settings.background_blur && window.supports_background_blur() {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Transparent
        };
        // The radius goes first so a blur that starts uses it at once.
        let radius = settings
            .background_blur_radius
            .clamp(MIN_BACKGROUND_BLUR_RADIUS, MAX_BACKGROUND_BLUR_RADIUS);
        if radius != self.blur_radius {
            window.set_background_blur_radius(u32::from(radius));
            self.blur_radius = radius;
        }
        if background != self.background {
            window.set_background_appearance(background);
            self.background = background;
        }
    }

    /// Whether the window shows what is behind it, as of the last `apply`.
    /// The panes paint by this, so they agree with the window.
    pub(crate) fn see_through(&self) -> bool {
        self.background != WindowBackgroundAppearance::Opaque
    }
}
