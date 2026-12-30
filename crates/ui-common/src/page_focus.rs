// SPDX-License-Identifier: GPL-3.0-only
//! Tab and Shift+Tab on a settings screen drawn with the GPUI Kit's
//! `Settings` (a sidebar and a scrolling page): moves the focus and keeps the
//! new field visible. Both products' settings windows use it.
//!
//! The Kit gives no scroll handle for its page, so the page is scrolled by the
//! wheel events it listens to. It also paints only the groups near its view,
//! so the next field of a lower group is not in the tab order yet and Tab from
//! the last painted field wraps to the sidebar. A Tab that starts in the page
//! and ends in the sidebar is therefore undone, the page scrolled by part of a
//! view and the Tab made again (see `TabWrap`).
//!
//! The host window keeps a [`PageFocus`], gives its `Settings` the
//! [`page_painted`] listener, calls [`reveal`] while drawing and [`traverse`]
//! for the two keys.

use gpui::*;

use crate::focus_reveal::{self, another_frame};

/// Frames the Kit's page may take to scroll to a field Tab moved to: the list
/// paints only the rows near its view, so a far field is approached a view at
/// a time.
const REVEAL_FRAMES: u8 = 12;

/// The top of the Kit's page that its title covers, which is not the view of
/// the rows below it.
const PAGE_HEADER: Pixels = px(72.);

/// How often a Tab that wrapped out of the page is tried again after the page
/// scrolled, and the frames each try waits for the scrolled page to paint.
const TAB_WRAP_RETRIES: u8 = 8;
const TAB_WRAP_FRAMES: u8 = 3;

/// A window that follows Tab on its Kit page.
pub trait PageFocusHost: Sized + 'static {
    fn page_focus(&mut self) -> &mut PageFocus;
}

/// What one window knows about the Tab it is following.
#[derive(Default)]
pub struct PageFocus {
    /// Frames still allowed to scroll to the field Tab moved to.
    frames: u8,
    /// Where the Kit's page was last painted.
    page: Option<Bounds<Pixels>>,
    forward: bool,
    wrap: Option<TabWrap>,
}

/// A Tab that started in the Kit's page, followed until it lands in the page
/// again or the page cannot scroll any further.
struct TabWrap {
    /// The field the Tab started at, and where its top was painted.
    from: FocusHandle,
    from_top: Pixels,
    forward: bool,
    left: u8,
    /// Frames still to wait for the page to paint after a scroll.
    wait: u8,
}

impl PageFocus {
    /// Stops following a Tab, for when something else takes over the window.
    pub fn cancel(&mut self) {
        self.frames = 0;
        self.wrap = None;
    }

    /// Whether `bounds` lie in the Kit's page and not in its sidebar.
    fn in_page(&self, bounds: Bounds<Pixels>) -> bool {
        self.page.is_some_and(|page| bounds.left() >= page.left())
    }
}

/// Records where the Kit's page is painted: the listener for its
/// `Settings::on_page_prepaint`.
pub fn page_painted<V: PageFocusHost>(
    this: WeakEntity<V>,
) -> impl Fn(Bounds<Pixels>, &mut Window, &mut App) + 'static {
    move |page, _, cx| {
        let _ = this.update(cx, |this, _| this.page_focus().page = Some(page));
    }
}

/// Tab / Shift+Tab: moves the focus and follows it with the page. `rest` is
/// the window's own handle, where the focus waits while no field has it.
pub fn traverse<V: PageFocusHost>(
    host: &mut V,
    forward: bool,
    rest: &FocusHandle,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    // The window's own handle covers the whole window and is no field of the
    // page.
    let at_rest = rest.is_focused(window);
    let page = host.page_focus();
    page.wrap = focus_reveal::focused_bounds(window, cx)
        .filter(|bounds| !at_rest && page.in_page(*bounds))
        .zip(window.focused(cx))
        .map(|(bounds, from)| TabWrap {
            from,
            from_top: bounds.top(),
            forward,
            left: TAB_WRAP_RETRIES,
            wait: 0,
        });
    step(page, forward, window, cx);
}

fn step<V: PageFocusHost>(
    page: &mut PageFocus,
    forward: bool,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    if forward {
        window.focus_next(cx);
    } else {
        window.focus_prev(cx);
    }
    focus_reveal::clear(window, cx);
    page.frames = REVEAL_FRAMES;
    page.forward = forward;
    cx.notify();
}

