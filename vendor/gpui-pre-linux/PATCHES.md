# Patches to gpui-pre-linux 0.3.12

Base: the published `gpui-pre-linux` 0.3.12 (`src`, `build.rs`, license).

## Direct-input fields (#1081)

The Wayland window's `update_ime_enabled` asks
`PlatformInputHandler::query_ime_enabled()` (gpui-pre's `prefers_direct_input`
patch) instead of `query_accepts_text_input()`. The text-input `enter` event
(upstream: enables the IME unconditionally) asks the keyboard-focused window's
handler first and leaves the IME off for a direct-input field; with no handler
it still enables and the next frame decides. X11 has no per-field switch.

## File dialog filter (#1081)

`prompt_for_paths` passes `PathPromptOptions::filter` (gpui-pre's patch) to the
XDG portal as a `FileFilter`. Portal globs are case-sensitive, so each
extension is added in lower and upper case.

## Transparency and blur queries (#1081)

Answers gpui-pre's `is_compositing` and `supports_background_blur` patch. X11
`is_compositing` is whether the `_NET_WM_CM_S<n>` selection of the window's
screen has an owner (`compositor_selection_owned`; `check_compositor_present`
also accepts a mere window manager, so it is not used); without a compositor
the X server composes see-through pixels over black. X11 has no blur request
(`supports_background_blur` is false). Wayland answers true when the
ext-background-effect or the KDE blur manager global was bound; the manager's
capability event is not consulted.

## Clipboard reads (#1081, CayenChat #684)

Upstream reads a Wayland selection's pipe on the calling thread with an idle
timeout and no size limit, so a slow selection froze the UI and an endless one
grew memory without bound.

- `read_fd_with_timeout` (`linux/platform.rs`) now refuses more than 32 MiB
  (`PIPE_READ_MAX_BYTES`, through `read_fd_bounded`). The synchronous clipboard
  read and the drag-and-drop file list read both go through it.
- `Platform::read_from_clipboard_async` is overridden (`linux/platform.rs`,
  `display_connection.rs`, `wayland/client.rs`). Wayland runs
  `Clipboard::read_async` (`wayland/clipboard.rs`), which does the existing
  text-then-image read on the background executor; X11 and headless keep the
  synchronous read. The pipe is read by `read_fd_async` (`linux/platform.rs`),
  which awaits a short timer while no data is ready, so it never holds a worker
  while waiting. It ends at one 5 second deadline for the whole paste
  (`CLIPBOARD_READ_DEADLINE`) however steadily the owner sends, and all formats
  of one paste share one 32 MiB budget. Dropping the task drops the future,
  which ends the read and closes the pipe. Tests run the real function on a
  real Linux dispatcher: a steady trickle hits the deadline, more waiting reads
  than workers leave an unrelated task running, and cancelling closes the pipes.
  The synchronous read keeps its 4 second idle timeout and 32 MiB limit and
  also ends at one 5 second deadline from its start (`read_fd_bounded`'s
  `total`, `CLIPBOARD_READ_DEADLINE`), so a peer sending a little at a time
  cannot hold the caller or the drag-and-drop task for long (CayenChat #1142).
  No wait outlasts what is left of the deadline, and the pipe is closed when
  the read returns. A test sends steadily and checks it ends at the deadline
  with the writer's end failing.
Check on Wayland: pasting text and an image still works, and the UI stays
responsive while a selection owner stalls.

## X11 input context (#1081, CayenChat #227)

`XimHandler` keeps the input style chosen by `xim::choose_input_style` from the
server's `XNQueryInputStyle` reply (upstream hard-codes `PREEDIT_CALLBACKS`,
which IBus does not offer) and uses it for every `create_ic`, including the one
in `enable_ime`. `set_ic_values` sends only `FocusWindow` and the preedit spot;
`InputStyle` and `ClientWindow` are creation-time only. The attribute lists are
built in `XimHandler::create_ic_attributes` and `spot_ic_attributes`, which the
tests in `xim_handler.rs` check. Needs `zed-xim` to export `ClientCore` for the
test client.

## Image next to text on Wayland (CayenChat #1163)

`DataOffer::read_async` returns the text item with the first offered image
appended, instead of returning at the text, so an input that takes images can
prefer it. The image read shares the 5 second deadline and 32 MiB budget of
the text. If an offered image cannot be read, the whole result is unavailable;
the accompanying text is not returned on its own. Tests exercise the combined
read result and a pipe read that exceeds the shared byte budget.
`ClipboardItem::text()` still gives the text. Check on Wayland:
copying an image together with text pastes the image into the send box and
the text elsewhere. The synchronous `read_text`/`read_image` (X11 path and
primary selection) are unchanged.

## XIM errors by severity (CayenChat #1356, D113)

Upstream gives XIM up on any error of `filter_event` and leaves the composition
in the app and in the input method. `XimFailure::of` (`xim_handler.rs`) sorts
the errors: a bad message (`InvalidReply`, a parse error, `XIM_ERROR`, an X11
error reply to one request) is dropped and XIM stays; a vanished XIM server or
a failing X11 connection gives XIM up. `handle_xim_error` then, unless the
server is gone or no input context exists yet, sends `RESET_IC`, `DESTROY_IC`
and `DISCONNECT` without waiting for replies, and clears `composing` and
`pre_edit_text`; `X11Client::handle_xim_error` unmarks the focused window's
text. Log lines carry no text from the server's message. The tests in
`xim_handler.rs` check both kinds with a client that records its requests.

## XIM input contexts and delayed events (CayenChat #1357, #1605, D114)

Upstream creates a new input context on every `FocusIn` and never destroys the
old one. Now `XimHandler` creates the first IC when a window has
the focus (`ClientWindow` needs a window). `focus_in` sends
`SET_IC_FOCUS` (after `SET_IC_VALUES` of `FocusWindow` and the spot when the
window changed or the spot is known), `focus_out` sends `UNSET_IC_FOCUS`, and
`RESET_IC` before it when a composition is going on. A focus that arrives
before the `CREATE_IC` reply is applied by `handle_create_ic` if the window
still has it, with `SET_IC_VALUES` of `FocusWindow` first when the focus moved
to another window meanwhile. A `CREATE_IC` that could not be sent does not
wait for a reply: the next `FocusIn` asks again on the same connection. The
wait never sends a second `CREATE_IC` before the first completes. It ends with the
success reply, or by giving the connection up (CayenChat #1369, below).
Clicking during composition keeps the visible text and replaces the IC.
Typing in another editor retires the old IC so that its late callbacks can
still reach that editor. The client keeps up to seven retired ICs. During
replacement it saves the GPUI destination with each of up to 256 key events.
On return, only the original focus can run a key binding. Text edits use
the editor's weak callback even when the focus moved. Tests in
`xim_handler.rs` check the request sequences with a recording client.

## Stalled or refused XIM connections are given up (CayenChat #1369, D114)

A server that does not answer a handshake step (from the connection to the
`XNQueryInputStyle` reply) or `CREATE_IC`, or refuses `CREATE_IC`, used to
leave the connection without an input context for good. `XimHandler` now
records since when an answer is awaited (`waiting_since`), and
`give_up_stalled_xim`, called by `X11Client` after each batch of X events is
handled (so an answer already received is handled first; during the
handshake any message the connection takes, including the steps zed-xim
answers on its own before `XIM_CONNECT_REPLY`, restarts the limit), gives the
connection up after `XimHandler::ANSWER_TIMEOUT` (5 s). `handle_xim_error`
treats an `XIM_ERROR` received while `creating` that has the IM id valid and
equal to this connection's and no valid IC id as a refusal: a warning with the
code, then the connection is given up at once. Both go through the same
teardown as a lost connection, which now also sends `DISCONNECT` once
`XIM_CONNECT_REPLY` came, and through the reconnect waits of #1358, so the
new connection makes its own input context. Other `XIM_ERROR`s are dropped as
before, logged with the IM and IC ids and the flag but not the detail text.
Needs `ClientError::XimError` with the ids (`vendor/zed-xim/PATCHES.md`).
Tests in `xim_handler.rs`.

## XIM reconnects at the next focus (CayenChat #1358, D115)

Upstream never connects again once XIM is given up. Now `X11Client` calls
`reconnect` (`xim_handler.rs`) at startup and on every `FocusIn` while it has
no XIM client: it connects with `X11rbClient::init` and a new `XimHandler`
(so one initial input context, #1357) unless `XimReconnect` says the wait is not
over. Each failure (an attempt that fails, or a connection given up in
`X11Client::handle_xim_error`) doubles the wait, 1 s up to 60 s, and the log
names it; a created input context resets it. Tests in `xim_handler.rs` check
the waits, a retry after failures, input after success, and that a new
connection creates only one IC across ordinary window focus changes.

A listed server that no longer owns its selection, or whose selection
conversion fails (`SelectionNotify` with property `None`), is a failed attempt
in `zed-xim`, so the next `FocusIn` tries again once the server is back
(`vendor/zed-xim/PATCHES.md`). The connect log is at the start of the
handshake; "XIM input context created" marks the working connection.

## File list on the X11 clipboard (CayenChat #1448)

Upstream's X11 `Clipboard::get_any` reads only images and text, so a file
copied in a file manager reached the app as its path text at best. It now asks
for `text/uri-list` after the image formats and before the text; the local
`file:` URIs become a `ClipboardEntry::ExternalPaths`, with the owner's text (a
file manager offers the paths as lines) as a `String` entry next to it, so
`ClipboardItem::text()` gives what it gave before. A list with no local file
(other schemes, other hosts, malformed lines) gives the text alone. The list is
parsed by `file_paths_from_uri_list` (`linux/platform.rs`), which Xdnd and
Wayland drops and the Wayland clipboard use too; comment and blank lines are
skipped. Tests cover the parser. Checked under Xvfb with
`xclip -selection clipboard -t text/uri-list`: one image file goes to the
attachment flow, another file pastes its path.

## File list on the Wayland clipboard (CayenChat #1452)

The Wayland asynchronous clipboard read (`DataOffer::read_async`, used by
Paste) reads `text/uri-list` when the offer has it and no image format, after
the text and within the same 5 s deadline and 32 MiB budget. As on X11, the
local files become a `ClipboardEntry::ExternalPaths` followed by the text; a
list with no local file gives the text alone. A list that is offered but cannot
be read (deadline, size limit, a closed pipe) gives no item, like an offered
image that cannot be read, so a failed read never pastes the path in place of
the file. The synchronous `read` and the primary selection keep reading text
and images only. Unit tests cover how the list and the text are combined.

## Floating windows with a parent open centered on it on X11 (CayenChat #1634, #1638)

Upstream creates every X11 window at the default position, so a floating
window with a parent (a dialog) opened wherever the window manager chose.
`X11WindowState::new` (`linux/x11/window.rs`) now reads the parent's live
client origin once with `translate_coordinates` (GPUI's cached origin can lag a
window manager move) and centers the new `WindowKind::Floating` window on the
parent's size. The window is created at that position without the upstream
`+ 2` x offset and the `GetGeometry` 0,0 workaround is skipped. `WM_NORMAL_HINTS`
get `position` as `ProgramSpecified` and `win_gravity` `STATIC`, so the window
manager keeps the position, relative to the client origin. Without a parent, or
if the query fails, the default placement applies unchanged.

## Held keys on X11 (CayenChat #2035)

Upstream reports every X11 `KeyDownEvent` with `is_held: false`, so a held
Escape or Ctrl+W went on acting, also on the window that got the focus after
the first one closed. `X11Client::new` sets the XKB per-client flag
`DETECTABLE_AUTO_REPEAT`, and `KeyRepeats` (`linux/x11/key_repeat.rs`) follows
the held keys in the order of the X events: a press of a key not released is a
repeat. It is told before XIM gets the key, and remembers the last 64 repeats
by keycode and time for those an input method returns later. Windows select
`KeymapStateMask`, so the `KeymapNotify` after `FocusIn` forgets keys released
while another program had the focus.

`HeldRelease` (same file) holds back the latest `KeyRelease` of a batch of
events. Upstream overwrote it when another release followed, so of two keys
let go together one stayed down here; now the earlier one is queued first. With
the XKB flag no release is dropped. Without it, the releases between repeats
are dropped only when they arrive with their press, as upstream does, and a
repeat split from its release is taken as a new press. Unit tests are in
`key_repeat.rs`; with `xdotool keydown` longer than the repeat delay (660 ms
on Xvfb), a held Escape or Ctrl+W acts once.

## Pointer position without the pointer on Wayland (CayenChat #2105)

`WaylandWindow::mouse_position` answered (0, 0) when the pointer was on no
window, and another window's coordinates when it was on that one; a new window
takes this as its first position. It now answers (-1, -1) unless this window
has the pointer. Needs `WaylandClientState::mouse_focused_window` visible to
`wayland/window.rs`. Check on Wayland: open the main window with the pointer
elsewhere and the menu bar shown; no heading is lit.
