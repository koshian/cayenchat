// SPDX-License-Identifier: GPL-3.0-only
//! Reports focused editor bounds to the host so its scroll container can keep
//! the editor visible during keyboard navigation.

use gpui::{App, Bounds, FocusHandle, Global, Pixels, Window};

#[derive(Default)]
struct FocusedBounds(Option<(FocusHandle, Bounds<Pixels>)>);

impl Global for FocusedBounds {}

pub fn note(handle: &FocusHandle, bounds: Bounds<Pixels>, window: &Window, cx: &mut App) {
    if !handle.is_focused(window) {
        return;
    }
    let entry = Some((handle.clone(), bounds));
    if cx.default_global::<FocusedBounds>().0 != entry {
        cx.set_global(FocusedBounds(entry));
    }
}

pub fn clear(window: &mut Window, cx: &mut App) {
    window.clear_focused_bounds();
    if cx
        .try_global::<FocusedBounds>()
        .is_some_and(|slot| slot.0.is_some())
    {
        cx.set_global(FocusedBounds(None));
    }
}

pub fn focused_bounds(window: &Window, cx: &App) -> Option<Bounds<Pixels>> {
    let focused = window.focused(cx)?;
    if let Some((handle, bounds)) = cx
        .try_global::<FocusedBounds>()
        .and_then(|slot| slot.0.as_ref())
        && focused == *handle
    {
        return Some(*bounds);
    }
    window.focused_bounds()
}
