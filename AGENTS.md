Reply to the user in Japanese.

Read relevant files under `spec/` before working, and update them when necessary.

For chat UI or stream changes, read [the shared screen goal for 1.3.0](spec/shared-chat-screen.md) before implementation and use its checklist during review.

Do not overwrite or commit unrelated user changes. Keep PR diffs minimal and avoid unnecessary changes outside the task scope.

Create a new worktree under `./.worktrees/` for each task. Do not reuse existing worktrees or branches without permission.

Use relative paths for files under the current working directory. Do not unnecessarily convert them to absolute paths or resolve symlinks.

Prefer native edit/patch tools for file changes. Do not use Python, Perl, Ruby, sed, awk, or temporary scripts merely to rewrite files.

Run the project's standard formatter before committing.

Commit completed work in small, concern-specific commits with concise English imperative messages.

Use relative paths for files under the current working directory.
Do not unnecessarily access files outside the working directory.
Do not write to /tmp directly. Put temporary files, test homes, build caches and
E2E outputs under `target/tmp/` in your current worktree.

Builds, test suites and GUI checks often take longer than a shell tool's default command timeout (two minutes). Set the timeout explicitly to cover the expected duration, or use no timeout, instead of letting the command be cut off and retrying it.

The core crates (`model`, `irc-core`, `storage`, `media`, `upload`, `app`) are MPL-2.0 and `ui` is GPL-3.0-only (D042). Never copy code from other projects into a core crate, and never make a core crate depend on `ui` or on GPL-only code. Give every new crate an explicit `license` in its `Cargo.toml`. Start every new `.rs` file under `crates/` with its `// SPDX-License-Identifier:` line (`MPL-2.0` in core crates, `GPL-3.0-only` in `ui`) as line 1; `scripts/check-spdx.sh` checks it.

## Reviewing pull requests

When reviewing, cover these project-specific concerns in addition to general correctness:

- Untrusted input: everything from IRC servers and other users (nicks, channel names, message text, CTCP, IRCv3 tags and metadata, avatars), fetched URLs and images, and settings files read from disk. Look for panics on malformed input, unbounded growth, spoofed display (IRC formatting codes, bidirectional control characters) and server values reinterpreted as templates or commands. Values are made safe at the sink, through its one gate (`spec/architecture.md`, "Untrusted values and their sinks"); a check made only earlier is not enough. Known open findings are in `spec/security-review-2026-09-26.md`.
- Secrets: server and SASL passwords and upload API keys stay in `storage::credentials` and never reach the preferences file, logs, the wire transcript, the clipboard or error messages unmasked.
- Performance: per-message and per-event paths, log rendering and scrolling, and anything done on every frame. Stay event driven, keep logs, queues and caches bounded, and never block the UI thread. Follow `spec/performance.md`, including its baseline comparison for changes to these paths.
- Design: IRC and network logic must not depend on GPUI, and each crate keeps the responsibilities in `spec/architecture.md`. Respect earlier choices in `spec/decisions.md`, reuse existing helpers instead of duplicating them, and question new abstractions the change does not need (KISS and DRY, `spec/development.md`, "Design principles").
- Licensing: code added to a core crate must be the contributor's own or compatible with MPL-2.0, and a core crate must not gain a dependency on `ui` or on GPL-only code (D042).
- Server behavior: do not ask for handling of server behavior that breaks the IRC protocol and no real server shows (e.g. closing only the sending side before reading QUIT); that is the server's bug. A comment stating the assumption is enough. This never relaxes the untrusted-input concerns above.
