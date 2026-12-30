# Vendored crates

Each directory is a copy of a published crate with local fixes, used through
`[patch.crates-io]` in the workspace `Cargo.toml`. They are temporary: when
upstream publishes a release with the fix, switch back to it and delete the
copy. Check the conditions below when updating dependencies.

A copy may be switched back only when **every** item in its `PATCHES.md` is
either present in the upstream release with an equivalent implementation, or
confirmed to be no longer needed. Patches that change no API (limits on sizes and time, error
paths, lenient decoding) do not fail to compile when the registry version is
used, so check each one against the upstream source or a test, not only the
build. The "Switch back when" cells name the items that gate a release; they do
not replace that check, and the patch list lives only in `PATCHES.md`.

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
