# Patches to gpui-pre-macos 0.3.12

Base: the published `gpui-pre-macos` 0.3.12 (`src`, license).

## Roman input sources for direct-input fields (#1081)

`set_input_handler` limits the window's own view's `NSTextInputContext`
(`allowedInputSourceLocales`) to `NSAllRomanInputSourcesLocaleIdentifier`
while the registered handler `prefers_direct_input()` (gpui-pre's patch), as
AppKit does for a password field; `nil` lifts it and AppKit returns to the
user's input source. It acts on the window's own view, never on
`currentInputContext`, only when the state changes, and a missing input
context is not recorded as done, so the next registration asks again.

Not compiled on Linux; check on macOS with the Japanese input sources.

## Quit request and Window menu (#1081)

- The application delegate implements `applicationShouldTerminate:` and asks
  the `on_quit_request` callback (gpui-pre's patch) for a Dock "Quit".
  `Platform::quit` sets `APP_INITIATED_QUIT` first, and a quit Apple event
  with a reason other than the plain "quit" (shutdown, restart, log out) is
  recognised through `NSAppleEventManager`; neither is asked.
- `create_menu_bar` hands a top-level menu whose `menu_type` is
  `SystemMenuType::Window` to `setWindowsMenu:` (upstream compares the name
  with `"Window"`), and a nested `os_submenu` of that type is registered the
  same way.

Not compiled on Linux; check on macOS: Dock "Quit" asks, cancelling keeps the
app, the Japanese-titled Window menu lists the windows.

## Close the key window through AppKit (CayenChat #1412)

`Platform::perform_close_on_key_window` asks the key GPUI `NSWindow` to
`performClose:` when its `WindowKind` is `Normal` or `Floating`. This targets
the key window rather than GPUI's `active_window()` (which uses `mainWindow`)
and sends the request through AppKit's `windowShouldClose:` callback, preserving
the application's save and confirmation checks. It dispatches the request to
the main queue so the GPUI action update releases its `AppCell` borrow first,
then rechecks the key window. Both regular windows and panels are recognized;
dialogs and popups are ignored.

Not compiled on Linux; check on macOS that Cmd+W from settings, translation,
About and the main window matches the red close button, including save failures
and canceling unsaved drafts or quit confirmation.

## File dialog filter and file promises (#1081)

- `prompt_for_paths` sets `allowedFileTypes` from `PathPromptOptions::filter`
  (gpui-pre's patch). The property is deprecated but still honored, and needs
  no UniformTypeIdentifiers symbols.
- The native window also registers for the types `NSFilePromiseReceiver` reads
  (`readableDraggedTypes`) next to `NSFilenamesPboardType`. A drag that carries
  promises instead of paths enters with an empty `ExternalPaths`; on drop the
  promised files are written to a new `0700` directory under
  `$TMPDIR/gpui-file-promises/` (readers run on the main queue), and once all
  have arrived the drop is replayed as Exited, Entered (with the paths),
  Submit, Exited. `ExternalPaths::keep_alive` (gpui-pre's patch) holds the
  directory until the last handle is dropped. Upstream refused these drags.

Not compiled on Linux; check on macOS: the file chooser offers only the
images, and dropping a photo from Photos or the screenshot thumbnail on a
channel or an attachment field attaches it.

## Blur radius (#1081)

Answers gpui-pre's `supports_background_blur_radius` /
`set_background_blur_radius` patch. `set_background_appearance` blurs with the
private `CGSSetWindowBackgroundBlurRadius` (as Terminal.app does) on every
macOS and removes any `BlurredView`; `Blurred` uses the radius kept in
`blur_radius` (initially 20), anything else passes 0, and
`set_background_blur_radius` re-applies at once while blurred. The
`NSVisualEffectView` blur was too strong and cannot be tuned (#1018).
`CGS_BLUR_ON_ALL_MACOS = false` returns to `BlurredView` (upstream's
`UnderWindowBackground` material, kept). The Metal layer's opaque flag already
follows the appearance upstream (`update_transparency`).

Not compiled on Linux; check on macOS: the blur strength slider changes the
blur, and an opaque or transparent window shows none.

## Window frame from saved bounds (#1081, CayenChat #795)

In `src/window.rs`, `MacWindow::open` takes `WindowParams::bounds` as the window
frame (title bar included), the same rectangle `MacWindowState::bounds` reports,
and derives the content size with `contentRectForFrameRect:styleMask:`. Upstream
0.3.12 still takes it as the content rect, so a window reopened with its saved
bounds was taller by the title bar each time and its bottom went below the
display.

Not compiled on Linux; check on macOS: close and reopen the window several
times and the size stays the same.

## Image next to text on the pasteboard (CayenChat #1163)

`Pasteboard::read` adds the first supported image (`read_any_image`) to the
entries it returns for a file list or a string, instead of stopping at the
text, so an input that takes images can prefer it. `ClipboardItem::text()`
still gives the text. `test_read_image_next_to_string` exercises the native
pasteboard read with both formats. Not compiled on Linux; check on macOS that
copying an image together with text pastes the image into the send box and the
text elsewhere.

## Control keys reach the input method (CayenChat #1274)

macOS sends a control key as a key equivalent first and as `keyDown:` after
that. The key equivalent pass runs the keybindings and, with a modifier other
than Function, never asks the input method; the `keyDown:` that follows was
dropped as a duplicate, so an IME such as AquaSKK never saw ctrl-j without
marked text. The key equivalent pass now records (`control_key_pending_ime`)
that it left a Control key (no Cmd, no Function) unused without giving it to
the IME (composing keys were given to the IME there). Only the `keyDown:` that
follows offers such a key to `inputContext handleEvent:`, once; the composing
state is not asked again. GPUI has already run the key, so `control_key_replay`
makes `doCommandBySelector:` only report "not used" instead of delivering it
again, and `insertText:` / `setMarkedText:` drop empty text (it would erase the
selection), text with control characters and text cut short at a NUL while it
is set. Other IME text goes through unchanged.

Not compiled on Linux; check on macOS: AquaSKK ctrl-j in the alphanumeric mode
with no marked text, the Japanese IME, ctrl-a / ctrl-e, and Cmd shortcuts.

## Held keys through `doCommandBySelector:` (CayenChat #2035)

A key offered to the input method that comes back through
`doCommandBySelector:` (Escape, arrows) was delivered with `is_held: false`, so
a held Escape would close one window after another. `keystroke_for_do_command`
now carries the `is_held` of the native event. Type checked for
`aarch64-apple-darwin`, not run on Linux; check on macOS that holding Escape in
a Cayenslate text field closes one window only.