/// One frame of following a Tab, called while drawing: scrolls to the field
/// that has the focus unless it is already in view. The bounds are those the
/// field painted at its new place, so the frame right after the Tab finds none
/// and asks for one more. A field the list has not painted yet is approached a
/// view at a time.
pub fn reveal<V: PageFocusHost>(host: &mut V, window: &mut Window, cx: &mut Context<V>) {
    let page = host.page_focus();
    if follow_tab_wrap(page, window, cx) || page.frames == 0 {
        return;
    }
    page.frames -= 1;
    let target = focus_reveal::focused_bounds(window, cx);
    if target.is_none() && page.frames > 0 {
        another_frame(window, cx);
    }
    let Some(mut view) = page.page else {
        page.frames = 0;
        return;
    };
    view.origin.y += PAGE_HEADER;
    view.size.height = (view.size.height - PAGE_HEADER).max(px(0.));
    let delta = match target {
        // The sidebar does not scroll with the page. A Tab that started in
        // the page and reached it has wrapped, which is where the order goes
        // when the next field of the page is not painted.
        Some(target) if !page.in_page(target) => {
            if page.wrap.is_some() {
                undo_tab_wrap(page, view, window, cx);
            } else {
                page.frames = 0;
            }
            return;
        }
        Some(target) => {
            page.frames = 0;
            page.wrap = None;
            focus_reveal::delta_to_reveal(view, target)
        }
        // The frame right after the Tab has not painted the field yet.
        None if page.frames + 1 == REVEAL_FRAMES => return,
        None if page.forward => -view.size.height * 0.8,
        None => view.size.height * 0.8,
    };
    if delta != px(0.) {
        scroll_page(view, delta, window, cx);
    }
}

/// One frame of a Tab that wrapped out of the page. While the page scrolls it
/// waits; when it has, the Tab is made again from the field it started at,
/// unless that field did not move (the page is at its end, and the wrap to the
/// sidebar stands).
fn follow_tab_wrap<V: PageFocusHost>(
    page: &mut PageFocus,
    window: &mut Window,
    cx: &mut Context<V>,
) -> bool {
    let Some(wrap) = page.wrap.as_mut().filter(|wrap| wrap.wait > 0) else {
        return false;
    };
    wrap.wait -= 1;
    if wrap.wait > 0 {
        another_frame(window, cx);
        return true;
    }
    let forward = wrap.forward;
    let at = focus_reveal::focused_bounds(window, cx);
    let moved = at.is_none_or(|at| (at.top() - wrap.from_top).abs() > px(1.));
    if let Some(at) = at {
        wrap.from_top = at.top();
    }
    if !moved {
        page.wrap = None;
    }
    let this = cx.entity();
    window.defer(cx, move |window, cx| {
        this.update(cx, |this, cx| step(this.page_focus(), forward, window, cx));
    });
    true
}

/// Puts the focus back where the Tab started and scrolls the page by part of a
/// view in the Tab's direction; `follow_tab_wrap` makes the Tab again once
/// that is painted. After `TAB_WRAP_RETRIES` tries the wrap stands.
fn undo_tab_wrap<V: PageFocusHost>(
    page: &mut PageFocus,
    view: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    page.frames = 0;
    let Some(wrap) = page.wrap.as_mut() else {
        return;
    };
    if wrap.left == 0 {
        page.wrap = None;
        return;
    }
    wrap.left -= 1;
    wrap.wait = TAB_WRAP_FRAMES;
    let from = wrap.from.clone();
    let delta = if wrap.forward {
        -view.size.height * 0.6
    } else {
        view.size.height * 0.6
    };
    window.focus(&from, cx);
    focus_reveal::clear(window, cx);
    scroll_page(view, delta, window, cx);
    another_frame(window, cx);
}

/// Scrolls the Kit's page (shown in `view`) by `delta` through the wheel event
/// it listens to.
fn scroll_page<V: 'static>(
    view: Bounds<Pixels>,
    delta: Pixels,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let event = ScrollEvent {
        position: point(view.right() - px(24.), view.center().y),
        delta: ScrollDelta::Pixels(point(px(0.), delta)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    };
    window.defer(cx, move |window, cx| {
        window.dispatch_event(PlatformInput::Scroll(event), cx);
    });
}

#[cfg(test)]
mod tests {
    use super::{Bounds, PageFocus, point, px, size};

    /// A narrow control at the left of the page belongs to the page, and a
    /// row at the right end of the sidebar does not (#2101).
    #[test]
    fn the_page_is_told_from_the_sidebar_by_where_it_is_painted() {
        let at = |x, width| Bounds::new(point(px(x), px(100.)), size(px(width), px(34.)));
        let page = PageFocus {
            page: Some(at(171., 469.)),
            ..PageFocus::default()
        };
        assert!(page.in_page(at(187., 64.)));
        assert!(!page.in_page(at(140., 20.)));
    }
}
