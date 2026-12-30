# Patches to gpui-component 0.9.1

Base: the published `gpui-component` 0.9.1 without `tests/` and `Cargo.lock`.

## Eased scroll between groups of a settings page (#1154)

Clicking a group under the page already shown in the settings sidebar used to
jump (`src/setting/page.rs`, `src/setting/settings.rs`). It now eases the
list to the group in 240 ms (`ease_out_cubic`), driven by
`Window::request_animation_frame`.

- `SettingsState::smooth_scroll` is set by the group click only when the page
  was already selected; a page switch, a search change and `App::reduce_motion`
  jump as before.
- `PageState::scroll_anim` holds the move. A new group click restarts it from
  the current position. A scroll the list did not get from the animation
  (wheel, scrollbar) ends it, and the sidebar follows the page again. While it
  runs the sidebar keeps the clicked group.

Switch back when a `gpui-component` release eases this scroll itself.

A page's `ListState` measures all its groups (`measure_all`), so the distance
to a group below the viewport is known when the move starts; each frame still
measures what is left again. The sidebar follows the page in the frame where a
manual scroll ended the move.

Run the settings tests, including the two for this move, with
`scripts/test-gpui-component.sh`.

## Setting row title can shrink beside its field (#1702)

In a horizontal setting row (`src/setting/item.rs`) the title column is
`flex_1` with no `min_w_0`, so its minimum width was its text and a wide
field (a dropdown with a long Japanese label) was pushed out of a narrow
window. The column now has `min_w_0`, so the title wraps and the field stays
whole.

Switch back when a `gpui-component` release lets this column shrink itself.

## Where the settings page is painted (#2101)

`Settings::on_page_prepaint` (`src/setting/settings.rs`) reports the bounds of
the page beside the sidebar. `ui-common::page_focus` uses them to scroll the
page to the field Tab moved to and to tell the page's fields from the
sidebar's: the sidebar can be resized, and a narrow control at the left of the
page cannot be told from a sidebar row by a fixed width.

Switch back when a `gpui-component` release gives the page's bounds or a
scroll handle that follows the focus.
