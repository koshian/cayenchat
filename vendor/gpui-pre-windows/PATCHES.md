# Patches to gpui-pre-windows 0.3.12

Base: the published `gpui-pre-windows` 0.3.12 (`src`, `build.rs`, license).

## Discarding the IME commit while detaching (#1081)

`update_ime_enabled` completes the composition (`CPS_COMPLETE`) before it
detaches the IME. By then the registered input handler is the field that just
took focus, so the committed string would land there (for example text typed
in a password field replacing the selection of the next field). While the
call runs, `WindowsWindowState::discarding_ime_commit` is set and
`handle_ime_composition` answers `WM_IME_COMPOSITION` without delivering
anything. The old field keeps the text as marked text and drops the mark when
it loses focus. `update_ime_enabled` asks `query_ime_enabled()` (gpui-pre's
`prefers_direct_input` patch) instead of `query_accepts_text_input()`.

Not built or run in CI on Linux; check with MS-IME and Google Japanese Input
on Windows.

## Showing the clause being converted (CayenChat #1430)

`handle_ime_composition_inner` (`events.rs`) passes the clause being converted
(`GCS_COMPATTR` `ATTR_TARGET_CONVERTED` / `ATTR_TARGET_NOTCONVERTED`) as the
selected range of `replace_and_mark_text_in_range`. Upstream passes only a
caret, so ← / → between clauses and resizing one with Shift changed nothing on
screen. Without such a clause the caret is placed as before. The attributes are
read by `retrieve_composition_attributes`, which also returns nothing for an
`IMM_ERROR_*` size (upstream allocated that many bytes). The range comes from
`ime_composition.rs`, which has no `windows` dependency and whose tests run in
CayenChat's workspace (`crates/ui/src/main.rs`).

Check on Windows with MS-IME and ATOK: convert a sentence of several clauses,
move with ← / → and resize with Shift+← / Shift+→; the clause in work is
highlighted. Candidate-window positioning is tracked separately in #1502.

The highlight follows only notifications with `GCS_COMPSTR`. One with
`GCS_COMPATTR` alone is left as upstream handles it: MS-IME and ATOK sent none
while recording #1430.

## Window teardown and activation (#1081)

- `WindowsWindow`'s drop skips `RevokeDragDrop`/`DestroyWindow` when `IsWindow`
  reports the handle is gone. Closing from the title bar or Alt+F4 lets
  `DefWindowProcW` destroy the window first, so upstream logged `0x80040102`
  and `0x80070578` every time.
- `activate` does not send the simulated Alt press when a window of this
  process is already the foreground window (`GetForegroundWindow` +
  `GetWindowThreadProcessId`): `SetForegroundWindow` succeeds then, and the
  Alt would only reach our own window and focus its menu bar (#354).

Check on Windows: no `0x80040102` in the log after closing a window, and no
menu bar focus when the settings window opens at startup.

## File dialog filter (#1081)

`file_open_dialog` sets `PathPromptOptions::filter` (gpui-pre's patch) with
`SetFileTypes` as one `*.ext;*.ext` entry named by the filter. Not compiled on
Linux; check on Windows that the open dialog lists only the offered images.

## Clipboard text size (#1081, CayenChat #684)

`get_clipboard_string` (`clipboard.rs`) decodes through
`decode_clipboard_utf16` (`clipboard_data.rs`), which refuses an empty or
odd-sized allocation, one over 16 MiB, and one without a UTF-16 NUL inside the
`GlobalSize`-bounded bytes. Upstream scans for a NUL but falls back to the
whole buffer and has no size cap. The decoder has no `windows` dependency and
its tests run in CayenChat's workspace (`crates/ui/src/main.rs`).

## Jump list descriptions without ICU (#1081)

`destination_list.rs` measures the `IShellLinkW::GetDescription` buffer up to
its first NUL itself. Upstream 0.3.12 still calls ICU's `u_strlen`, which makes
the executable import `icuuc.dll` for nothing.

## DIB clipboard images (#1081)

`convert_dib_to_bmp` (CF_DIB to BMP) checks the header size, palette count and
pixel offset against the data length with checked arithmetic and returns `None`
for a malformed header, instead of overflowing on clipboard data from another
application.

Channel masks are added after the header only for the 40-byte
BITMAPINFOHEADER (`BI_BITFIELDS` 12 bytes, `BI_ALPHABITFIELDS` 16); the V4 and
V5 headers contain them, so a well-formed V4/V5 DIB is accepted.

## Candidate window follows the converted clause (CayenChat #1502)

Upstream places the IME windows only on `WM_IME_STARTCOMPOSITION`. After a
`WM_IME_COMPOSITION` with `GCS_COMPSTR` or `GCS_COMPATTR`, `events.rs`
(`place_ime_at_clause`) now places both again at the first
`ATTR_TARGET_CONVERTED` / `ATTR_TARGET_NOTCONVERTED` unit of the composition,
or at the composition's start when there is none. It reads the attribute
itself: the input handler's selection is the caret, which is at the end of the
composition during conversion. Without marked text (a plain result), or when
the attribute cannot be read, nothing moves.

The bounds come from the input's last painted layout, so the message only
places them right while the text stays. `draw_window` therefore places them
once more after the next presented frame (`window.rs` marks it in
`PlatformWindow::draw`): a conversion that rewraps the clause moves the
candidate window without another IME message. A throttled or deferred frame
request presents nothing and leaves it for a later one.

Check on Windows 11 with MS-IME and ATOK: convert multiple clauses, move the
target left and right while candidates are visible, and repeat in the
multi-line paste dialog, also stopping right after a conversion moves the
target to the next row.
