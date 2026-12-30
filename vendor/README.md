# Vendored crates

## GPUI downstream fixes and extensions

CayenChat and Cayenslate use patched copies of [Zed's GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui)
(packaged as `gpui-pre`), [GPUI Kit](https://github.com/longbridge/gpui-kit)
and the X11 input method library `zed-xim`. Follow a symptom or feature below
to the corresponding patch notes, source locations and available tests.

These entries describe the **base versions shown here**. A fix may already
be present in a newer upstream revision. Extensions cover behavior and APIs
the applications need. Issue numbers in the notes refer to CayenChat unless
otherwise indicated.

[GPUI core](#gpui-core) · [GPUI Kit](#gpui-kit) · [Linux](#linux) ·
[macOS](#macos) · [Windows](#windows) · [XIM](#xim) ·
[When to remove a vendored crate](#when-to-remove-a-vendored-crate)

### GPUI core

| Kind | Symptom or feature in `gpui-pre` 0.3.12 |
| --- | --- |
| Fix | [Shift+Tab gets stuck on a number input when two elements share a focus handle](gpui-pre/PATCHES.md#one-tab-stop-per-focus-handle-622) |
| Extension | [Get the focused element's bounds to scroll it into view](gpui-pre/PATCHES.md#bounds-of-the-focused-element-622) |
| Extension | [Check whether Escape would end an IME composition in the focused input](gpui-pre/PATCHES.md#composition-of-the-focused-input-622) |
| Extension | [Deliver delayed text input to its original editor after focus moves](gpui-pre/PATCHES.md#deferred-text-input-1605) |
| Extension | [Let fields request direct input without an IME](gpui-pre/PATCHES.md#direct-input-fields-1081) |
| Fix | [FreeBSD builds fail when the queue and Wayland layer shell modules are missing](gpui-pre/PATCHES.md#freebsd-build-1081) |
| Fix | [Clicks on a Linux fallback dialog reach controls behind it](gpui-pre/PATCHES.md#fallback-prompt-1081) |
| Extension | [Navigate fallback prompt buttons with Tab and activate them with Enter or Space](gpui-pre/PATCHES.md#keyboard-operated-fallback-prompts-1404) |
| Fix | [Late platform callbacks log “window not found” after a window closes](gpui-pre/PATCHES.md#quiet-callbacks-for-removed-windows-1081) |
| Fix | [Typing clears the hover background but leaves the hover text color](gpui-pre/PATCHES.md#stored-hover-state-during-keyboard-input-1263) |
| Fix | [Hover colors stay on a row that moved away from a stationary pointer](gpui-pre/PATCHES.md#stored-hover-state-follows-the-painted-hit-test-1261-1265) |
| Extension | [Keep link tooltips open while moving the pointer onto them](gpui-pre/PATCHES.md#hoverable-link-tooltips-1081-cayenchat-232) |
| Extension | [Keep phrases together when wrapping styled text](gpui-pre/PATCHES.md#phrase-aware-wrapping-1081-cayenchat-537-550) |
| Extension | [Measure list content height even when the list fits in the viewport](gpui-pre/PATCHES.md#list-content-height-1081) |
| Extension | [Handle external quit requests and identify the system Window menu](gpui-pre/PATCHES.md#quit-request-and-window-menu-1081) |
| Extension | [Filter file dialogs and accept promised files on drop](gpui-pre/PATCHES.md#file-dialogs-and-file-promises-1081) |
| Extension | [Query window transparency and background blur support](gpui-pre/PATCHES.md#window-transparency-and-background-blur-1081) |

### GPUI Kit

| Kind | Symptom or feature in `gpui-component` 0.9.1 |
| --- | --- |
| Fix | [Long setting titles push dropdowns outside narrow windows](gpui-component/PATCHES.md#setting-row-title-can-shrink-beside-its-field-1702) |
| Extension | [Report the settings page bounds for Tab scrolling beside a resizable sidebar](gpui-component/PATCHES.md#where-the-settings-page-is-painted-2101) |
| Extension | [Scroll smoothly between settings groups selected in the sidebar](gpui-component/PATCHES.md#eased-scroll-between-groups-of-a-settings-page-1154) |

### Linux

| Kind | Symptom or feature in `gpui-pre-linux` 0.3.12 |
| --- | --- |
| Fix | [X11 treats a held Escape or Ctrl+W as new presses and closes successive windows](gpui-pre-linux/PATCHES.md#held-keys-on-x11-cayenchat-2035) |
| Fix | [X11 assumes an input style the XIM server may not support](gpui-pre-linux/PATCHES.md#x11-input-context-1081-cayenchat-227) |
| Fix | [Repeated focus changes leak XIM input contexts and delayed input can reach the wrong editor](gpui-pre-linux/PATCHES.md#xim-input-contexts-and-delayed-events-cayenchat-1357-1605-d114) |
| Fix | [A recoverable XIM error disables input and leaves stale composition text](gpui-pre-linux/PATCHES.md#xim-errors-by-severity-cayenchat-1356-d113) |
| Fix | [A stalled handshake or refused CREATE_IC leaves XIM waiting indefinitely](gpui-pre-linux/PATCHES.md#stalled-or-refused-xim-connections-are-given-up-cayenchat-1369-d114) |
| Fix | [XIM fails to reconnect when the input method restarts](gpui-pre-linux/PATCHES.md#xim-reconnects-at-the-next-focus-cayenchat-1358-d115) |
| Fix | [A slow Wayland clipboard owner freezes the UI during paste](gpui-pre-linux/PATCHES.md#clipboard-reads-1081-cayenchat-684) |
| Fix | [Wayland clipboard text hides an image in the same offer](gpui-pre-linux/PATCHES.md#image-next-to-text-on-wayland-cayenchat-1163) |
| Extension | [Read file lists from the X11 clipboard](gpui-pre-linux/PATCHES.md#file-list-on-the-x11-clipboard-cayenchat-1448) |
| Extension | [Read text/uri-list from the Wayland clipboard](gpui-pre-linux/PATCHES.md#file-list-on-the-wayland-clipboard-cayenchat-1452) |
| Extension | [Respect direct input on Wayland when a field gains focus](gpui-pre-linux/PATCHES.md#direct-input-fields-1081) |
| Extension | [Center X11 floating windows over their parent](gpui-pre-linux/PATCHES.md#floating-windows-with-a-parent-open-centered-on-it-on-x11-cayenchat-1634-1638) |
| Extension | [Filter file extensions in the XDG file chooser portal](gpui-pre-linux/PATCHES.md#file-dialog-filter-1081) |
| Extension | [Detect compositing and background blur support](gpui-pre-linux/PATCHES.md#transparency-and-blur-queries-1081) |

### macOS

| Kind | Symptom or feature in `gpui-pre-macos` 0.3.12 |
| --- | --- |
| Fix | [AquaSKK misses Ctrl+J when no marked text is present](gpui-pre-macos/PATCHES.md#control-keys-reach-the-input-method-cayenchat-1274) |
| Fix | [A held Escape closes successive windows after `doCommandBySelector:`](gpui-pre-macos/PATCHES.md#held-keys-through-docommandbyselector-cayenchat-2035) |
| Fix | [Restoring saved window bounds adds the title bar height on every launch](gpui-pre-macos/PATCHES.md#window-frame-from-saved-bounds-1081-cayenchat-795) |
| Fix | [Cmd+W should close the key window through AppKit and respect unsaved changes](gpui-pre-macos/PATCHES.md#close-the-key-window-through-appkit-cayenchat-1412) |
| Fix | [Pasteboard text or file lists hide an image copied with them](gpui-pre-macos/PATCHES.md#image-next-to-text-on-the-pasteboard-cayenchat-1163) |
| Extension | [Restrict direct input fields to Roman input sources](gpui-pre-macos/PATCHES.md#roman-input-sources-for-direct-input-fields-1081) |
| Extension | [Handle Dock quit requests and register the Window menu with AppKit](gpui-pre-macos/PATCHES.md#quit-request-and-window-menu-1081) |
| Extension | [Filter file dialogs and accept drag and drop via NSFilePromiseReceiver](gpui-pre-macos/PATCHES.md#file-dialog-filter-and-file-promises-1081) |
| Extension | [Set the window background blur radius](gpui-pre-macos/PATCHES.md#blur-radius-1081) |

### Windows

| Kind | Symptom or feature in `gpui-pre-windows` 0.3.12 |
| --- | --- |
| Fix | [Detaching the IME commits text into the newly focused field](gpui-pre-windows/PATCHES.md#discarding-the-ime-commit-while-detaching-1081) |
| Fix | [MS-IME and ATOK conversion clause selection is invisible](gpui-pre-windows/PATCHES.md#showing-the-clause-being-converted-cayenchat-1430) |
| Fix | [The IME candidate window stays behind when the active clause changes](gpui-pre-windows/PATCHES.md#candidate-window-follows-the-converted-clause-cayenchat-1502) |
| Fix | [Alt+F4 triggers teardown errors and window activation can send a stray Alt](gpui-pre-windows/PATCHES.md#window-teardown-and-activation-1081) |
| Fix | [Bound UTF-16 clipboard reads by the allocation size](gpui-pre-windows/PATCHES.md#clipboard-text-size-1081-cayenchat-684) |
| Fix | [Handle malformed CF_DIB clipboard images and V4/V5 channel masks](gpui-pre-windows/PATCHES.md#dib-clipboard-images-1081) |
| Fix | [Jump list descriptions introduce an unnecessary icuuc.dll dependency](gpui-pre-windows/PATCHES.md#jump-list-descriptions-without-icu-1081) |
| Extension | [Filter file types in the Windows open dialog](gpui-pre-windows/PATCHES.md#file-dialog-filter-1081) |

### XIM

| Kind | Symptom or feature in `zed-xim` 0.4.0-zed |
| --- | --- |
| Fix | [IBus and Mozc COMPOUND_TEXT decoding can panic on unsupported characters](zed-xim/PATCHES.md#compound_text-decoding) |
| Extension | [Select an input style supported by the XIM server](zed-xim/PATCHES.md#input-style-selection) |
| Fix | [Limit distinct `_XIM_DATA_N` property atoms for IBus compatibility](zed-xim/PATCHES.md#bounded-data-property-atoms) |
| Fix | [XIM request logs include text being composed](zed-xim/PATCHES.md#request-logs-give-only-the-name-1361) |
| Fix | [Messages longer than 20 bytes can trigger a multi-CM panic](zed-xim/PATCHES.md#long-messages-are-sent-through-a-property-1355) |
| Fix | [Reading one `_XIM_PROTOCOL` message discards later messages in the same property](zed-xim/PATCHES.md#one-message-per-_xim_protocol-client-message-1354) |
| Fix | [A missing XIM server leaves a client window behind or stalls initialization](zed-xim/PATCHES.md#failed-attempts-leave-no-window-and-do-not-stick-1358) |
| Fix | [XIM_ERROR loses the input method and input context IDs](zed-xim/PATCHES.md#xim_error-keeps-its-ids-cayenchat-1369) |

## When to remove a vendored crate

Each directory is a copy of a published crate with local fixes, used through
`[patch.crates-io]` in the workspace `Cargo.toml`. They are temporary: when
upstream publishes a release with the fix, switch back to it and delete the
copy. Check the conditions below when updating dependencies.

A copy may be switched back only when **every** item in its `PATCHES.md` is
either present in the upstream release with an equivalent implementation, or
confirmed to be no longer needed. Patches that change no API (limits on sizes and time, error
paths, lenient decoding) do not fail to compile when the registry version is
used, so check each one against the upstream source or a test, not only the
build. The "Switch back when" cells summarize the main requirements.
Each crate's `PATCHES.md` is the authoritative list. When adding, renaming
or removing a GPUI, GPUI Kit or XIM patch section, update its link in the
[index](#gpui-downstream-fixes-and-extensions).

| Crate | Base | Why | Switch back when |
| --- | --- | --- | --- |
| `gpui-pre` | 0.3.12 | The `queue` and Wayland `layer_shell` modules are also compiled on `freebsd` (#1081); `InputHandler::prefers_direct_input` (direct-input fields detach the IME), `App::on_quit_request`, `Menu::menu_type` phrase-aware wrapping (`StyledText::with_wrap_joins`) and hoverable link tooltips (`InteractiveText::hoverable_tooltip`). The stored hover state follows the painted hit test, so a settings sidebar item that was deselected or scrolled away from a resting pointer does not keep a stale hover text color (#1261, #1265). A pointer that left the window hovers nothing, also after an activation change (#2105). See `gpui-pre/PATCHES.md`. The other patches are re-applied later (`spec/gpui-kit-migration-2026-11-18.md`) | Every item in `gpui-pre/PATCHES.md` is in the `gpui-pre` release or no longer needed. The release must at least build on FreeBSD and have `prefers_direct_input`, `on_quit_request` and `Menu::menu_type` |
| `gpui-pre-windows`, `gpui-pre-macos`, `gpui-pre-linux` | 0.3.12 | Direct-input fields (#1081): Windows drops the commit that ends the composition when the IME is detached, macOS limits the input sources to Roman, Wayland asks `query_ime_enabled`; macOS `applicationShouldTerminate:` and the Window menu type; Windows `IsWindow` before teardown and no simulated Alt when our own window is in front; clipboard limits (32 MiB pipe reads and a cancellable background Wayland read with a 5 second deadline, 16 MiB Windows text); X11 reports the repeats of a held key as `is_held`, and macOS keeps it for keys the input method returns (#2035); Wayland answers a point outside the window while it does not have the pointer (#2105). See each `PATCHES.md` | Switch each crate back only with the matching `gpui-pre` release, and only when every item in its own `PATCHES.md` is in that release or no longer needed, including the clipboard size and time limits (Linux, Windows) |
| `gpui-component` | 0.9.1 | The settings sidebar jumps between the groups of one page; the patch eases that scroll (#1154). Tab on a settings screen needs where the page is painted (`Settings::on_page_prepaint`, #2101). See `gpui-component/PATCHES.md` | A `gpui-component` release eases the scroll between groups of the shown page itself, honouring `App::reduce_motion`, and gives the page's bounds or follows the focus itself |
| `rav1d` | 1.1.0 | A damaged AV1 stream can reach an `unwrap` in an error path of `dav1d_send_data` (`extern "C"`, cannot unwind), which aborts the process; AVIF previews decode untrusted files with it (D018). Without the unused assembly; see `rav1d/PATCHES.md` | Every item in `rav1d/PATCHES.md` is in the `rav1d` release or no longer needed. For the abort, the release no longer aborts on the data of `crates/media/tests/avif_mutations.rs` (run it with a large `AVIF_MUTATIONS`) |
| `zbus` | 5.19.0 | A D-Bus message with an unknown header field or flag stopped the connection from reading (RUSTSEC-2026-0724); see [`zbus/PATCHES.md`](zbus/PATCHES.md) | Every crate that requires zbus 5 (`cargo tree --target all -i zbus`) accepts zbus 6.9.0 or later, or a zbus 5 release has both fixes. `crates/storage/tests/zbus_header.rs` goes with the copy unless rewritten for zbus 6 |
| `zed-xim` | 0.4.0-zed | Lenient COMPOUND_TEXT decoding instead of panics (IBus/Mozc), XIM input style selection, bounded data property atoms, long messages sent through a property (#1355), one message per client message from a data property (#1354), client request logs give only the request name, so that typed text stays out of them (#1361), failing at once on a server without a selection owner, making the client window only after the server is confirmed and destroying it on `Drop`, and `NoXimServer` for a `SelectionNotify` without a property (#1358), and `XIM_ERROR` kept with its IM and IC ids and their flag in `ClientError::XimError` (#1369). See [`zed-xim/PATCHES.md`](zed-xim/PATCHES.md) | Every item in `zed-xim/PATCHES.md` is in the `zed-xim` release or no longer needed: it decodes COMPOUND_TEXT without panicking, gives one replacement character for each unsupported character so that XIM character offsets still match the decoded text, bounds the atoms, sends long messages without panicking, leaves the following messages in the property and logs no request contents, fails at once on a server without a selection owner, makes and destroys its window correctly, and returns `NoXimServer` for a `SelectionNotify` without a property, `XIM_ERROR` keeps its ids, and the style selection moves back into GPUI |
| `irc-proto` | 1.1.0 | Line and tag section limits, dropping lines with CR, LF or NUL (#554), `encoding_rs` instead of the unmaintained `encoding` crate (RUSTSEC-2021-0153), per-target encodings (`charsets`, #396), Japanese text handling (D085, D108), and `MODE` arguments that survive parsing and writing back (#1462, #1819, #1820). See [`irc-proto/PATCHES.md`](irc-proto/PATCHES.md) | Every item in `irc-proto/PATCHES.md` is in the `irc-proto` release or no longer needed: it limits received lines and tag sections, never writes a line holding CR, LF or NUL (with `line::is_single_line` public), uses a maintained charset crate, has per-target `charsets` and the Japanese text handling, keeps surplus, unsigned and user `MODE` arguments, writes the `:` a last `MODE` argument needs, and does not join `MODE` words at a parameter limit |

`rav1d` sets `[lints.rust] warnings = "allow"` in its
`Cargo.toml`: its upstream code has unused items and old idioms that Cargo
would hide in a crates.io dependency, and fixing them here would only widen
the difference from upstream. Keep local fixes warning-free all the same.

Run the copies' own tests with `scripts/test-zed-xim.sh` (needs `xvfb-run`; a
scratch copy, since `cargo test -p zed-xim` cannot enable the transports)
and `cargo test -p irc-proto` (CI does both on Linux). The zed-xim test's
dependencies are pinned by `scripts/zed-xim-test.Cargo.lock` and it runs with
`--locked`; the script also fails when a crate the lock shares with the
workspace's `Cargo.lock` has another version there. After updating the
workspace's dependencies or changing `vendor/zed-xim/Cargo.toml`, run
`UPDATE_LOCK=1 scripts/test-zed-xim.sh` and commit the new lock: it starts
from the workspace's `Cargo.lock`, so only the test-only crates (`x11-dl`)
are resolved.

The `gpui-component` settings tests run with `scripts/test-gpui-component.sh`
(a scratch copy; the crate is not a workspace member). Its dependencies are
pinned by `scripts/gpui-component-test.Cargo.lock` and the test runs with
`--locked`, so a stale lock fails. After changing the crate's manifest or
patches, or to update a dependency on purpose, run
`UPDATE_LOCK=1 UPDATE_ARGS="-p <crate> --precise <version>" scripts/test-gpui-component.sh`
and commit the new lock.
