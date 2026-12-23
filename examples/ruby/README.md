# Ruby terminal client

This source example uses the `ffi` gem to run CayenChat's IRC host in the
Ruby process. It opens no WebUI listener and needs no running desktop,
daemon, GPUI or display server. It uses a UTF-8 terminal with ANSI cursor
controls. The interactive tests run on Linux with Ruby 3.3 and ffi 1.17.

## Run from the repository root

Use the project's Rust toolchain, Ruby with development headers and Bundler.
If the platform needs to compile the ffi gem, install its build dependencies.

```sh
cargo build --locked -p cayenchat-headless --no-default-features --example cayenchat_ffi
export BUNDLE_GEMFILE="$PWD/examples/ruby/Gemfile"
bundle install
bundle exec ruby examples/ruby/terminal.rb
```

The default library is in `target/debug/examples`. Set `CAYENCHAT_LIB` to
the full library path for a different Cargo target directory or profile.
For example, a release build on Linux uses
`target/release/examples/libcayenchat_ffi.so`.

**Starting the client connects to the servers marked for startup.** It
loads existing CayenChat settings, reads saved credentials and writes logs
when enabled. Close other clients using the same nickname first. Errors
and connection notices go to standard error. A screen refresh can erase
them. To keep them for troubleshooting, redirect standard error to a
private file. It can contain network and channel names.

```sh
mkdir -p target/tmp
(umask 077 && bundle exec ruby examples/ruby/terminal.rb 2>target/tmp/cayenchat-terminal.log)
```

To test with a different trusted settings file, pass its path as the
only argument. That mode uses
an empty in-memory credential store. See the
[settings example](../../HEADLESS.md) for the file format.

| Key | Action |
| --- | --- |
| Tab | Cycle through conversations. The selected one is in brackets. |
| Ctrl+G | Visit the next unread conversation. `*` marks unread, `!` marks attention. |
| Enter | Send a line, including IRC commands such as `/join #room`, `/me`, `/msg` and `/notice`. |
| Up / Down or Ctrl+P / Ctrl+N | Browse history and return to the draft. |
| Backspace / Ctrl+U | Delete the last character or clear the draft. |
| Ctrl+D / Ctrl+C | Send QUIT, flush logs and restore the terminal. |

The terminal selects `#room` when the server confirms `/join #room`, or
immediately if already joined. Pressing any key while waiting keeps your
selection, so a draft or paste is not sent to `#room`; use Tab to move
there. The terminal can reuse
only channel keys loaded at startup for auto-join channels. It cannot
look up additional keys or save a new key from the terminal.

The editor keeps one draft. Send it or clear it before switching. Use a
terminal with bracketed paste enabled. It folds pasted lines into one draft
and Enter sends it literally to the original conversation. Above 8,192 bytes
sending is blocked until Ctrl+U clears the draft. A paste that
looks like credentials is refused. Without bracketed paste the terminal
cannot distinguish pasted input from typing, including Enter. Avoid entering
secrets in the terminal. Configure credentials in the desktop client.

This is a prototype. It shows the latest lines that fit, the first 32 member
names and up to 16 conversation labels starting at the selection. Tab can
reach further conversations. It has no settings editor, password prompts,
scrollback UI or support for changing `/charset`. It reads the stored
connection settings once at startup. It does not start a new process per
message or send the application state to Ruby.

## Test without connecting to a real IRC service

```sh
mkdir -p target/tmp
export TMPDIR="$PWD/target/tmp"
bundle exec ruby examples/ruby/test.rb
bundle exec ruby examples/ruby/terminal_test.rb
cargo test --locked -p cayenchat-headless -p cayenchat-runtime
cargo tree --locked -p cayenchat-headless --no-default-features -e normal,build
```

Run these after building the library and setting `BUNDLE_GEMFILE` as above.
Disabling the default `daemon` feature excludes the WebUI server. The
dependency tree should contain neither GPUI nor `cayenchat-webui-server`.
Both Ruby tests use
temporary profiles and loopback TCP. The first checks repeated open and
close, errors, IRCv3 echo confirmation across a selection change, members,
mentions, unread state, unsafe control characters, JOIN refusal, drafts,
key exclusion, logs, reconnect and QUIT. The second drives the actual
client through a Unix pseudo-terminal, delivers a message during Japanese
input, and verifies the submitted bytes and a literal paste.

## Binding contract

The [example library](../../crates/headless/examples/cayenchat_ffi.rs)
wraps [the embedded client](../../crates/headless/src/host/client.rs).
The [Ruby declarations](cayenchat.rb) specify the C types. This example
ABI can change with the source. Build both from the same revision.

- `cc_open(path)` takes a NUL-terminated UTF-8 path or NULL for the user's
  settings. It returns a new opaque handle or NULL on failure. On the
  creating thread call `cc_close` exactly once, even after errors. Calls are
  synchronous. Do not share a handle across threads or call it concurrently.
- Input strings must remain valid for the call. A returned string is a
  borrowed, NUL-terminated UTF-8 buffer valid until the next call on that
  handle or close. Copy before then. Ruby ffi's `:string` does this. Never
  free that pointer. Missing names, members and lines return NULL.
- `cc_poll` pumps the host for at most the supplied wait in milliseconds
  (capped at 1,000) before processing a bounded batch. It returns 1 for an
  update, 2 for an update with an asynchronous error in `cc_result`,
  and 0 for a timeout. Continue polling during editing. The binding reads
  the in-process host's chat state directly after each batch.
- `cc_conversation(index)` and `cc_selected` return an ID or 0. IDs last
  for this instance. `cc_name` and `cc_network` take an ID. `cc_flags` bits
  1, 2 and 4 are unread, highlighted and active. Selection and unread marks
  come from the client's own view. Use `cc_select` or `cc_next_unread`.
  A confirmed JOIN can also move the selection during `cc_poll`. On input,
  call `cc_hold_selection` before the next poll to prevent that, and
  handle pending input before polling.
- `cc_member(index)`, `cc_line_count` and `cc_line(index, sender)` read the
  selection, with zero-based indexes. Read the sender with true and the
  body with false. Lines are the latest 100 in chronological order, even
  during live updates. Read each frame before the next poll or selection change.
- `cc_submit(handle, line, paste_to)` takes a single line up to 8,192 bytes.
  Use 0 for typed input, the captured conversation ID for a confirmed paste.
  Success means accepted locally. Keep polling for the message.
  `cc_result` holds any local reply. `cc_sensitive` checks for sensitive input.
  `cc_recall(handle, older, draft)` returns 1 with a replacement in
  `cc_result`, or 0 to leave the draft unchanged.
- Negative status means failure. Copy `cc_result` immediately for the
  diagnostic. The caller must supply valid pointers and valid UTF-8.
