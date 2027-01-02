# Decisions

Record only decisions that materially constrain future work. Keep entries short.

## D001 — Rust

**Status:** Accepted

Use Rust for the application.

Rationale: suitable for a long-running native network client, good async/networking ecosystem, strong cross-platform support, and a good fit for keeping protocol/state logic explicit.

## D002 — GPUI

**Status:** Provisional

Use GPUI as the primary desktop UI framework.

Target both macOS and Windows from the beginning. If a required feature exposes a serious platform blocker, document the issue before changing frameworks.

## D126 — Shared presentation model for the WebUI

**Status:** Accepted

The same decision is recorded in Japanese
[further down](#d126--webui-とデスクトップの共有表示モデル境界-1596日本語版).

Desktop and WebUI use the same protocol-independent presentation data types and, where practical, the same display logic. Reuse and refine existing `model` / `app` types before introducing parallel WebUI DTOs. The acceptance criterion is actual use by both UIs, reviewable at their call sites; renaming or moving a type alone does not satisfy it.

Keep `AppState` as the application coordinator, not a serialized presentation model. It currently stores desktop selection and unread state alongside shared values; those interaction values belong to each frontend and are not part of the common display model. Connection profiles, credentials, local paths, handles, IRC session state and other host-only data also remain outside shared presentation data. IRC adapters translate protocol events into shared `model` / `app` values. Initial state and live updates use the same presentation types; serialization and HTTP remain transport responsibilities. Do not copy/convert the whole state when WebUI is disabled, and preserve desktop memory/performance. See `spec/architecture.md`, "Shared presentation state and host boundary", for the concrete implementation order and checks, and `spec/webui-wasm-research-2026-12-11.md` for the existing-type inventory, call-site investigation, wasm limits, and staged verification criteria.

## D127 — Share GPUI components in a separate UI crate

Reusable GPUI components used by CayenChat and Cayenslate live in
`cayenchat-ui-common` (`crates/ui-common`), separate from the chat application
crate. The crate is GPL-3.0-only, like `ui`, and must not depend on chat, IRC,
upload, storage, or credential code. It owns generic dialog components, theme
tokens, locale catalogs, the reusable `TextInput` and its editing, selection,
wrapping and IME behavior, list navigation, and pane splitters. Product adapters
provide settings-backed language choices, locale paths, native theme
integration, and product-specific `TextInput` hooks. The host supplies paste
policy callbacks, nickname-completion ranges, explicit per-input upload-menu
availability, menu labels and native settings-field appearance at render time.
CayenChat retains its typed message keys and chat-specific editor behavior,
including nickname completion, attachment handling, multiline-paste
confirmation and URL shortening. The shared editor only cycles host-provided
completion candidates and runs an upload action when the host enables it for
that input. Completion ranges are UTF-8 byte ranges into the current input and
must end at its caret; the shared editor validates them before editing. It
normalizes supplied candidates using the input's line-break rules and cycles
the normalized candidates over the range actually inserted.

Each product supplies its own bundled English and Japanese catalogs to the
shared loader and reverse lookup. Locale directories are tried in order until
both reading and JSON parsing succeed; malformed or unreadable candidates do
not prevent later directories from being used. Missing product keys fall back
only to that product's bundled catalogs.

Since this decision the crate also gained the list of measured rows
(`log_list`), the key recorder, dialog button ordering, focus reveal and the
login registration (`login_item`, D136); of the CayenChat crates it depends
on `model` alone. GPUI parts that know chat or translation are not added to
it: the chat screen shared with the WebUI is `cayenchat-panes`, and the
translation views and settings rows of both products are
`cayenchat-translate-ui` (both GPL-3.0-only). See the crate table in
[architecture.md](architecture.md#workspace).

## D128 — Share the chat stream across frontends (#1239)

**Status:** Accepted

Extend D126 with [one event contract](chat-stream.md) for desktop and WebUI.
Components own current values and publish them on subscription, followed by
changes. Each frontend owns its interactions. The backend adapter assigns
`ConversationId` and resolves protocol names. Source message IDs identify
individual messages. Keep protocol extensions optional and host effects local.
This lets a second frontend attach without replaying session transitions or
maintaining a separate WebUI snapshot model.

## D131 — Separate chat translation, the translation window and the engine

**Status:** Accepted

Follow the [translation service design](translation-service.md). Both clients
edit one set of engine settings owned by the on-demand daemon. Each product
authorizes external destinations independently. Only Cayenslate opens the
general translation window and manages the optional shortcut helper. This
replaces the settings and clipboard ownership rules of D125 and D129 in stages.
The final migration (#1693) removes CayenChat's general translation panel,
copy-helper startup, related settings and inter-product panel handoff. CayenChat
keeps received-message translation, translate-and-send and its standard CLI;
`cayenchat translate --panel` reports how to run the standalone Cayenslate
executable with `--panel` without reading or forwarding the input. CayenChat
makes no `cayenslate` command or link (#2080, D102). Old CayenChat copy settings are ignored. See
[`spec/translation-service.md`](translation-service.md).
The panel and copy-helper behavior described in the earlier D098, D102 and
D129 stages is historical and superseded by this final migration.

Stage 1 (#1690, the daemon; the settings rows of both clients are #1707): the
daemon keeps the default model and the device (CPU, automatic, GPU) in
`translation-service-v2.json` in the model directory, so an isolated Test
Build, with its own model directory and endpoint, has its own. The CPU is the
default device (D118); the model is 0.8b. The protocol is `cayenslated/2`
(endpoint `daemon-v2.sock`, `cayenslated-v2`), beside the `/1` daemon of older
builds, which is neither stopped nor read. `settings <model|-> <cpu|auto|gpu|->`
changes the items it names (`-` keeps one) and answers all of them, so
`settings - -` reads. The daemon holds no copy: it reads the file when it needs
a value and changes it under a lock file of the model directory, so a client's
older view cannot undo another item, even through a second daemon (another
endpoint, the same models). A `translate` with `-` for the model or the device
gets the setting; a named one is used as named. Both command lines
(`cayenslate`, `cayenchat translate`) send `-` for what `--model` leaves out
and leave the check of the installed model to the daemon. When the device
setting changes, each model asks the GPU again once (as in D122); saving the
same value does not. A file that cannot be written leaves the settings as they
were; one that is unreadable or holds an unknown value gives the default, item
by item. The settings are not migrated from the clients' own: the daemon
starts from the defaults.

The settings rows (#1707) are one shared part (`translate-ui::service`) in the
existing translation settings of both clients, with a note that they are the
same in CayenChat and Cayenslate. A window reads the daemon when its tab or
window opens, shows the last answer, and sends a change as the one item it
names. A window sends one request at a time and joins what is asked meanwhile
into the next one (a later value of an item wins), so its answers come in the
order the daemon made them and the last is the latest; a failed one leaves the
answer before it. Switching to the local model reads again, since the rows are
not read while an external server is chosen.

Stage 2 (#1692, the model files): the daemon also gets, checks and removes
the model files, so both products ask one place and neither touches the files.
`models` answers one line per model (is the finished file there, bytes of a
partial one, the number of the download that installed it, and the daemon's
own work: `-`, `downloading`, `verifying` or `failed network|io|mismatch`),
read from the directory each time, so a file made or removed by the other
product, an older build or by hand is seen at once. `fetch <model>` (after the user agreed to the license in a GUI) starts
`download::download` on a thread of the daemon and answers at once; a second
`fetch` of a model being got joins it (one download, one progress), an
interrupted or failed one is continued with a `Range` request, and the file
gets its name (`Verified::install`) only while its request is still the
model's work. `cancel` stops it and keeps the partial file; `remove` stops the
download, has the engine let go of the model for every client (`release`, at
most 60 s) and deletes the files with `ModelStore::remove`, so it refuses with
`in-use` and removes nothing when the engine does not let go or another
process (an older CayenChat, a daemon of another endpoint) holds the model's
lock, and with `storage` when a file cannot be removed. While a model is being
removed no other request starts on it: not a `fetch`, a second `remove` or a
translation with it (refused as `no-model`), so the worker cannot load it again
between its release and the deletion. The daemon does not leave as idle while
a download runs (the idle time starts when it ends). The GUIs keep none of
this: `translate-ui::models` asks off the UI thread, looks at the answer when
a tab or window opens, after each request of its own and every 500 ms while a
download runs, and a download goes on in the daemon when a window closes. A
window's requests for one model reach the daemon in the order it made them (a
stop right after a start is not lost), and Cayenslate's settings window looks
again when it becomes active, as CayenChat's does. The consent and the license
text stay in the GUIs. The first model installed on the machine becomes the
daemon's default model when its download ends, decided once under the install
lock whether or not a window watches; the GUIs read it back. The first
setup's switch stays in CayenChat's settings and goes on only for a download
that CayenChat itself asked for while no other model is installed (D106).
`fetch` answers the number of the download (the running one when it joins it,
nothing when the model is there; numbers start from the daemon's start time),
and `models` names it once that download installed the file and the default
model is saved, until the file is seen to be gone (removed by the daemon or
another process). The number is kept beside the file (`<file>.job`), so the
daemon started next names it too: one that was told to leave (#1976) exits as
soon as the download ends, maybe before the window looked. A window takes only that number as its own, so a download
that was stopped and begun again elsewhere between two looks is not. Not
done: moving the settings of an external server.

The devices of both clients' translations are the daemon's (they use
`Translator::daemon_defaults`, as the command lines do), and so is the model
of a translation that names none: a window sends the model only when one was
named for it (the user's pick in the window, a request that names one, or the
model a use's own setting names), and CayenChat's received messages and
`translate` requests name none. So a change in the other client is used by the
next translation, whatever each client has read since. Each client keeps a
copy of the default model in its settings file and in the windows that show
it; the copy follows the daemon's answers (the settings rows, CayenChat's
main window brought to the front, Cayenslate opening its translation window)
and only decides what is shown and whether an explicitly named model is usable.
A following window is not translated again, and a model the user picked in it
stays. A stale client copy never decides whether an unnamed request can use
the daemon's current default; the daemon checks that model when it handles the
translation. This holds for each way in: CayenChat's socket requests, received
messages, "translate and send" (its dialog is not closed for the copy) and the
shared window's missing-model note look at the model only when one is named;
the switch, an external server's set-up and the daemon's presence are still
checked.

Stage 2 (#1694, the external server): the service holds the address, the model
and the API key of the external OpenAI-compatible server (D116, D117), and does
the sending. The address and model are in the same settings file, changed under
the same lock (`server`; an address `check_server_url` refuses, or one with a
control character, is `bad-input`; so is a missing one, which would stop the
other product's working server). `server` only reads; `server-apply` changes the
address and model and, when a key came with them, saves it, as one change: a key
that cannot be stored leaves the settings as they were. The
key is in the credential store of the daemon under its own entry
(`SecretKey::TranslationServiceKey`), together with the address it was saved for
(`bind_translation_key`), and the answers carry only `none`, `saved`,
`other-url` or `unavailable` (the store cannot be read), never the key. Where
keys are kept is the service's own setting (#2016): the operating system's
store until the user chooses the plain local file, noted in the settings file
and used whichever product saves a key or started the daemon (a store an older
client names in `server-apply` is ignored). It is independent of CayenChat's
credential choice, which moves only CayenChat's own secrets. With no key saved
no store is opened. The daemon counts the keys it saves, moves and deletes
(`revision` in the answers, kept in the settings file); `server-apply` with a
key, `server-key delete` and a move name the one the client was shown and are
refused once it is out of date, so an old screen neither deletes a newer key nor
saves one in a place it does not show, while a change of the address or model
alone refuses nothing. `server` reads the settings and the key state under the
lock that `server-apply` holds, so it never answers half of a change.

`server-store` reads the same with `store` and `left`; `server-store
<system|local-file> <revision> [leave]` moves the key. The key is saved in the
new store and read back from the store itself, not from this process's cache
(`CredentialStore::read_back`), before the settings name it, and only then is
the original deleted; a failure before that keeps the key where it was. A key
that cannot be read is not moved. So that the user is not stuck with a store
that does not exist in this session, the settings window shows that the key will
have to be typed again and, once answered, sends `leave`; a key that can be
read by then is moved all the same. An original that cannot be deleted, or is
left, is noted as `left` in the same write and shown in both settings windows
until the copy is gone or `server-key delete` removes it; `server-key delete`
fails while that copy cannot be deleted, even though the current key is gone.
The new verb leaves the earlier answers unchanged, because clients of an
earlier version reject a line they do not know. A new client reads an earlier
daemon through `server`, says that it cannot show the store, and cannot save a
key with it (a revision in place of a store is `bad-input` there), rather than
name a store of its own.
Both products write the address and model into their sentences through
`cayenchat_model::display::shown_line` (`service::shown_server`).

A saved server sends nothing. Each product keeps the destination it allows in
its own settings, written only by a successful apply (CayenChat's
`translation_server_allowed_url`; the address field itself is a draft saved
while it is typed), and names it in every request (`translate-server`,
`Translator::daemon_server`), in the app, the panel and both command lines; no
product makes an `OpenAiBackend` of its own. The daemon compares that address,
written one way (`openai::destination`), with the one it holds when the request
arrives, and refuses (`server`, nothing sent) on no match, no model or no
address. It takes the address, model and key together then and keeps them for
the request, so a change meanwhile does not redirect it and a key saved for
another address is not sent. A failure of the local model never leads to the
server, nor the reverse. Answers are decoded as the local model's are
(`entities::decode`). An exchange with the server cannot be interrupted, so it
holds one of `MAX_QUEUED` slots until it ends, also after its client left;
beyond that a request is `busy`.

"Apply" and "Save Key" in either settings window (`Client::apply_server`) are
where the user chooses the shared server, and allow it for that product.
Nothing is migrated by itself: older per-product addresses stay in the
products' settings (Cayenslate's, which only its apply button wrote, as what it
allows; CayenChat's as the field's text, which allows nothing until applied),
and older keys stay in the credential store, unused. An automatic move would have to compare settings that one
product cannot read of the other, or else take whichever started first.

## D003 — LimeChat as behavioral reference

**Status:** Accepted

Use the open-source LimeChat project as a reference for IRC behavior, feature coverage, workflows, and useful interaction patterns.

Do not mechanically translate its implementation or treat its architecture as mandatory.

Licensing implications must be reviewed before copying implementation code.

## D004 — Chocoa-like look and feel

**Status:** Accepted

The UI should evoke Chocoa's simple, compact, utilitarian desktop-client character
rather than contemporary web-chat aesthetics. Its four information panes are a
structural requirement: channels, selected-channel log, other-channel subwindow
and user list. Follow the two-column reference arrangement: main log and subwindow
on the left with the draft input between them; users above the channel tree on
the right. The bottom edge of the draft input is a drag handle that moves the
split between the two logs (10%–90%, a double click restores an even split);
the split is kept for the run only, not saved.

This is a design direction, not a requirement for pixel-perfect reproduction.

## D005 — UI/protocol separation

**Status:** Accepted

IRC/networking code must not depend on GPUI. Application state mediates between protocol events and the interface.

## D006 — Async networking

**Status:** Accepted for the initial connection layer

Use a dedicated thread with a current-thread Tokio runtime for IRC work. GPUI awaits bounded, owned events (no timer polling) and sends commands through a bounded queue. This avoids running socket work on the UI thread and keeps the GPUI dependency out of `irc-core`. The integration passed a deterministic local IRC-server test; longer-running and cross-platform behavior still needs validation.

## D007 — IRC implementation dependency

**Status:** Superseded by D123; the `irc` crate is no longer used

Use `irc` 1.1.0 with its rustls and channel-list features, hidden inside `irc-core`. Its Tokio-based `Client`, 1.x API, TLS support, and MPL-2.0 license make it the lowest-effort fit for registration, channel join, message I/O, and roster retrieval. TLS certificate verification is enabled by default and can be disabled per server. The app receives owned events and never exposes `irc` types.

Install rustls's ring `CryptoProvider` before starting TLS. The full GUI unifies
`irc`'s aws-lc-rs feature with GPUI's HTTP client's ring feature; without an
explicit process default, `rustls::ClientConfig::builder()` panics before the TCP
connection or TLS handshake begins.

This choice was exercised with local server fixtures covering registration, auto-join, incoming `PRIVMSG`, NAMES, outgoing `PRIVMSG` and `NOTICE`, and SASL PLAIN negotiation. It does not yet establish public-network interoperability, reconnect, broader IRCv3 support, or long-term upstream maintenance. Reassess the dependency if those needs expose a real limitation. `vinezombie` remains an alternative for deeper IRCv3 work; an in-house stack would carry substantially more protocol maintenance.

Selection criteria:

- maintenance status
- TLS
- SASL
- IRCv3 support
- Tokio compatibility
- API stability
- license
- ability to hide the dependency behind our own boundary

### D007 investigation — 2026-09-24

This research preceded the initial adapter. Documentation inspection alone was
not treated as a connectivity, interoperability, security or load test.

| Option | Evidence and strengths | Risks / remaining validation |
| --- | --- | --- |
| `irc` 1.1.0 | Published 2025-03-24 (1.0.0: 2024-03-18). MPL-2.0. Tokio 1.x async streams; native-tls or rustls backends. Upstream claims RFC 2812 and IRCv3.1/3.2 coverage. `Sender` has CAP and SASL PLAIN/EXTERNAL helpers. | Most mature candidate here, with a 1.x API, but release age alone does not establish present maintenance responsiveness. Commit-history endpoints could not be retrieved in this investigation. SASL helpers are not proof of complete negotiation/retry handling; modern capabilities such as chathistory need individual review. Avoid adopting its config format, channel state or wire messages as application types. |
| `vinezombie` 0.3.1 | EUPL-1.2-only. Modular IRCv3 parsing, tags, labeled-response, client registration including SASL, optional Tokio and rustls transport helpers. | Upstream explicitly warns of further breaking 0.x releases. Current commit dates/release cadence could not be verified. A less established integration surface and additional licensing compatibility review before adoption. Keep its handler/string types inside an adapter. |
| Narrow in-house protocol/transport | Can define our own owned events and minimal parser/registration state machine; Tokio + rustls would fit the intended boundary. No third-party IRC API coupling. | We own framing, limits, encoding/casemapping, CAP/SASL sequencing, failure handling, reconnect and IRCv3 interoperability indefinitely. Transport/crypto should still use established libraries. Highest implementation and maintenance cost; no evidence yet that existing crates are insufficient. |

Further evaluation should cover CAP, SASL success/failure, message tags, unknown
commands, cancellation, backpressure, and public-server TLS interoperability.
Review actual recent commits/issues and license compatibility before distribution.

Primary sources inspected:

- [irc published versions](https://docs.rs/crate/irc/latest)
- [irc manifest and feature flags](https://github.com/aatxe/irc/blob/develop/Cargo.toml)
- [irc coverage and license](https://github.com/aatxe/irc)
- [irc Sender SASL/CAP API](https://docs.rs/irc/1.1.0/irc/client/struct.Sender.html)
- [vinezombie API/features](https://docs.rs/vinezombie/0.3.1/vinezombie/)
- [vinezombie scope, stability warning and license](https://github.com/vinezombie/vinezombie)

## D008 — Reproducible GPUI bootstrap

**Status:** Accepted for bootstrap; framework choice remains provisional (D002).

Pin `gpui` to 0.2.2 and retain Cargo.lock. The project now uses a local copy of
that published crate in `vendor/gpui` to patch Windows IME key-message handling
and Linux issues, including enabling cosmic-text's bounded per-word shaping
cache for faster channel switching; see `vendor/gpui/PATCHES.md`. A local
`vendor/zed-xim` likewise replaces the XIM client's panicking COMPOUND_TEXT
decoding (IBus/Mozc on X11), and `vendor/irc-proto` limits the received line
length and keeps the channel `MODE` arguments its fixed table has no letter
for (`Mode::Extra`), so irc-core can pair them by `CHANMODES`. Every vendored copy is temporary; `vendor/README.md` says when to
switch back to an upstream release. Use Rust edition 2024
and resolver 3. Enable `font-kit` for macOS glyph rendering and `runtime_shaders` for
Metal shader compilation at application startup. Keep unused default features off;
enable Wayland and X11 on Linux and the window manifest on Windows. This avoids
requiring the optional offline Metal compiler for this build; startup cost and release
packaging should be revisited before distribution.
No global toolchain override is installed. GPUI's pre-1.0 API is confined to `ui`.

The single-line input is adapted from the Apache-2.0 GPUI example with attribution
and license retained (see THIRD_PARTY_NOTICES.md). It handles native text input rather
than interpreting printable key events, preserving the path for IME and Unicode.

GPUI 0.2.2's macOS backend forwards raw keystrokes after AppKit resolves text command
selectors but discards the selectors, so user-defined text command mappings in
`~/Library/KeyBindings/DefaultKeyBinding.dict` do not reach this editor. The UI
binds common macOS and Windows text actions inside the focused input and reserves
Ctrl+Tab for conversation switching. Fully honoring user-customized macOS text
bindings remains a GPUI/platform integration limitation;
do not claim that the current shortcut mapping is a native text-system replacement.

See [Apple's text binding model](https://developer.apple.com/library/archive/documentation/Cocoa/Conceptual/EventOverview/TextDefaultsBindings/TextDefaultsBindings.html)
and [the upstream GPUI selector issue](https://github.com/zed-industries/zed/issues/52550).

Sources: [published GPUI](https://docs.rs/crate/gpui/0.2.2),
[build script](https://docs.rs/crate/gpui/0.2.2/source/build.rs),
[macOS text backend selection](https://docs.rs/crate/gpui/0.2.2/source/src/platform/mac/platform.rs).

## D009 — Platform-specific navigation bindings

**Status:** Accepted

Keep channel/server navigation semantics in `app::Command` and bind keys only in
`ui`. Follow the supplied Chocoa-like macOS shortcuts. On Windows and Linux, use
Ctrl+Tab for unread channels and substitute non-system-reserved key combinations
for Option+Tab/Space and macOS Command navigation; preserve Ctrl+Left/Right for
draft word movement. Numbered channel shortcuts follow visible tree order within
the selected server (the server of the selected channel or server row; #580),
counted from 1 for each server, with `0` as the tenth item. A number with no
conversation, or no selected server, does nothing and never reaches another
server. Because Linux desktops commonly reserve
Ctrl+digit for workspaces, a Windows/Linux preference selects Ctrl, Alt or Super
for channel numbers (default Ctrl); server numbers remain Ctrl+Alt. Live messages and join/registration state drive
the unread and active sets; the offline mock retains deterministic fixture state.
An offline mock must not claim to have sent a message or NOTICE.

## D010 — Connection preferences and credentials

**Status:** Accepted

Keep the four-pane chat window open and show connection settings in a separate
window at startup and from the menu. Persist versioned preferences in `CayenChat/settings.json` under the
platform user configuration directory. Offer `irc.ircnet.ne.jp:6667` without
TLS, `irc6.ircnet.ne.jp` and `dev.ircnet.ne.jp` as suggestions, and allow custom host/port and TLS
(since D017 the server list starts empty).
Passwords are saved only on request and deleted on request (D068 replaced
the per-server "save passwords" switch). (Where passwords are stored is now
D014; the original plaintext-in-settings storage is superseded.) Require TLS whenever sending
either password; unverified TLS remains possible only after the user switches
off certificate verification for that server. (Since D024 a server password may
go without TLS after an explicit per-server opt-in; SASL still requires TLS.) Support SASL PLAIN through IRCv3
CAP negotiation in `irc-core`. The initial implementation covered one network
and manual reconnect; multi-server support is D017.

Version 4 preferences store multiple server profiles and order user-added entries
before built-in choices. Settings versions 1–10 are rejected (D074).
Each profile owns its
wire character encoding. RFC 2812 specifies no IRC charset, and channel names are
protocol parameters whose encoded bytes identify the channel. Use the same selected
encoding for full IRC lines, including Japanese channel names, rather than assuming
UTF-8 channel names. The `irc` crate's optional encoding codec handles this; outgoing
lines are strictly checked before queueing because the codec itself uses replacement
for unrepresentable characters. Refuse a legacy-encoding session when the server
advertises `UTF8ONLY`, which forbids non-UTF-8 traffic.

Do not split encoded channel names on comma or colon on the client: ISO-2022-JP
characters can contain those bytes. A local test uses `#がが`, whose encoded name
contains comma bytes, and verifies one channel identity through JOIN and PRIVMSG.
Server handling of those bytes varies; a Japanese IRCnet server patch historically
addressed this, while an unpatched server may misinterpret the name. The current
per-server choice does not preserve noncanonical incoming ISO-2022-JP byte
variants. Mixed encodings within one connection are supported only for the text
of channel messages (D050).

On receipt, ISO-2022-JP also reads a raw JIS X 0201 katakana byte (0xA1-0xDF, "8bit
JIS") that stands in the ASCII or Roman state, outside any designation, as half-width
katakana (U+FF61-U+FF9F), as nkf does; `encoding_rs` would give U+FFFD (#911). Bytes
inside a JIS X 0208 or `ESC ( I` designation, other encodings and nkf's other repairs
are unchanged. Also in those states, SO (0x0E) starts and SI (0x0F) ends a section whose
JIS X 0201 katakana bytes (raw 0xA1-0xDF or designated 0x21-0x5F) read as katakana, as
LimeChat sends them and nkf reads them (#919). SO and SI are consumed, an SI without SO too.
Without SI the section runs to the end of the line, and an ESC ends it. Other bytes in the
section pass through, where nkf drops them. The state after the section is the one before
it. Only decoding is affected, not sending. How the wave dash and similar characters are
sent in the Japanese encodings is D108.

Connection diagnostics report DNS, transport, and IRC registration stages plus
directional, decoded IRC command/reply lines through core events. The chat window
keeps a bounded in-memory transcript and copies it from the native menu. Known
credential commands are masked, while normal message bodies remain visible.
The terminal disconnect reason is also part of the copied transcript.
(The separate transcript, its two views and its copy command are replaced by
D080: the lines go to the server log.) The View menu switches the log between an overview (stages and notes) and the
IRC protocol (the decoded lines with → / ←); each is kept per server, bounded
to 1000 lines, and cleared when a new connection attempt starts. Every line
shows the local date and time it was recorded (milliseconds, UTC offset) and
the time since the attempt began, and Copy Connection Diagnostics copies the
shown view with these stamps; the time of copying is never used. After a
failure or disconnect the log stays copyable.
The library generates some maintenance traffic internally; PONG and configured
JOIN are included, but the transcript is not a complete byte-for-byte capture.
The trace is visible by default until registration succeeds and after failures;
the View menu controls the full transcript during an established session.
IRC lines of an established session are recorded only while the transcript is
on, so the per-message path does no transcript work otherwise.
GPUI 0.2.2 has no rendered native menus on Windows/Linux, so Ctrl+, opens settings
and Ctrl+Shift+D/L controls the trace there.

References: [RFC 2812 character codes and channels](https://datatracker.ietf.org/doc/rfc2812/),
[IRCv3 UTF8ONLY](https://ircv3.net/specs/extensions/utf8-only),
[WIDE PROJECT Japanese IRC analysis, section 3.4](https://www.wide.ad.jp/About/report/pdf1999/part17.pdf).

## D011 — GPLv3 publication license and app icon

**Status:** Accepted

License the project's original source and user-provided app icon artwork
(`assets/icons/cayenchat.svg`, which replaced the original `icon.png`) under
GPL-3.0-only. Keep the adapted GPUI input source under Apache-2.0, and preserve
GPUI's Apache-2.0 and `irc`'s MPL-2.0 notices and license texts. GPLv2 was
requested initially but is incompatible with the Apache-2.0 code in this app;
the project owner chose GPLv3 instead. The macOS development and beta release
bundles include a generated `.icns`, and Windows embeds an `.ico`, both rendered
from that SVG. The Debian package installs the SVG itself as the hicolor
scalable icon.

Sources: [Apache Software Foundation compatibility guidance](https://www.apache.org/licenses/GPL-compatibility.html),
[GPLv3 text](https://www.gnu.org/licenses/gpl-3.0.txt), and
[MPL 2.0](https://www.mozilla.org/en-US/MPL/2.0/).

## D012 — Appearance, selectable channel log, and Windows IME scope

**Status:** Accepted

Keep connection and appearance preferences in one versioned settings file, but
present them in separate tabs. Version 5 adds colors for the app and both logs,
optional alternating message-row colors, and font families for the two logs,
member list, channel tree, input, and timestamp. Timestamp defaults to a
platform-specific monospaced face. Load version 4 without altering connection
settings. Limit URL opening and drag text selection to the upper channel log so
the lower combined log keeps its channel navigation. Only HTTP(S)
URLs open, on double-click; log selection copies message-body text.
Combined-log channel navigation also requires a double-click, because a single
click moved channels too easily while reading.

GPUI 0.2.2's Windows input handling predates upstream's merged November 2025
Japanese/Korean keyboard and IME corrections. Guard Send and nickname completion
while this app's text input has marked composition. The local GPUI copy now
translates unrecognized keydown messages, including language keys, and does not
unwrap `VK_PROCESSKEY` into app shortcuts. This targets the reported MS-IME
half-width/full-width toggle failure without changing app bindings. The upstream
fix is broader, so Windows hardware validation remains required. Do not claim
Windows IME is fixed from a macOS build.

Source: [upstream Windows input/IME fix](https://github.com/zed-industries/zed/pull/41259).

## D013 — Keyboard settings tab and GTK Emacs key theme

**Status:** Accepted

GPUI draws its own text input, so GTK's `gtk-key-theme=Emacs` never reaches the
draft on Linux. Key preferences move to a separate Keyboard settings tab: the
channel-number modifier (D009; Windows and Linux only) and, on Linux, draft
editing keys with Follow GTK (default), Standard and Emacs. Since #591 the tab
is shown on every OS and the shortcut list (formerly the Shortcuts tab, #118)
follows these options, so on macOS the tab holds the list alone. Follow GTK reads `gtk-key-theme` from the XDG desktop
portal's `org.gnome.desktop.interface` namespace and rebinds live when it
changes; where the portal lacks the key (for example non-GNOME backends) it
falls back to `gtk-key-theme-name` in `$XDG_CONFIG_HOME/gtk-3.0/settings.ini`.
GTK 4 dropped key themes, so only the GTK 3 setting is consulted.

Emacs mode mirrors GTK 3's `gtk-keys.css.emacs` for GtkEntry: Ctrl+B/F/A/E
(with Shift to select), Alt+B/F (with Shift), Ctrl+D/H, Alt+D, Ctrl+K, Ctrl+U
(whole line), Ctrl+W cut, Ctrl+Y paste, Alt+\\ delete surrounding whitespace
and Alt+Space collapse it to one space. As in GTK, Select All moves to Ctrl+/
and Ctrl+Y no longer redoes (Ctrl+Shift+Z still does). Ctrl+W/Y use the system
clipboard, not an Emacs kill ring. Alt chords do not reveal the in-window menu
bar, which only reacts to Alt pressed alone.

The same keys apply to the Kit's `Input` (key context `Input`: the settings
window's fields, the dropdowns' search boxes), on macOS always and on Linux and
FreeBSD under the Emacs theme only (#622). The tables live once in
`ui-common/src/input/text_input.rs` (`MACOS_KEYS`, `GTK_EMACS_KEYS`) and are
mapped to `TextInput`'s actions and to the Kit's through the shared
`bind_edit_table`, so they cannot drift apart. They are bound after the Kit's
own keys, which `settings_theme::sync_kit` records and `rebind_kit_keys`
restores when the shortcuts are rebound (that clears the keymap). The Kit has
no counterpart for Ctrl+Shift+B/F (select one character, not exported by
`gpui-component`), Ctrl+U (delete the whole line) and Alt+\\ / Alt+Space
(whitespace); those stay unbound in the Kit's input.

Source: [GTK 3 Emacs key theme](https://gitlab.gnome.org/GNOME/gtk/-/blob/gtk-3-24/gtk/gtk-keys.css.emacs).

## D014 — Credential storage

**Status:** Accepted

All secrets (IRC `PASS`, SASL passwords, image uploader tokens and future
credentials) go through one `storage::credentials::CredentialStore`. UI, IRC
and provider code never store secrets themselves, and the preferences file
never contains them.

Backends: the OS store through `keyring` 4.2 (`v1` feature: Keychain on macOS,
Credential Manager on Windows, freedesktop Secret Service via the pure-Rust
zbus client on Linux/BSD, reusing the zbus already in GPUI's tree; it resolves
under Rust 1.88), and an explicit local file. `keyring` is maintained and
covers all three targets; no separate crate was needed.

The local file (`$XDG_CONFIG_HOME/cayenchat/credentials.json`, falling back to
`~/.config/cayenchat/`, on Linux; the CayenChat config directory elsewhere) is
unencrypted. Encrypting it with a key kept on the same disk would give no real
protection, and a user passphrase would add an unlock step for little gain for
an IRC client; the UI states the trade-off instead. It is `0600` in a `0700`
directory, written via a fresh `0600` temporary file and rename, and its
permissions are tightened before reading if found looser. It exists because
Linux desktops without a Secret Service must keep working.

Rules: the backend is an explicit setting (default System); nothing falls back
silently; choosing the local file needs confirmation; switching migrates known
secrets. Settings versions 1–10 are rejected; those pre-release formats can
contain plaintext passwords and supporting them creates a lossy migration path
when credential storage fails. The reader preserves unreadable settings and
reports the error instead of replacing them with defaults. Keys use stable
internal IDs, never nicknames, hostnames or display names. `Secret`,
`ConnectionConfig` and `SaslCredentials`
redact their `Debug` output; credential errors carry sanitized text only.

A switch also moves the saved credentials of upload providers that are not
selected, so that reusing one does not find it in the other store (#2082). The
confirmation for the local file and the setting's description say so; neither
reads the store to list or count them. The shared translation server's key is
not part of the switch (D131).

The UI reads the store only from a GPUI global that startup installs before
any window opens; a missing global panics instead of opening the system store.
Tests install an in-memory store, and while it is installed, switching
backends opens another in-memory store and the system store probe succeeds
without asking the operating system (2026-10-02, #115).

On macOS the system backend keeps every secret in one Keychain item and keeps
it in memory until a program writes it (2026-09-27, 2026-12-25 #2017); the
other backends keep nothing and ask each time. Separate items made the
legacy Keychain ask for the login password once per secret on each connect and
again on opening settings, since ad hoc signed builds drop off each item's
access list on every update. The data protection Keychain would avoid the
prompts but needs a keychain access group entitlement, which requires a
Developer ID signature. One item costs one prompt per launch and rewrites the
whole map on change, which is negligible for a handful of passwords.

Sources: [keyring 4.2 crate](https://crates.io/crates/keyring),
[keyring-rs wiki](https://github.com/open-source-cooperative/keyring-rs/wiki/Keyring),
[XDG Base Directory specification](https://specifications.freedesktop.org/basedir-spec/latest/),
[freedesktop Secret Service API](https://specifications.freedesktop.org/secret-service-spec/latest/).

## D015 — IRC image sharing through an external uploader

**Status:** Accepted

IRC carries only text, so images are uploaded to a configured host and the link
is inserted into the draft; the user sends it. The application-wide provider
is disabled until chosen and connected to an account; a server's FILEHOST is
available only with its per-connection preference and destination. Both paths
always ask before an image leaves the computer and never send the IRC message.

**Per-server FILEHOST images (2026-12-11, #1396).** A server may opt into
preferring its configured FILEHOST over the application-wide image provider.
The preference defaults off so existing ImgBB users keep their chosen
destination. A manual or currently announced FILEHOST is selected only when
available; no announcement or an explicitly disabled destination leaves the
existing provider eligible. A failed FILEHOST request is shown to the user and
is never silently sent to ImgBB. The upload confirmation names the endpoint
and whether credentials accompany the request; confirming an unapproved
announced endpoint records the approval scoped to that endpoint and its
authentication identity. Metadata removal defaults on and the confirmation
can disable it for one upload. With removal off, the original image bytes,
format and file name go to FILEHOST. `upload` itself requires this choice
(`upload::prepare`, #1831). With it on, only `upload::strip`'s safe
formats are accepted, with BMP/TIFF going through the existing bounded image
conversion; unsupported and malformed formats are refused. This applies only
to image attachments. Existing ImgBB conversion, metadata stripping, account
credential handling and request format stay unchanged.

The confirmation is bound to the connection state it was offered in (the
session's generation, whether it was connected) and the FILEHOST plan. Any end
or start of that connection, by the user or by the server, and any change or
withdrawal of its destination ends it, for manual and announced endpoints
alike; confirming then re-offers the original attachment against the current
plan without saving approval or sending to the old host. The credential is
read from the store only once the upload is confirmed, and the binding is
checked again after that read, so a credential removed during the dialog is
never sent. Other connections do not invalidate the confirmation. FILEHOST
names use RFC 6266 `filename*` with UTF-8 percent encoding and an ASCII
fallback, so quotes, control and non-ASCII characters survive without placing
controls in the header. To that end attachments keep the name they were read
with, control characters included, and each sink makes it safe (the dialog's
`display::shown_line`, the HTTP header encoding). A name that is not UTF-8
reaches the host with U+FFFD in place of its invalid bytes.

**Any file through FILEHOST (2026-12-11, #1397).** A file that is not an image
can go only to the draft connection's FILEHOST, never to the application-wide
image host, and it goes there whenever that connection has one: the image
preference decides only where images go. Whether it is an image is told by its
content, so an image keeps the image path (its preference, metadata removal
and size limit) even when named otherwise, and an image too large for memory
is refused rather than sent unstripped as a file. Other files are sent byte
for byte, with their original name and `application/octet-stream`: the host
is told nothing about the content that the name does not already say. They
are copied at selection to an unlinked private temporary file, which is both
classified and streamed, so later source changes cannot alter what is confirmed
or sent. Images keep the bounded in-memory path and are rejected above its
limit. Memory does not limit non-image size; the local limit is 1 GiB, as the
host's own (soju's 50 MiB) may be lower and is reported from its 413.
Cancelling stops sending the body between reads; a write blocked by a stalled
host ends after 60 seconds (long enough for a network switch, and the bound
on how long a cancelled upload keeps its worker), and `100-continue` lets an early 413 arrive before the body. The
confirmation says the size, the conversation whose draft receives the link
and that anyone
with the link may fetch the file, and the link goes into that draft only.
Without a FILEHOST, a dropped file is refused with that reason and a copied
one pastes as text, as before.

Boundaries: `model::Attachment` is protocol-neutral; `app::attachments` is the
GPUI-free flow shared by paste and drop; `upload::ExternalUploader` is the IRC
transport only. The UI refers to providers by registry ID. A future Matrix
client must upload through Matrix's native media API and emit image events; it
must not implement `ExternalUploader` or route through `upload`. There is no
universal "uploader" abstraction.

First provider: **ImgBB** (2026-09-26). `POST https://api.imgbb.com/1/upload`
takes `key` (the account's API key, shown after signing in at
api.imgbb.com) and `image` (up to 32 MB; imgbb.com's configuration states
32,000,000 bytes and lists HEIC/HEIF/AVIF/WebP among accepted types). The JSON
reply carries `data.url`, the direct image link. An invalid key is answered
with HTTP 400 and error code 100 (observed with a dummy key), mapped to the
reconnect prompt. The key is a per-account credential the user pastes; no
application registration or client secret exists, and none is shipped. The
docs show the key in the query string; CayenChat sends it in the multipart
body so it never appears in URLs. The optional `expiration` is not set.
Whether a real key is accepted in the body was not verified with a real
account (only the invalid-key response); if it is not, move it to the query.

Rejected first providers:

- Gyazo (implemented first, then replaced): its documented upload API uses a
  per-user access token, but gyazo.com and upload.gyazo.com were in
  maintenance (HTTP 502) throughout this work.
- Imgur: authenticated uploads need a registered client (`client_id` and
  `client_secret`); `api.imgur.com/oauth2/addclient` now redirects to the home
  page (new registrations have been unavailable since about December 2025),
  access tokens expire after a month and refreshing needs the client secret.

Adding a provider: a module in `crates/upload` using the shared `http`
helpers, an entry in `providers()` (ID, name, setup URL, size limit, whether
it is a public image host, D109) and
`connect()`, and an `image_setup_<id>` locale string. HTTP uses `ureq` 3
(blocking, rustls/ring, no redirects, 64 KiB reply limit) on GPUI's background
executor.

Attachments are recognized by content (PNG, JPEG, GIF, WebP, BMP, TIFF, and
HEIC/HEIF/AVIF via ISO base media `ftyp` brands). On macOS the vendored GPUI
accepts file-promise drags (Photos, Mail, screenshot thumbnail), which
upstream refused; see `vendor/gpui/PATCHES.md`.

Sources: [ImgBB API](https://api.imgbb.com/),
[Gyazo API overview](https://gyazo.com/api/docs),
[Imgur API documentation](https://apidocs.imgur.com/),
[Tautulli issue on Imgur registration](https://github.com/Tautulli/Tautulli/issues/2620),
[NSFilePromiseReceiver](https://developer.apple.com/documentation/appkit/nsfilepromisereceiver).

## D016 — OS desktop notifications through notify-rust

**Status:** Accepted

Notifications use the operating system's service, not in-app popups. Linux
and BSD call `org.freedesktop.Notifications` on the session bus, which every
major desktop implements; the XDG portal notification API is not used.
`notify-rust` 4.18 provides this over zbus 5, which GPUI and keyring already
bring in, and also covers macOS (`mac-notification-sys`, reusing objc2) and
Windows (`tauri-winrt-notification`, reusing `windows` 0.61), so no
per-platform code is kept here. The Linux body is escaped because servers with
`body-markup` parse it.

macOS: `mac-notification-sys` uses the deprecated but working
`NSUserNotificationCenter`. Without an explicit application it asks
AppleScript for an app named "use_default" and falls back to Finder, so the UI
registers the main bundle identifier and disables notifications when there is
none (`cargo run`); use `scripts/bundle-macos.sh`. notify-rust's
`UNUserNotificationCenter` backend is still a preview feature.

Windows: toasts need an AppUserModelID. notify-rust defaults to PowerShell's,
so toasts are attributed to Windows PowerShell until CayenChat registers its
own ID (a Start menu shortcut or the per-user `AppUserModelId` registry key);
that is follow-up work, as is activating the conversation on click.

Sources: [Desktop Notifications Specification](https://specifications.freedesktop.org/notification-spec/latest/),
[notify-rust](https://github.com/hoodie/notify-rust),
[Windows toast notifications from desktop apps](https://learn.microsoft.com/en-us/windows/apps/design/shell/tiles-and-notifications/send-local-toast-other-apps).

## D017 — Multiple servers at once

**Status:** Accepted

Every server profile is a network in the channel tree, shown whether or not it
is connected, and any number of them can be connected at the same time
(LimeChat's model). Settings version 13 moves the nickname, `USER` username,
auto-join channels, SASL account and startup connection into each profile, so
each network has its own identity. Versions 1–12 give their single
identity (nickname, username, channels, SASL account and SASL, startup
connection) only to the server it was used with: the previously selected
server, or the only server when the selection is gone. Other servers keep
their connection details, password-saving choice and stored credentials
(keyed by profile ID) but start without a nickname, username, channels or
account, to be entered for them. SASL stays on only with TLS.

2026-09-27: until then migration copied the shared identity into every
profile, so every server auto-joined the same channels and used the same
account; that was the reported "shared auto-join channels" (the settings
window itself kept values per server). Files already migrated (version 13
and later) are left as they are: identical values on several servers may
be intended, so they are not cleared or second-guessed. New servers always
start blank; a preset fills only its host.

The IRCnet servers are not stored by default: they are suggestions offered
when adding a server (`storage::PRESETS`), because unused built-in servers in
the tree got in the way once every profile became a network. The list starts
empty and every profile can be edited and removed. Migration from 1–12 keeps
an IRCnet profile only if it was selected or has saved passwords (keeping its
ID so the passwords stay attached) and drops the others.

Each connection keeps the existing design (D006): its own worker thread and
current-thread Tokio runtime, bounded queues, and an awaited event stream.
The UI adds no timers per connection. Connection state lives in one
`ServerSession` per server rather than in the chat window. Per-server bounds
(logs, conversations, transcript, WHOIS) are unchanged; application-wide
bounds are deliberately left for a separate change after measuring (see
`performance.md`).

## D018 — Inline image previews

**Status:** Accepted

An ordinary Appearance setting (settings version 14, off by default for new
and existing users) shows a small static thumbnail below main-log channel
messages that contain a direct image link. Avatars will be a separate
ordinary setting; IRCv3 draft features get their own experimental opt-ins.

Candidates: the first link of a message (found by the log's existing URL
recognition) that is `http`/`https`, has no credentials, uses the default
port, names a public host (no `localhost`, single-label names or non-public
IP literals) and whose last path segment ends in `.png`, `.jpg`, `.jpeg`,
`.gif`, `.webp`, `.avif`, `.bmp` or `.ico`. ImgBB's `https://i.ibb.co/<id>/<name>.<ext>` links
qualify; ImgBB's `ibb.co/<id>` pages do not. Web pages are never fetched to
discover images: no HTML, Open Graph, oEmbed or provider-specific scraping.

Loading treats URLs and bytes as untrusted: GET only, at most 3 redirects
followed by hand with each target re-checked and no HTTPS→HTTP downgrade, a
resolver that drops loopback, private, shared, link-local, multicast,
documentation and reserved addresses (IPv4 and IPv6, including mapped and
NAT64/6to4 forms) before connecting, so names and redirects cannot reach
local services either; no proxy, cookies, `Referer`, credentials or
compression; 5 s to connect and 15 s per preview in total. The response must
be 200 with an `image/*` type (not SVG), at most 8 MiB, and the content must
sniff as PNG, JPEG, GIF, WebP, AVIF, BMP or ICO; the extension is only a hint. The process-wide
decode gate is held while constructing the limited decoder, so header parsing
is serialized and charged to the 48 MiB per-image allocation budget. PNG
iCCP and text chunks are removed before decoding because their metadata is not
used. Before making the filtered PNG copy, its full input length is
conservatively reserved, as is twice the length of any eXIf chunk (which is
kept, and which `png` holds twice while its decoder lives under an allocation
limit it fixes at construction), and for PNG the raster declared by IHDR (overflow-safe; tRNS counted) is also taken off that fixed limit. A PNG whose first chunk is not a valid IHDR is rejected before metadata is stripped (so a chunk placed ahead of IHDR cannot skip the raster reservation), and 512 KiB is kept aside for buffers `png` allocates outside its limit (measured 283–299 KiB at 4096 × 3070 RGBA, plain and Adam7; the raster can therefore use the budget less 512 KiB for PNG). The source raster is charged against the same
budget, and decoder-owned intermediate buffers use only the remainder. Dimensions (at most 8192 px a side and 16.7
megapixels) are checked before pixel decoding, and that same decoder supplies
the pixels. The decoded source image is charged against the budget before
intermediate buffers can use its remainder.
The full image is dropped as soon as the thumbnail (at most
400×200 px, shown at up to 200×100 logical px) exists. GIF and animated WebP
show their first frame. There is no disk cache. Anything unsupported or
failed leaves the ordinary text link, with the reason below it (D110).

Formats added by #1100: BMP and ICO (`.bmp`, `.ico`). The pixel, byte, budget
and gate limits above are unchanged, and the content still decides: ICO is
recognized in `media` only (`ImageFormat::sniff`, which the upload path uses,
is untouched). Findings from auditing the decoders in `image` 0.25.10: BMP
ignores `max_alloc`, but its raster is the only large allocation and is
charged by `reserve_source_image`; hostile headers fail on dimensions before
pixels. `image`'s ICO decoder hands an embedded PNG to `png` without our
limits or metadata stripping, does not bound the read by the entry's declared
size, and its dimension check does not stop at 256 px. So ICO is reduced
first (`ico_best_entry`): the directory (16 bytes an entry, read once, no
per-entry scan) gives the entry declaring the most pixels, and exactly its
declared bytes are used. A PNG entry is decoded as a plain PNG, with the PNG
limits and metadata stripping, whatever the directory claims; a DIB entry is
repacked as a one-entry ICO whose copy is charged. An entry past the end of
the file is refused. The same decode and fetch code serves avatar loads, so
BMP and ICO avatars load too; wallpapers and avatar editing are unchanged.
Measurements are in `crates/media/tests/decode_allocations.rs` and
`performance.md`.

TIFF is deferred (`.tif`/`.tiff` are not candidates, and TIFF content is
`Unsupported`). `tiff` decodes into a second raster-sized buffer and expands
JPEG-compressed strips with a nested decoder that follows neither our
dimensions nor `max_alloc` (a 16×16 TIFF holding a 5000×5000 JPEG strip
allocated about 76 MB). Previews would need those nested decoders bounded
separately, which is a separate issue. Avatar editing still opens TIFF as
before.

AVIF is previewed (`.avif`), added by #1100 after BMP and ICO, in previews only
(avatar loads and avatar editing still refuse it). `image` decodes AVIF only with
`avif-native`: the C library `libdav1d` found through `pkg-config`, which would
have to be built or shipped and audited on Linux, macOS, Windows and FreeBSD, and
which decodes in the decoder's constructor with no use of `Limits`. So AVIF does
not go through `image` (`crates/media/src/avif.rs`): `mp4parse` (MPL-2.0, pure
Rust) finds the AV1 data and `rav1d` 1.1.0 (BSD-2-Clause, the Rust port of dav1d)
decodes it, built without its `asm` feature so no assembler, C compiler step or
system library is needed on any platform. `rav1d` is vendored
(`vendor/rav1d/PATCHES.md`) because the published crate aborts the process on some
damaged streams: it exposes only a C ABI, and an `unwrap` in an error path of
`dav1d_send_data` cannot unwind. The mutation test
`crates/media/tests/avif_mutations.rs` found that one; with the fix it passed
about 3.8 million mutated files (four seeds, release build). That is evidence, not proof:
a further abort path would end the process, and the vendored copy is the place
to fix it (see "Switch back when" in `vendor/README.md`).
#1145 widened the checks (audit F-1) without finding a new abort. The test file
now also has `av1_structure_damage_never_aborts_or_exceeds_limits` (normal run, 400
rounds per small fixture): it scans the OBUs of the coded data and damages sequence
and frame header bits, OBU types and size fields, and drops or repeats OBUs. The
ignored `large_avif_damage_never_aborts_or_exceeds_limits` does the same plus byte
noise and truncation on the two 4096 × 4096 fixtures (`cargo test --release -p
cayenchat-media --test avif_mutations -- --ignored`, about 1 minute at the default
40 rounds). The normal run adds about 5 s in a debug build, so it stays in CI; the
large run is manual. `AVIF_LAST_CASE=<absolute path>` saves the case about to be
decoded, so an abort leaves its input behind. Run once with seed 7, 3000 / 5000 / 200
rounds (small bytes / structured / large), release: no abort, no limit exceeded.
Not covered: grid images, other encoders' streams (only the four small and two
large fixtures from one encoder are mutated; tools such as 128-pixel superblocks,
scalability and multiple tile groups are barely present), long-running coverage-guided
fuzzing, and the `asm` code, which is off. No finding is a proof of safety.
What is shown: the primary item (with its separate alpha item, rotated by
`irot`), reduced straight to the thumbnail by averaging, so there is never a
full-size RGBA copy. Grid (tiled) images, files without a primary item, and
colour matrices other than identity (4:4:4), BT.709, BT.601, SMPTE 240M and
BT.2020 NCL stay text; ICC profiles, HDR transfer functions and `imir`
mirroring are ignored. The sequence header gives the frame size before any frame
memory exists: it is checked against 8192 px and 16.7 MP, and an estimate of the
decode (planes at their sample size and layout, padded to 128 px, 1 byte per
pixel of decoder working memory and two copies of the file; the alpha item gets
the same from its own sequence header, with the primary planes still held)
must fit the 48 MiB budget, so a 4096 × 4096 4:2:0 8-bit picture fits and a 4:4:4
10-bit one does not (nor a 4032 × 3024 10-bit 4:2:0 photo, about 54 MB: such an
HDR-derived AVIF stays a text link). The estimate has to describe what is
decoded, so each item (primary and alpha) must hold exactly one sequence header
and exactly one frame (`is_single_frame`; `rav1d` would take the last header
and decode and keep every further, even hidden, frame), the alpha item must match
the primary in size and be monochrome, and the vendored `rav1d` refuses a
`frame_size_override` frame larger than the header's `max_width` × `max_height`
(a conformance rule it did not check). `rav1d` also refuses frames beyond the
header's area itself (`frame_size_limit`), runs one thread with one frame in flight, applies no film
grain (which would copy the picture) and logs nothing. The estimate was checked
against the real peak in `decode_allocations.rs` (measured 0.6–0.7 bytes per
pixel of working memory). Decoding is serialized by the same gate.

Implementation: a GPUI-free `cayenchat-media` crate owns recognition,
loading, decoding and the application-wide `PreviewCache`; the UI runs loads
on GPUI's background executor and draws `RenderImage`s. It uses `ureq` 3
(already used by `upload`) with its resolver hook, and the `image` crate
GPUI already depends on (PNG/JPEG/GIF/WebP/BMP/ICO decoders only); AVIF uses `mp4parse` and `rav1d` (see above).
GPUI's own `img()` URL loading was not used: it has no address, redirect,
size or pixel limits and caches without a byte budget. GPUI 0.2.2's sprite
atlases never reused the space of a removed image; the vendored copy now
frees it (`vendor/gpui/PATCHES.md`), since evicted thumbnails are removed
from the atlas.

Matrix, if added, supplies its own media references (`mxc://` and
server-made thumbnails) and fetcher with its own authentication to the same
decode, cache and display layer; nothing Matrix-specific exists now, and
`MediaRef` is non-exhaustive for that reason.

Tests and measurements never contact real hosts: the HTTP loader is tested
against a local fixture server through a test-only constructor that also
allows 127.0.0.1, and the `preview-fixture` cargo feature (never used for
release builds) swaps in a fetcher that reads `images.cayenchat.test` links
from a local directory for GUI checks and `scripts/perf`.

## D019 — Native settings appearance without a GPUI migration

2026-09-27. Keep vendored GPUI 0.2.2 and its platform fixes. Pin
`native-theme-gpui = 0.5.7`, `native-theme = 0.5.7`,
`native-theme-derive = 0.5.7`, and
`gpui-component = 0.5.1`. Connector 0.5.8 and 0.5.9 use `gpui-pre` and
are incompatible with this application's GPUI types. Core 0.5.9 also changed
APIs used by connector 0.5.7, so pinning the connector alone is insufficient.
The transitive derive crate must also be pinned: 0.5.9 compiled with core
0.5.7 but made platform presets fail resolution in regression tests.
The UI now requires Rust 1.94; other workspace crates keep their existing floor.
Disable icon bundles/system-icon loading. Enable only `svg-rasterize`, because
0.5.7's icon module references that module even when default features are off.

2026-10-10 (#290): native-theme 0.5.7 is a patched copy in
`vendor/native-theme`. 0.5.7 read Windows fonts and metrics at the system DPI,
so its "logical" sizes included the display scale and GPUI scaled them again
(the settings window's text was 1.5 times too large at 150 %). The copy reads
them at 96 DPI, as 0.6.1 does; 0.6.1 itself needs the `gpui-pre` connector.
Switch back when the GPUI question in #265 allows native-theme 0.6.1 or later.

2026-11-18 (#1025): the versions a GPUI Kit migration would pin, the state of
each `vendor/gpui` patch against `gpui-pre` 0.3.12, the build errors seen and
the `gpui-component::setting` API are recorded in
`spec/gpui-kit-migration-2026-11-18.md`.

2026-11-22 (#1081): superseded by D094. The pins above, `vendor/native-theme`
and the 0.2.2 patches no longer apply to the application.

`ui::settings_theme` calls `SystemTheme::from_system()` and converts both
variants with `native_theme_gpui::to_theme()`. The connector supplies settings
palette colors; raw `ResolvedTheme` supplies the per-widget geometry, fonts,
input colors, and checkbox states that its flat GPUI theme cannot represent.
Apply this to the existing settings controls, retaining IDs, callbacks,
secret handling, text editing and IME composition. Native OS widget embedding,
a full gpui-component widget migration, keyboard focus for buttons and
checkboxes, and accessibility semantics are outside this change.

Cache both variants outside rendering. Read on opening settings and after
GPUI reports an appearance change; the saved Light/Dark choice overrides the
OS mode. AppKit reads run on the macOS main thread; Windows and Linux reads
run on GPUI's background executor. There is no polling or additional watcher.
An accent/font-only change is refreshed when settings are reopened. A failed
read restores the existing app palette. Chat pane colors/fonts are independent.

macOS reads AppKit colors/fonts and combines them with the Sonoma preset.
Windows uses system colors/fonts and the Windows 11 preset; Linux reads KDE
configuration or the desktop portal, with platform preset fallback. These
are approximations rendered by GPUI, not native AppKit/WinUI/GTK widgets.
Only fields consumed by this adapter affect controls; high-contrast mode and
assistive-technology behavior need separate native-desktop validation.

Sources: [connector 0.5.7 API](https://docs.rs/native-theme-gpui/0.5.7/native_theme_gpui/),
[connector source](https://docs.rs/crate/native-theme-gpui/0.5.7/source/),
[upstream](https://github.com/tiborgats/native-theme). Version compatibility was
also checked against the downloaded crates' manifests and source, including
0.5.8 and 0.5.9 (the website index lagged the registry).

## D020 — Standard Tab traversal in settings

2026-09-27. Settings must not capture keys for chat features. Scope the chat
draft bindings (Tab nickname completion, Enter send, Ctrl+Enter; the latter
was NOTICE until D067 made the send key a setting) to
`ChatWindow > TextInput`; they formerly matched every `TextInput`, so Tab in a
settings field dispatched a completion nobody handled and focus never moved.
In `SettingsWindow`, Tab/Shift+Tab call GPUI's `focus_next`/`focus_prev`.
`TextInput::new_settings_field` makes its focus handle a GPUI tab stop, so
order follows paint order (top to bottom) and wraps, with no manual indices.
Only text fields are tab stops; buttons, checkboxes and selectors still have
no keyboard focus (see D019).

2026-10-26 (#633): the pane follows the focus. Each focused tab stop (text
field, avatar section header) reports its painted bounds through
`focus_reveal`; `SettingsWindow` handles Tab/Shift+Tab itself and, in the
render after the field has been painted at its new place (at most two frames
after the key), moves `pane_scroll` by the least amount that shows the target
(8 px margin, nothing when it is already visible). Landing on the category list
scrolls `nav_scroll` to the selected category the same way. Nothing is
watched per frame. While the auto-join dialog (an overlay) is open, the same
step moves the dialog's own list (`AutoJoinDialog::scroll`) and never the
panes behind it.

## D021 — Settings save as they change

**Status:** Accepted

The settings window has no Save buttons. An edit is written to
`settings.json` 500 ms after the last change (text fields, choices and
toggles alike) and applied to the chat window: appearance, language and
shortcuts only when they changed, the server list only when servers changed.
Nothing reconnects; **Connect** stays as the one explicit action. (Server
text fields, new servers, passwords and the auto-join dialog are exceptions,
below.)

**Where a value is, and when it moves on (#1988).**

| State | Owner | Gets its value when |
|---|---|---|
| Being edited | the `TextInput`s (and the auto-join dialog's rows, `SettingsWindow::auto_join`) | the user types |
| Committed: choices, checkboxes, sliders | `SettingsForm::values` | the control is used, in its callback, before any write |
| Committed: a registered server's text, the auto-join list | `SettingsForm::values` | `commit_server_text` succeeds; the dialog's Save |
| Read by each write: colors, fonts, declared text items | the `TextInput`s; `snapshot_with` reads them into a temporary copy of `values` and leaves `values` as it was (switching the font theme side or split fonts does put fonts there, `stash_fonts`) | the user types |
| Saved on disk | `settings.json`; `SettingsWindow::saved` is what the window last read or wrote | `write_form` succeeds; `follow_file` (before each write and on activation) takes over other writers' changes |
| Applied | `ChatWindow::saved` | `apply_to_chat_window`, after every write attempt and reload, hands over `SettingsWindow::saved`, never `values` |

A draft's choices and host, port and display name (`sync_shown_server`,
unvalidated) are in `values` too, but the draft is not written before its
Save.

| Kind of setting | Committed | Cancel | Failed write |
|---|---|---|---|
| Choices, checkboxes, sliders | at once; written after the pause | change it back | stays committed; written by the next attempt |
| Colors, fonts and declared text items (`settings_items.rs`) | read from the field by every write, so after the pause, or with another setting's write if that comes first | type the old value back | the same; an invalid one refuses the whole write, other edits included, until fixed |
| A registered server's text | `commit_server_text` (below), valid text only; the timer and writes caused by other settings read no server text | none; closing the window drops text that is still invalid | stays committed; see "Retries" |
| A new server (draft) | its Save | "Cancel adding", or discarding when leaving | stays a draft; Save again |
| Auto-join dialog | its Save | Cancel, Escape, closing | dialog and rows stay, the committed list is put back |
| A registered server's passwords and keys | their own Save (D068), into the credential store | not saved unless saved | if the store fails, the typed text stays |
| A new server's marked passwords | the draft's Save, into the credential store once the server is registered | a discarded draft stores none | the server stays registered; see below |

A failed write leaves `SettingsWindow::saved`, and so the chat window, without
this window's unsaved changes. Changes taken over from the file are still
applied.

**Retries.** Any later write tries again. The timer's, and one caused by
another setting, write the server text committed before, without what has
been typed since. Leaving a text field or the window, closing it and quitting
first commit again (`autosave_now`, `save_before_leaving`), so text that is
valid by then is written too.

**A draft's passwords follow its registration (D068).** Its Save registers
the server first. If that is refused or fails, it stays a draft and nothing is
written to the credential store (#2006). Once registered, the marked passwords
are stored in order. Each one stored empties its field and shows as saved; the
first failure stops there, the server stays registered, and that password and
those after it stay typed.

Exceptions keep a half-finished edit from doing damage:

- (Superseded for server settings by #209 below: typed passwords are stored
  by Save only.) A typed password was stored when its field lost focus,
  closing the window or choosing another server.
- While the selected server has no host nothing is saved and the window says
  a host is needed, because saving would drop the server and forget its
  passwords.
- Invalid values (a bad port or color) are reported and not saved until fixed.
- Removing a server that was already saved asks for confirmation, since the
  removal is saved at once and disconnects it and deletes its passwords.

**Another process (#147).** The window holds a copy of the settings and
writes all of it, so a second process (an installed build beside a Test Build
without `isolated`, or a hand edit) could be overwritten with the copy's older
values. Only the window in front takes edits, so: when the window loses
activation it saves what is pending, and when it is activated again it reads
the file and, if that differs from what this window last saved, merges it into
the form, as every save does first (`spec/architecture.md`, "Settings window
saves"): only what was edited here is written over the file, and unsaved edits
and typed passwords stay (#1901, #1910, #1915, #1918). The merge covers all
settings at once (#1951). Taking over single fields one by one left every field not
listed open to the same loss. Passwords are deleted
only for servers this window itself removed, i.e. missing from what it last
saved, never for servers that only the file has. What was read back is also
applied to the chat window (theme, language, shortcuts, servers, image host,
notifications) exactly as a save would, because later saves compare with the
read-back copy and would otherwise find nothing to apply. File watching and
single-instance locks were not added. Every save, from this window or any
other place, does hold a write lock from its read of the file to its write
(`spec/architecture.md`, "Settings write lock", #1907), so another client
cannot write in between. The chat window compares the result with its own
copy, including when a second writer changes a setting back. A disabled
peer avatar or a changed icon clears the shared URL after the merge (D025).

**Server settings wait for Save (#209).** The exception to the above: the
server list and everything stored in a server profile (hostname, port,
nickname, channels, SASL, IRCv3 options, removal) are written
only when **Save** on the Connection tab is pressed (Connect also saves), so
an accidentally chosen server is never kept. Everything else keeps autosaving
and leaves the saved server list and the selected server as it is (an invalid
unsaved port does not stop it). Typed passwords are kept in memory per server
and are stored only by the Save of a draft server whose "save password" box is checked, or by a registered server's password Save button (D068); removing a server deletes the
stored secrets only on Save. Save stays available after the last server was removed,
and the IRCv3 tab shows it with the note whenever server changes are
unsaved. A note says server changes are unsaved;
leaving the window with them discards them, and a file written by another
process is not read back while they are pending. Adding a server shows only
the suggestions (`PRESETS`: `irc.ircnet.com` first, the default, then every
server on <https://www.ircnet.info/servers>), not the saved servers; choosing
one fills host and port 6667 of the new, still unsaved server, and "Cancel
adding" drops it. Editing lists only saved servers plus "Add a server…".
Removal is confirmed first and, like other server edits, applies on Save.
A failed save (settings file, or deleting a stored secret) leaves the edits
unsaved, for Connect too, so a later Save retries and nothing unsaved reaches
the autosave.

**New servers wait for Save, registered ones autosave (#634).** This
replaces the #209 rule above for servers that are already saved. A server
that is not in the saved list is a *draft*: it shows **Save** only (no
**Connect**), is never autosaved, and is registered (its passwords are
stored only by that Save, after the registration, and only if their box is checked, D068)
only when validation and the write succeed (then Save gives way to Connect);
on failure it stays a draft, and leaving the window drops it. Save and
Connect register only the shown draft; other drafts are never written. If
saving fails when the window is closed (close button, Escape, window frame)
or the user quits the app (menu, shortcut, main window close, macOS Dock;
asking and quitting are separate: every entry only asks, and the confirmed
quit, including "Quit" in the question, ends in `quit_app`, the one place
that calls `cx.quit()` for them and first runs `settings_block_quit`, so
edits made while the question was open are saved too; the action is
deferred until its dispatch has finished so the settings window can be
updated, and a settings window that cannot be asked never counts as saved.
The main window close and Dock handlers always refuse at once and hand the
request to the same deferred path, so no entry runs its own check), the close or quit is refused and
the form and the error stay for a retry; edits are never discarded without a
successful save (so while the file cannot be written the window stays open).
Quits by the system or a signal cannot be refused. A registered
server shows no Save button and saves its changes itself, including its
auto-join channels (add, delete, enable, reorder; see below), IRCv3 options,
the selected server and a confirmed removal.

The auto-join dialog is the exception to saving as you edit (#1981): its rows
are a draft, so a half-typed name never reaches the file or the channel list.
**Save** replaces the server's whole list and writes it at once (a new server
keeps it until its own Save); Cancel, Escape and closing the settings window
drop the draft without asking. A failed write keeps the dialog, its draft and
the reason, and leaves the saved list as it was. A change of the list made
elsewhere is taken into a dialog with no edit; an edited draft is kept and
wins on Save.

What the settings window saves by itself:

- Choices and checkboxes are saved with the usual 500 ms autosave.
- Text fields are *committed* when the field loses focus, the settings tab
  changes, another server is chosen, the window is deactivated or closed, the
  app quits, or Connect is pressed — not while typing, so a half-typed
  hostname is never applied. Only valid text is committed (the port is a
  number, the hostname is not empty and has no whitespace or control
  characters, as the connection requires); otherwise the saved server is left as it
  was, the text stays in its field and the reason is shown
  (`field_error`) until it is valid. A hostless registered server is never
  written (that would drop it and its passwords). A failed write is shown
  (`autosave_error`) and retried on the next edit.
- Nothing connects or reconnects: a connected server keeps its connection and
  the Connection tab says changes apply from the next connection.
- Passwords stay out of the autosave: typed passwords are kept in memory and
  stored by Save (draft) or Connect, as before; an existing stored secret is
  never overwritten by an autosave. Turning password saving off for a server
  that has stored passwords asks first, since the registered server saves the
  change, and deleting them, at once. Passwords get their own save / change /
  delete controls in a later issue.
- The window merges the file on activation and before each save (#147).
  A real name still being edited does not trigger `SETNAME` (#1918).
  Once the edit is settled the live connection follows the saved name for
  its host only. Until then it keeps its own name, including for retries,
  even if the saved profile moved to another host and back.

## D022 — Opt-in IRCv3 features and shared CAP negotiation

**Status:** Accepted

2026-09-27. Newly introduced IRCv3 features require an explicit opt-in per
server and are off for new and migrated settings (settings version 15). The
IRCv3 settings tab is their current home and names the server being
configured. This milestone exposes message tags and server timestamps
(server-time); server-time does not require message-tags, as the protocol
allows. Per-server changes are saved as they are made (D021) and take effect on
the next connection, including reconnects and retries; nothing reconnects.

CAP negotiation is shared infrastructure, not a user-facing feature: SASL
(D010) keeps working with every option off, and with no SASL and no option
the registration traffic is unchanged. Negotiation, tag handling and the
server-time representation are described in `architecture.md` (IRCv3
capabilities and message tags).

The `irc` 1.1.0 dependency (D007) is kept. Audit of the pinned source
(irc-proto 1.1.0 `message.rs`, `line.rs`, `command.rs`, `caps.rs`; irc 1.1.0
`client/mod.rs`): tags are parsed and unescaped as the specification asks,
but duplicates are all kept and `key`/`key=` differ, so `irc-core` normalizes
lookups; the library neither handles nor requests capabilities by itself;
its CAP parser guesses the subcommand position (a nickname such as `new`
confuses it), so replies are read back positionally; the line codec has no
length limit and replaces undecodable bytes with U+FFFD for the whole line,
tags included. The last point is why `message-tags` is not requested on
legacy-encoding connections; a proper fix needs a byte-level transport that
splits tags before decoding, which is out of scope here.

An old server-time never marks a line as replayed history. PR #18 had
treated server-time at least five minutes old as history (no notification or
highlight); that rule was removed when this change merged it, because it
would hide live lines when the local clock runs ahead and because a
timestamp alone does not say a line was replayed. History is still
recognized by the missing user mask and by `chathistory`/`znc.in/playback`
batches, whose references use the normalized tag reader. Bouncer backlog
without a history batch can notify like live traffic.

The `batch` capability was added later as a third opt-in (same object, no
settings version change, off when absent). It extends `ReplayTracker`
instead of adding a second tracker, requests only `batch` (never
`draft/chathistory`, event-playback or multiline, and no CHATHISTORY
requests), and keeps the rules above: only the two history types and their
descendants are history, unknown types never mute, and a timestamp still
proves nothing. Unsolicited batches on connections with the option off keep
the handling they had before (history recognized, framing lines shown);
that is compatibility, not negotiated support. Details and bounds are in
`architecture.md`.

Not included: chathistory requests, echo-message, labeled-response, account
tags, reactions, typing indicators and Matrix. Avatars through metadata
came later (D023). Later
features may become default-on or move tabs by changing their preference
default and settings row only; that migration is not implemented.

Sources: [capability negotiation](https://ircv3.net/specs/extensions/capability-negotiation),
[message tags](https://ircv3.net/specs/extensions/message-tags),
[server-time](https://ircv3.net/specs/extensions/server-time),
[batch](https://ircv3.net/specs/extensions/batch),
[chathistory batch type](https://ircv3.net/specs/batches/chathistory),
[SASL 3.1](https://ircv3.net/specs/extensions/sasl-3.1),
[SASL 3.2](https://ircv3.net/specs/extensions/sasl-3.2).

## D023 — User avatars and experimental IRCv3 metadata

**Status:** Accepted (IRC metadata: experimental)

2026-09-27; revised 2026-09-28 to a single switch.

- **Connection settings → Show user avatars** (`ServerProfile::user_avatars`,
  off by default, applies on Save without reconnecting, independent of
  image previews). Revised 2026-10-15: it moved from the application-wide
  `Appearance::user_avatars` to each server, with no shared setting, no
  "follow the common setting" state and no default for new servers. It alone
  decides, per server, whether that server's rows display avatars and
  whether their images are downloaded. The shared image cache and fetcher
  live while any server has it on and are dropped when all are off; turning
  one server off only stops its rows from asking, and loads already started
  may finish because the cache is shared by URL. Off keeps the
  compact layout exactly: no avatar column, no placeholder, no taller rows,
  no lookups, fetches or decodes. With it on, users without an avatar (or
  whose image failed) get a client-drawn default avatar (2026-09-28),
  ported from CayenChat's `defaultAvatar.js`: FNV-1a of the nickname's
  first four UTF-16 code units (as shown, case included) picks one of 8
  Okabe–Ito backgrounds, a figure color from the opposite light/dark set
  (contrast ≥ 4:1), one of 4 calyx hats and 4 eyes, 512 looks in all. It is
  an SVG rasterized by GPUI; it says nothing about identity (a later user of
  the nickname looks the same) and works for any protocol.
- **IRC avatar metadata** has no switch (the first version had a per-server
  "IRCv3 → User avatars (experimental)" option; it confused users, who
  turned it on and saw nothing while the display setting was off, and was
  removed): every connection asks a server that offers `draft/metadata-2`
  for it, and for `batch` as its prerequisite even when the server's batch
  option is off (a server that does not offer metadata gets no batch
  request from this). Receiving references downloads no image; the IRCv3
  tab only holds our own avatar (and, since D025, the separate peer
  avatar option). Files that still carry the old
  `ircv3.metadata` field load without it.
- **Occupancy applies to metadata only** (D058): avatars from CTCP AVATAR
  (D025) are tied to a user mask and the name, not to occupancies.
- **Quick icon setup on the Connection tab** (#593, 2026-10-24). Directly
  under the server selector, the "Avatar settings" disclosure row (label column; right column: a ▸/▾ mark and the state "No icon set" / "Icon set") unfolds a section that reuses
  the IRCv3 tab's URL draft (`SettingsWindow::settings.avatar_url`), image
  chooser, square selection and upload, so both tabs always show the same
  value. The row is only a fold (#602; an unsaved view state, no stored
  setting): unfolding or folding saves and sends nothing, and folding does
  not remove or stop publishing anything. Folded, one line says whether an
  icon is registered. The section has no "publish" checkbox; **Register /
  Update** (and finishing an upload started in the section) is the explicit
  act, and a notice before it says the URL goes to other users on IRC and
  an uploaded image to the external image host. It writes the existing
  fields only: `avatar_url`, `user_avatars = true` (of that server only; a
  later switch-off is respected until the next registration),
  `ircv3.peer_avatars = true` and `peer_avatar_url`, and tries the
  Metadata publish on the current connection. Editing the field publishes
  nothing. The footer keeps the ways apart: Metadata (published only when
  the server confirmed that URL; "not connected", "unsupported" and
  failures are shown as such) and CTCP AVATAR (needs Save; a reconnect is
  asked for, never done; "sharing" only when the connection answers with
  that URL, otherwise it says the old URL is still answered). The chooser is offered without an image host; its
  setup and re-authentication guidance (the same as for chat attachments)
  gets a button to the Image Upload tab, which has a way back to the same
  server's section, and nothing is uploaded automatically. The Reiwa mode
  checkbox under the section (outside the fold) edits the app-wide
  `appearance.reiwa_mode` shared with the Application tab, and is never set
  by registering.

`user_avatars` was added without a settings version change (like batch),
read as off when absent. On load, a file that still has `appearance.user_avatars`
copies it into every server that has no `user_avatars` of its own and drops
it, so the migration runs once and the old key is never written back; a
missing old value reads as off, and servers added later start off. The display layer is protocol-independent so a
future Matrix client can use it without an external upload provider.

Specification followed: ircv3-specifications `extensions/metadata.md` at
its last change, commit ef205ce (2026-05-07; repository head 9ff58d1,
2026-08-03), and the `avatar` user key of the IRCv3 registry
(ircv3.github.io `_data/metadata_registry.yml`, commit 9480443,
2026-05-21): "URL with an optional `{size}` substitution denoting the size
to load in pixels". ircv3.net itself was unreachable from the build
environment; the sources are the published repositories behind it.
Implemented: capability negotiation (after batch, never with
`metadata-notify`), `METADATA * SUB avatar`, the `METADATA` message,
761/766 for the avatar key, 770–772 and `FAIL METADATA` as diagnostics,
774 with bounded `SYNC` retries, `GET avatar` for ourselves once after
subscribing and for users who join later (bounded, below), and
`SET avatar` with or without a value to publish or remove our own avatar.
Not implemented: LIST, CLEAR, UNSUB, SUBS, `before-connect`, MONITOR-based
updates, 760 in WHOIS, channel avatars and other keys (`display-name`,
`color`, …). Details are in `architecture.md` (IRCv3 capabilities and
User avatars).

**Publishing our own avatar (2026-09-28).** The IRCv3 tab has, per server,
an avatar URL field
and explicit **Send to IRC Server** (IRCサーバに送信; "Publish" in code) /
**Remove from IRC Server** (IRCサーバから削除) buttons. The section has no
explanatory text (by the user's choice, after trying a version with an
exposure warning and hints); the warning that sending shows the URL to
everyone on the network is the Send button's tooltip. Send appears only
when connected with the capability and the typed URL differs from what the
server confirmed; Remove, at the right end in the warning color and asking
for confirmation, only when the server holds an avatar; a request in progress or a
failure is the only status line. The URL is a draft saved
with the server profile (`ServerProfile::avatar_url`, added without a
version change, empty when absent); autosave never publishes it, and it is
never republished on reconnect. Publish sends `METADATA * SET avatar
:<url>` on the server's current connection only when it is registered with
the capability negotiated; Remove sends `METADATA * SET avatar` (never
`CLEAR`, so no other key is touched). One request is outstanding per
connection; success is shown only from the server's `761`/`766` answer,
and `FAIL METADATA` (including `RATE_LIMITED` with its delay), a 20 s
timeout, a disconnect or losing the capability end it as a failure.
Requests carry session-wide identifiers so answers to earlier or abandoned
requests never confirm a later one. What the server holds is tracked
separately from the draft (`app::own_avatar`), from a single `METADATA *
GET avatar` after subscribing and from changes reported for our nickname;
changes made elsewhere are shown, not overwritten. Before sending, the URL
must pass the avatar fetch policy without being fetched
(`media::policy::publishable_avatar_url`: http/https, default port, public
host, no user name or password, no token-like query or fragment
parameter), contain no spaces or controls, be at most 400 bytes (one IRC
line) and be ASCII on legacy encodings. `{size}` is kept as typed. Turning
**Show user avatars** off changes nothing on the server.

The avatar value is a URL because the registry defines it so and metadata
carries only short text (Ergo: 350 bytes of key and value); IRC has no
upload of its own. When an image host is configured on the Image Upload
tab, an image can also be dropped on the avatar section, pasted into the
URL field or picked with **Choose Image…**. It first opens in a square
selection editor (`media::avatar_edit`, decoded off the UI thread with the
preview limits, EXIF orientation applied, kept at most 2048 px a side while
open): the selected square has a handle at each corner to resize it and
can be dragged to move it; when a drop leaves it under half of the
image's shorter side, the view shows it centered in twice its size so it
can be adjusted precisely (otherwise the whole image), **Whole Image**
starts over, and a small preview shows the result; the upload button names the
host and is the confirmation. Only the selected square is uploaded, shrunk to at most
256×256 and always encoded as PNG (D082), so a
full-resolution photo never leaves the computer. PNG, JPEG, GIF, WebP,
BMP and TIFF can be edited; HEIC/AVIF are refused with a hint to export
JPEG. A TIFF's associated (premultiplied) alpha is divided out when it is
opened (#1292), as for TIFF uploads (D109), so translucent parts keep their
colours; the wallpaper range editor opens files the same way. The upload goes through the same `ExternalUploader` as chat images
(`app::attachments::AttachmentFlow`, whose target is generic: a chat draft
or a server profile), and the returned URL replaces that server's avatar
draft if it passes the same checks and is then sent to the server at once
(users expect an uploaded avatar to be in use); if the server is not
connected the draft is kept, a line says it was not sent, and Send
remains available. "Choose Image…", dropping and pasting an image are
offered whatever the server supports (also disconnected, or on a server
without avatar metadata, so the URL can be shared with peers through CTCP
AVATAR); the image is sent to the server at once only when it can receive
an avatar (connected, capability negotiated). When
the current connection asked for avatar metadata (option and batch on when
it started) and registration completed without it being enabled, the
section says that the IRC server does not support avatars; this is an
inference from capability negotiation, not a query, and it is not shown
when the options were only turned on after connecting. A typed URL
is still sent only with the button. Without an image host the URL is
typed. A future
standard upload service (for example if soju's `soju.im/filehost` becomes
an IRCv3 specification) would be another source of that URL; the
settings section would stay as it is.

**Users who join later (2026-09-28).** The draft sends a channel's
metadata to the user who joins, not the joiner's metadata to the members
already there, and Ergo 2.19 follows it, so a later joiner showed no
avatar. A live JOIN of a user who shares no other channel with us and has
no known avatar schedules one `METADATA <nick> GET avatar` after 2 s,
unless the server announces the value meanwhile. Lookups are deduplicated
per user, at most 64 pending (further joiners are skipped with one
diagnostic), at most 8 unanswered, at most two per second, given up after
30 s, retried once after `RATE_LIMITED` (which also pauses all lookups),
cancelled when the user leaves (an answer already on its way is dropped
unless the name joined again first), moved on NICK, and never sent for
replayed JOINs, NAMES or redraws. Everything lives in the connection's
worker, so a reconnect, a removed server or an old connection generation
cannot receive answers. No periodic polling exists.

Interoperability: checked against Ergo v2.19.1 (commit 63c743a) built
from source in a scratch directory with its default configuration on
loopback (`scripts/ergo-metadata-interop.sh`,
`crates/irc-core/tests/metadata_interop.rs`); results and observed wire
behavior are in `development.md`. Ergo implements `draft/metadata-2` by
enabling its `draft/metadata-3` code: it announces other users' changes
as `761`/`766` numerics addressed to `*` instead of `METADATA` messages,
names failures `INVALID_KEY`/`INVALID_VALUE`/`FORBIDDEN` (the draft:
`KEY_INVALID`/`VALUE_INVALID`), answers a removal with `766` even when
the key was not set, sends `774 * *ALL 0` after SUB, limits key plus
value to 350 bytes without advertising `max-value-bytes`, allows 10
changes per 2 minutes, and keeps no metadata for a user without an
account after they disconnect. CayenChat accepts both spellings and treats
a numeric whose first parameter is `*` as a notification, not an answer;
`*ALL` is ignored (not in the draft). The draft does not say how a removal
is announced; a `METADATA` line without a value (as in the earlier
`metadata-notify`) or with an empty value removes the avatar. irc-proto
1.1.0 parses `METADATA` with the old metadata-3.2 client grammar and does
not know 770–774, so arguments are read back positionally. Legacy
encodings accept (and publish) only ASCII avatar URLs.

Identity policy (details in `architecture.md`): avatars are per network and
per occupancy of a nickname, delimited by message sequence numbers, so a
same-named user on another server or a later user of the nickname never
inherits an avatar, and lines from before an avatar was known show none.
Omitting an avatar is preferred to guessing.

Media: avatar URLs go through `cayenchat-media` like previews but are
recognized without a file extension (`policy::avatar_url`); safety checks,
redirects, response and decode limits, background decoding and the static
first frame are shared. `{size}` becomes 128 (`ORIGINAL_PIXELS`, one
fetch whose kept bytes serve every display size). Limits: 2 MiB response,
10 s total, sources up to 4096 px a side and 4.2 MP, decoder allocation up
to 24 MiB, centered square cropped to the slot size times the window's scale
factor, rounded up (16 px at 1×, 24 at 1.5×, 32 at 2×, 48 at 3×), and shown
at 16×16 logical px. A separate cache (256 records, 2 MiB charged at twice the BGRA bytes,
32 queued, 2 in flight) keeps avatars and previews from evicting each
other; fetches in flight are limited to 3 for avatars and previews
together, and decoding stays one at a time in the process. Avatars do not
use `upload`/`ExternalUploader` or GPUI's URL image loader.

**Diagnosis in WHOIS (#1740).** Chat rows and the member list show the
default avatar whatever went wrong; the reason is in that user's WHOIS
window only (one line, folded details, "Copy details", "Fetch again"), not
in the server's connection diagnostics. IRC core reports how asking goes
(`MetadataEvent::AvatarLookup`, both routes, with the time a rate-limited
lookup is asked again), and the UI keeps it per network, name and route
(dropped when the user leaves or on a new connection, moved on a rename).
The image is diagnosed only if the user holding the name gave its URL: a
CTCP picture kept from before (D058) is shown but its loads are not
reported. The current image state is the image cache's for the size the
window draws. The cache is shared by URL, but the last attempt and failure
are recorded only for rows and WHOIS windows that requested a pending
image (up to 32 distinct waiters per size and URL). A cache hit never
copies another user's attempt or failure into their history. A retry
on opening the window preserves their previous failure. A
CTCP query out across a rename is still waited for under the new name; a
`WHO` out then is given up and said so.
All is memory only and bounded (2048 names per network, one picture's
history each). Silence is
"no reply", never "no avatar", and neither URLs nor server or library
messages are shown or copied. "Fetch again" drops the
URL's cached image and loads it under the same policy and limits, and also
sends the CTCP AVATAR query where it could before; there is no manual
metadata `GET`.

## D024 — Opt-in server password without TLS

**Status:** Accepted

2026-09-28 (issue #23). A bouncer such as ZNC on the user's own LAN or VM
often has no TLS listener and authenticates with `PASS user/network:password`;
D010's TLS requirement made it unreachable, while LimeChat connects to it.
Each server profile gets **Send the server password without TLS**
(`ServerProfile::allow_plaintext_pass`, `ConnectionConfig::allow_plaintext_pass`).
It is off by default and read as off when absent, so it was added without a
settings version change. Turning it on asks for confirmation in a warning
dialog; while on and TLS is off, the settings show a persistent warning. It
only relaxes the server PASS check: SASL PLAIN still requires TLS.

Loopback or private addresses are not allowed automatically: a hostname does
not prove the network is trusted, and plaintext credentials should never be
sent without the user having chosen it.

## D025 — Peer avatars with KVIrc's CTCP AVATAR (URL only)

**Status:** Accepted (experimental)

2026-09-28. Most IRC servers do not offer `draft/metadata-2`, so avatars
(D023) only worked on a few. KVIrc has exchanged avatars between clients
since 3.0 with CTCP AVATAR; CayenChat follows its protocol instead of
inventing a command, so it works between CayenChat users and, where
possible, with KVIrc users.

Wire format (KVIrc 5.2 `doc_ctcp_avatar.html`; source on master,
`KviIrcServerParser_ctcp.cpp` `parseCtcpRequestAvatar`/`parseCtcpReplyAvatar`,
`KviIrcServerParser_numericHandlers.cpp` WHO reply,
`KviIrcConnection.cpp` login and `libkviavatar.cpp` `avatar.notify`/`avatar.query`,
checked 2026-09-28):

- Mark: the realname starts with ETX (0x03), an ASCII digit `0`–`7` and
  SI (0x0F); bit 2 of the digit means "has an avatar" (bits 0 and 1 are
  KVIrc's gender). KVIrc sends `\x034\x0f<realname>` and may add its
  nickname color tag after the mark.
- Query: `PRIVMSG <nick> :\x01AVATAR\x01`. KVIrc sends it when a WHO
  reply shows the mark on a user without an avatar.
- Answer: `NOTICE <nick> :\x01AVATAR <file> <gender>\x01` with `M`, `F` or
  `?`; without an avatar `\x01AVATAR \x01`. `avatar.notify` announces
  `\x01AVATAR <file>[ <size>]\x01` or `\x01AVATAR\x01` by NOTICE to a
  nickname or channel. `<file>` is an `http(s)` URL or a local file name
  that the receiver fetches with DCC GET (spaces as `\040`).

What CayenChat does:

- **IRCv3 → Peer avatars (CTCP AVATAR, experimental)**
  (`Ircv3Preferences::peer_avatars`, per server, off by default, added
  without a version change). It turns on receiving and the possibility to
  share; it needs no capability. Display and downloads still follow only
  **Show user avatars**.
- **Sharing is explicit and separate from the server.** "Share with Peers"
  copies the current draft, after the same checks as publishing
  (`publishable_avatar_url`, one line, ASCII on legacy encodings) and no
  `{size}` (KVIrc would request it literally), into
  `ServerProfile::peer_avatar_url`. Changing the server's own avatar (the
  draft or an upload) to anything but the shared URL stops sharing
  (`stop_sharing_if_avatar_differs`), so peers are not left with the old
  picture; the new one is shared only by choosing "Share with Peers" again.
  "Stop Sharing" clears it, and so does turning the option off, so turning
  it on again shares nothing until chosen. "Send to IRC Server" (metadata)
  is unchanged and independent.
- **Telling askers of a change**: users who sent us a private CTCP AVATAR
  query are remembered per connection (256, only while they share a
  channel with us; dropped on QUIT or leaving, followed on NICK, empty after
  reconnecting). When the shared URL changes or stops, each is told with a
  private `NOTICE <nick> :\x01AVATAR <url>\x01` (`\x01AVATAR\x01` to remove),
  one per two seconds, only the latest state (a user already holding it is
  skipped). Never a channel NOTICE (KVIrc's `avatar.notify` to a channel):
  clients without CTCP AVATAR would show it. Receivers already take a
  private NOTICE from a channel mate over an earlier answer. Sharing first
  started while connected reaches nobody, as no query was invited by the
  realname mark; the reconnect line covers that.
- **Advertising**: only with the option on and a URL shared, the `USER`
  realname becomes `\x034\x0fCayenChat`. The realname is sent at
  registration, so the mark changes only on the next connection; the tab
  says "Reconnect to update the avatar mark in your real name." while the
  connected server's mark (or whether peer exchange is on at all) differs
  from the settings. The URL answered to queries follows Share/Stop at once
  on the current connection (`Connection::share_avatar`).
- **Answering**: a private `\x01AVATAR\x01` from a user is answered with
  `NOTICE <nick> :\x01AVATAR <url>\x01` only while a URL is shared; no
  gender field is sent (KVIrc reads it as unknown). At most one answer per
  user per minute and five per ten seconds. Channel queries, replayed
  history, our own echoes and queries while nothing is shared get no
  answer. We never offer a file.
- **Discovery** is bounded and targeted. NAMES carries no realname and
  `extended-join` is not negotiated. Marks are read from WHOIS (311) and
  WHO (352) replies, including ones the user asked for, and a user who
  speaks live (channel or private message) while sharing a channel with us,
  and about whom nothing is known, is looked up once with `WHO <nick>`.
  Only users showing the mark are queried. No channel-wide WHO, no query to
  unmarked users, no polling. Lookups and queries are deduplicated per user
  until they leave, queued up to 32 (further ones skipped with one
  diagnostic), sent one every 2 s with at most 4 outstanding, given up
  after 30 s, paused 30 s by `263 RPL_TRYAGAIN`, and never re-asked after
  a timeout. Our WHO replies, their end and `401` for our probes stay out
  of the server log; a WHO the user types for a nickname we are looking up
  at that moment is also absorbed (rare, accepted).
- **Receiving**: a CTCP AVATAR NOTICE (answer or announcement) is used only
  from a user present now, as the server names them: to us from someone
  sharing a channel, or to a channel from one of its members; never from
  replayed history, ourselves or a server. The first parameter must be an
  `http://` or `https://` URL (quoted empty, empty, file names, escapes,
  other schemes → the user has no usable avatar and a known one ends); the
  second field (gender or size) is ignored. The URL is untrusted text like
  a metadata value: the media layer applies the avatar URL policy, fetch
  limits, redirects, validation, decoding limits and cache (D023). No DCC
  GET/SEND is sent or accepted and no DCC code exists.
- **Identity** (changed by D058, 2026-10-19): a peer avatar is not tied to
  an occupancy. It is remembered by user mask `nick!user@host` (loosened)
  and per network in memory, and shown on every line of the name, earlier
  ones included. The per-connection tracking (moved on NICK, a lookup in
  flight for the old name absorbed but not used, ended on QUIT or leaving
  the last shared channel) now only decides who is asked. Metadata keeps
  the application's occupancy policy.
- **Metadata wins**: peer pictures are reported as their own event
  (`Event::PeerAvatar`) and metadata's events pass through untouched; the
  application shows the metadata avatar where it applies and the name's
  peer picture otherwise. `irc-core::peer_avatar` only notes metadata, so a
  user with a metadata avatar is not queried.
- CTCP AVATAR traffic makes no chat row, unread mark, highlight,
  notification or preview. With the option off, CTCP AVATAR is never
  answered and is shown like other CTCP (D029), for example
  `CTCP AVATAR request from kv (not answered)`.

- **ISO-2022-JP and the textual mark (#409).** KVIrc's mark needs SI
  (0x0F), which ISO-2022-JP cannot carry (`encoding_rs` receives it as
  U+FFFD and sends `&#65533;`), so a mark may arrive broken or a leading
  `4` may show. (1) On connections in ISO-2022-JP CayenChat does not add
  KVIrc's mark (`ConnectionConfig::advertises_avatar` is false, for `USER`
  and `SETNAME`); the shared URL is still answered to queries, and the
  "reconnect" hint follows the same rule. (2) When receiving, a realname
  that starts with the 9 printable ASCII characters `\x03<digit>\x03`
  (backslash, `x`, `0`, `3`, a digit, backslash, `x`, `0`, `3`; not
  control characters; exact case) with the fours place set in the digit
  (4–7) also counts as "has an avatar", in addition to KVIrc's mark.
  `without_mark` strips either, so CayenChat's own WHOIS and `SETNAME`
  displays do not show it. It is receiving only: CayenChat never adds it;
  a user who wants it types it at the start of the real name (Tiarra:
  `name: \x034\x03Name`). Other clients show the characters, and KVIrc
  does not recognize it; this is a CayenChat-only convention and
  accepted. A realname that happens to start with it costs one query,
  within the existing probe bounds. (3) Discovery by speaking or WHOIS is
  not reliable enough to check a mark by hand (issue #409 report), so the
  WHOIS window shows the user's avatar when one is known and has a "Get
  avatar" button, enabled when the 311 real name carried a mark
  (`WhoisInfo::avatar_mark`) and the server exchanges avatars. It sends
  one CTCP AVATAR query even if the user was asked before; it goes
  through the same queue (spacing, bounds, one query per user), and only
  for users who share a channel with us. D057 adds an invisible mark that
  CayenChat itself sends on ISO-2022-JP.

- **Receiving KVIrc's mark on ISO-2022-JP, and asking back (#668).** A
  UTF-8 client sends KVIrc's `03 '4' 0F`; a connection in ISO-2022-JP reads
  the SI as U+FFFD, so `03 '4' U+FFFD` counts as KVIrc's mark too:
  `advertises_avatar` (fours place of the digit, as before) and
  `without_mark` accept it, whatever the connection's encoding (where SI is
  readable it never becomes U+FFFD). Separately, a user who sends us a
  private CTCP AVATAR query speaks the protocol even when their mark did not
  reach us (a bouncer dropped it), so they are queried once too, through
  the same queue (one query per user until they leave, `MAX_QUEUED_PROBES`,
  `PROBE_INTERVAL`, `MAX_PROBES_IN_FLIGHT`, timeout, `MAX_PROBED_USERS`),
  only when they share a channel with us and have no metadata avatar. Not
  asked again if they were already queried or answered, so two such clients
  do not keep asking each other. The invisible mark of D057 stays: a user
  who shares nothing queries nobody, so it is how a sharing ISO-2022-JP user
  is found.

Interoperability: verified against wire-accurate fixtures written from
KVIrc's source (realname mark, query, `M`-suffixed answer, empty answer,
file-name answer, channel announcement); not tested against a running
KVIrc. irc-proto writes our query as `PRIVMSG <nick> \x01AVATAR\x01`
(no `:` before a single-word last parameter), which is the same message.
Known limits: KVIrc finds a CayenChat user only when a WHO reply shows it
our realname; KVIrc accepts our answer's URL
but applies its own image limits; users who never speak and are not
WHOISed are not discovered; `{size}` is not shared. IRCnet's 352 carries a
server ID before the realname, and bouncers (Tiarra) do not pass 042
(RPL_YOURID) on, so a realname without a mark as it is gets a first word of
the ID's shape skipped and is checked again (on an RFC server a realname
`1ABC <mark>` costs one extra query, accepted). Some bouncers append
`@network` to the name in 315 and 401; it is matched before the `@`. The observations behind these choices (IRCnet's
352, a raw KVIrc mark on IRCnet, how KVIrc and LimeChat read it, bouncers'
realnames) are recorded in Japanese in
`spec/avatar-mark-research-2026-10-19.md`.

## D026 — Protocol-neutral message identity

**Status:** Accepted

2026-09-28. Retained messages carry the application's own identity (the
arrival `sequence`), the source's timestamp and native identifier when it
supplied them, and a provenance (`Live`, `Replayed`, `Requested`), so
history requests, reconnect recovery and echo reconciliation can
recognize overlap. The IRC `msgid` is stored as an opaque
`model::NativeMessageId`, never as the universal identity: most IRC lines
have none, and another backend (for example a future Matrix event ID) has
its own identifier with its own scope. Logs are never re-sorted by
timestamp. Duplicate suppression is per conversation and bounded (512
keys, forgotten with the conversation); a fingerprint fallback only drops
history, never a live line, because it is not collision-free. No
persistent deduplication and no Matrix-specific fields. Details in
`architecture.md` (Timeline items).

## D027 — Recent channel history with draft/chathistory

**Status:** Accepted (experimental)

2026-09-28. A per-server IRCv3 option (off by default, no settings version
change) requests `draft/chathistory` and asks for `CHATHISTORY LATEST
<channel> * min(50, server limit)` when we join a channel. The
specification (ircv3-specifications `extensions/chathistory.md`, commit
9f65105, 2026-05-14) says a client that negotiates the capability should
no longer get automatic playback, so negotiation and requests come as one
feature. CayenChat's own requirements, not the specification's: `batch`
must be acknowledged first (replies are recognized by their batch), and
`server-time` and `message-tags` (UTF-8 only) are requested with it as the
specification's "full support". event-playback, echo-message and
labeled-response are not needed and not requested.

Replies are consumed whole in the connection worker, reported once when
the batch ends, and appended by the application in processing order (D086)
as requested history, which never notifies,
highlights or marks unread and is not shown in the combined subwindow.
One request at a time, 50 lines asked, 100 kept, 64 channels queued, 30 s
timeout. Older pages, gap recovery on reconnect, private-message history
(TARGETS) and persistence are separate future work. Details in
`architecture.md` (Channel history); Ergo results in
`development.md`.

## D028 — Dedicated private conversations

**Status:** Accepted

2026-09-28. Private messages get their own conversations instead of the
server log. `model::Conversation` gained one concept, `ConversationKind`
(`Channel` or `Private { peer_key }`), so the application and UI work on
conversations and timeline items rather than IRC targets; the server log
stays separate. The peer key is supplied by the protocol adapter (IRC:
RFC 1459 case-mapped nickname) and scoped to one network. NOTICEs open no
conversation (services and bots), NICK renames without ever merging two
conversations, QUIT marks a boundary, accounts are not used, and at most
100 private conversations exist per network. No protocol framework was
added: IRC routing rules live in the UI's event adapter, and a future
backend would create conversations of the same kinds with its own keys.
Details in `architecture.md` (Conversations).

## D029 — Answers to common CTCP queries

**Status:** Accepted

2026-09-28. Until now only CTCP AVATAR (D025) was handled. Other CTCP
requests (`PRIVMSG alice :\x01VERSION\x01`) got no answer, showed up as
raw server lines with control characters, and in channels even became
chat rows. Other clients expect PING, VERSION, TIME and CLIENTINFO.

`irc-core::ctcp::CtcpReplies` (per connection, in the worker) handles every
CTCP PRIVMSG or NOTICE except ACTION, and except AVATAR while peer avatars
are on (`peer_avatar` sees it first):

- **Answered** only when the request is private, live, from a user and not
  our own echo, by `NOTICE <sender>`: PING echoes its argument (not
  answered above 128 bytes or with an inner 0x01), VERSION
  `CayenChat <version>`, TIME the local time
  (`Mon Sep 28 12:34:56 2026 +0900`), CLIENTINFO
  `ACTION [AVATAR] CLIENTINFO PING TIME VERSION` (AVATAR only while peer
  avatars are on).
- **Not answered**: DCC and AVATAR while peer avatars are off, and tags
  that are not plainly spelled. (Amended 2026-10-16, below: USERINFO,
  FINGER, SOURCE, ERRMSG and unknown tags are now answered.) Channel requests (STATUSMSG `@#chan` included) are never
  answered: one request can reach a whole channel of clients, and
  answering is what floods.
- **Shown** as one server line: `CTCP VERSION request from bob`,
  `CTCP TIME request from carol to #test (not answered)`,
  `CTCP VERSION reply from bob: irssi 1.4` (formatting and controls
  stripped, cut at 200 characters). Never a chat row, private message,
  mention, unread mark or notification. Replayed history, our own echoes
  and CTCP to other targets are dropped silently, and requested channel
  history (D027) leaves CTCP other than ACTION out.
- **Rate limit** in the style of D025: requests (answered or only shown,
  channel ones included) at most five per ten seconds in total and two per
  user; past that, one line
  `Too many CTCP requests; ignoring them for now (…)` at most once per ten
  seconds, and nothing else. Replies are shown under a separate
  budget of the same size, so a reply flood cannot stop answers. Together
  with AVATAR answers we send at most ten CTCP NOTICEs per ten seconds.
- **No privacy setting for VERSION.** The `USER` realname is already
  `CayenChat` and visible to everyone through WHOIS/WHO, and the answer
  has no OS, architecture, host or library names, so a switch would hide
  only the version number. TIME reveals the time zone offset, which is the
  behavior users of other clients expect; a setting can be added later if
  asked for. (Amended 2026-12-21, below: an opt-in adds the OS, CPU type and
  build.)

**Amendment 2026-10-16 (issue 427): more answers, `/ctcp` and `/ping`.**

- **More answers**, same rules (private, live, from a user, rate-limited):
  USERINFO `CayenChat user`, FINGER `CayenChat user` and SOURCE
  `https://github.com/koshian/cayenchat` are fixed public text. There is no
  setting for a custom USERINFO/FINGER text yet, and no OS login name,
  host, terminal or idle time is ever read or sent. ERRMSG echoes its query
  (`ERRMSG <query> :No error`; no query: `ERRMSG ERRMSG :No error`; not
  answered above 128 bytes or with an inner 0x01), and an unknown tag that
  is plainly spelled gets `ERRMSG <TAG> :Unknown query`. Replies are NOTICEs
  and a NOTICE is never answered, so ERRMSG cannot loop. DCC is still
  shown and never interpreted, answered or acted on. CLIENTINFO lists
  `ACTION [AVATAR] CLIENTINFO ERRMSG FINGER PING SOURCE TIME USERINFO
  VERSION`, exactly what is answered.
- **`/ctcp <nick> <command> [arguments]`** sends `PRIVMSG <nick> :\x01…\x01`
  to a user (not a channel). Refused before the wire: an invalid nick or
  tag, ACTION (use `/me`), DCC, AVATAR (follows the peer avatar setting),
  arguments over 200 bytes or with any control character (0x01, CR, LF,
  NUL), and anything while registration is not finished. The reply arrives
  as the usual `CTCP VERSION reply from bob: …` server line.
- **`/ping <nick>`** (and `/ctcp <nick> PING` without arguments) is a CTCP
  PING, no longer the raw server `PING` (`/raw PING …` still sends that).
  The request carries a per-connection random token. A NOTICE from the same
  nick (case-mapped) to us whose argument is exactly that token is shown as
  `CTCP PING reply from bob on <server>: 12.3 ms`, measured with the
  monotonic clock; any other reply (other nick, other token, to a channel,
  a repeat, or after the timeout) is only shown as a plain reply, not a
  measurement. A ping without a reply is reported after 30 seconds
  (`CTCP PING to bob on <server> timed out …`) and dropped; at most one
  ping per nick and eight pings wait at once. Pending pings live in the
  connection's worker, so a disconnect discards them silently.
- **Pacing**: requests we send share the incoming limit (five per ten
  seconds, two per nick); past it nothing is sent and the log says so. All
  of this runs in the worker, so an unanswered ping blocks nothing.

Checked against Ergo 2.19.1 (the pinned local server of D023's interop
check), whose default channel modes include `+C` (no channel CTCP): answers
arrive as sent, and a flood from three users got five answers, at most two
each, one refusal line and no disconnection. Not checked against other
servers' flood limits; ten NOTICEs per ten seconds is below the defaults of
common servers.

**Amendment 2026-12-20 (issue 1757): `/ctcp` to our own nick.** The request
came back from the server under our own nick and was dropped like an echo,
so only the PING timeout showed. A request to ourselves (case-mapped) is now
answered in the worker with what others would get, shown as the usual reply
line, and nothing is sent: with `echo-message` a returning copy cannot be
told from the echo, and answering both would double every line. A timed PING
still goes to the server; its first return from ourselves to ourselves is the
round trip and a second copy is dropped.

**Amendment 2026-10-19 (issue 497): CTCP lines also in the combined log.**
Every CTCP line (requests, replies, round trips, timeouts, refusals and
"not sent" notes; `Event::CtcpLine`, not `Event::ServerLine`) stays in the
server log and is also shown in the combined subwindow as
`[network] text` in the configurable system message color (the former
"channel event" color; same setting key and defaults, only the name
changed). They are still never chat rows, unread marks, highlights or
notifications. `AppState` keeps the newest 200 such lines across networks
for the combined log; a double-click on one opens that network's server log.

**Amendment 2026-12-21 (issue 1777): opt-in detailed VERSION.** To tell
which binary runs where (several test machines, development builds of one
version), "Send detailed version information in CTCP VERSION replies"
(`Settings::detailed_ctcp_version`, one application-wide switch on the
Application tab) is off by default, also for settings saved without it, and
the default reply stays `CayenChat <version>`. While on, the reply is
`CayenChat 1.3.0 (macOS aarch64; release; f0f087320897; build 1234)`:

- the OS name, and the CPU type the binary was built for (an x86_64 binary
  emulated on Windows ARM says x86_64);
- `release` or `debug`;
- the commit, cut to 12 characters, and the CI run number
  (`CAYENCHAT_BUILD_NUMBER`, else `GITHUB_RUN_NUMBER`, at build time), each
  left out when the build had none.

These come from the `build-info` crate (as `irc-core::build_info`), which the
About windows and the translation daemon's `status` read too (#2135).
No OS version, host name or library is sent. It is an exception the user
chooses; everything else above (private live requests only, rate limit)
is unchanged, and the settings hint says that anyone who asks gets these.
Switching it applies to open connections at once; the headless daemon
follows the saved value.

## D030 — Older channel history pages on scroll

**Status:** Accepted (experimental)

2026-09-28. With the same per-server chathistory option (no new setting),
scrolling a channel's main log to within five rows of its oldest line asks
for one older page, `CHATHISTORY BEFORE <channel> <reference> <n>`
(specification: ircv3-specifications `extensions/chathistory.md`, master
`9ff58d1`). Only a user's scroll triggers it; nothing is fetched because a
channel is open, and there is no timer. One page per conversation at a
time; `n` is 50 lowered by the server's `CHATHISTORY` limit and by the room
left under the 2,000-line log bound, so the whole history is never fetched
automatically and the bound still holds.

The reference is the oldest identified line near the top; `msgid=` is
preferred over `timestamp=` because it is exact, within the server's
`MSGREFTYPES`. Paging ends for the session on an empty reply,
`draft/chathistory-end`, a page adding nothing new, or a failure, so the
same request is never repeated by scrolling; a new session resets it.

Pages are prepended with sequences counted down from 2^62 while ordinary
messages count up from it: logs stay in ascending sequence order, which
`LogList`, previews and avatars rely on, without renumbering or re-sorting
anything shown. The viewport keeps its top row by sequence and pixel
offset, so row heights above it do not matter. Overlap is removed with a
temporary filter over the top of the log plus a read-only check of the
conversation's recent keys; older pages are not recorded in the
conversation's 512-key filter.

The application API is protocol-neutral: `request_older_history` returns a
request number, the oldest line's native identifier and source time and a
limit; the answer is `insert_older_history(conversation, request, lines,
beginning)` or `older_history_failed`. A Matrix backend would answer the
same calls from its room timeline's back-pagination and ignore the
reference in favor of its own pagination token. Private conversations,
reconnect gap recovery and persistence are separate future work. Details
in `architecture.md` (Channel history).

## D031 — Reconnect gap recovery

**Status:** Accepted (experimental)

2026-09-28. With the same per-server chathistory option (no new setting;
off means no recovery), a channel that was joined when a connection with
history ended asks, on its first join after the reconnect, for `CHATHISTORY
LATEST <channel> <reference> <n>`: the most recent lines after the newest
message received before the cut (specification as in D030).

- **LATEST with a reference rather than AFTER.** Both return lines after
  the reference; they differ only when the gap exceeds one reply. LATEST
  keeps the newest part, which joins up with the live lines the user is
  reading; AFTER would leave the hole next to them. One request per
  channel; no automatic pagination through a long gap. A full reply
  without `draft/chathistory-end` adds one activity line saying messages
  may be missing.
- **Reference.** msgid when the server accepts it, else the server time
  minus 5 s for clock skew (the specification suggests 1–10 s), relying on
  the duplicate filter for the overlap. Never display time or arrival
  order. No reference, no recovery: the join behaves as before.
- **Placement.** Superseded by D086: missed lines are appended in
  processing order (after the disconnect and rejoin lines), through the same
  duplicate filter as recent history; logs are never re-sorted.
- **Lifetime.** The earliest unanswered cut is kept across failed
  attempts; a part, a reset, or a session that joined without history
  drops it. State is one point per conversation in `app` and the list in
  `ConnectionConfig`; the worker keeps it only until each channel's first
  join. No timer.

A Matrix backend would supply missed timeline items through the same
insertion (its sync gap handling decides what is missing); the resume
point's reference is IRC's concern and is not a generic sync token.
Private-message recovery, persistence and echo-message reconciliation are
future work. Details in `architecture.md` (Channel history).

## D068 — Passwords are saved on request; unsaved ones are asked for, never kept (#635)

**Status:** Accepted

Replaces the per-server "save passwords" checkbox and the part of D010 and
D021 that stored typed passwords with Save of the server.

- **Settings.** The screen follows whether the server is registered (saved
  in the settings), not whether the password is saved. A **draft** server
  (new, not yet saved) shows each password as a field and a **Save password**
  box (off). A checked box writes nothing by itself: the server's own Save
  registers it first and only then writes the typed password of each checked
  box to the credential store that is currently selected (D014), notes it
  saved and empties the field, so a refused or failed registration stores
  nothing (#2006). A password that then cannot be stored stays typed beside
  the registered server's password **Save**. With the local file, checking
  the box asks once because the file is unencrypted. A discarded draft leaves
  nothing behind. A **registered** server shows a field with **Save** while the
  password is not saved, **Saved** with **Change** and **Delete** once saved,
  and an empty field with **Save** and **Cancel** while changing. Its
  autosave never writes a password. A saved value is never shown again.
  The typed passwords of the other servers are kept per server like the
  fields. **Save** and **Delete** of a registered server act at once. A failed save or delete is reported, stops the
  save, and leaves what was stored and what was typed. When the store took a
  Save or Delete (also of a SASL key) but the settings file could not note it,
  that is reported as a failure and the screen keeps what it showed before, so
  doing the same again records it (#2014). The shown public key still follows
  the store: a stored key shows its own, a deleted key shows none. The store is
  read and written on the UI thread at the moment of the action, like the
  upload tokens (a slow store can stall the UI as it does there; moving the
  store off the UI thread is one app-wide design, #640). A saved password
  shown as saved is used as saved: an unfinished change is dropped, from the
  field and the draft, when another server is selected. A save of the
  settings writes only the checked passwords of a draft it has registered and
  never reads the store; an unsaved typed password is used by Connect from that form and
  dropped with the window. Whether a password is shown as
  saved comes from a note in the settings file (`server_saved`, `sasl_saved`
  of the profile; the old `remember_passwords` counts as both until one is
  changed), never from reading the store: opening settings, picking a server
  or adding one must not read the credential store, since a system store may
  ask the user for permission then. The note is set by Save and Delete and by
  the dialog's save box, and corrected when a connection reads a noted
  password and finds it gone. A stored value the note lacks is not looked
  for (see the next rule). An open settings window takes over the notes in
  the file before it saves, so a save made there never writes back a note a
  connection changed meanwhile. An import clears the notes (and the upload token note, #970), as the passwords
  do not travel. A note can differ from the store (a store emptied
  elsewhere); Connect then asks for the password. A correction made by a
  read changes only the chat window's copy of the settings; the file is not
  written on a read. A channel-key read also marks the profile pending. A
  connection's password read does not (#1912): another client sharing the file
  may save the password again before this one writes its settings, and the old
  correction would remove that client's note. Recording a write to the store (a password saved in the dialog, a
  key saved on JOIN) is written at once, with the pending notes. The settings
  window lays the pending notes over what it reads from the file, and its next
  save (`commit_settings`) writes them, and after a restart the notes are corrected again
  by the next read (channel keys: the first scan). Removing a server deletes
  the passwords noted as saved.
- **The store is touched only when the note says saved, or on request.**
  A connection (launch, tree, reconnect, Connect in settings) reads the server
  password only if `server_password_saved()` and the SASL password only if
  SASL is on and `sasl_password_saved()`; otherwise it does not call the
  store and treats the password as not saved (SASL is asked for in the
  dialog). Removing a server deletes only the passwords noted as saved. The
  other touches are the user's own: Save and Delete in settings and the
  dialog's save box. On macOS every secret sits in one Keychain item, so any
  read can make the system ask for the login password. A note that is wrong
  (false while a password is stored) is not repaired by reading; 464, a SASL
  failure or the dialog recover from it. The old `remember_passwords` counts
  as noted.
- **Connection time.** A reconnect, a connection started at launch or from
  the tree, and a registration refused with 464 read the saved passwords and
  open one dialog per server for the ones the connection needs and the store
  lacks: the SASL password when SASL is on; the server password when the last
  connection sent one, or when the server answers 464 (so a server is never
  asked for one without a reason, and a wrong saved one is asked for again).
  Each field has "Save this password", off by default; only the checked ones
  are stored. Cancel drops the attempt and sets the server as ended by the
  user, so the retry timer and wake-up leave it alone until Connect; a
  reconnect loop never reopens the dialog. A connection that needs nothing
  gets no dialog.
- **Launch (#648).** Nothing reads the credential store before the chat
  window is drawn: creating the window only lists the servers marked
  `connect_on_startup`. A server not marked is read when the user connects it
  (tree, Connect). A marked one gets a "Connecting…" line in its
  server log first, its status shows "connecting" (status line, and "…" in
  the tree), and only after the first frame has been drawn the same path as
  the connect path reads the server and SASL passwords and the channel keys. A read that
  fails is treated like an empty store: the dialog asks, and the saved
  passwords and their notes are left alone. Cancelling the dialog ends the
  "connecting" status (the server shows as disconnected); a configuration that is unusable raises the
  error and opens that server's settings. Startup does not migrate credentials.
- **Memory.** `ServerSession::active_config` is kept without passwords
  (`ConnectionConfig::forget_secrets`, `zeroize`); only the fact that a server
  password was used is remembered. Typed dialog fields are emptied when the
  dialog closes. A `String` drop does not guarantee erasure and the IRC
  library keeps its copy of the server password in its `Config` while the
  connection lives; that remains, and is the accepted limit.
- **Refusals.** A 464 and a SASL failure (902, 904 and the like,
  `ConnectionRefusal::SaslFailed`) open the dialog instead of the error notice (D063); the
  refusal stays in the server log and nothing reconnects by itself, so only
  the user's answer tries again. The password that was refused is not read
  from the store again: the server password for 464, the SASL password for a
  SASL failure. Only the refused side is asked for: a 464 shows the server
  password field alone, a SASL failure the SASL fields alone. The line says
  what is wanted: "The password seems to be wrong" when a server password was
  sent and refused (saved or typed), "Enter the server password" when none
  was sent, "The SASL account or password seems to be wrong" for a SASL
  failure, and the general line when only the SASL password is wanted before
  a failure. Cancel is the usual Cancel. Other refusals (UTF8ONLY, a ban,
  465) keep the error notice.
- **The other password after a refusal (the one exception to "no unsaved
  password is kept").** The other side is the value the refused connection
  sent, so the user is not asked again for what was already typed. This
  holds also when it is noted as saved: it can be a correction typed without
  saving, and the stored value the wrong one it replaced (#1868). The store
  is read for it only if none was sent. `ServerSession::sent_secrets` holds
  the server and SASL passwords a connection sends, from its start until it
  registers or ends. A refusal hands them to the dialog's configuration;
  every other end drops them: registration, a disconnect or refusal that is
  not answered by the dialog, a manual disconnect, and Cancel (which also
  clears the dialog's configuration). Ordinary reconnects still start from
  `forget_secrets`. Accepted limit: a password saved in settings while a
  connection is opening is not picked up for its other side; if the old one
  is then refused, the dialog asks.
- **The SASL account.** Every dialog with a SASL password field (before a
  failure too) also has an account field, filled with the profile's
  `sasl_username` and checked like the settings window's (the connection
  configuration's validation). The account is no secret: the corrected name
  is written to the profile's `sasl_username` and to the session's
  configuration at once when the dialog is answered, and an open settings
  window takes it over unless it edited the field itself. Only the account is
  changed, in the file as read at that moment, so another client's saves are
  kept (#1880). The file is left alone if the account there, or where the
  connection being made sends it, differs from this window's copy.
  A server the file does not hold (the file was moved away, or another
  client removed the server, while the dialog was open) is not added again
  from this window's copy (#1894): the corrected account is used by
  this run's connections, and the user is told it was not saved. The notes
  of saved secrets do not make the file again either.

## D070 — Showing settings never reads the credential store; the upload token has a note (#642)

2026-10-27. Reading the store can make the OS ask the user for a permission
(the macOS Keychain), so it is read only when the settings file notes a
secret as saved, or when the user acts on it (saving or deleting it, an
actual upload). Showing it is never a reason. The same rule as D068
(passwords) and the channel keys (#643).

- **The note.** `image_upload.token_saved` lists the providers whose token
  is noted as saved. Saving the token adds the provider, deleting removes it;
  when the store call fails, the note stays as it was. The settings window
  shows "connected" from the note alone (`refresh_upload_account` does not
  call `contains`/`get`).
- **A note that disagrees with the store is corrected where the store is
  read anyway**, in `configured_uploader` at the next upload: no token for a
  noted provider gives the usual "no account" guidance and removes the note;
  a token for an unnoted provider is used and noted. There is no screen or
  action only for repairing notes. An unnoted token the user does not
  upload with only shows "not connected" until it is saved again, which
  overwrites it.
- **Older files.** A file without `token_saved` gets the configured
  provider noted as saved on load, without asking the store; a wrong guess
  is corrected by the first upload.

## D067 — Send key for normal messages is a setting; optional NOTICE key (#583)

2026-10-24. Replaces the fixed Enter = `PRIVMSG` / Ctrl+Enter = `NOTICE` of
D020's chat bindings, because people used to Ctrl+Enter as "send" elsewhere
sent NOTICEs by mistake.

- **Setting.** `Settings.send_key` (`enter` default, `ctrl_enter`,
  `double_enter`), on the Keyboard page (shown on macOS too). Files without
  it read as Enter. Applies from the next key press after saving.
- **Exclusive.** Only the chosen operation sends a normal message from the
  chat draft; the other combinations send nothing. Ctrl+Enter stays Ctrl on
  macOS (no Cmd+Enter). `/notice` is unchanged.
- **Optional NOTICE key.** `Settings.notice_key` (`off` default, `ctrl_enter`,
  `alt_enter`), same page. Off means no key sends a `NOTICE`; a chosen key
  sends the draft as one (the `SendNotice` action, bound in `rebind_shortcuts`
  and part of `ShortcutPrefs`), in the chat draft only (other inputs take it
  as "done", the log search as "next"). It also ends a wait of Enter twice.
  Shift+Enter is not offered: the log search uses it for "previous". If it is
  the send key's own press (Ctrl+Enter for both), the send key wins, the
  setting page says so, and the NOTICE key is not bound. Files without the
  field read as off. Added at the maintainer's request after the first
  version had dropped the key altogether.
- **Scope.** Only the chat draft. The wizard, prompts, PART confirmation,
  settings and log search keep their Enter handling (both bindings still
  reach the same handler, which only the draft restricts).
- **Enter twice.** The first Enter on a non-empty, non-composing draft only
  waits (no newline: the draft is one line). A second plain Enter within
  700 ms sends once. The wait is dropped by any other keystroke (a Ctrl+Enter
  included), a change of the text or caret, losing the focus, the window
  being activated or deactivated (the draft keeps its logical focus while
  another window is in front), showing another conversation, a changed
  setting, or the time. The empty draft's hint names the chosen key. Auto-repeat is not a second
  press: not every platform marks repeats, so a press is a repeat when the
  Enter key-up has not been seen since the last press. IME confirmation never
  counts (composing drafts are skipped). State: `double_enter.rs`, checked
  on every render and by a keystroke interceptor; nothing is carried between
  conversations.

## D066 — Local `/help` lists the main commands in the server log (#586)

`/help` is handled in `send_draft()` before any connection check, like
`/charset`; it is never sent to the server. The text (`help_text` in the
locales, current language) is added line by line to the selected server's log
with `append_server_message()`: no selection change, no unread mark, no
notification. Only `/help` with no arguments lists; any argument gives a usage
line. `/helper` and similar are not `/help`. The list is "main commands of
CayenChat", not all IRC commands (unknown `/commands` are still sent raw), and
there are no topics, key listings or search. With no server configured the
normal "not connected" error is shown.

## D065 — Jump to the latest message: shortcut and log button (#546)

**Status:** Accepted

- **One action.** `scroll_to_latest` is an entry of `shortcuts::ACTIONS`, so
  the settings tab, saving, conflict warnings and reset work as for the
  navigation actions (#114). Its `Target::ScrollToLatest` is a `ui` action
  (`ScrollToLatest`) handled by `ChatWindow`; `cayenchat_app::Command` and
  the application state do not know it. Defaults: Ctrl+End on Windows/Linux
  (the draft binds plain End only), Cmd+J on macOS (Cmd+Down is the next
  active channel; MacBooks have no End).
- **One scroll.** The scroll is `ChannelLog::scroll_to_latest`, which calls
  `LogList::scroll_to_end` on the list of the conversation or server it is
  given. The list then follows the bottom again; scrolling up releases it as
  before. The shortcut and the button both go through
  `ChatWindow::scroll_channel_log_to_latest`, which syncs the selected log
  first and does nothing while a dialog is drawn over the window; the settings
  window is another window, and a recording key press is consumed by it. The
  button does not reach into the window: it emits
  `ChannelLogEvent::ScrollToLatest` with the log it was drawn for, and the
  window drops it once another log is selected (#1761). Only that list is
  touched, and not the draft, caret, focus, selection or search. #545 uses
  `ChannelLog::scroll_to_latest` too.
- **Button.** A 28 px round button in the main log's lower right, left of the
  scrollbar strip, drawn only while `LogList::is_behind_latest` (the scroll
  distance is more than 1 px short of the maximum, so a partly visible last
  row counts as behind and a log that fits never does). It reads the list's
  state of the previous layout when the pane renders; the pane already
  redraws on scroll, scrollbar drag and chat state changes, so there is no
  per-frame work of its own. It takes its own mouse down, so a click does not
  move focus to the log. Tooltip: the action's name and its current keys.
  The sub log has none.

## D064 — Log position when an unread conversation is selected (#545)

**Status:** Implemented

`Settings::unread_log_position` (Application page), `previous` by default and
added without a version change, so older files read as `previous`.

- **`previous`:** the position the conversation was left at, as before.
- **`latest`:** the main log scrolls to its end once and follows the bottom
  again (`LogList::scroll_to_end`, the state of a never-scrolled list).
- **When:** only if the selection changes to a channel or DM that is unread at
  that moment, by any means (Ctrl+Tab, toolbar, tree click, number keys,
  notification). `ChatWindow::dispatch_keeping_focus` notes the unread
  conversations before `AppState::select_channel` clears the mark. Read
  conversations, the server log and the combined log always keep their
  position. A search or notification jump to a message wins over it.
- It is a single scroll at selection: scrolling up afterwards, new messages,
  CHATHISTORY and preview row changes behave as usual. When the unread mark is
  cleared is unchanged.

## D063 — Errors of the chat window are dialogs, never a line in the draft row (#528)

**Status:** Accepted

A long error in the draft row took the room of the text field, so the draft
could not be edited. Nothing is drawn in the draft row now besides the field
and the upload progress. Every error and warning that used to be there (a
failed or refused send, connection, refused connection, WHOIS, join/part, member
command, settings and order saving, start-up notices) opens a modal dialog
with a Close button (`window.prompt`, `notices.rs`).

- **Opened from events.** `post_notice` queues the notice and opens it from a
  spawned task on the window handle, so a failure that has no `Window` at hand
  and a failure found while drawing alike never create a dialog in a draw.
- **One at a time, bounded.** A notice equal to the open or a waiting one is
  dropped; other notices wait (at most 8, then dropped and logged) and open one
  after another. Any other dialog of the chat window (upload confirmation,
  disconnect-all) counts as open too, so it is never replaced. A notice a
  background process raised (the selected server refusing the connection) is
  also dropped for 30 seconds after the same text was closed; what the user
  triggered is shown every time.
- **Disconnects (#639).** A dialog is for the result of something the user did
  or for what needs the user. A connection that ends by itself
  (`Event::Disconnected`: PING timeout, failed check after sleep, server
  ERROR, network loss) and a failed automatic reconnect are reconnected or
  retried on their own, so they only go to the server log, the network
  activity and the tree row. `Event::Refused` (authentication, SASL, UTF8ONLY;
  no automatic reconnect) opens a dialog, except 464 and a SASL failure, whose
  password dialog is the notice (D068). A failed connect from a connection
  command, start-up, the user's Reconnect or a nickname re-entered in the
  prompt opens a dialog too. `Event::Closed` (the user disconnected) opens none.
- **Closing changes nothing.** The draft, caret, selection and undo history are
  untouched, nothing is sent, retried or selected. When nothing has the focus
  afterwards, the draft of the selected conversation gets it; a form the user
  is working in keeps it.
- **Member prompt.** `prompt_feedback` is the error line inside the nickname,
  topic, mode, join and similar prompt; it stays there and opens no second
  dialog. Settings windows keep their own validation lines.
- **Server replies 417 and 400.** `irc-core` reports them as
  `Event::CommandRejected` next to the `ServerLine`, so the server log keeps
  them. The window opens a dialog (server, code, command for a 400, the
  server's text without formatting codes) only as the answer to something the
  user said from the draft: a message in a channel or query, `/me`, or a
  confirmed multi-line paste. This is a guess from the time and the command
  name, made by the GPUI-free `runtime::reply_guess::ReplyGuess` (#1833),
  which a client that wants it holds and feeds; it keeps the times per server
  (at most 8). Whether to notify, the dialog and its text stay in `ui`, and
  `cayenchatd` does not use it. A 417, or a
  400 whose command is PRIVMSG or NOTICE, within 10 seconds of it opens one
  dialog and uses that send up. Every other reply stays in the log: commands
  (`/msg`, `/raw`, `/names`, CTCP and the like), JOIN (also the one resent
  with a channel key), PART (also the leave confirmation), the member menu and
  automatic traffic. There is no guessing of the command a line is sent as.
  A line refused locally by the 512-byte check was never sent, so no 417
  follows it.
- **Uploads** keep their dialogs (#481) through the same queue; progress and
  Cancel are unchanged.

## D062 — Auto Phrase: BudouX phrase wrapping for Japanese (#537)

**Status:** Accepted (experimental)

- Experimental option `experimental.auto_phrase`, off by default (reset with
  the tab). Off, nothing is analysed and layout is exactly as before.
- Display only. The text, selection, copy, search offsets, links, stored
  logs and what is sent are untouched; no characters are inserted.
- Model: BudouX v0.9.3 `ja.json`, embedded unchanged in
  `crates/model/data/` (Apache-2.0, update steps in its `README.md`; the
  license text is `licenses/BUDOUX-APACHE-2.0.txt`, shipped in every
  package, and `THIRD_PARTY_NOTICES.md` names it). `model::phrase` reimplements the scorer (not copied code)
  and a test compares splits with the official `parser.py` output.
- Mechanism: `phrase::joins` lists byte offsets between two Japanese
  characters where BudouX has no phrase boundary. They reach GPUI through
  `StyledText::with_wrap_joins` (a patch in `vendor/gpui`, see its
  `PATCHES.md`) and the wrapper does not use those offsets as wrap
  opportunities. A line with no other opportunity breaks anywhere as
  before, so long words and URLs still fall back safely. ASCII, URLs and
  emoji around Japanese are never touched. Not every phrase starts a line:
  the wrapper only prefers phrase boundaries.
- Scope: channel and direct-message log rows. Server, activity and
  sub-log rows are unchanged. Only the message's natural-language
  stretches are analysed: the sender prefix, links, link chips and nick
  highlights are excluded (each remaining stretch is analysed on its own,
  offsets mapped back to the whole row). Offsets are cached per row (text,
  prefix length and protected ranges; 512 entries, `phrase_wrap.rs`); the
  offsets are part of GPUI's wrapped-line cache key.
- Japanese detection is conservative: a text is analysed only if it
  contains kana, so Chinese and kanji-only text keep the normal wrapper, and
  joins only join kana, kanji, CJK punctuation and full-width/half-width
  katakana forms (not half-width Hangul). Mixed Chinese/Japanese text is
  analysed as Japanese; kanji-only Japanese text is not analysed.
- Limits: no kinsoku (line-start/end prohibition) handling beyond what the
  model implies; other languages' models are future work.

## D061 — First-run setup wizard (#521)

**Status:** Accepted

- **When.** Only when startup found no saved server: no settings file, or one
  that was read but holds no server (the wizard also reaches a user who saved
  only general settings). A file that cannot be read (damaged or from a newer
  version) is not a first run, so an existing user is never interrupted. The
  wizard stands in for the settings window that used to open for an empty
  configuration. It is drawn in the chat window (`setup_wizard.rs`) and is
  the same on every OS. Cancelling ("Not now", Escape) writes and connects
  nothing; with no server saved it opens again at the next start.
- **Three choices**, quick setup preselected and marked as recommended:
  quick setup; manual setup, which closes the wizard and opens the
  connection settings; import, which is the File menu's import (D059).
  While the import is picked, read or confirmed the wizard is hidden; if it
  ends without a server (cancelled or failed) the choices are shown again.
- **Quick setup** shows the fixed server (`irc.ircnet.com`, the first
  preset), ISO-2022-JP and `#CayenChat`, and asks only for a nickname. Only
  "Connect with these settings" writes anything: it checks the nickname with
  the checks of a connection, adds one ordinary server profile (a new
  server's defaults for port, TLS and passwords; `#CayenChat` as an enabled
  auto-join entry; connect on startup) to the settings file, applies it
  through `apply_settings_change` and connects through `connect_profile`.
  There is no connection path of its own. The `USER` username is the chosen
  nickname and the real name stays at the built-in default; nothing comes
  from the operating system. The save runs in the background, adds to the
  file's current content (never replaces it; a file that cannot be read at
  that point is left untouched, nothing is connected and the error is
  shown), and a failed save leaves the
  settings and connections as they were with the error shown. A connection
  that cannot even start leaves the saved profile and offers the connection
  settings; a connection that fails later is shown by the normal log and
  reconnect behavior.
- **Not done:** no menu entry to run the wizard again (the settings window
  and File → Import stay the ways in once servers exist).

## D060 — Numeric character references for text ISO-2022-JP cannot hold (#522)

**Status:** Accepted

- Per-server `ServerProfile::iso2022jp_char_refs` (a mode since D073), on by default (files
  without it read as on), a checkbox below the encoding on the server's
  settings page. It is kept for every encoding but acts only when the text of
  a message is sent in ISO-2022-JP: the server's encoding, or the channel's
  `/charset` send override (which decides, either way). The worker reads the
  value of the connection's start, so a saved change applies from the next
  connection (`apply_servers` updates `active_config` for reconnects).
- `Connection::pinned` converts after it fixes the channel's encoding, so
  the converted text is what is checked (encodability, 512 bytes, the length
  once relayed (#330)), queued and written, even if the override changes
  while the message waits. Over the limit the message is refused as before;
  nothing is cut or split.
- Only the text of `PRIVMSG` / `NOTICE` (`send_message`, `send_private_message`,
  `/msg`, `/notice`) and the description in `/me` is converted. Each Unicode
  scalar value ISO-2022-JP cannot hold (as D108 writes it) becomes `&#<decimal>;` on its own, in
  order (ZWJ and variation selectors included; no normalisation). Other CTCP
  texts, nicknames, channel names and every other command are unchanged and
  keep the strict check. Credentials sent to services (`is_service_secret`:
  `IDENTIFY`, `REGISTER`, ...) are never converted and keep the strict check;
  a comma-separated target list counts if any recipient is such a service.
  Off, a message with such a character is refused.
- `Outgoing::Message.display_text` follows the converted text, so the
  confirmed line and the log show what was sent; the input box keeps the
  original and is cleared only on success. Receiving (D043) is independent:
  with it on, the log draws the characters back with the sent reference in
  the hover bubble.

## D059 — Exporting and importing the settings file, without credentials (#520)

**Status:** Accepted

2026-10-21. The File menu (CayenChat menu on macOS) has "Export Settings…"
and "Import Settings…", and the Application page has the same two buttons.
They move `settings.json` between computers; `cayenchat_storage::transfer`
does the work, `settings_transfer` draws the questions in the chat window
(like the quit dialog, Cancel focused first).

- **Export** copies the saved settings (the file, else the window's copy) in
  the current versioned format to a file the user picks (default name
  `cayenchat-settings.json`), replacing it whole or not at all, user-only
  permissions. The settings file is not touched. Secrets cannot get in:
  they are not in `Settings` (D014) and nothing reads the credential store. A notice before the
  save dialog says what the file does contain (server, channel, nick and
  real names).
- **Import** replaces the whole configuration; no merging, no selection of
  servers (future work). The file must be a regular file of at most 1 MiB,
  an object with a supported `version` (11 through the current version; older
  and newer ones are refused with the settings left alone), a server
  list (at most 256 servers) and valid values. A list that loading would
  quietly trim (a server without id or host, a repeated id, port 0) is
  refused, so an import never restores less than the file lists. It is read in the background
  and only then confirmed: what is replaced, that every connection is
  dropped, that passwords are not carried over, how many servers connect on
  startup (none connects now), and that another OS's settings may not fit.
- **Where each server connects (#552).** The file is untrusted, and a
  display name can read "IRCnet" while the host is another machine that will
  receive the passwords typed after the import. The confirmation therefore
  lists the imported servers one by one with the real host and port, next to
  the display name when there is one (`name → connects to host:port`), and a
  bold warning line for each of: no TLS, TLS without certificate
  verification, and permission to send the server password without TLS. The
  first 16 servers are always listed; beyond them only servers with such a
  warning are, and the rest are counted ("and N more"). Names and hosts are
  made safe where they are drawn, not trusted from the import check:
  controls and line breaks become spaces, bidirectional controls are
  neutralized (`model::display`), and a value is cut at 64 characters.
  What the import accepts is unchanged.
- **Credentials.** Every imported server gets a fresh `custom-<uuid>`
  profile id (the selection follows), so a credential-store entry of this
  computer can never be taken for an imported server's, even when ids
  happened to match. Supported imports cannot contain plaintext passwords;
  old settings versions and files with password fields are refused. The
  credentials of the servers being replaced are left in the
  store (not deleted, so restoring the backup still finds them); they are
  unused entries until removed by hand or by a later cleanup. Upload tokens
  do not travel either: an import sets `image_upload.token_saved` to an
  empty list (also for old files without the note, which loading would read
  as "saved"), so the Image Upload tab shows "not connected", and the
  guidance after the import asks to register the upload token again (#970).
  FILEHOST settings keep their destination, method and user name, but the
  notes that a password or token is saved and any approval of an announced
  endpoint are cleared (D119, #1395).
- **Machine-specific values** stay as this computer has them: the
  credential backend, the debug log file, and the conversation log folder
  (the choice to log is imported).
- **No wallpaper paths.** Every wallpaper path (the standard wallpapers of
  both themes and each channel look's) is dropped, and the confirmation says
  so (#972). A path is opened when drawn, so a UNC path would reach a remote
  host, and it is read when a theme is exported, so any file could end up
  in a shared theme. The theme export also refuses a wallpaper file that is
  not an image.
- **Off the UI thread.** The export write and the import's backup (synced
  to disk), replacement and reload of the current file run in the
  background while the dialog shows a notice and ignores answers; the
  settings window cannot be opened meanwhile. The running state is changed
  only after the file was replaced. The confirmation's text scrolls inside
  the window height so its buttons stay reachable in a small window. One
  transfer runs at a time from the moment a file picker opens: a `reading`
  flag, separate from what the dialog shows, keeps another import or export
  and the settings window out until the pick and read finish, so a slow
  read cannot replace a running write's dialog. While an export's save
  dialog is open its notice is replaced by the working notice, so it cannot
  be cancelled and a late outcome of the dialog cannot close another
  transfer's state.
- **Applying.** The backup copy `settings-backup-<milliseconds>.json` is
  written next to the file first (a failure stops the import), then the
  file is replaced atomically. The result is applied to the running window
  through the path a settings-window save uses
  (`ChatWindow::apply_settings_change`), so the window and the file agree;
  the open settings window is closed first, since it would save its older
  form over the import. Sessions of the replaced servers are closed;
  nothing connects, `connect_on_startup` counts at the next start. Settings
  read only at startup (the Linux display system) apply then. A failed
  import shows the error, with the current settings unchanged.
- **Not included:** credentials and encrypted backups, `channel-order.json`,
  `window.json`, history, caches and logs.

## D058 — CTCP AVATAR pictures tied to a user mask, without occupancies (#510)

**Status:** Accepted (changes the identity rules of D025; D023's occupancy
policy stays for IRCv3 metadata)

2026-10-19. The first line of a speaker whose avatar was looked up stayed
on the default icon after the answer, because an avatar belonged to an
occupancy of the name and an occupancy began at the line after the avatar
was learned (D023). A reconnect or a rejoin under another name also
started the exchange again. The maintainer decided that CTCP AVATAR, a
stop-gap that lets clients show avatars before servers carry them in
IRCv3 metadata, need not be handled that strictly.

- **Key.** A CTCP AVATAR picture is tied to `nick!user@host` of its sender
  and the network, in the shape KVIrc uses for its avatar cache (KVIrc's
  `KviIrcMask::NickCleanUserSmartNet`; read for its behavior, no code
  copied, D042): the nickname under the server's case mapping, the
  username without leading ident marks (`~ ^ = + -`), and the host
  loosened — a host name of three or more labels becomes `*.` plus the last
  two (`host1.example.org` → `*.example.org`), IPv4 keeps two numbers
  (`203.0.*`), IPv6 the first four groups (`2001:db8:1:2:*`), a cloak
  containing `/` and shorter names are kept; all case-insensitive. A host
  whose last two labels look like a public suffix (`co.uk`, `com.au`,
  `github.io`: a generic second-level label under a two-letter country
  code, or a listed shared hosting suffix) is kept whole, so unrelated
  hosts under it do not share a key; without a public suffix list in the
  tree this is a heuristic and an unlisted suffix still loosens. Another
  nickname (`bob_`) is another key and is asked again, as in KVIrc.
  `irc-core::avatar_mask`.
- **Memory only, bounded.** The table is shared with the connection's
  worker (`ConnectionConfig::peer_avatar_cache`), kept for the application's
  lifetime across reconnects of a network, at most 512 masks, the least
  recently used first. It is never written to disk (KVIrc keeps 30 days):
  it holds other people's data.
- **Learning and using.** A CTCP AVATAR NOTICE updates its sender's mask
  (no picture removes it), as does a NICK for the new name and mask. Someone
  seen with a remembered mask — a JOIN, a live message — gets the picture
  at once without a WHO, and is still queried once per connection (#612):
  a sender tells only users who queried it of a change (D025), so skipping
  the query left both sides on the old picture after any reconnect.
  Otherwise discovery is as in D025. A lookup of
  ours finding no mark drops the name's and the mask's picture. "Get
  avatar" in the WHOIS window still queries.
- **Display.** The worker reports `Event::PeerAvatar { nickname, url }`.
  `app::avatars` keeps one picture per name and network (2,048 names, the
  least recently set first), and message rows and the member list ask for
  the name's picture whatever the message's sequence. It survives QUIT,
  leaving and disconnects, and the last known picture is used when nobody
  holds the name. A metadata avatar still takes precedence where its
  occupancy applies. Lines already shown change when the picture is learned.
  Removing or resetting a server drops the names' pictures.
- **Accepted problems.** Another person using the same name shows the
  previous one's picture on their lines, and on past lines of the previous
  one, until a lookup says otherwise (a lookup finding no mark clears it).
  People sharing a mask (a bouncer, or the same cloak and nick) share a
  picture. A name's picture can outlive its owner. These cannot be solved
  with CTCP AVATAR, which is why IRCv3 metadata, handled with occupancies,
  is the right way to carry avatars.
- Not done: persistence; any change to metadata.

## D057 — Invisible mark in the realname on ISO-2022-JP (#490)

**Status:** Accepted

- Adds to the "ISO-2022-JP and the textual mark" paragraph of D025, which
  stays as it was: KVIrc's mark is still never sent on ISO-2022-JP and the
  textual `\x034\x03` is still receive-only. Observations are in
  `avatar-mark-research-2026-10-19.md`.
- The mark is the four raw control codes `02 16 16 02` (bold on, reverse on,
  reverse off, bold off; `peer_avatar::INVISIBLE_MARK`). Checked on IRCnet
  (WHO 352 and WHOIS 311 return the realname as sent) and in LimeChat for Mac:

  | Leading bytes | IRCnet | LimeChat WHOIS | LimeChat stability |
  | --- | --- | --- | --- |
  | `03 '4' 0F` (KVIrc's) | passed through | `4` shows | became unstable |
  | `03 '4' 03` | passed through | `4` shows | fine |
  | `02 02` | passed through | nothing shows | fine |

  KVIrc's mark cannot be sent: KVIrc wants U+000F as the third character after
  decoding, and in ISO-2022-JP only a raw 0x0F makes it, which is out of the
  standard; LimeChat retries a failed conversion byte by byte from the end of
  the line, which unsettled it (SO, 0x0E, has the same problem). A colour code
  (0x03) is not used because LimeChat's WHOIS dialog shows its digits. Bold and
  reverse are bytes ISO-2022-JP may carry, hold no digit, and do nothing for
  clients that format, since they are switched back at once. Four bytes, with
  the reverse pair between, make a name that does not begin so by chance.
- With ISO-2022-JP, peer avatars on and a shared URL, `USER` and `SETNAME`
  start the realname with the mark (`ConnectionConfig::marks_avatar_invisibly`).
  Any mark the user typed is replaced, never doubled. Other encodings keep
  KVIrc's mark.
- No switch (#490, #500): other clients show nothing for the mark, and the
  only cost is four bytes of the realname limit. It is treated like KVIrc's
  mark, which is always sent on UTF-8. A `peer_avatar_invisible_mark` left
  in an old settings file is ignored as an unknown field.
- Receiving: a realname starting with the mark always means "has an avatar"
  (it holds no digit). `without_mark` strips KVIrc's, the invisible and the
  textual mark, in any order and number, so CayenChat's own WHOIS and
  `SETNAME` displays show none of them. Since #668 KVIrc's mark read as
  `03 <digit> U+FFFD` (a UTF-8 client's, seen from ISO-2022-JP) is
  recognized as well (D025), and a user who queries us is queried back once.
- It applies only from the next connection (IRCnet has no SETNAME).
- KVIrc users: on ISO-2022-JP KVIrc does not find a CayenChat user by itself
  (it does not read this mark). A CTCP AVATAR query from KVIrc is answered as
  before, and CayenChat still queries a KVIrc user who has KVIrc's mark.
- Through a bouncer the mark CayenChat adds does not reach the server,
  because the bouncer sends its own configured realname in `USER` (and raw
  control codes are hard to write into its settings): write the textual mark into the bouncer's realname for
  that network (Tiarra `name:` in the network block; soju
  `network update <network> -realname '\x034\x03Name'`).
- The "reconnect" hint compares the connection's mark (KVIrc's or invisible,
  `ConnectionConfig::marks_avatar`) with what the settings now give.
- `SETNAME` is checked against the connection's mark, and only when an
  avatar is shared (the mark is fixed per connection, like `USER`).

## D056 — Regain operator status whenever alone without it (#478)

**Status:** Accepted

- Widens the scope of D055: its "only a channel the previous connection had
  us as operator in" is replaced by "any joined channel where the roster holds
  only us, without operator status". Reports showed D055 did not fire: the
  record lived only in memory (lost on restart), had a 15 minute window, and a
  long sleep lets the server drop the ghost before we reconnect.
- Nothing is carried between connections any more (`carried`, `CARRY_WINDOW`,
  `Event::OpChannels`, `ConnectionConfig::regain_ops_in` removed).
- The loop guard moves from "once per loss" to once per channel and
  connection, so networks where rejoining gives no operator status
  (services-managed channels, IRCnet's channel delay) are rejoined once per
  connection, not repeatedly. The channel is eligible again after we were seen
  as operator or after the user parted and joined it by hand.
- Accepted: a deliberate `/deop` that leaves us alone is undone after 5 s, and
  on such networks each connection costs one rejoin per matching channel; the
  per-server `regain_ops` switch (on by default) is the way out. The channel
  modes must be known (324) before acting, with no deadline. No reason is
  shown for a channel that was not tried.
- Everything else of D055 stays: the restored topic and `imnpst` flags, the
  `MAX_TOPIC` limit, the messages, `MAX_TRACKED`.

## D055 — Rejoin to regain operator status after a dropped connection (#444)

**Status:** Accepted (scope widened by D056)

- On by default, per server, switchable in the server settings. Only for a
  channel where the previous connection, which ended unexpectedly, had us as
  operator; a general "alone and opless" trigger was left out because it would
  also fire on a deliberate `/deop`.
- Parting an empty channel destroys it. The topic and the plain flags
  `imnpst` are put back by us once operator status returns (decided in the
  issue); keys, limits and the ban, exception, invite and reop lists are not
  restored, since restoring them from stale knowledge is riskier than the loss,
  and the setting's text says so.
- One attempt per loss, never retried; failure is shown and left to the user.
  `!` and `+` channels are excluded.
- Details in `architecture.md` (Regaining operator status).

## D054 — QUIT before sleep, reconnect on wake (#445)

**Status:** Accepted

- A connection that merely goes quiet in sleep leaves a stale session on the
  server until its ping timeout (nickname still taken, channel status lost
  on reconnect, "ping timeout" shown to others). So when the OS announces the
  sleep, every registered connection sends `QUIT` with the sleep message and
  is closed; ones still connecting are closed without QUIT.
- The ended sessions are marked `asleep`: not a manual disconnect, and no
  retry is scheduled. The wake-up reconnects exactly those (after the existing
  3 s `WAKE_GRACE`) and from then on the usual retry schedule applies. Servers
  the user disconnected are never touched.
- The sleep request travels in `QuitSignal` like `shutdown()`, with the
  message, not through the command or event queues: a full queue cannot hold
  back the QUIT or the 1 s limit. A session waiting to retry after an error
  is marked `asleep` too and its timer invalidated, so it cannot connect just
  before the machine sleeps; the wake-up reconnects it.
- A connection still registering is closed by the worker without QUIT (the same
  signal), so a full queue cannot keep its socket open either.
- macOS gets the notice from IOKit (`IORegisterForSystemPower`) on a dedicated
  thread with its own `CFRunLoop`, which waits for the UI (at most 1.5 s) and
  then calls `IOAllowPowerChange` once; the main thread is never blocked and no
  run loop is nested. `NSWorkspaceWillSleepNotification` is not used, as
  holding its handler does not delay the sleep. Wake stays
  `NSWorkspaceDidWakeNotification`.
- D053's check after waking stays as the fallback for sleeps the OS does not
  announce (forced sleep, Linux without logind).
- Accepted limitation: if the sleep is announced but the machine never reports
  a wake-up (a cancelled sleep without a wake notice on the platform), the
  servers stay disconnected until the user reconnects them; the clock check
  catches only real suspensions. Bouncers keep the upstream connection on
  `QUIT`, so they are unaffected.
- `quit_message` and `sleep_quit_message` are copied into the live
  connection's config when the settings are saved, not only at connect time,
  so a sleep message edited after connecting is the one sent. Saving does
  not validate them against the live connection, so each is checked (line
  breaks, encoding, wire length) before it is copied; an invalid one leaves
  the previous value in place, which keeps the reconnect's `validate()`
  passing. The sleep QUIT checks again just before sending and falls back to
  the normal message, then the default. A normal QUIT and the default PART
  still use the values from connect time (separate matter).
- Details in `architecture.md` (Waking from sleep).

## D053 — Verify connections after waking from sleep (#437)

**Status:** Accepted

- The OS's wake-up notice is the main signal (macOS, Windows, Linux with
  logind); a wall-clock jump check (not on macOS, where it reported DarkWakes
  as wakes, #780/#808) is the fallback for missed notices and for
  systems without logind. Both only say "woke up"; `ui/src/wake.rs` has no
  knowledge of connections.
- A woken connection is not presumed dead. `Connection::check_alive` sends an
  IRC `PING` and gives the server 15 s to send any line; only silence ends the
  connection, through `Event::Disconnected` and the existing reconnect
  schedule. No new reconnect or backoff state exists.
- Writes made during the check are held in the worker rather than written into
  a possibly dead link, and dropped with a server line if the link is lost.
- Details in `architecture.md` (Waking from sleep). Real wake-ups on macOS,
  Windows and Linux are confirmed by a person before merging (platform code),
  then on the rolling beta.

## D052 — Channel keys (`+k`) asked for on 475 and kept in the credential store (#414)

**Status:** Implemented

A JOIN is sent without a key unless one is saved. `475 ERR_BADCHANNELKEY` for a
JOIN this client sent (manual, or the auto-join of the connection) opens a
dialog naming the server and channel, with a masked key field and a "remember"
checkbox that starts on. Only 475 asks for a key; 471, 473 and 474 do not.
Pressing Join sends `JOIN #channel key`. The key is saved to the credential
store (`connection/<profile-id>/channel-key/<channel>`) only when the server
reports our own JOIN, never on sending or on a refusal; with the checkbox off
nothing is saved, and a saved key that had just been refused is deleted. A wrong
key reopens the dialog (no automatic retry); Cancel does nothing. A store that
cannot save is reported in the server log and the status line, and the JOIN
stands. Saved keys are used by manual joins (`/join #a,#b` without a key, the
menus and prompts) and, at connection start, by the auto-join list; `/join
#channel key` is sent as typed and never saved.

- **Tracking.** `ServerSession::key_joins` (at most 256) holds the JOINs
  awaiting an answer with the channel name as requested; names are compared
  under the CASEMAPPING in force when the answer arrives, so a mapping announced
  after registration (`001` then `005`) still matches. It is cleared on
  registration and disconnect, so a late answer of an old connection opens no
  dialog. Auto-join channels are added when the connection registers.
- **Off the UI thread.** Reading saved keys for a manual `/join`, saving or
  deleting a key after our JOIN, and refreshing the running connection's keys
  after the auto-join list changes run in background tasks. A manual JOIN or
  refresh read records its profile, connection generation, host, port and TLS
  setting; its result is discarded if any differ when it completes. Both also
  record the session's channel-key revision, so a key save, deletion or
  auto-join list change while the read is in flight cannot send an older key or
  restore an older snapshot to the running configuration or key notes. A
  refresh is discarded while a key write is in flight. Completing a successful
  key write also advances the shared read revision, so a refresh that began
  during that write cannot apply a snapshot from before the change. A completed
  save or deletion updates the running configuration only while its originating
  connection and that channel's latest write revision are still current; writes
  to different channels each update their own result. A successful write updates
  the note even after its connection is gone, unless a newer success for that
  profile and channel was already noted; that order is kept only while the
  channel has a write in flight. The keys
  of a connection started from saved settings are read while its configuration
  is built, like the passwords it already reads there.
- **Remember choice.** A dialog reopened after a refused typed key keeps the
  checkbox the user chose for that attempt.
- **Storage name.** The channel is lowercased by ASCII only, because the
  server's case mapping is unknown when a connection starts; a server that folds
  more finds no saved key and asks for one.
- **No leaks.** The key is not in the settings file, logs, the transcript
  (`JOIN #c [redacted]`), `Debug` output or the input history (`/join` with a
  second word, and `/mode` with a `k` change and an argument, also through
  `/raw` or `/quote`, are never recorded). A key must be one IRC parameter: no
  whitespace, controls or commas, and not starting with `:`.
- **Limits.** The store cannot be listed, so keys are found from the profile
  (`ServerProfile::channel_key_secret_keys`): the channels in `keyed_channels`,
  or, for a file from before the note (`None`), the enabled auto-join channels
  the first scan reads. Removing a server profile deletes these keys and
  switching the credential backend moves them (copy, save the choice, delete
  the originals). A key whose channel is in neither list is neither deleted nor
  moved; it is asked for again. The auto-join manager has no key field.
- **The store is touched only for a noted key (#643).** Reading any entry
  opens the one macOS Keychain item, which can ask for the login password
  after an update, so the store is not read to find out whether a key exists.
  `ServerProfile::keyed_channels` in the settings file lists the channels whose
  key is saved (added without a version
  change). It is set when a key is saved after our JOIN and
  removed when a refused saved key is deleted. Connecting, and refreshing the
  running connection's keys, read only the enabled auto-join channels on the
  list; with none, the store is not touched. A read that fails for some channel
  is incomplete: a refresh then only adds the keys it found and never removes
  one the running connection holds, and every reconnect reads the noted keys
  again and adds them, so a store that was unreadable at connect time does not
  leave the connection without keys (#995). A settings save refreshes only when
  the auto-join list gained a noted channel, so editing a display name, a quit
  message or the IRCv3 choices never reads. The note is a hint: a missing one
  is recovered by the 475 dialog. A read never drops a note (#1905): the chat
  window writes its corrections later, so a dropped note could undo the same
  one saved again by another client sharing the file and the store in between.
  Re-checking the store at write time would touch it again (at quit) only to
  tidy a hint. So a note whose key vanished from the store stays. It costs a
  read when connecting, and it still counts as a saved secret
  (`has_host_bound_secrets`): changing the server's host asks about deleting
  saved secrets although the entry is gone, and deleting it does nothing.
  For the same reason the list has no limit (it had 256): stale notes would
  fill it, and a key saved after that would never be read, moved or deleted.
  Only a key the user typed and chose to remember adds a note.
  A store that cannot be read leaves a first scan unfinished for the next
  connection (#977). A file from before
  the note (`keyed_channels` absent) is read in full by its first connection
  (every enabled auto-join channel, as before) and the keys found become the
  note, so no saved key is lost. A note made before that scan would hide the
  other keys from it, so a key saved meanwhile for a channel the scan does not
  read goes into `early_keyed_channels` instead (#997): the scan reads it too,
  `channel_key_secret_keys` lists it, and the scan folds it into
  `keyed_channels` and empties the list. A manual JOIN (`/join`, the menus) reads
  the store only for a channel the note lists (or while the first scan is
  pending); any other channel is sent without a key, and a 475 asks for it. The
  rule for every secret (D010, and #638 for the passwords) is: the store is
  touched only when the settings file notes a saved secret, or the user acts on
  it (saving or deleting).
- **The 475 is not logged when the dialog asks.** The dialog is the notice of
  the refusal; also writing "Cannot join (+k)" in the channel log would stay
  there after the JOIN worked with the typed key. Other refusals are logged as
  before. Saving a key is one read and one write of the one macOS Keychain item
  (it is read once per process), which the system may ask for separately; this
  cannot be reduced without keeping the keys elsewhere.

## D051 — Channel modes in the window title (#413)

**Status:** Implemented

The title of a selected, joined channel starts with its mode letters,
`[+snt] #example (12) @ Network: topic — CayenChat`. Server and private
conversation titles are unchanged.

- **Queried by `irc-core` on every own JOIN** (auto-join, `/join`, menu,
  rejoin after reconnect) with `MODE <channel>`. `RPL_CHANNELMODEIS` (324)
  sets the channel's letters; later `MODE` lines change them. `Event::ChannelModes`
  carries the label to show (`+` and the letters); a 324 is not a
  `ChannelActivity` and is not logged as a mode change. The existing key redaction of logs and the wire transcript is
  unchanged.
- **Letters only.** Arguments (a key, a limit) are never read, so they cannot
  reach the title whatever the server's `CHANMODES` says. Letters of `CHANMODES`
  list type A and of `PREFIX` (default `beI` and `ov`) are not channel flags
  and are left out; every other letter is shown in the order learned, once.
  Only the first space-separated word of the mode string is read: past the
  parser's parameter limit the rest of a line, a key included, stays in that
  parameter (#1811).
- **Unknown until stated.** Until the 324 arrives the title shows no modes
  (not `[+]`); a known empty set shows no brackets. A `MODE` before the 324 is
  not applied (no baseline), and history replay does not change the modes.
  Own JOIN, PART, KICK and disconnect discard the state. The state is kept per
  connection and folded channel name in `irc-core`, and per conversation
  (`Conversation::mode_label`) in the app, so equal names on two servers never mix.
- A reply is not awaited: a server that never answers just leaves the modes out.
- **Bounded.** At most 512 channels per connection are tracked; a join beyond
  that keeps unknown modes (no prefix) and is reported once as a diagnostic.
  Queries wait in a queue of at most that size, and at most four are
  unanswered at once: the next goes out on a `324`, a PART/KICK of the asked
  channel, or after 10 seconds of silence (a timer runs only while queries
  wait). A join burst therefore sends four queries, not one per join, however
  fast or slow the server is; a channel that never answers keeps unknown
  modes. A `CASEMAPPING`
  change folds the tracked names again (names that collide fall back to
  unknown), and queued or sent queries for names no longer tracked are dropped, so the queue stays within the table.

## D050 — Per-channel text encodings with `/charset` (#396)

**Status:** Implemented

The server profile's encoding is the server's default. A channel may override
it for the text of its messages, per direction (`decode` for received text,
`encode` for sent text), with the local command `/charset` (WeeChat syntax:
`/charset`, `/charset <enc>`, `/charset decode|encode <enc>`, `/charset reset`,
`/charset help`). The command is never sent to the server; it works only in a
channel tab. The override is stored in the profile (`channel_charsets`, keyed
by channel name, compared with the network's case mapping) and has no settings
page. There is no re-decoding of lines already shown.

- **Only the text changes.** The vendored codec (`irc-proto::charsets`) finds
  the target and the text of a `PRIVMSG`/`NOTICE` from the ASCII structure of
  the bytes and converts the text with the channel's encoding; tags, prefix,
  command and the target keep the server's encoding, so channel identity,
  JOIN targets, `!` safe channels and `#がが` on ISO-2022-JP do not change.
  CTCP ACTION is part of the text. Other lines that carry text (TOPIC, PART,
  KICK reasons, topic replies) use the server's encoding. A sent line is
  encoded in two parts, up to the end of the target and the text, with the
  spaces (and the `:` that marks the text) between written as they are: an
  ISO-2022-JP target left in JIS Roman (after `¥` or `‾`) so returns to ASCII
  before the space, as in its JOIN, and no escape sequence meets the one that
  begins the text (#1255).
- **Wire bytes are checked as sent.** The 512-byte and relayed-prefix (#330)
  checks and the unrepresentable-character check encode the line with the same
  function the codec uses, so they see the real bytes.
- **A queued message keeps its encoding.** The connection handle fixes the
  channel's `encode` encoding in the message when it accepts it (length,
  relayed prefix, representability). The worker checks with that encoding and
  pins it to the exact line for the codec, which uses the pin once when it
  writes the line. A `/charset` change while messages wait therefore affects
  only later messages. `UTF8ONLY` outranks a pin: a message accepted in another
  encoding before the announcement is refused by the worker afterwards, a line
  already queued for the codec is skipped (not written), and the connection
  reports how many were not sent.
- **Configured names are not merged early.** The overrides handed to a
  connection are all kept until `CASEMAPPING` is announced, so names that only
  the default mapping equates (`#a[` / `#a{` under `ascii`) stay separate.
- **UTF8ONLY.** After `005 UTF8ONLY`, only UTF-8 overrides apply and `/charset`
  refuses others; a legacy server encoding still ends the connection.
- **One list.** `TextEncoding::ALL` (15 encodings: UTF-8, ISO-2022-JP
  (keeps half-width katakana, D083/D085), Shift_JIS, EUC-JP, EUC-KR, Windows-1251, KOI8-R, KOI8-U, IBM866, ISO-8859-5,
  x-mac-cyrillic, Windows-1254, Windows-1252, GBK, Big5) feeds the server
  settings, `/charset` and its help. Aliases (`CP949`, `Windows-949`, `CP866`,
  `MacCyrillic`, …) are input names only and map to the canonical one; an
  unknown name is an error, never UTF-8. `ISO-8859-1` is not offered or
  aliased: `encoding_rs` reads it as Windows-1252, which is a different table.
- **Limits.** At most 256 overrides per server; entries read from a settings
  file with an unusable name or no override are dropped.

## D049 — Direct input for ASCII-oriented fields (#379)

**Status:** Implemented (Windows, Wayland, macOS); not verified on real
desktops yet

While a field that mostly takes ASCII has focus, the window's IME is detached.
The IME mode is never read or written back: when focus moves to another field
the IME is attached again and the OS/IME returns to its own state, so the
OS-wide settings stay untouched.

- Fields: nickname, username, host, port, auto-join channels, SASL account and
  the color codes (settings and the color picker's `#RRGGBB`). Not: real name,
  display name, QUIT/PART messages, the chat input, passwords.
- It is an aid, not validation: pasted text, full-width characters and existing
  values are accepted as before.
- `TextInput::prefer_direct_input` marks a field (off by default, never set by
  `new_settings_field`). It answers the vendored GPUI `prefers_direct_input`;
  GPUI attaches the IME only when `accepts_text_input && !prefers_direct_input`.
  `accepts_text_input` has upstream's meaning ("is a text field"), so
  `prefers_direct_input` is CayenChat's own and the only difference from
  upstream. With GPUI 0.3.12 (#1081)
  `Window::draw` reads the answer when it registers the focused handler and
  keeps it in the `PlatformInputHandler`; the platform windows read it with
  `query_ime_enabled()` (`accepts_text_input && !prefers_direct_input`) in
  the per-window IME switch upstream already has (Windows after the frame,
  Wayland), and macOS acts when the handler is registered.
- Windows: `ImmAssociateContextEx(hwnd, NULL, 0)` after completing a
  composition; `IACE_DEFAULT` to attach again. It runs after the frame, because
  completing the composition needs the window. Wayland: text-input
  disable/enable, applied only while that window is active. 0.3.12's
  text-input `enter` enables the IME unconditionally; the patch makes it ask
  the focused window's handler first and leave the IME off for a direct-input
  field (without a handler it still enables, and the next frame decides).
  macOS: `allowedInputSourceLocales`
  of the window's own view limited to Roman input sources, as for a password
  field; a missing input context is not cached as done, so the next handler
  registration asks again. X11/XIM: no per-field switch; typing works as
  before.
- A composition still open when focus moves to such a field (Windows) is ended
  without delivering the commit: the handler registered by then belongs to the
  new field, and a password composition must never land there. The old field
  already shows the preedit text as marked text; `TextInput` drops the mark
  when it renders unfocused, so the text stays in the field it was typed in.
  It also collapses a selection left there (the clause being converted,
  #1430), so the next typing does not replace it. While a composition is
  marked, that clause highlight is visual only: context-menu Cut and Delete
  are disabled, and their actions leave the marked text intact.

## D048 — Confirm/Cancel button order per OS (#378)

**Status:** Implemented

Left to right: Windows and Linux "confirm, Cancel"; macOS "Cancel, confirm".
The confirm button keeps its specific label ("Quit", "Delete", …).

- **Native prompts** (`Window::prompt`) always pass `[confirm, Cancel]` and
  the OS lays them out: the Windows task dialog shows custom buttons left to
  right, `NSAlert` puts the first button at the right edge, and the Linux
  fallback prompt stacks them top to bottom. Answer 0 is the confirming
  action. Read from the vendored GPUI sources; not run on Windows or macOS.
  The first button is also the default for Enter (Windows task dialog without
  `nDefaultButton`, AppKit's Return), so these prompts are only for actions
  where Enter on the confirm button is acceptable.
- **The quit question is not native.** Enter must keep cancelling, which a
  native prompt cannot do together with "confirm on the left" (the first
  button is both). It is drawn in the chat window (`quit_dialog.rs`) with
  `button_order::row`; the focus starts on Cancel, so Enter, Space and Escape
  cancel, and quitting takes a click or Tab then Enter. Covered by UI tests
  (keys, clicks, button positions for both orders). The box sits near the top
  of the window (like a browser dialog), is at most 360 px wide and as narrow
  as its text; a detail longer than one line wraps at a fixed width, because
  the shrink-to-fit box measured it as one line and let it overflow (#387).
- **Rows drawn by the app** (member and nickname prompts, upload token,
  avatar editor) list the confirm button first and are wrapped in
  `button_order::row`, which reverses the row on macOS only, so source and
  tab order are the same everywhere. GPUI is not changed.
- New confirm/Cancel pairs follow both rules.

## D047 — Toolbar (#368)

**Status:** Accepted

A toolbar of icon buttons sits below the menu bar on every OS (`toolbar.rs`),
shown by default; View → Show/Hide Toolbar flips it and saves
`Settings::show_toolbar` (added without a version change; older files read as
shown). The maintainer's decisions on #367 and #368: one button connects or
disconnects according to the state, reconnect is a button of its own, and join
and leave share one button whose icon follows the state; the rest use the first
candidates on #367.

- **Buttons:** connect (`plug-zap`) or, while connecting, connected or waiting
  for a retry, disconnect (`unplug`) in the same place; reconnect
  (`refresh-cw`), enabled once the selected server has been connected in this
  run and while it has no live connection | join or leave (`log-in` / `log-out`) | change topic
  (`message-square-text`, the second candidate chosen on #367), change mode
  (`sliders-horizontal`), change my nickname (`user-pen`) | next unread channel
  (`chevrons-down`) | WHOIS (`user-search`), upload image (`image-up`) | on
  Windows only, keep on top (`bring-to-front`, a toggle drawn pressed in while
  on, whose tooltip says on or off) and settings. The next notification
  (#369) is added with that action.
- **No new behavior:** a button calls the handler the menu item or shortcut
  calls (connect, disconnect, reconnect, settings, `Command::NextUnreadChannel`)
  or the helper the context menus use (join/part). WHOIS asks about the peer of
  a private conversation or the one member chosen in the member list. Keep on
  top saves `always_on_top` and applies it as the settings checkbox does; an
  open settings window shows the new value. Topic, mode and nickname (#370)
  open the shared member prompt in the middle of the window, like the log's
  right-click menu and the server menu: the topic starts from the current
  topic and the nickname from the current one, all selected; only the
  confirm sends `/topic`, `/mode` or the nickname change and a cancel sends
  nothing, so a mode string with a channel key is never echoed. In 1.0 the
  mode is a plain string input; checkbox mode editing is a separate issue.
- **Upload:** the button first checks the upload service as a drop does. When it
  is not configured or needs its account again, the same prompt with the way to
  the settings appears and no file dialog opens. Otherwise the dialog opens,
  offering only the extensions of `ImageFormat::FILE_EXTENSIONS` (the avatar
  picker too), and the file goes the dropped file's way (content check, size,
  confirmation). Where a dialog cannot filter (some Linux portals) that check
  refuses other files. A failed upload, a cancelled one, and a
  file refused before upload (not an image, over the size limit, unreadable,
  another upload running) (#481) are shown in a modal dialog with a Close
  button instead of a note in the draft row, so they cannot linger there; it
  stays until closed, and closing changes nothing else. An expired
  credential still offers to reconnect.
- **Unavailable:** a button that cannot act is dimmed and ignores clicks (for
  example Reconnect before the server was ever connected; join, leave and WHOIS off a channel
  or while not registered; topic and mode off a public channel; topic, mode
  and nickname while not registered; next unread with nothing unread).
- **Performance:** availability is the pure `toolbar::State`, recomputed when
  the chat window notifies; the bar is its own `AnyView::cached` view that
  redraws only when that value (or the theme) changes. Tooltips are built on
  hover, so a changed shortcut or language needs no redraw.
- **Tooltip:** the action's name and its current keys (navigation shortcuts as
  the user set them; Settings has its fixed key).
- **Icons:** Lucide SVGs per D039, compiled in through an `AssetSource` and
  drawn as a mask in the theme text color, so light and dark both work.
- **Layout:** the bar is 34 px high and is inside the window content, so the
  window size and pane sizes saved for #57 are unchanged; the panes just get
  that much less height, like with the menu bar.

## D046 — Optional confirmation before quitting (#349)

**Status:** Implemented

`Settings::confirm_quit` ("Confirm before quitting", Application page), off by
default and added without a version change, so older files read as off.

- **Asked:** only for the user's own quit requests: the `Quit` action (menu,
  Cmd/Ctrl+Q) and closing the main window (× or Alt+F4, via
  `on_window_should_close`). Closing the settings or WHOIS window is not a quit.
- **Never asked:** SIGTERM/SIGHUP/SIGINT (`signals.rs`) and session end from the
  OS call `cx.quit()` directly and do not pass through the question.
- **Before the answer nothing happens:** no QUIT, no layout save, no log flush.
  The window stays open, `quit_prompt_open` suppresses a second question, and
  Cancel restores the focus that was in the window. "Quit" calls `cx.quit()`,
  so `on_app_quit` runs the usual shutdown once.
- The question is drawn in the chat window (`quit_dialog.rs`, D048), not by
  `Window::prompt`: focus starts on Cancel, so Enter, Space and Esc cancel on
  every OS and the buttons follow the OS order.
- **Where it is asked:** the settings window has no Quit handler of its own;
  the application-wide handler (`request_quit_anywhere`) opens the question in
  the chat window and brings it to the front, so it is not hidden behind the
  settings window. The chat window lives until the application quits, so
  closing the settings window while the question is open cannot strand it.
- **macOS Dock "Quit":** reaches `applicationShouldTerminate:`, which asks
  `App::on_quit_request`; the answer "Quit" calls `cx.quit()`, which is not
  asked again. System shutdown/restart/log out, signals and `cx.quit()` are
  never asked. Written from the AppKit documentation; not run on macOS.

## D045 — Menu structure per OS (#337)

**Status:** Accepted

The maintainer approved this on the issue (2026-10-13). One `app_menus()`
definition serves the native macOS menus and the Windows/Linux in-window bar;
only the parts that differ are split with `cfg`.

- macOS: CayenChat (Settings… Cmd+,, Services, Quit Cmd+Q), Connection,
  Edit, View, Window (Minimize Cmd+M, Zoom). Window is marked with
  `SystemMenuType::Window` (a vendored GPUI patch) instead of matching the
  name "Window", so its title can be translated (ウインドウ) and AppKit still
  adds the window list and other system items.
- Windows/Linux: File (Settings… Ctrl+,, Quit Ctrl+Q), Connection, Edit, View.
  No application-named menu and no Window menu.
- "Connection settings…" is now "Settings…" everywhere; it opens the whole
  settings window and appears once.
- Connection offers Connect, Disconnect and Reconnect. Connect applies to a
  selected server not yet connected in this run (or when there is no server,
  where it opens settings); Reconnect to one that has been; Disconnect while a
  connection or scheduled retry exists. Availability is the registration of
  the action handler on the chat and settings windows, which both menus read
  through `is_action_available`, so the menus are not rebuilt on state changes.
- About and Help are out of scope.

## D044 — Opt-in conversation logs in files (#313)

**Status:** Accepted

The maintainer approved this specification on the issue (2026-10-13).

- **Settings** (`Settings::conversation_log`, added without a version change):
  `channels` and `private`, both off by default and independent, one setting
  for all servers, and `directory` (default `<data dir>/CayenChat/logs`).
  Turning a log off stops the writing; existing files are never deleted. The
  Application page says that private conversations end up in files. No
  secret, wire line, server-log line or replayed history (`replayed`, CHATHISTORY, bouncer
  playback) is written, nor a failed send or CTCP other than ACTION. A send is
  written once it is known to have gone out: at once without `echo-message`,
  when the echo confirms it with it.
- **Path.** `<folder>/<network>/channels/<channel>/<YYYY-MM-DD>.log` and
  `<folder>/<network>/private/<nick>/<YYYY-MM-DD>.log`. For channel records,
  the IRC Adapter's resolved `ConversationId` selects the channel and its
  joined name supplies `<channel>` (the most recent joined name after leaving).
  Only ASCII uppercase letters in that name are lowercased; symbols remain
  distinct. `ConversationId` is not part of the path. For private records,
  `<nick>` remains folded with the server's CASEMAPPING, using the same key as
  the conversation list. The network is the
  server's display name (else its host); servers that share it get the last
  eight characters of their profile ID (`Libera (9c1d04ab)`; generated IDs
  all start with `custom-`, so the start cannot tell them apart). The date is
  the local date of the line's time. Existing files are appended to when the
  path matches. Existing logs are not moved, converted or split; a channel name
  containing symbols may therefore use a different path for new records.
- **Safe names** (`storage::chatlog::path_component`, the same on every OS):
  `/ \ : * ? " < > |`, controls, `%` and `~` become `%XX` (UTF-8 bytes); a name
  of only dots, a trailing dot or space and the first letter of a Windows
  device name (`CON`, `NUL`, `CONIN$`, `CONOUT$`, `COM1`…, `COM¹`…`COM³`)
  are escaped too; an empty name is
  `%00`; a component over 200 bytes is cut and ends in `~` and 16 hex digits
  of the SHA-256 of the whole name, so long names with the same start (and
  network names whose ID suffix would be cut) stay apart; no other name
  keeps a `~`, so a cut name never equals another name. The path is a join
  of escaped components below the folder, so a server cannot write outside
  it; the selected folder and its parents may be symbolic links the user
  made, but every directory below the selected folder must be a real
  directory (the log file itself is also never followed).
  The file is opened without following a symbolic link (`O_NOFOLLOW`, and a
  check on other platforms) and without waiting on a pipe (`O_NONBLOCK`),
  `0600` in `0700` directories. Before the first write to a file the opened
  file must be a regular file and, on Unix, neither it nor the chosen folder
  itself nor the directories below it may be accessible to group or others
  (an existing shared `0755` folder is refused, since its listing would
  show the network names); otherwise nothing is written and the failure
  says which mode to set (`chmod 600` / `700`). "Open folder" creates a
  missing folder as `0700` too (`chatlog::create_root`).
- **Line format.** A new file starts with `# cayenchat-log 1`. Every other
  line has four tab-separated columns: time (ISO 8601, local offset,
  milliseconds; the server's `time` when negotiated, else receipt), kind,
  nickname, text. The text has IRC formatting removed, tabs turned into
  spaces and other control characters (newline included) into U+FFFD; the
  nickname's whitespace is replaced the same way, so a line always has four
  columns. Readers skip lines starting with `#` and kinds they do not know.

  | Kind | Nick (3rd) | Text (4th) |
  | --- | --- | --- |
  | `msg` | speaker | message |
  | `action` | speaker | the `/me` text |
  | `notice` | sender | text |
  | `join` | who joined | empty |
  | `part` | who left | reason or empty |
  | `quit` | who quit | reason or empty |
  | `nick` | old nick | new nick |
  | `kick` | who kicked | `<target> <reason>` (just the target without a reason) |
  | `topic` | who changed it | the new topic or empty |
  | `mode` | who changed it (`server` when the server did) | `+o <nick>` or `-o <nick>`; likewise `v` |

  Joins, parts, kicks, quits and nick changes are logged per channel the
  client has; a quit or nick change of a peer is logged in their private
  conversation. Of live channel `MODE` changes (#357) only `o` and `v`
  changes are logged, one `mode` line per changed nick; a `MODE` with several
  of them gives several lines. Every other mode and its argument (keys, bans,
  exceptions, invites, limits, flags) is left out, so no key or host mask
  reaches a file. The arguments are paired with the modes once in irc-core,
  by sign, the server's `CHANMODES` and `PREFIX` (the parser's own table is
  wrong for `-l`; defaults `beI,k,l,imnprst` and `ov` until announced); a
  `MODE` with a letter in none of them, a missing or a surplus argument, or a
  `k` the server announces without an argument, is not
  logged at all, which is an accepted limitation, while `h`, `a` and `q` are
  understood once `PREFIX` lists them (only `o` and `v` are logged). The
  displayed text, server log and transcript keep the received form
  (`+ooo a b c`, not the parser's `+o+o+o`); when a key is set or cleared
  every argument of the line is hidden there, because the parser's pairing
  cannot say which one is the key. Server-originated
  live `MODE` lines are logged with actor `server`; `MODE` inside a history
  batch, channel mode queries and replies (`324`) are not logged. Refused
  joins are not logged.
- **Writing.** `ChatLogger` (storage) has one thread. `log` is `try_send`
  into a 4096-record queue; a full queue drops the record and counts it
  (`Status::dropped`). The thread keeps up to 32 files open, flushes and
  `sync_data`s every second and at exit, so a crash loses at most the last
  second; only files written to since are synced. Nothing on the UI thread
  waits for the disk: turning a log off or moving the folder `retire`s the
  logger (the thread drains its queue, flushes and releases the folder on its
  own). The next logger on the same folder waits for it in its own thread
  for at most 10 seconds before taking the lock, and says so if that fails;
  loggers on other folders do not wait, and a waiting logger that is retired
  with nothing queued ends at once, so a stuck disk cannot pile up threads
  (the UI remembers at most 8 stopped loggers). Only quitting waits, for at
  most 2 seconds. A record is written only if
  its kind of log is on when it is written, and a held own message of a kind
  that is turned off is dropped.
- **Failure and sharing.** The first I/O error is kept (`Status::failure`)
  and shown once as a line in every server tab and permanently on the
  Application page; the file is reopened by the next record. The thread
  calls a `Notify` callback when it first fails or finds the folder locked,
  which wakes the chat window, so the notice does not wait for an IRC event.
  There is no per-file size limit, rotation or retention period: conversation
  log disk usage is managed by the user. A write failure does not stop the
  writer or the application; the queued records continue to be handled, and
  the file is retried on the next record.
  The thread takes an exclusive lock on `<folder>/.cayenchat-log.lock`
  (opened for writing, not append-only: Windows cannot lock an append-only
  handle, a regular file only, never waiting on a pipe; `File::try_lock`, so
  `storage` needs Rust 1.89): a second
  CayenChat on the same folder writes nothing and says so
  (`Status::locked`).
- **Own messages.** `OutgoingAccepted.action` carries the text of an ACTION
  (`/me`) so it is logged as `action` and not guessed from the `* …` shown;
  `OutgoingConfirmed.text`, when the server changed the text, replaces the
  held text, and `OutgoingConfirmed.action` does so for an ACTION.
- **Not in scope.** Reading logs back, a viewer, search, SQLite, migration
  of other clients' logs, compatibility with their file names or formats.
- **Cost.** Off, a line costs one `Option` test and a flag test. On, the UI
  thread builds one `Record` and queues it. See `performance.md`.

## D043 — Decoding HTML numeric character references for display (#320)

**Status:** Accepted

- Startup & Behavior option `appearance.decode_char_refs` (on by default since #523; it was off
  when added, and a saved explicit `false` stays off):
  `&#x1F352;` and `&#127826;` in received text are drawn as the characters.
  Display only: the stored text, search, sending and the wire are unchanged.
  Named references (`&amp;`) and tags are never interpreted.
- Only well-formed references (`;` terminated, at most 8 digits) naming a
  valid scalar value are decoded. Controls, line and paragraph separators,
  bidirectional controls, BOM, noncharacters, surrogates and out of range
  values stay as written, as do references inside URLs. At most 64 runs per
  message are decoded. Adjacent references form one run.
- It reuses the presentation mapping of compact URLs (`compact_urls.rs`):
  one drawn text with spans mapping drawn and original byte positions, so
  links, highlights and selections keep working on original offsets.
- A run has a hover bubble with the original text and one "copy original"
  button. It has no decoration of its own: it is drawn exactly like the same
  characters typed directly, with no background (#524 dropped the neutral
  background #320 gave it, which showed as a grey box behind emoji). Selection,
  search matches and keyword highlights still shade it. There
  is no button for the converted characters; selecting and copying copies the
  characters shown. Short URL bubbles and these bubbles share the hover
  machinery; they never overlap because references inside URLs are not decoded.
- The channel log and the combined log both draw it (the combined log is
  text-only, without the bubble). Notifications and search use the original.

## D042 — MPL-2.0 core, GPL-3.0 user interface (#275)

**Status:** Accepted

The [GPUI-free core crates](architecture.md#license-boundary-d042) use
MPL-2.0. This includes the Rust FFI example in `crates/headless`. The
[Ruby example](../examples/ruby/) also uses MPL-2.0 for its binding,
terminal client and tests (`*.rb`) so other front ends can reuse them.

The GPUI applications and components, including the WebUI, stay
GPL-3.0-only. The GPUI code adapted in `crates/ui-common/src/input/text_input.rs`
retains its Apache-2.0 notice. Other files without a separate license
stay GPL-3.0-only. Vendored crates keep their upstream licenses.

Rationale: other people must be able to build and publish their own user
interfaces on the core, including through app stores whose terms conflict
with the GPL. LGPL was rejected for this: LGPL-3.0 requires installation
information on user products such as phones, and LGPL-2.1 forbids further
restrictions, as GPLv2 does. MPL-2.0 keeps file-level copyleft, so changes
to core files are still shared. MPL-2.0 is applied without the
"Incompatible With Secondary Licenses" notice, so the GPL front end can
combine with the core.

Consequences:

- Core crates must not depend on `ui` or on GPL-only code, and code from
  elsewhere is not copied into them. `cargo deny check licenses` enforces the
  dependency side.
- Moving code from `ui` into the core relicenses it under MPL-2.0. That is
  possible because contributions to GPL parts are also granted under
  MPL-2.0 (`CONTRIBUTING.md`); at the time of this decision, the maintainer
  holds the rights to all existing code.
- Releases up to 0.9.x remain GPL-3.0-only as published.

## D041 — Reordering the channel tree (#237)

Status: implemented.

The tree order is also the order of channel navigation and of the numbered
channel shortcuts (D009), so the user can change it.

- **Scope.** (D075 adds channel groups, the one exception.) Channels move only within their own server, and private
  conversations only among themselves (they stay after the channels). Nothing
  moves between servers. Servers are reordered one place at a time with
  Move up / Move down in the server's context menu (no dragging: the
  distance is too large); this reorders the saved profiles, so it is also the
  order in the settings window. The chat window applies the file as written
  through `apply_settings_change`, so what another program saved meanwhile
  takes effect with the new order (#1943).
- **Drag.** Pressing a channel row and moving more than GPUI's drag threshold
  starts a drag (a plain click still selects); there is no long-press mode.
  While dragging, every row shows the digit that numbered shortcut reaches
  (1–9, then 0 for the tenth; none beyond) and the row under the pointer
  shows an insertion line. Dropping puts the dragged row into the target's
  place. The same moves (up, down, to top, to bottom) are in the channel and
  private-conversation context menu, so dragging is not the only way.
- **Saving.** The order is in its own file, `channel-order.json` beside the
  settings (as `window.json`, D037: it never races the settings autosave and
  a damaged file reads as nothing saved). It maps a server profile ID to
  channel names, lowercased ASCII, and keeps the names of parted channels so
  a channel joined again returns to its place; they stay anchored after the
  channel that preceded them. The channel menu's Remove (#1375) takes the
  name out of the list and out of its group (D075), so a channel joined after
  that goes to the end. Channels it does not list go to the end in
  join order. The file is refused unparsed beyond 1 MiB and bounded in
  entries on load, the remembered names per server are capped in memory too,
  and entries of removed profiles are dropped on the next save. Tests write
  nothing without an explicit path. A joining channel finds its place by a
  rank table and a binary search, not by sorting the group, so joining a
  thousand channels stays linear.
- **Settings window.** A server move is written to the settings file at
  once; a settings window with unsaved edits takes over the file's server
  order (keeping its other edits) before it saves, so it cannot put the old
  order back.
- **Tree list.** Row keys follow the chosen order and need not ascend, so the
  tree syncs with `LogList::sync_unordered`, which replaces only the span
  that changed and keeps the top row.
- **Auto-join.** The auto-join list and the order of JOIN commands are not
  affected.
- **Not done.** Reordering with shortcut keys (the context menu is the
  non-drag way), and moving servers by dragging.

## D040 — Standard keys in the channel tree and member list

Status: implemented (#132).

The channel tree and the member list take focus when clicked (`tree_focus`,
`members_focus`) and then understand Up/Down (previous/next), Home/End,
PageUp/PageDown (`ui::list_keys`); the tree also has Left/Right (to the server
of a channel / to a server's first channel) and Enter (open the selected row
and return to the draft). The keys are handled by the focused list only, never
as shortcuts, so the draft keeps every character and its Emacs-style editing.
Modified keys are ignored. Whenever the selection changes by any route (the
channel shortcuts, tree keys, a click), the next render of the tree scrolls the
new row into view with the minimum movement (`tree_revealed`, #477); a row
that is not laid out yet is approached in steps over a few frames, since the list
only knows the height of laid-out rows; a row
already visible and manual scrolling are left alone. Letters (K/J, N/P) are not aliases: K/J were
dropped in #289 because a key handler that consumes a letter keeps the first
romaji of an IME composition from reaching the input method (macOS). In the tree, moving selects as
it goes and focus stays on the tree, and a click on a row now leaves focus on
the tree instead of the draft (Enter or a click in the draft returns). In the
member list the keys move the one chosen member. Not done: expand/collapse
(the tree has no collapsed state), Shift-extended member ranges, type-to-find,
and the global server/channel keys without arrows, which are separate issues.

The chosen members are dropped when the member list loses focus (a click
elsewhere in the window, or the window becoming inactive), because a choice can
be acted on all at once and must not linger unseen (#294). The log's text
selection and the channel tree's active row are unchanged.

In a channel the member list shows our own row first (#318), matched by the
network's current nickname under RFC 1459 case mapping with the role prefix
ignored and the prefix kept in the row. The others keep the `sorted_members`
order and the roster itself is not reordered: `member_selection::Participants`
borrows it and maps display index to roster index, so drawing copies nothing
and rows, clicks, ranges and keyboard movement share one order. When we are not
listed, nothing is added.

Typing while the main log, the member list or the channel tree has focus (after
a click that started a selection)
moves focus to the draft and types the character there (#289), so input is never
accepted by a pane that cannot hold it. Keys with Ctrl/Alt/Super keep their
meaning (Ctrl+C copies the selection). The log has no key handler for text:
plain characters and IME composition both reach the window as input-method
calls. When a pane has focus, `DraftInput` registers a `PaneInput` bound to
the selected editor at paint time. It holds a weak reference to the draft
owner and checks the editor's identity. A late commit can reach the original
draft after a selection change, but cannot edit a replacement with the same
selection key. Only an edit from the still-focused pane to the still-selected draft
moves focus. The editor owns selection, marked text and composition.
The candidate window position is computed from the draft's own painted bounds,
not the forwarding pane's.
Handling characters in a key-down listener is avoided because the platform
(macOS) would then skip the input method for the first key.

## D039 — UI icons come from Lucide, vendored one SVG at a time

**Status:** Accepted

New small UI icons (link, menu, status marks) are taken from
[Lucide](https://lucide.dev/) (ISC License) unless Lucide has nothing suitable;
only then another source or a hand-drawn icon is considered.

- Only the SVG files in use are copied into `assets/icons/ui/<lucide-name>.svg`,
  unchanged apart from what theming needs. No icon library is a dependency and
  no icons are added ahead of use. One meaning gets one icon.
- They are drawn through GPUI's SVG support (`ImageFormat::Svg`); stroke colour
  must work in both light and dark themes.
- Every vendored icon is listed in `assets/icons/ui/README.md` (name, upstream
  URL, Lucide version) and the upstream LICENSE (ISC plus the MIT text for
  Feather-derived icons) is kept verbatim in `licenses/LUCIDE-ISC.txt`,
  referenced from `THIRD_PARTY_NOTICES.md`. This is separate from the app icon
  `assets/icons/cayenchat.svg` and from CayenChat's own GPL-3.0-only licence.

## D038 — Settings: category list on the left, one reset per tab

Status: implemented (#134, #135).

Update (#622): the category list is now the sidebar of the GPUI Kit's `Settings` (with its search field); the one-reset-per-tab rule is unchanged.

The horizontal tabs wrapped onto two rows once there were nine of them, which
broke the joined tab/body border. The settings window now has a fixed-width
category list on the left (Experimental apart at the bottom) and the selected
category's page on the right, scrolling by itself; the window opens wider
(900 px, minimum 760 px). `SettingsTab` and the pages are unchanged. The list
takes focus (a tab stop) when a category is clicked; Up/Down move through it
and select as they go, except while a shortcut key is being recorded.

Every page ends with a "Restore Defaults" button at the bottom right, in the
same place on every tab (Japanese: 「すべて元に戻す」, the wording of the old
Shortcuts button, as the owner asked on #135). The rule is one tab, one reset
over exactly what the tab shows; the button is disabled while all of it
already has its default (`settings_reset.rs`, comparing the form's snapshot
with `Settings::default()`). A reset is saved and applied by the ordinary
autosave. It always asks first ("everything on this settings page returns to
its default"), because the button sits where a click by mistake is easy. It
is drawn in the warning color (text and border) as a destructive action, and
dimmed instead when disabled.

- **Startup & Behavior** (Japanese: 起動と動作; #192): how the app itself
  behaves, right after Connection (never first, so it is not called General).
  It holds the language, login startup (#153), restoring the window layout,
  the Linux display (Linux only) and menu bar auto-hide (Windows and Linux
  only), and (#221) the channel log's image link previews, user avatars,
  Reiwa-mode layout and compact long URLs, which are behavior switches
  rather than looks (they are still stored in `appearance`). Its reset
  covers all of these except login startup: that is the
  system's registration, not a value in `settings.json`, so a reset never
  changes it and the button's disabled state ignores it; the page's intro
  says so. The language is reset too (to System, which switches the UI
  language at once), as the owner decided on #192. "Start automatically
  when the app starts" is per server and stays on Connection.
- **Appearance** (theme, colors, alternating rows, fonts): the saved color palette is the user's own data
  and is kept.
- **Keyboard**: channel-number modifier (Windows/Linux), text key theme
  (Linux), and every shortcut override cleared. The per-action "Reset" stays;
  the old Shortcuts page's "Reset all" is folded into this button (#591).
- A setting moved between pages moves between resets with it;
  `each_page_reset_covers_its_own_items_and_no_others` fails when a page's
  reset leaves another page's items changed or its own not default.
- **Notifications**, **Experimental**: their defaults (keywords emptied,
  logging off and no file).
- **IRCv3**: the selected server's opt-ins only (it is per server, and the
  page names it); peer avatar sharing stops with it. Our own avatar URL is
  data, not an option, and stays.
- **Image Upload**: provider None, maximum long side 2048 px and JPEG quality
  90% (#1330). The account token is a credential and is kept; Disconnect stays
  its own button.
- **Connection** has a single ordinary push button at the bottom right instead
  of separate Connect and Disconnect buttons (owner's request on #135, a
  layout matter; #178 corrected an over-literal toggle switch). It reads
  "Connect" while the edited server is not connected and "Disconnect" while it
  is connected, connecting or waiting to retry, in the same place. Pressing
  Connect connects as before (and closes the window); pressing Disconnect
  disconnects. No switch or checkbox is used. Back stays at the left.
- **Connection** and **Credentials** have no reset: the former holds the user's
  servers, the latter moves saved secrets between stores.

## D037 — Window position, size and pane sizes are remembered

Status: implemented (issues #57 and #64).

The main window reopens where it was left, with its pane sizes, unless the
user switches it off ("Restore window position and size at startup",
`restore_window_layout`, on by default, added without a settings version
change).

- **Own file.** The layout is in `window.json` beside `settings.json` (a test
  build's own directory), not in the settings: it is written on every move or
  resize, so keeping it apart means it never races the settings window's
  autosave, and a damaged or unknown-version file reads as "nothing saved"
  instead of blocking startup. It holds the window's normal rectangle in
  logical pixels in desktop coordinates (negative on a display left of or
  above the primary), whether it was maximized, the right column's width, the
  member list's height and the logs' split. Writes go through a temporary
  file and a rename.
- **Displays.** At startup the saved rectangle is used only where it still
  overlaps a connected display: the display showing most of it decides, the
  window is shrunk to that display and moved onto it as far as it fits, and
  never below the minimum window size. With no overlap (a monitor unplugged,
  a resolution change) the window opens in its usual centered place.
  On Windows that display is also passed as the window's display: GPUI
  otherwise creates the window on the primary display and replaces bounds
  off it with a centered default size, so a window left on another monitor
  came back on the primary (#125). macOS and X11 report every display at the
  origin, so the display cannot be found by position there.
  On macOS GPUI's window coordinates are relative to the window's display
  (`window_frame.origin - screen_frame.origin`, and the same way back when
  opening), so `window.json` also keeps that display's UUID (`display`,
  `PlatformDisplay::uuid`; optional, so the file version stays 1) and the
  rectangle is relative to it (#130). At startup the display with that UUID
  is passed as `display_id` and the rectangle is fitted to it alone; if it is
  gone the saved size is kept and the rectangle is moved and, if larger,
  shrunk to lie within the primary display, not reset to the default. A file
  without `display` (saved earlier) restores as before, without naming a
  display. Windows keeps desktop coordinates and no `display`. X11 is not
  covered: its display is the X screen, and Xinerama/RandR monitors are not
  told apart. With displays at different
  scale factors the position may still be off, because GPUI converts the
  bounds with the scale of the display the window is first created on; this
  was not verified on Windows.
- **Frame, not content (#795).** The saved rectangle is the window frame
  (title bar included), and clamping to the display relies on that. GPUI on
  macOS reported the frame but opened a window with it as the content rect,
  so every restart made the window taller by the title bar and its bottom
  edge went below the display. The vendored GPUI now opens the window with
  the bounds as its frame (`vendor/gpui/PATCHES.md`). Not verified on a Mac;
  a window.json saved by the old behaviour may be a title bar too tall once.
  The display's work area (Dock, menu bar) is not used.
- **When.** Moves and resizes, pane drags, closing the window and quitting the
  application (Cmd+Q does not ask the window to close) write it, after a 0.5 s
  pause for moves and drags. The window's bounds are noted as they change, so
  quitting can write without a window at hand. Turning the setting on writes
  the current layout at once; turning it off stops writing and reading but
  keeps the file.
- **Trying it.** A test build starts empty on every launch, so it cannot show
  a restore. `CAYENCHAT_TEST_DIR=<absolute path>` makes it use and keep that
  directory (settings, credentials file and `window.json`), started from the
  shell so that it inherits the variable (`open` does not pass it on), e.g.
  `CAYENCHAT_TEST_DIR=$HOME/cayenchat-preview "CayenChat Test.app/Contents/MacOS/cayenchat"`.
  The directory is created readable only by the user; one that already exists
  is refused (on Unix) when other users can read it, because the test build's
  credentials file lives there (`chmod 700` it).
- **Not remembered.** Full screen returns to the normal rectangle. The work
  area (menu bar, taskbar) is not known to GPUI, so a window may start under
  the taskbar edge the OS then adjusts.
- Tests never write the real file: the path is supplied at startup and
  without one nothing is written.

## D036 — Server-confirmed sending: echo-message and labeled-response

Status: implemented (IRCv3 standard capabilities, one opt-in).

Specifications read: `echo-message` (the server MUST send our PRIVMSG/NOTICE
back with the final text; clients may show a local line first and replace it)
and `labeled-response` (needs `batch` and `message-tags`; a `label` of at most
64 bytes, not reused until answered; single replies carry the label, several
are a batch tagged on its start, no-reply commands get a labeled `ACK`; a
message to ourselves is labeled only on the echo).

- **One preference.** "Server-confirmed sending" (`Ircv3Preferences::
  confirmed_sending`, per server, default off, no version change) requests
  `echo-message`, `server-time`, and on UTF-8 connections `message-tags`,
  `batch` and `labeled-response` (the last only after both are enabled;
  dropped when `batch` goes). Legacy encodings get the echo alone: tags are
  UTF-8. Off: registration and sending are unchanged.
- **Optimistic line stays.** `Outgoing::Message` still produces
  `Event::OutgoingAccepted` at once; with `echo-message` it carries a
  `local_id`, and the application remembers (conversation, sequence) for it
  (`ServerSession::pending_sends`).
- **Matching** (`irc-core::echo::Echoes`): with labels, the echo, `ACK`,
  4xx/5xx numeric or `FAIL` carrying our label, or any of them inside a
  batch whose start carries it (of type `labeled-response` or, as the
  specification allows, an existing type covering the whole reply). Labels are `c` plus a per-connection counter in
  base 36, so one is never reused. An unlabeled own-nick message is another
  client's and is shown as before. Without labels: the oldest pending message
  to the same casemapped target with identical text and kind; a message the
  server rewrote cannot be recognized and appears as a new line.
- **`labeled-response` coming and going** (`CAP DEL`/`NEW` on a live
  connection, `echo-message` staying): a line carrying a label is always
  matched, so late replies to earlier labeled requests still settle them.
  While the capability is on, an unlabeled echo matches only messages sent
  without a label. Once it is off, it matches every pending message,
  including those sent with a label: they are converted to the target-and-text
  match, so their echoes are not shown twice and they are not marked failed
  later. A labeled message the server rewrote cannot be matched after the
  withdrawal and is reported unconfirmed when its 60 s expire.
- **History boundary.** Echo matching receives the existing replay
  classification. A line inside a history batch cannot consume a pending
  send or provide its msgid/server-time; a later live echo can still confirm
  it. Ordinary live lines remain eligible for matching.
- **Confirmation** (`Event::OutgoingConfirmed`): the final text replaces the
  local one only when it changed and the local line is the text itself (not a
  CTCP ACTION or a redacted service secret); a changed CTCP ACTION replaces
  the local action text, an unchanged one leaves it (D108). msgid and time are
  stored and the message goes into the duplicate filter, so later history
  repeating it is dropped.
- **Failure.** `Event::OutgoingFailed` (labeled error, `FAIL`, no answer in
  60 s, the capability withdrawn) or a connection that ends with the message
  pending sets `Message::delivery_failed` (drawn in the warning color) and,
  for a server reply, adds a server-log line. A later confirmation clears it.
- **Bounds.** At most 32 pending messages per connection (more are sent but
  not tracked), 16 open labeled batches, 64 pending ids in the application.
  A timer runs only while messages are pending; their failure is reported at
  60 seconds even if the server sends no further lines.
- **Self-messages.** With labels only the labeled copy is the echo; the
  delivered unlabeled copy still appears as a message from us, as it did
  before (two lines, literally what the server sent).
- **Not done.** No delivery marker for unconfirmed-but-not-failed lines
  beyond the failure colour; `TAGMSG` echo; label use for other commands;
  no live soju/Ergo check.

## D035 — Live account tracking: account-notify, extended-join, WHOX

Status: implemented (IRCv3 standard capabilities; opt-in because of the WHOX
traffic).

- **One preference.** "User accounts" (`Ircv3Preferences::accounts`, per
  server, default off, no version change) requests `account-notify` and
  `extended-join` when offered. Nothing else changes with it off.
- **State.** `irc-core::accounts::Accounts` in the connection's worker:
  casemapped nickname → account, real name and the channels shared with us;
  an entry exists only for a user we share a channel with and know something
  about. At most 4096 users, real names cut at 256 bytes; a reconnect starts
  empty. The application mirrors it from `Event::UserAccount` /
  `UserAccountForgotten` (per network session, cleared on disconnect) and uses
  it only to complete WHOIS.
- **Lifecycle.** extended-join JOIN and `ACCOUNT` (login, change, logout `*`)
  update it; PART, KICK, QUIT drop users who share no channel; NICK moves the
  entry (forgotten + reported under the new name); our own PART or KICK
  removes the channel from everyone; a republished member list removes users
  who left unseen. Same nickname on two servers: separate sessions. An entry
  with neither an account nor a real name (for example after `ACCOUNT *`) is
  dropped, so it does not use one of the 4096 slots.
- **Late WHOX replies.** The reply describes the channel as it was when the
  query went out. Nicknames that leave it meanwhile (PART, KICK, QUIT, or a
  nick change away from the name) are remembered for that one query and their
  354 lines are ignored, whether or not the first NAMES was published yet; a
  rejoin, or the new name after a nick change, is accepted unless the set
  limit below has been reached. The set is capped
  at 4096 nicknames per query. If more distinct nicknames leave before the
  query ends, all remaining 354 lines for that query are ignored because the
  client can no longer tell which departed names were omitted. The set lives
  and dies with the query.
- **Initial state.** account-notify only reports changes. After our own JOIN,
  with `WHOX` in ISUPPORT (the token may carry a value, `WHOX=...`; it is
  recognized by name), one `WHO #chan %tnar,<token>` at a time (rolling
  token 1–999, at most 64 queued, 15 s without an end-of-WHO drops it, no
  timer: checked on the next line) fills account (`0` = none) and real name of
  those present. The reply (354/315 of our token) is not a server line. The
  plain WHO of the specification has no account without WHOX, so servers
  without WHOX only learn accounts from later `ACCOUNT`/JOIN lines. This
  channel-wide WHO is why the feature is opt-in (D025's "no channel-wide WHO"
  concerned avatar lookups).
- **Private conversations.** Still keyed by casemapped nickname per network
  and session; this state does not feed them. Nick-based until a redesign.
- **Not done.** No display beyond WHOIS; `away-notify`; realname from
  extended-join is not offered to CTCP AVATAR marks.

## D034 — CHATHISTORY TARGETS and missed direct messages

Status: implemented (draft/chathistory, experimental, same per-server opt-in).

Specification (current draft): `CHATHISTORY TARGETS <timestamp=…>
<timestamp=…> <limit>`; the reply is a `draft/chathistory-targets` batch of
`CHATHISTORY TARGETS <nickname | channel> <timestamp>` lines, matched on each
target's latest message; timestamps only.

- **Trigger.** Once per connection, when registration completes with
  chathistory negotiated. No polling, no user action. `from` is when the
  session's connection was first lost since it last registered (kept in the
  UI's `ServerSession`), at most a week back, a day when unknown (the first
  connection of a run); `to` is now plus 5 minutes.
- **Bounds.** Limit 16 (lowered by the server's `CHATHISTORY`), at most 64
  reply entries kept, at most 16 peers asked, the shared 64-request queue and
  one outstanding request at a time. A failed or unanswered TARGETS request
  ends silently with a diagnostic note.
- **Selection.** Nicknames only, without `!`/`@`, once per casemapped name,
  newest first. Channels are ignored: joined channels ask on join, and a
  channel the bouncer has but we have not joined stays undiscovered.
- **History of a peer.** `LATEST <nick> * 50`; reply lines are kept when the
  peer wrote them or we wrote to the peer. The peer's conversation is created
  when the request is sent (it exists because the server named it), keyed by
  the IRC-casemapped nickname per network, so the same nickname on two
  servers stays separate.
- **Quiet.** Discovery and its history use provenance `Requested`: no unread,
  highlight or notification.
- **Placement.** Same as channel history (D086): the block is appended in
  processing order when the response is complete, after any live line that
  arrived meanwhile.
- **Not done.** Private conversations have no resume points (repeat
  `LATEST *` only); no account-aware identity; no live soju/Ergo check.

## D033 — account-tag

Status: implemented.

`account-tag` (IRCv3 standard) is requested whenever the CAP negotiation runs
for another reason (SASL or an opt-in extension) and the server offers it,
without its own switch and never on a legacy encoding (tag values are UTF-8;
the same reason `message-tags` is not requested there). It never starts a
negotiation itself.

- **What is kept.** Only the `account` tag, as `Event::ChannelMessage` /
  `PrivateMessage` / `HistoryMessage::account` and then
  `MessageMeta::account` / `Message::account` (`model::ServicesAccount`:
  non-empty, no whitespace or controls, at most 128 bytes; `*` and empty are
  "none"). No other tag is stored. Our own echoes carry none.
- **Scope.** An account names an identity only inside the network of the
  conversation that holds the message; it is never compared across networks
  and no map from nickname to account exists, so nothing can go stale.
- **Cost.** One thin pointer per retained message (`Message` grew from 96 to
  104 bytes; the name is on the heap only when present).
- **Display.** None in log lines. WHOIS already shows the services account
  (330). History and replayed lines carry the account their server tagged.
- **Not done.** Account changes between messages are visible only as
  different values on later messages; live tracking is account-notify.

## D032 — Real name setting and IRCv3 `setname`

Status: implemented.

Each server profile has a `Real name` (`ServerProfile::realname`, added
without a settings version change; files without it read as empty). Empty or
blank means the built-in default `CayenChat`, so existing profiles advertise
the same identity as before. It is separate from the nickname, the `USER`
username (ident) and the SASL account.

- **Clean separation.** The setting and `ConnectionConfig::realname` hold
  only what the user typed. KVIrc's avatar mark (D025) is added on the wire
  by `ConnectionConfig::wire_realname` for `USER` and by the worker for
  `SETNAME`; the mark of a connection is fixed for its lifetime, so `SETNAME`
  keeps the registered mark and the avatar tab's "reconnect to update the
  mark" behavior is unchanged. A confirmed `SETNAME` is shown without the
  mark.
- **Capability.** `setname` (IRCv3 standard) is requested whenever the CAP
  negotiation runs for another reason (SASL or any opt-in extension) and the
  server offers it. It never starts a negotiation on its own, and gets no
  switch: it changes nothing until the user edits the real name.
- **Change while connected.** The normal settings autosave applies the new
  value: `SETNAME` is sent when the connection has `setname`; the outcome is
  one server line (changed / not supported, "used from the next connection" /
  rejected with the server's `FAIL SETNAME` description). There is no second
  setting. At most four requests wait for an answer; the counter is the only
  new state. Values with line breaks or that exceed the 512-byte line in the
  connection's encoding are refused before sending. Length and content limits
  beyond that are the server's (`FAIL SETNAME INVALID_REALNAME`).
- **Not tracked.** Other users' `SETNAME` messages are consumed silently; the
  remote realname is not stored (workstream for extended-join/WHOIS).

## Text input scrolling

`TextInput` is a single line drawn by GPUI. When the text is wider than the
box it scrolls horizontally (`scroll_x`, computed in `prepaint`) so the caret
stays visible, i.e. the end of what is being typed; painting is clipped to the
box, and mouse and IME positions add `scroll_x`.

`TextInput::new_multiline` (#616, the multi-line paste dialog) is the one
multi-line variant: the text is shaped as wrapped paragraphs (`multiline.rs`,
GPUI `shape_text`), rows are drawn inside a box of fixed height and scroll
vertically (`scroll_y`: it follows the caret when the caret or text changed,
else the wheel's position stays; a drag past the top or bottom scrolls on).
Up/Down keep a goal column, Home/End go to the start/end of the line up to a line break (not of the wrapped row, whose end and next start share an offset and would draw the caret on the wrong row), Ctrl+K at the end
of a line deletes the line break. Enter, Up, Down and the document start/end
keys are bound only under the key context `MultilineInput`, after all other
bindings (`input::bind_multiline_keys`), so they win over the chat draft's
Enter/Up/Down; every other editing key is the single-line input's.

In the dark theme the caret uses the text color in every text input, including
the native settings-style ones, because blue and the OS theme's caret color are
hard to tell from the dark input backgrounds (issue #219). In the light theme
the caret is blue, or the OS theme's caret color for native settings-style
inputs.

## D071 — SASL mechanisms: PLAIN and SCRAM-SHA-1/256/512 (#656)

2026-10-28. Each server chooses its mechanism (`ServerProfile::sasl_mechanism`,
added without a settings version change; files without it read as PLAIN, so a
profile with `sasl_enabled` keeps working). Whether SASL is used is a
separate checkbox (`sasl_enabled`), not an entry of the mechanism list, which
offers PLAIN, SCRAM-SHA-1, SCRAM-SHA-256, SCRAM-SHA-512 and (D072)
ECDSA-NIST256P-CHALLENGE, and is remembered while SASL is off.
EXTERNAL and the `-PLUS` (channel binding) mechanisms are out of scope.

- **No fallback.** The chosen mechanism must be in the `sasl=` list of
  `CAP LS` (a value-less `sasl` follows the server's answer). Otherwise the
  connection is refused; PLAIN or another mechanism is never tried without the
  user's say-so. A failure (902, 904–907), a bad challenge or a wrong server
  signature is a terminal `Refused`, as for PLAIN.
- **TLS for every mechanism.** SCRAM sends no password, but the rule stays the
  one of D024: SASL on means TLS on, and TLS cannot be turned off while SASL
  is on (`ConnectionConfig::validate`, `toggle_tls`). SCRAM is not a substitute
  for TLS.
- **Shared password and dialog.** PLAIN and SCRAM use the same SASL password,
  its saved note (`sasl_saved`) and the connect-time SASL dialog (D068), so
  changing the mechanism keeps a saved password. A failed SCRAM login opens
  the SASL fields as a failed PLAIN one does.
- **SCRAM (RFC 5802, RFC 7677).** `irc-core::scram` is a state machine; the
  GS2 header is `n,,` (no channel binding). The password is SASLprepped
  (RFC 4013, `stringprep`); one that cannot be is not sent. `=` and `,` in
  the account are escaped as `=3D` and `=2C`. The client nonce is 18 random
  bytes. The server's nonce must extend ours; the salt must be non-empty and
  at most 1 KiB; the iteration count must be 4096–1,000,000. A server
  message may be at most 8 KiB (base64) over its `AUTHENTICATE` lines; a line
  of 400 characters continues it. The server-final signature is compared in
  constant time and a mismatch is refused; a 903 before it was verified is
  refused too. After verifying it the client answers `AUTHENTICATE +` and
  waits for 903.
- **PBKDF2 off the runtime.** The derivation (up to a million iterations)
  runs in `spawn_blocking`; the worker waits for it. SaltedPassword,
  ClientKey and the other intermediates are zeroed after use and nothing is
  kept between connections; a `Scram` exists only during one exchange and the
  handshake clears its password when it has sent it.
- **Diagnostics.** The connection diagnostics (always on, no extra mode) record
  the stages: the mechanism, whether the server offers it, `CAP` replies,
  `AUTHENTICATE` stages with byte counts, SCRAM's iteration count, the
  numeric reply, the stage a failure stopped in (client-first, server-first,
  client-final, server-final) and whether the server refused or a client
  check failed; SCRAM `e=` values are shown only as a fixed RFC 5802 error
  name, any other value as "not shown". Also the signature check, the 90 seconds registration timeout with the stage SASL
  was in, and the numeric replies the worker already notes. Notes never carry
  a payload, proof, signature, nonce or password; the transcript shows
  `AUTHENTICATE <data>` as `[redacted]` and keeps `+`, `*` and mechanism
  names.

## D072 — SASL ECDSA-NIST256P-CHALLENGE and the SASL key (#657)

2026-10-29. `ECDSA-NIST256P-CHALLENGE` joins the mechanism list of D071 with
all its rules (TLS required, no fallback, the mechanism must be in the `sasl=`
list). The account name is the same field as for the other mechanisms.

- **Exchange.** `AUTHENTICATE ECDSA-NIST256P-CHALLENGE`, the server's `+`, the
  account name (base64), the server's 32 byte challenge, then the signature.
  The challenge is signed as the digest itself, with no further hashing
  ("prehash"), and sent DER encoded (a 70–72 byte `SEQUENCE` of two
  `INTEGER`s). This is the form `ecdsatool` and the services expect; it was
  checked against OpenSSL (`openssl pkeyutl -verify`, which also takes its
  input as the digest) and is fixed by tests that verify the signature with
  the public key as a prehash and show that a hashing verifier rejects it.
  The challenge is chosen by the server and the signature carries no IRC
  context; this interoperability-defined behavior can sign another protocol's
  digest if a key is reused. The settings note tells users to keep this key
  dedicated to this server. Each handshake signs at most one challenge; after
  sending the signature, another challenge is refused.
  A challenge that is not 32 bytes, is not base64 or is too long is a
  client-side stop (not a refusal), as for a bad SCRAM message. A server that
  closes the link early ends the attempt like any lost connection, and the
  registration timeout covers a silent one.
- **Library.** The `p256` crate (RustCrypto, MIT/Apache-2.0) does the
  arithmetic, key parsing and RFC 6979 signing; no code of another IRC client
  was copied (D042). It lives in `irc-core::ecdsa`; keys are made from
  `getrandom`, i.e. the operating system's random numbers.
- **The key.** It is kept in the credential store at
  `connection/<profile-id>/sasl-key` as the base64 of the 32 byte scalar and
  reaches the handshake as the `password` of `SaslCredentials` (whose `Debug`
  already redacts it); the handshake clears it after signing. The settings
  file holds only `sasl_key_saved`, a note like D068's, and the store is read
  only when the note is set or the user asks (show the public key, Generate,
  Import, Connect).
  Removing the server deletes the key (`forget_removed_profiles`); a settings import
  clears the note. A stored value that is not a valid
  P-256 key counts as missing. Choosing another mechanism leaves the key; the
  password and the key have separate entries and notes.
- **Settings.** With this mechanism the password row is replaced by the key
  section: Generate, Import PEM…, and for a saved key Show public key and
  Delete; the compressed public key (33 bytes, base64) is shown after making,
  importing or asking, with a Copy button that copies the public key only.
  Replacing a key (and Delete) asks first because the old key cannot be got
  back. Generate and Import ask without reading the store when the note is
  set, as this process's copy of the store may be older (#2017). Without the
  note they read the store, since the settings file may not have taken it
  (#2014), and skip the question only when the store says there is no key.
  With the local file as the store the plaintext warning of D068 is asked as
  for a password. The server must be saved first. Import reads at
  most 16 KiB off the UI thread, accepts unencrypted PKCS#8 (`PRIVATE KEY`) and
  SEC1 (`EC PRIVATE KEY`, also after an `EC PARAMETERS` block) and refuses an
  encrypted key, an OpenSSH or RSA key, a public key or certificate and any
  other curve, each with its own message. There is no export. The private key
  is never shown, copied, logged or put in an error message.
- **Failures.** A missing or invalid key stops the connection before it
  starts (a message pointing to the settings, no dialog, no network
  traffic); the same check in the handshake covers a key that became invalid.
  A refusal (902, 904–907) is `Refused(ConnectionRefusal::SaslKey)`, not
  `SaslFailed`: the password dialog is not opened, the error says to check
  that the key is registered for the account, and nothing reconnects.
- **Diagnostics.** The connection diagnostics record whether the key was read,
  the account name's size, the challenge's size, that it was signed and the
  signature's size, and the numeric result. The transcript, the notes and the
  `ServerLine` debug events show `AUTHENTICATE <data>` as `[redacted]` for the
  server's challenge too (before, a server's `AUTHENTICATE` data reached
  `ServerLine`).

## D073 — Channel settings and the numeric character reference mode (#680)

**Status:** Accepted

2026-10-29. Extends D050 and D060.

- **Mode.** `ServerProfile::iso2022jp_char_refs` (bool) becomes
  `char_refs: CharRefMode` — `Auto` (D060's "on": convert only when the text
  is sent in ISO-2022-JP), `Iso2022Jp` (convert what ISO-2022-JP cannot hold
  whatever the wire encoding is, for UTF-8 to a proxy such as Tiarra that
  converts onwards) and `Off`. The wire encoding never changes; only the set
  of characters written as references does. Files migrate on read: the old
  key `iso2022jp_char_refs` is an alias, `true` reads as `Auto`, `false` as
  `Off`, none as `Auto`; the new key is written. The server's mode applies from
  the next connection, as before.
- **Per channel.** `ChannelCharset` (the `/charset` store, one entry per
  channel) gains `char_refs: Option<CharRefMode>`; an entry exists while any of
  decode, encode and mode is set, and `None` follows the server. The
  connection's `ChannelCharsets` holds the mode and `Connection::pinned` asks
  it for the message's target before choosing, so a change made while a
  message waits does not alter the queued one. Conversion keeps all D060
  limits (text of `PRIVMSG`/`NOTICE` and `/me` only, service credentials
  untouched, converted text validated and length-checked). `UTF8ONLY` refuses
  non-UTF-8 encodings as before but not the mode.
- **`/charset`** edits the encodings only; `/charset reset` keeps a channel's
  mode.
- **Channel settings dialog.** One dialog of the settings window edits a
  channel: auto-join (checkbox), receive and send encoding, reference mode
  (each "follow the server" by default), "Reset to default" (encodings and
  mode only, not auto-join), Save and Cancel. It opens from a "Settings…"
  button on each auto-join row and from "Channel Settings…" in the channel
  context menu (which replaces "Add to / Remove from auto-join"); the menu
  opens the settings window on the server the channel belongs to and refuses
  if the form could not switch to it. Save writes the channel's entry and
  auto-join state together through the form's autosave; it never sends JOIN or
  PART. A channel that was never listed is added only when auto-join is on,
  but its other settings are kept either way. Channels are compared with the
  network's case mapping when opened from the menu. The list uses the active
  network's mapping, or conservative ASCII folding when no live connection is
  available so distinct names are not accidentally merged. Saving rejects
  names that cannot be IRC channel targets; a prefix alone (`#`) is a target
  (#1302). On a live `UTF8ONLY` connection, non-UTF-8 encoding overrides are
  rejected while numeric reference modes remain available.
- **Live connections.** After a save `apply_servers` makes the live
  `Connection` follow the profile's channel entries (changed ones set,
  removed ones cleared). On a `UTF8ONLY` server the encodings that cannot be
  used are left out and the mode still applies.

## D074 — Reject unsupported settings formats (#692)

**Status:** Accepted

2026-10-29. CayenChat has not released yet, so the startup migration for
version 10 and earlier plaintext passwords is removed instead of adding a
failure/retry transaction. Settings versions 1–10 are refused by both normal
loading and import, and the source file remains unchanged by either reader.
Plaintext password fields are not deserialized into `Settings`, and no startup
credential-store migration runs. This removes the path where a later save could
erase passwords after a store failure. Startup tries to keep a protected copy
before a later save can replace an unreadable file. Versions 11 through the
current version remain supported.

## D075 — Channel groups: display-only parents in the channel tree (#778)

Status: implemented.

A channel group is a heading beside the real servers that shows channels of
several servers in one list. It is only a place and an order in the tree;
there is no network, bouncer or connection behind it.

- **Move, not copy.** A channel is shown in exactly one place. Moving it into
  a group removes it from its server's part of the tree. The server heading
  stays even when it has no channels left, so the server log, the connection
  state and connect/disconnect remain reachable. A group heading has no
  connection state or connect/disconnect.
- **Nothing is sent.** Creating, renaming, deleting a group and moving
  channels never send JOIN, PART or QUIT. The connection, encoding, CAP,
  join state, logs and unread state of a channel stay with its real server
  (`NetworkId` is never the display parent).
- **Identity.** A grouped channel is the pair of server (profile ID when
  saved) and lowercased channel name, not a conversation, so it keeps its
  place through a reconnect, a part and rejoin, and a restart. New JOINs not
  listed in any group are shown under their server, as before. Private
  conversations cannot be grouped in this first scope.
- **One order model.** `AppState::display_tree` gives the groups (in
  creation order, above the servers), then each server with its remaining
  conversations. The tree rows, previous/next channel navigation, numbered
  shortcuts and the drag digits all read it.
- **Numbers.** Cmd+digit (D009) counts within the display parent of the
  selection: the group, or the server. Across networks inside a group.
  Server numbers (Cmd+Ctrl+digit) do not count groups. Next/previous server
  (#867) is the exception: it cycles the headings in tree order, groups with
  channels first, then the real servers. A real server selects its log; a
  group selects its first channel (an empty group is skipped, a folded one is
  not). The current place is the display parent of the selection, so a
  channel shown in a group counts as that group, not as its network. The
  "active" variants take a group only when it has an active channel and go to
  the first such channel. With a server row
  selected only the channels still under that server count. Group headings
  are not selectable; Up/Down skip them.
- **Collapse.** Clicking a heading folds or opens the group (saved). A folded
  group still shows its selected channel, and its heading shows unread and
  mention state of its channels. Channel rows in a group show their server
  name after the channel name, to tell same-named channels apart.
- **Operations.** Channel menu: Move to group (existing groups or New
  group…), Return to original server. "New group…" adds a row in the tree
  with a name field; Enter creates the group and moves the channel, Escape or
  leaving the field changes nothing. Dragging a channel into a group (row or
  heading; a heading appends) or within it reorders it, across servers.
  From another parent, a drop on the lower half of a row goes after it (the
  drop line is under the row; after the last row it is the end of the parent,
  #932); the upper half goes before it. A
  grouped channel can be dragged back only to its own server (row or
  heading); other servers do not accept it. The group menu renames and
  deletes; deleting a group that holds channels first says that they return
  to their servers and that nothing is sent. Empty groups are never removed
  automatically.
- **Saving.** `channel-order.json` gains an optional `groups` list (name,
  collapsed, members as server profile ID and channel). Same bounds and
  damage handling as the order (groups ≤ 64, members ≤ 2,000 each, repeated
  members dropped, unknown servers dropped at save). Files without groups
  read as before. The file's format and sizes are checked once, when it is
  read: a group name is kept trimmed, and a name that is empty, over 64
  characters or holds a control character drops the group (a name typed in
  the tree that is over 64 characters is refused the same way, not shortened).
  The running state only drops what the file cannot tell: repeated names and
  channels of servers that no longer exist.
- **Server folding (#866).** A real server heading also has a chevron arrow (chevron-right folded, chevron-down open; #924). Only
  the arrow folds or opens the server's channels and private conversations;
  the rest of the heading keeps its click (select the log) and double click
  (connect/disconnect), and the arrow's click does not reach it. A folded
  server still shows its selected channel. Nothing else changes: numbers,
  unread state and membership follow the full list. The state is saved as
  `collapsed_servers` (profile IDs) in `channel-order.json`; an absent entry
  means open, files without the field read as before, and profiles that no
  longer exist are dropped at save.
- **Folding settings (#2129).** Two switches, both off by default. "Collapse
  the selected channel too" folds the selected row with the others; the
  heading hiding it is drawn as selected, and the list keys start from it.
  Selecting another channel then opens its heading (group or server).
  "Expand and collapse servers when switching" opens the server switched to
  and folds every other real server (groups are left alone; a grouped channel
  counts as its own server's). Both act only when the selection changes, so a
  heading folded or opened by hand stays until then. Removing the shown server
  is not a switch. Since the switching can move the rows under the pointer,
  the second click of a double click goes to the row clicked first.
- **No text glyphs in the tree (#924).** Group and server folding use the
  Lucide `chevron-right` / `chevron-down` icons (13px, row text color), not
  `▶` / `▼`. Unread is shown by bold text only (the old `● ` is gone). A
  keyword notification (highlighted) puts a `bell-dot` icon before the name of
  a group, server or channel row, in the highlight color; no slot is reserved,
  so the name moves when it appears. The member menu's CTCP submenu arrow is a
  `chevron-right` too.
- **Connection state icon (#895).** A real server heading shows its state as a
  13px Lucide icon between the arrow and the name (arrow, icon, name), not as
  text marks after the name: `link` registered, `ellipsis` connecting or
  registering, `unlink` not connected. Every server shows one from the start (#902):
  at launch, after a manual disconnect and after a failure it is `unlink`
  (light grey, "Not connected" before any connection); `link` is a calm green,
  `ellipsis` neutral grey, all from the theme. The icon is display only (no click or drag of its own) and its hover text is
  the status text of the status bar. The conditions that pick the state are
  unchanged. The name is truncated to the row so a long name keeps the icon
  visible.
- **Bold headings.** Group and real server headings are bold only while a
  conversation listed under them is unread, folded or not. A channel moved into
  a group counts for the group, not for its origin server.
- **Not done.** Reordering groups themselves, grouping private conversations,
  and group names in the settings window.

## D076 — The channel menu's settings dialog is drawn in the chat window (#781)

**Status:** Accepted; the dialog became a window of its own in D088 (#950)

2026-10-30. Refines D073's "Channel settings dialog".

- **Where.** "Channel Settings…" in the channel context menu no longer opens
  the settings window. It shows the channel's dialog over the chat window
  (`ChatWindow::channel_settings`), for the server the channel belongs to, so
  a channel of another server needs no switching. The auto-join list's
  "Settings…" button keeps opening the same dialog inside the settings window.
- **One dialog.** `channel_settings_dialog::ChannelSettingsView` holds the
  state, drawing, keyboard handling and validation of both; it only edits a
  copy and reports Save or Cancel. The hosts write with the same
  `save_channel_choices` (`apply_charsets`: UTF8ONLY check,
  `set_channel_charset`, then `apply_auto_join`). Opening reads the settings
  file first, so `/charset` and other windows' saves are seen.
- **Saving from the chat window** starts from the settings file, changes only
  that channel's entry and auto-join state, saves the file and applies it
  through `apply_settings_change` (the live connection follows as in D073); it
  never sends JOIN or PART. An open settings window has no special call: like
  the other values the chat window writes, it takes the file's channel
  encodings and auto-join list over when it opens the dialog, saves or
  reloads (`storage::merge`), whole and per profile. It keeps a
  change of its own that is not saved yet; then that value wins as a whole,
  so a channel menu save made meanwhile to the same list or encodings is
  overwritten (accepted limitation). The settings window's own dialog saves
  into its form the same way and autosaves.
- **Behavior.** Header "Settings for #channel" with the server name; the body
  scrolls inside the panel and the footer (Reset left, Cancel and Save right)
  stays visible; an open encoding list scrolls inside its own box. The first
  control has the focus; Tab and Shift+Tab stay in the dialog; Up/Down move
  through an open list; Enter and Space act as GPUI keyboard clicks (on
  key-up) on the focused control; a save error shows between the body and the
  footer, so it is always visible; Escape closes an open list, then cancels. A
  click outside does not close it, so edits are not lost by accident. Nothing
  behind it receives input.

## D077 — Connection diagnostics are kept in `app` (#790)

**Status:** Superseded by D080 (#878)

2026-10-31. Refines the connection diagnostics above (#670).

- **Where.** `app::AppState` keeps each server's diagnostic lines, one log
  for the overview and one for the IRC protocol view
  (`record_diagnostic`, `diagnostics`, `clear_diagnostics`). `ui::session::
  ServerSession` no longer holds them; the chat window only draws and copies
  what `AppState` returns. This is a move, not a copy: the behavior did not
  change.
- **Why.** A line gets a `sequence` from its own counter in `AppState`,
  separate from the message counter, so a later change can reuse the message
  rows' selection, `search::Hit` and `search_goto` for diagnostics instead of
  building a second selection, search result type and line identity in `ui`.
  The message counter is the change detector of the combined log and of the
  all-logs search (`last_message_sequence`, `latest_sequence`, `search::
  revision`); a diagnostic line must not advance it, or logging alone would
  re-read every log and rebuild the combined log.
- **Kept.** Newest 1,000 lines per server and view; cleared when a new
  connection attempt starts; the recorded local date and time and the time
  since the attempt began, shown and copied identically; the masked text the
  IRC layer produced; an established session records IRC lines only while the
  transcript is on.
- **Kept apart from conversations.** Diagnostic lines are not in the server
  log, the combined log, the conversation log files, the unread counts or
  notifications. A removed server drops them with its other state.
- **Selection, copy and search (second step).** The diagnostics rows use the
  message rows' machinery: `LogSelection` (with the view it was made in; its
  rows are the lines' `sequence`s, so trimming or a new connection never
  moves it onto other lines), `search::Source::Diagnostics`, `search::Hit` and
  `search_goto`. Only the selected part is copied, as drawn; with nothing
  selected Ctrl/Cmd+C copies nothing, and View → Copy Connection Diagnostics
  stays the whole-view copy. Diagnostic sequences start at 0, below the
  messages' (2^62 and around), so they never equal a message's and a search
  still starts at the newest message, which keeps `Hit` ordering and the "current line"
  emphasis keyed by sequence alone. They are searched only while the
  diagnostics are on; "this log" reads the selected server's diagnostics in
  the view shown, "all" every server's in both views, and going to a hit in the
  other view switches views.
- **One selection across both (#799).** `LogPosition::row` is a line's
  `sequence` for messages too, so one `LogSelection` runs from a diagnostics
  row down into the messages; the selection no longer records a view. Copy
  joins the lines with newlines, the diagnostics shown now (the layout's rows:
  all of them, or only the newest while a channel is open and registered) as
  drawn, then the messages as a multi-line message selection copies them (D078: time and sender). A range keeps
  its lines when messages are trimmed or older history is added (no index
  shifting). It ends when the diagnostics view changes, the diagnostics go
  off, or the server starts a new connection attempt (sequences are shared by
  both views and never reused, so a kept range would cover other lines);
  a diagnostics line recorded after the range was made or last moved is
  outside it, drawn and copied alike (the selection keeps the next
  diagnostics sequence), so reconnects, protocol lines and the channel
  view's replaced newest line never join or move it. Diagnostics stay a separate type, not
  `Message`: a message has only a time of day.
- **Order key (#826).** The two earlier bullets' "keyed by sequence alone" and
  the halfway-point test `is_diagnostic_sequence` are gone: `Hit` and
  `LogPosition::row` are ordered by `LineKey = (LineKind, sequence)`, the
  diagnostics before the messages, and the kind is read from the value
  (`Source::Diagnostics`, the key's own kind). The counters are unchanged
  (messages still count from `SEQUENCE_ORIGIN`, which older pages need to
  count down from), as is the selection's snapshot of the next diagnostic
  sequence.

## D078 — Copying several log lines adds the time and sender drawn on each (#800)

**Status:** Accepted

2026-10-31. Refines D012, whose "log selection copies message-body text" is
kept for a selection inside one line.

- **One line.** A selection inside one line copies the selected part of its
  text only, as before (a `/me` selected whole keeps its `* alice `).
- **Two lines or more.** Each line is copied as
  `<time> <sender prefix><selected text>`, with the time and the prefix
  exactly as that line draws them: the time is the `TimeOfDay` string of the
  time column (no date, no seconds), the prefix is `sender_prefix` (`alice: `,
  `* alice ` for a `/me`, also for NOTICE). Activity lines (joins, parts) and
  server log lines have no prefix. In Reiwa mode a continuation line draws
  less, so it copies less: the same speaker in another minute has the time
  only, in the same minute the text only. The lead is derived with
  `reiwa_group::lead`, as drawing does. Nothing that is not drawn on a line is
  added. The first and last line keep their time and prefix and copy only the
  selected part of the text.
- **Text.** The sender goes through `display::neutralize_bidi` like the drawn
  one; the text is already neutralized when stored, and decoded character
  references are copied as drawn (`decode_char_refs`). The time and the
  separator between time and prefix are a single space.
- **Shared.** Lines are joined by `copied_log_line`, so a later selection
  across messages and diagnostics (#799) can reuse it.

## D079 — A full notified-line list drops history before live lines (#807)

2026-10-31. Refines the jump to notified lines (#789, `AppState::attention`,
at most `MAX_ATTENTION` entries).

- When the list is full, the oldest entry whose line is history (replayed or
  requested) is dropped to make room. With no history entry queued, a new
  history line is not kept at all; a new live line drops the oldest entry as
  before.
- So a page of history (bouncer replay, CHATHISTORY) full of matching lines
  cannot push out a live mention or private message not yet visited. Which
  entries are history is read from the line in the log at that moment, so the
  list gains no second structure; the order (per conversation, oldest first)
  is unchanged.

## D080 — Connection diagnostics go to the server log, and the switch is saved (#878)

**Status:** Accepted

2026-11-01. Replaces D077 (a separate diagnostics store with an overview and a
protocol view) and the diagnostics parts of #670.

A main purpose of the diagnostics is to give developers and users of IRC
servers and bouncers (soju and others) material to tell interoperability
problems apart. That material has to be one chronological log that is copied
like any other log, and a reproduction that includes a restart must not lose
the start of the session.

- **One place.** A stage note (`Event::Diagnostic`, the UI's own notes) and an
  IRC line (`Event::Wire`, with its → / ←) are appended to the server log of
  their network (`AppState::append_diagnostic_message`), mixed with the
  server's notices in the order they happened. `app::diagnostics`,
  `DiagnosticsView`, `ToggleDiagnosticsView`, `CopyDiagnostics`, the
  diagnostics rows and heading above the log, `LineKind::Diagnostic`,
  `search::Source::Diagnostics` and the selection's snapshot of the diagnostic
  counter are gone. Selecting, copying and searching are the server log's own.
  A new connection attempt no longer clears them.
- **Look.** A diagnostic line has the sender `DIAGNOSTIC_SENDER` and is drawn
  in the secondary text color; its text is `[1.2s] note` for a stage (the time
  since the attempt began, only on stage lines) or `→ line` / `← line`. The
  log's time column stamps it; the date, milliseconds and offset of the old
  stamp are not kept. Like every server line it marks nothing unread, has no
  highlight, notifies no one and is not in the combined log or in a log file.
- **When.** A stage note is always kept. An IRC line is kept until the
  connection registers, and afterwards only while the diagnostics are on;
  that gate lives only in the worker (`Connection::set_transcript`). The UI
  adds no second gate. With the switch off, an established session formats
  and sends no IRC line; with it on the cost of formatting and sending every
  line is accepted.
- **Whole tags while asked for.** The worker keeps a tag section whole when the
  UI asked for the transcript (`Transcript::requested`); before registration
  and not asked, a section over 512 bytes is still shortened. Masking of
  secrets does not depend on either. The protocol's tag limit bounds the line.
- **Retention.** The server log's own limit (2,000 lines per server, the oldest
  1,000 dropped past it). Wire lines may push out older notices of the server;
  recent traffic matters more than old notices. The log is in memory only.
- **Saved.** `Settings::connection_diagnostics` (default off, no version
  change) holds the switch, set by View → "Write Connection Diagnostics to
  Server Log" through `save_view_setting` and read at start. It is not
  `Experimental::debug_logging`, which writes the toolkit's stderr to a file.
  The settings window follows the file's value (`storage::merge`) so that
  its save does not undo the menu's choice.
- **Accepted.** Stage notes are always kept, also with the switch off, so the
  cause of a lost connection stays in the log. Only the per-line wire lines
  depend on the switch (the transcript gate in irc-core); the UI adds no
  second gate.

## D081 — A preview reserves room only once the link is known to be an image (#890)

- **Decision.** `Previews` builds its cache with `pending_after_confirmation`.
  A queued load, or a load whose fetcher has not confirmed an image, looks up
  as `Lookup::None`, so the row is a plain text link at its normal height while
  the load goes on. `Fetcher::fetch_confirmed` calls back once, before reading
  the body, when the final response (after redirects) is a 200 with an image
  type other than SVG; the UI forwards that to `PreviewCache::confirm`, keyed
  by the job, and then rows reserve the box (`Lookup::Pending`).
- **Unchanged.** Fetch policy and limits, failure records and the retry rule
  (transient failures only, after 300 seconds). A failure after confirmation
  (body cut off, too large, undecodable) still removes the box; it is a failed
  fetch, not a non-image. A declared length over the limit fails before
  confirmation. Fetchers without response headers keep the default, never
  confirm, and show the image when ready. Avatars keep the old behavior.
- **Accepted.** Rows drawn as text are remeasured when confirmed, like the
  existing remeasuring when a load ends.
- **Revised by D110 (#1320).** The box rule stands, but a slow unconfirmed
  load and a failure now show one line below the link.

## D082 — Our own avatar is always encoded as PNG (#904)

- **Decision.** `AvatarSource::encode` always writes PNG (extension `png`),
  after the unchanged crop and Lanczos3 shrink to at most 256×256. The
  transparency scan and the JPEG path (quality 88) are gone.
- **Why.** JPEG smeared flat colors and hard edges (pixel art, drawings,
  logos), and the 32 px display shrink made it worse. Output is at most
  256 px a side, so even noise stays around 200 KB, well inside the avatar
  fetch limit (`Limits::avatar`, 2 MiB); two formats were not worth it.
- **Unchanged.** Display-side thumbnails and chat image uploads.

## D083 — `7bit-jis`: ISO-2022-JP that keeps half-width katakana (#913; folded into `ISO-2022-JP` by D085)

- **Decision.** `TextEncoding::SevenBitJis` (label `7bit-jis`, after
  ISO-2022-JP in `ALL`, so 16 encodings) is a send policy of ISO-2022-JP. The
  encoder of `encoding_rs` (WHATWG) turns half-width katakana (U+FF61–U+FF9F)
  into full-width ones; `7bit-jis` writes them as they are, each run as
  `ESC ( I`, one byte per character (code point − 0xFF61 + 0x21) and
  `ESC ( B`, as Perl's `Encode` does (`iso-2022-jp` folds, `7bit-jis` does not).
  The default stays `ISO-2022-JP` (folding). Decoding is ISO-2022-JP's own.
- **One resolution.** `irc_proto::charsets::Charset { encoding, keep_kana }`
  and `Charset::for_label` resolve a label for `LineCodec::new` and for
  `irc-core` (`charsets::resolve`). `ChannelCharsets` entries, `Pin`, `Fixed`
  and `BodyCharsets::encoder` carry the `Charset`, so a queued line is written
  with the policy it was accepted with, and `encode_strict` checks the same
  bytes that are written.
- **Only the text.** `encode_line` applies it to the text of a `PRIVMSG` or
  `NOTICE`, also when the whole connection is `7bit-jis`; the rest of the line
  (target, tags, other commands such as `TOPIC`) is encoded as plain
  ISO-2022-JP. A run's closing `ESC ( B` is left out where the next run starts
  with an escape, because the WHATWG decoder treats two escape sequences with
  nothing between them as an error.
- **Character references.** `Auto` counts `7bit-jis` as ISO-2022-JP; the
  characters to refer to are chosen as before (half-width katakana can be
  written, so they are not referred to). KVIrc's mark is not carried either
  (`carries_mark`).
- **Effect.** Half-width katakana round-trip, so echo matching by text no
  longer misses them. Not changed: the default, lenient decoding (#911),
  generalizing echo matching, and commands other than `PRIVMSG`/`NOTICE`.

## D084 — Per-channel log looks: size, colors and a wallpaper (#928)

- **Decision.** The channel settings dialog (D076) has a "channel log look"
  section: a font size, a background, an alternate row and a text color, a
  wallpaper file and its filter settings (D088). An empty field follows the
  global appearance. The values are `Appearance::channel_looks`, a list
  keyed by server profile id and channel name (matched with the network's
  case mapping, as the encodings are), not part of the server profile:
  looks are appearance, the encodings belong to the connection. Files
  without the list read as no overrides, and entries with a bad color, size
  or percentage are cleaned on load; at most 256 channels.
- **Applies to** the channel log only, to its text size, background and
  alternate rows, and the default text color (time, nicknames, links and
  the other colored parts keep theirs). The colors are one set for both
  themes. A wallpaper gives the alternate rows the background's opacity, so it
  shows through them.
- **Wallpaper.** `media::wallpaper` reads a local file (≤ 16 MiB, through
  the preview decoder's limits and decode gate), keeps at most 640 px a side,
  and blurs it, so fine detail is lost. This happens once per file, on a
  background thread; the window keeps one result (the selected channel's)
  and drops a result that arrives for another key. Each slot holds the
  `CancelFlag` of its load (#986): releasing the slot (another file or blur,
  no wallpaper, window closed) cancels it, and the load stops at its next
  check (before the file is opened, after it is read, at and after the
  decode gate, before the blur) and its result is not applied. A read blocked
  in the OS, a decode or a blur already running is not interrupted, so a
  superseded load can still finish that step. The picture is the
  backmost layer and the log's background color lies over it with an
  opacity, so a high-contrast photo leaves the text readable in the light
  and the dark theme (D088 replaced the first version's baked-in tint and
  strength by this). There are no tiling or position options. A file that
  cannot be read shows no wallpaper.
- **Not done.** A transparent background or window, and
  separate light/dark colors. (Other panes and the standard wallpaper: D089.)

## D085 — `7bit-jis` folded into `ISO-2022-JP` (#942)

- **Decision.** Sending in `ISO-2022-JP` now keeps half-width katakana
  (U+FF61–U+FF9F) as JIS X 0201, each run as `ESC ( I` … `ESC ( B` (D083's
  encoder), and `TextEncoding::SevenBitJis` is removed (15 encodings). The two
  differed only in text with half-width katakana, and the receiving side keeps
  them already (lenient decoding, #911), so only the send default folded. Text
  without half-width katakana is byte-identical to before (and to
  `encoding_rs`), including the line-end state of #915/#917.
- **Not WHATWG.** CayenChat's `ISO-2022-JP` is therefore a variant: WHATWG
  `encoding_rs` and Perl's `Encode` `iso-2022-jp` turn half-width katakana into
  full-width ones; CayenChat does not. A receiver that cannot read `ESC ( I`
  shows such text garbled; this was accepted by the maintainer.
- **Compatibility.** The label `7bit-jis` (any case, `-`/`_`) still resolves,
  to ISO-2022-JP (`Charset::for_label`, `TextEncoding::parse`), and a saved
  `seven_bit_jis` (server profile or channel entry) is read as `iso2022_jp`
  (serde alias), written back as `iso2022_jp`.
- **Simplified.** `Charset` no longer has `keep_kana`; the encoder keeps
  katakana whenever the encoding is ISO-2022-JP. Character references `Auto`
  count ISO-2022-JP only. A channel can no longer ask for the folding form.

## D088 — Wallpaper filter settings per channel (#950)

- **Decision.** D084's fixed filter (sigma 8, 60 % tint) hid photos. The
  wallpaper is now the backmost layer, drawn as loaded, and the channel
  log's background color lies over it with an opacity; contrast is adjusted
  with that opacity, not by changing the picture. Layers, back to front:
  wallpaper, background color (with opacity), alternate rows, text. The
  channel log look gains three settings (`wallpaper_blur`,
  `background_opacity`, `wallpaper_fit` of `ChannelLook`, no version
  change; D084's `wallpaper_opacity` is gone and an old value is ignored):
  - **Blur**: sigma in px of the kept (≤ 640 px) picture, 0.0 to 3.0 in
    steps of 0.1 (stored as tenths, `wallpaper_blur_tenths`, 0 to 30; 0 is no
    blur). The only filter applied to the image. Default 0.0. The maintainer
    found the first range (0 to 20, default 3) too strong (2026-11-07); a
    whole-pixel `wallpaper_blur` of that build is not read.
  - **Background opacity**: percent of the log background color laid over
    the wallpaper, 0 (picture only) to 100 (picture hidden). Default 50. It
    is the alpha of the channel's background color. The path is general, not
    wallpaper's own (`channel_look::backdrop`: the picture, if any, and over
    it the pane background with its alpha; `ResolvedLook::background`).
    The maintainer decided (2026-11-06) that this issue builds it and #930
    is redone on it, so #930 reuses `backdrop` for the other panes and
    keeps this value as the channel's override. An alternate row replaces
    the background instead of lying over it (so the opacity is not added
    twice and the stripe keeps its strength): it paints the picture again
    over its own area (`channel_look::alternate_row`, the picture placed as
    the pane placed it) and its color, with the same alpha, over that. A row
    that is flashing by a jump keeps the plain color meanwhile. Making the
    window see through to the desktop belongs to #930.
  - **Fit**: `cover` (default: proportions kept, the log covered), `stretch`,
    `contain` or `center`,
    laid out by `channel_look::fit_bounds` on the log's real box (GPUI's
    image element forces the picture's own proportions on its box, so the
    fits would not differ; a canvas paints the image instead; `center` is
    centered here, while GPUI's `ObjectFit::None` keeps the origin). The box clips what overflows, and
    `contain` leaves the background color at the margin. `center` is the
    kept picture at its size, already reduced to 640 px, so not the file's
    original size. A name this version does not know reads as unset.
- **No inheritance.** There is no global counterpart of these three, so
  each always holds a value: the default is shown and used until it is
  changed, and a value equal to its default is stored as unset. The text
  fields (size and the three colors) still follow the global appearance
  when empty.
- **Filtering.** Once per file and blur when loaded, on the background
  thread. The window's one held picture is keyed by file and blur; changing
  either loads again and drops a result for an older key. Color, opacity and
  fit are not part of the key, so moving their controls never reprocesses the
  image and shows at once. Values in the file above the range are capped on
  load.
- **Controls.** Blur and opacity are sliders (`slider.rs`: click or drag on
  the track, arrow, Home, End and Page keys when focused). The fit is four
  buttons. The defaults (blur 0.0, wallpaper strength 50 %, i.e. background opacity 50 %
  since #1017, fit `cover`) are the
  maintainer's choice after trying real photos (2026-11-07).
- **Choosing the image and its range** (`channel_settings_dialog/
  wallpaper_crop.rs`; the range editor itself is the one shared with the
  avatar editor, `crop_editor::ImageCropEditor` with `CropConstraint::Free`
  here and `Square` there, so drag, resize, close-up and drawing exist
  once, #968). The "Browse…" button and a file dropped on the
  window both read the file in the background as an attachment
  (`image_upload::read_in_background`, so a macOS file promise from Photos
  is read before the platform deletes it, as for the avatar) and decode it
  with the avatar editor's decoder (`media::avatar_edit::open`: preview
  limits, EXIF orientation, at most 2048 px). A rectangle of any shape,
  moved by its inside and resized by its corners or sides (`Region`; a
  grab reaches 9 px beyond them, also in the margin around the picture, so
  an edge of the image can be grabbed), selects the range. As in the avatar
  editor, a rectangle released under half of the image on both sides is shown
  enlarged (twice its size around its center, sharpened off the UI thread by
  `AvatarSource::region_preview`) so it can be adjusted precisely; "Whole
  Image" returns to the full view. "Use This Range" cuts it out, shrinks it to at most 1280 px and
  keeps it as a PNG named by its content in `wallpapers` of the data
  directory (`storage::wallpaper_directory`; in a test build, of its test
  directory). The field then holds that path, so the original may be a
  temporary file or be moved later. Nothing deletes these files: equal cuts
  share one file (named by content), and a saved setting of another channel,
  or one not yet saved, may still name it. A new cut leaves earlier files in
  place; each is at most a 1280 px PNG, and a later cleanup would have to
  check every channel's saved settings first. HEIC/AVIF cannot be decoded here and are
  refused with the avatar editor's message (export as JPEG). A path typed
  into the field is still used as it is, without the editor. Escape closes
  the editor before the window.
- **A window of its own.** The channel settings are no longer a modal dialog
  (D076): "Channel Settings…" and the auto-join list's "Settings…" open one
  window per channel (`ChatWindow::channel_settings_windows`; a second
  request raises it), placed beside the chat window like the settings
  window. The chat window shows each edit at once (`preview_channel_look`,
  in memory only); the file is written 250 ms after the last edit, and when
  the window closes by any means, through
  `ChatWindow::apply_channel_settings` (file first, then
  `apply_settings_change`; it never sends JOIN or PART). Only the fields
  the window changed since it opened or last saved are written, over the
  file's current values, so a `/charset` made meanwhile is not rewound; the
  window itself keeps showing what it opened with for the fields it did not
  edit. A value that cannot be saved is
  reported in the window and the last saved state stays. When the
  application quits (`cx.on_app_quit` of the window), an edit still waiting
  is written to the settings file alone, and only when it is valid: no
  window is read or updated, the quit is never held back, and a window
  without an edit writes nothing. An edit the write cannot take (at most the
  last 250 ms of editing) is lost, which is accepted. Reset returns the
  encodings, character references, look and sliders to the defaults but
  keeps the auto-join choice. Escape closes an open list, then the window.
  The settings window no longer hosts the dialog.

## D086 — History is appended in processing order, not placed by reserved sequences (#954)

- **Decision.** Recent history (`LATEST *`) and reconnect recovery no longer
  reserve sequences. A reply is held while it arrives and, when it ends, put
  in server-time order among itself and appended to the end of the log with
  ordinary sequences. The log reads in the order the client processed things:
  disconnect, rejoin, recovered lines; and on a first join, `has joined`, then
  history (it used to come before the JOIN line).
- **Why.** Reserving a slot at the disconnect (`ResumePoint`, 256 sequences)
  or before our JOIN (`reserve_join_history`) put recovered lines above the
  "disconnected" line, so after a sleep and reconnect lines posted during the
  outage appeared before the event that cut them off, and history looked as if
  it did not work. KISS: the client does not build an order.
- **Kept as safety, independent of order.** The pending record (now only "a
  reply is expected"; a reply without one changes nothing), the per-
  conversation duplicate filter just before each append, `Provenance::Requested`
  (no unread, highlight or notification), the gap note (appended when an
  incomplete recovery ends), the wire reference of `ResumePoint` (msgid or
  timestamp), and server-time ordering inside one reply.
- **Limits.** `app` no longer caps one reply (the sequence reservation did);
  irc-core's `MAX_HISTORY_LINES` (100) and the retained-line limit remain.
- **Unchanged.** Older pages (scrolling back) still take reserved sequences
  below the log (D030); wire traffic and protocol are unchanged.

## D089 — Appearance themes (`.cayentheme`) and standard wallpapers for four areas (#962)

- **A theme is a source, not the setting.** Applying one copies its values
  into `Appearance` (the light or the dark half, by the theme's `mode`);
  nothing edited afterwards reaches the theme, and a theme never touches
  connection or behavior settings. `Appearance` records only where the values
  came from: `origin` (light) and `dark.origin` hold the theme's name and
  `Appearance::fingerprint` of the values right after applying it. "Modified"
  is the fingerprint differing from the current values (colors, popup opacity,
  fonts, wallpapers; case of a color ignored), so there is no second copy to
  keep in sync. No origin is the built-in **CayenChat Default Light** /
  **Dark** (never stored, always the `Default` values), modified when the
  values differ from them; "use default" applies the built-in theme and
  clears the origin. Settings written before this read as the built-in name,
  modified when their colors differ.
- **Fonts: shared, or separate per theme.** `Appearance.fonts` (a `FontSet`:
  name and size of the six areas, flattened so the saved keys are the old
  ones) is used by both themes by default. The option `split_fonts` makes the
  light and the dark theme use `light_fonts` / `dark_fonts` instead
  (`Appearance::fonts(dark)`). The first time it is switched on both start as
  a copy of the shared fonts; switching it off keeps both for the next time
  and the shared ones are used again. A theme carries the fonts of its own
  side only. Applying one while the fonts are shared moves to separate fonts
  only if they differ from the shared ones, and never changes the other
  side's, so the other side's "modified" mark stays as it was.
  `url_tooltip_opacity` is still one value for both sides (a theme sets it for
  both). The settings form shows one side's fonts at a time while they are
  separate (a light / dark switch above the rows).
- **Font sizes are real px values**, not 0 for standard: log, combined log,
  input and time 13, channel tree and member list 12 (`FontSet::default`).
  A saved 0 or a missing key reads as the area's standard size, other values
  are clamped to 8–40, and "restore defaults" writes the numbers. The fields
  show the number and have a − / + button (1 px; dimmed at 8 and 40) beside
  them. A channel's own size keeps 0 for "follow the pane" (D084). Since the
  time size is always set now, it no longer follows a larger channel log size.
- **Standard wallpapers: shared, or separate per theme (#990).** One option
  for all four areas, `Appearance.split_wallpapers`, decided only by
  `Appearance::wallpapers(dark)` / `wallpapers_mut(dark)` (drawing, the
  settings, the theme export and a channel's inheritance all go through
  them). Shared (the default for new settings): `shared_wallpapers` serves
  both themes and the settings show one miniature without the light / dark
  buttons. Separate: `wallpapers` (light) and `dark.wallpapers`, one side at a
  time by the buttons. Switching keeps every set that was set by the user. A
  side that was never set while separate (`light_wallpapers_own`,
  `dark_wallpapers_own`) follows the shared set at every switch to separate,
  so what was set while shared does not vanish; a side that was set while
  separate is kept as it is, empty ("no wallpaper") included, through
  switches, saves and loads. Settings that moved to separate from older ones
  count both sides as set and fill the shared set from the theme shown at the
  first switch back (`shared_wallpapers_unset`). The key is unset until chosen: settings from before it read as
  separate when the two sides differ, as shared (starting from that picture)
  when they are the same, and as shared when neither is set; an unset key is
  not written. Applying a theme sets its own side through
  `set_theme_wallpapers`; while shared and different from the shared set it
  moves to separate first, the other side starting as what it shows now
  (never an older separate set), like the fonts. `wallpaper_paths` lists all
  three sets so no kept file is pruned. The checkbox is worded like the
  fonts': "Use different wallpapers for light and dark", checked while
  separate (#1050). The sliders have the same order in the Appearance tab and
  the channel settings: strength, blur, brightness, saturation.
- **Standard wallpapers.** `RegionWallpapers` (`wallpapers` for light,
  `dark.wallpapers` for dark while separate): a file path, a background opacity and a blur
  per area (opacity: percent of the area's background color laid over the
  picture, 100 hides it, as in D088; blur: tenths of a pixel, 0 to 30, as in
  D088; both with the sliders of the Appearance tab, one percent / tenth at a
  time) — channel log, combined log, member list, channel tree.
  They reuse `media::wallpaper` and the drawing of D088 (default fit;
  one result per area, keyed by file and blur) with one slot per area.
  **The mix and the pane's opacity are independent (#989).** The wallpaper's
  opacity is the mix of picture and background color; the pane's opacity
  (#930) is how much of that mix covers the desktop. They were one product
  (the pane's times the wallpaper's on the color only), so changing the
  pane's opacity also changed the mix. `channel_look::Layers` now holds the
  two layers (`region_wallpaper`, `resolve`): the color with alpha `p·b` and
  the picture under it with `p·(1−b)/(1−p·b)` (`p` the pane's opacity, `b`
  the mix), whose "over" composition on the desktop is exactly
  `p·(picture·(1−b) + color·b) + (1−p)·desktop`. GPUI has no group opacity,
  so the picture is drawn with the element opacity. With `p = 1` it is the
  former stack (opaque picture, color at `b`). The channel log paints as D088
  does for a translucent pane (each row, the filler and the frame strips paint
  the picture at its alpha and their color), and so does the combined log, its
  alternate rows included (they used to add a half-transparent layer over the
  picture, which broke the pane's opacity). Where a contain or center fit
  leaves the box bare, the picture's layer carries the pane color (`gaps`,
  `paint_picture`), so the pane's opacity holds there whatever the mix. The
  member list and tree always use the backdrop layer and paint no background
  of their own while their picture is on show. A test composes the layers
  against that formula for pane opacities and mixes, and
  `scripts/e2e/opacity_gui.py` checks the pixels of the channel log (picture,
  beside it, frame) and of the combined log's rows. The alternate rows of
  the channel log show the picture again under their own color (D088). The
  member list and tree draw the picture and their background over it on the
  pane; the cached views inside no longer paint the tree's background.
  A channel's blur is its own once set, also 0 or the default (as its
  opacity): an unset one follows the standard wallpaper's.
- **Per-channel looks (D084) override the channel log's standard.**
  `ChannelLook::no_wallpaper` joins the path: *inherit* (neither), *none*
  (`no_wallpaper`), *own* (a path); the two never coexist. A channel's background
  opacity applies to whichever picture shows; it is the channel's own once the
  slider has been moved, also at the default (`ChannelLook::background_opacity` is
  stored as `Some(50)`), and only an untouched one follows the standard
  wallpaper's. Files from before read as inheriting,
  which is the former display while no standard wallpaper is set. Theme
  changes never touch `channel_looks`.
- **File.** A `.cayentheme` is one JSON document, gzip-compressed on export
  (`flate2`; no archive format): `version` (1), `name`, `mode`, `colors`
  (keys of `ThemeColors`; a missing key takes the built-in value, an unknown
  one is ignored), `url_tooltip_opacity`, `fonts`, `wallpapers` (per area
  `data` as Base64 and `opacity`). It holds no server, channel, per-channel
  setting or path. Import accepts the gzip and the plain JSON, told apart by
  the gzip magic bytes. Limits: file ≤ 48 MiB, expanded JSON ≤ 64 MiB (read
  through `take`, so a compression bomb stops there), each image ≤ 8 MiB
  decoded, 80-character names with control and bidi control characters
  dropped, version, colors (`#RRGGBB`), numbers and every image (format and
  pixel limits through `media::wallpaper::validate`, which the caller passes
  to `storage` as a function so `storage` keeps no image dependency) are
  checked before anything is applied; a failure changes nothing.
- **Library and files.** Imported themes live as gzip files under
  `<config>/CayenChat/themes/` with an `index.json` (at most 64; ids are
  generated and checked before they name a path). Applying writes a theme's
  images to `<config>/CayenChat/wallpapers/<sha256-prefix>.<ext>`, so the
  applied appearance depends on neither the distributed file nor the library:
  deleting a theme changes nothing applied. Applying then removes files there
  that neither the saved nor the new settings use (only names of that form).
  A wallpaper the user picks or drops (#989) is copied, after
  `media::wallpaper::validate`, to `wallpapers/wallpaper-<hash>.<ext>` (named
  by content, never pruned by theme applying, whose names are 64 hex digits, the SHA-256 of the content),
  so the original or a Photos file promise may vanish.
- **Editing the standard wallpapers (#989).** The Appearance tab shows a
  miniature of the chat window (channel log over combined log on the left,
  member list over channel tree on the right) for one side at a time, chosen
  by light/dark buttons, starting on the theme in use. Each of the four areas is its own drop target
  (`ExternalPaths`, with the file promise kept alive until read) with its own
  "Choose image…" button; the file dialog and a drop both end in
  `SettingsWindow::wallpaper_offer`, whose target (side, area) is fixed when
  it starts. A failure shows its reason and keeps the earlier wallpaper. The
  selected area's change / clear / strength controls sit below. Each area
  shows its picture under the pane color at the opacity
  `channel_look::region_wallpaper` resolves, the chat window's own rule (the
  miniature draws the pane opaque: it shows the mix, which the pane's
  opacity does not change, on the settings window instead of the desktop). The
  picture is loaded by the same `channel_look::Wallpaper` slot as the chat
  window's (`media::wallpaper::load`: ≤ 640 px, first frame, decode gate,
  released when the area has none), never by GPUI's path-based `img`, which
  has no size limit and decodes every frame. A drag over an area marks that
  area (border and fill) apart from the selected area's ring. The
  miniature shows the standard values only, never a channel's own. The
  selected area's strength (100 − the stored opacity) and blur are sliders;
  the former ±5 % buttons are gone.
  **Details (#989).** Each area has a "Details…" button that opens a panel for
  the selected area: the same range editor as the channel settings
  (`wallpaper_crop::CropState`, shared by both screens; opening the details
  starts the editor on the area's existing image, with no file dialog and no
  extra button (#1045); an area with no image shows no editor until one is
  chosen with "Choose image…". Using the range cuts it out and keeps it as
  `wallpapers/wallpaper-<hash>.png`, set on the area it was opened for) and
  the fit (`RegionWallpaper.fit`, also in
  `.cayentheme`; unset is cover; a channel's own fit still wins, also an
  explicit cover: the channel's fit is an `Option`, and while it is unset the
  fit buttons show the standard wallpaper's). The strength and blur sliders and
  their labels (`wallpaper_strength`, `wallpaper_blur`) are the same keys on
  both screens; the channel's strength slider shows 100 − its background
  opacity. The miniature's "Choose an image…" button is a Tab stop of the
  channel settings (the old path form is gone).
- **The channel settings show the same miniature for the channel log
  (#989).** `channel_settings_dialog/wallpaper_preview.rs`: the picture the
  channel shows (its own, the standard one or none, resolved by
  `channel_look::resolve` from the dialog's fields and the chat window's
  standard wallpaper) under the log's colors, with the same drop target
  (marked while dragging), "Choose image…" button and "No wallpaper" label.
  Its own `channel_look::Wallpaper` slot loads the picture like the chat
  window's. A drop or choice ends in `offer_wallpaper` as before (the range
  editor). The old path field, Browse button and drop hint are gone; the
  path is kept as state only.
- **The chat window keeps `saved.appearance` current.** An appearance saved
  by the settings window is applied to the chat window (`apply_settings_change`)
  and now also copied into `ChatWindow::saved`. The channel settings window
  previews and takes back a look from `saved.appearance`; with the older copy,
  opening it showed the appearance from before the standard wallpapers were
  set and so removed all four from the chat window (#989).
- **Export** writes only the edited light or dark half, under a name asked for
  first (the origin's name is the default) and a file name and place from the
  OS save dialog; it changes no setting, origin or modified state, and fails
  rather than leave out a wallpaper that cannot be read or is too large.
- **Applying is asynchronous.** Only the images are read and written off the
  UI thread (`ThemeFile::prepare`); the prepared theme is then set on the form
  as it is when that finishes (`PreparedTheme::apply_to`), so no copy of the
  form is carried back and an edit made meanwhile is not undone. Unused images
  are removed after that, judged against the form as it is then. Moving to
  separate fonts for a theme keeps the other side's fonts as shown now.
- **Not done.** Sharing other than through files, and behavior switches such
  as alternate rows in themes.

## D087 — The credential store is used only on its own thread (#640)

- **Decision.** All access to `CredentialStore` (reads, writes, deletions,
  the system-store probe, copying to another backend) goes through
  `ui::secrets::run`, which runs a job on one dedicated thread and returns the
  result as a future. The UI thread no longer calls the store. Moving only some
  entrances (as #638 tried) made the UI wait for the store's lock held by a
  background write; one thread for all of them cannot.
- **Why one queue.** Jobs are serialized in the order queued, so the order of
  a write and the read after it, or of a backend switch and the removal of its
  originals, needs no further coordination.
- **Effects.** Connect, reconnect, startup, the credential dialog's submit,
  an image upload and the settings' Connect and password buttons proceed when
  the result is in, not at the click. While a read is pending a second Connect
  for the same server, or a second submit of the same dialog, is ignored. A
  failed deletion of a removed server's secrets no longer fails the save that
  removed it: the file is written, the error is shown and the deletion is tried
  again at the next save. An ordinary quit waits for outstanding jobs and says
  so, and offers a forced quit after two seconds (#982, `architecture.md`,
  Credentials); the system's shutdown and signals wait at most two seconds.
  Reads count too: a read stuck on a permission prompt also holds the queue
  behind it, and the choice to quit anyway is the way out. A save or delete
  that fails while the quit waits, or a note that cannot be written, stops the
  quit from going on by itself: the dialog says so and the user quits anyway
  or cancels. A failed read does not.
- **What a result is applied to.** A result is tied to what it was read or
  written for, because the UI keeps changing while a job waits. A read of a
  server's secrets carries the profile it was read for; if the profile has
  changed when the result arrives (another mechanism, saved marks, channels)
  the result is dropped and read again, so a key is never sent as a password.
  What finishes a write (a server's registration, the note that a password or
  a SASL key is saved, the record of a new store) is bound to the settings
  window and the server it shows. No mechanism outside the window completes
  it; the window is kept still instead (next item).
- **Restriction while the store is written (decided by the maintainer).**
  The settings window counts what the store thread still owes it
  (`store_waits`: password, SASL key and upload token writes and deletions, the marked
  passwords of a new server's Save or Connect, and a move to another store).
  While it is above zero the window refuses to leave (`save_before_leaving`,
  the one exit of the title bar, Escape and quit) and refuses to show
  another server or remove one (`switch_server`, which also serves the main
  window's "Server settings"), and a second Save, Connect or move is ignored.
  Only this window waits: the main window's menus and tabs and other windows
  keep working. The costs are accepted: a store that does not answer keeps the
  settings window open and refuses an ordinary quit (a signal or the system's
  shutdown still ends the app), and a refused attempt can be made again a
  moment later.
  The reason is shown (#965): while `store_waits` is above zero
  the note `credential_store_waiting` ("waiting for the credential store;
  answer the operating system's prompt if there is one") is shown in a band
  above the scrolling pane, so it is readable wherever the pane is scrolled,
  and it goes when the wait ends. An autosave that falls due
  meanwhile is not made but scheduled again (`autosave_committed`): a move
  records the new store in the file before the window learns of it, and a save
  in between would write the old one back. In production only `Worker` holds
  the store; `Credentials` is the store of tests without a worker.
- **Switching the store.** Each job uses the store that is current at its
  place in the queue (`Worker::current`), not the one installed when it was
  queued. `Worker::current` is the only owner of which store is in use
  (`secrets::store` reads it); no window keeps a copy, so a window closed
  during the move leaves nothing stale, and a move to the store already in
  use does nothing. The move is a single job (`run_switching`: copy, record
  the choice, delete the originals) that switches the store as it ends, so a
  password saved or removed meanwhile is queued before it and copied, or
  after it and goes to the new store.
- **Accepted limitation.** The settings file is read after the copy and
  written at once, so a setting saved by another window during the copy is
  kept. The read and write are made under the settings write lock, like the
  writes of the saved notes after a store result (`spec/architecture.md`,
  "Settings write lock", #1906); the file is not serialized with the store
  queue.
- **Not done.** Settings file reads and writes stay on the UI thread (the
  move to another backend is the one place that does it on the store thread).

## D090 — Changing a server's host deletes the passwords sent to it (#973)

Passwords are stored under the server profile's ID, so a changed host would
otherwise be sent the old host's passwords.

- **What goes.** The server password, the SASL password and the channel keys:
  the values sent to the server as they are (`ServerProfile::host_bound_secret_keys`).
  The SASL ECDSA private key stays: only signatures leave, and a new key
  would have to be registered with the network again.
- **What counts as a change.** `ServerProfile::host_differs`: the host after
  trimming and lower-casing. The port, TLS and every other field never delete.
- **Where.** `save_settings` (autosave and the Save button alike) and Connect
  (before anything is read for the connection) compare the settings with the
  saved ones. All go through
  `start_host_change`; Connect goes on once the old passwords are deleted, and
  a cancel or a failure starts no connection. A change with passwords noted
  as saved (`has_host_bound_secrets`) asks in an OS dialog. For a profile whose
  channel key scan is still pending (`channel_key_scan_pending`) the notes do
  not say, so the store thread looks for the possible entries first and the
  dialog is shown when one exists (an entry that cannot be read counts as
  existing); none, no dialog. Either way the possible entries are deleted.
  The possible entries include the disabled auto-join channels, which the
  scan skips but a key may be stored for (`host_bound_secret_keys`).
- **Order.** Confirm, delete the entries on the store thread, clear the notes
  (`server_saved`, `sasl_saved`, the keyed channels; written to the settings
  file at once), and only then save the new host. Cancelling, or an entry that
  cannot be deleted, saves nothing: the form goes back to the old host and
  says why. The old passwords are therefore never stored next to the new host.
- **SASL keys made or imported (#1881).** The settings window keeps the saved
  profile as it was when Generate or Import was pressed. If the saved profile
  no longer connects to the same place when the key is ready or a prompt is
  answered (`ServerProfile::same_destination`: host, port, TLS, certificate
  check, plaintext `PASS`, SASL switch, mechanism and account), nothing is
  stored. This covers what the window has already reloaded; what it has not
  is refused at the write (#1874, below).
- **Connections.** A session keeps the configuration it connected with.
  `runtime::connection::matches_profile` compares the host exactly, so a reconnect
  or dialog after the change neither reuses the passwords held in memory nor
  reads the store for the changed profile; it asks to connect again.
- **Typed secrets across a settings reload (#1910).** The settings window
  rebuilds its form from a file another client changed. Secrets typed and not
  yet stored (the shown server's fields and the hidden servers' `drafts`) are
  carried over for each server the new file still sends to the same place
  (`runtime::connection::same_secret_destination`, the test a write makes
  below; `drafts` hold only server and SASL passwords and use
  `ServerProfile::same_destination`). The rest is dropped: what moved before
  the rebuild goes as in "Saves from a stale settings window" below.
- **Writes by a stale client (#1874).** Another client sharing the settings
  file and the store may have moved the profile since a window took its copy.
  Every password or SASL key typed for a registered server (the settings
  window's Save and key import, the connection dialog's "save password") is
  stored through `runtime::connection::set_secret_for`: on the store thread the
  file's profile must still send it to the same place
  (`ServerProfile::same_destination`: host, port, TLS, certificate check,
  plaintext `PASS`, SASL switch, mechanism and account; for the manual
  FILEHOST credentials also the URL, authentication and user name). It checks
  again after the write, which can wait for an unlock, and deletes the entry
  if the destination moved meanwhile. The check, write, check and delete run
  under one lock across programs (`CredentialStore::set_if`,
  `credentials.write.lock`), which every write and delete through a
  `CredentialStore` takes, on every backend: otherwise the delete could remove
  a password another client saved for the new destination in between. A
  refusal is reported like any failed save. A new server's checked passwords
  go the same way, once it is registered (#2006).
  The file check cannot see a change the settings window itself has not saved
  (a save that failed, such as on the write lock, #1907, or text not taken
  over): while the shown server connects somewhere other than what is saved,
  the window stores no password or SASL key for it and asks for the save again
  (`runtime::connection::same_secret_destination`, the same comparison).
- **Deletes by a stale client (#1879).** The settings window's Delete buttons
  (passwords, manual FILEHOST credentials, SASL key) go through
  `connection::delete_secret_for`: the same destination check against the
  window's saved copy, under the same lock (`CredentialStore::delete_if`). A
  refusal keeps the entry and the saved note. A destination only shown, not yet
  saved, does not refuse a delete: the entry belongs to the saved one. The
  deletion on a host change (#1888) goes the same way, compared with the profile
  the change was found against: a server moved while the dialog was open keeps
  its entries, and the window goes back to its saved host, as on a cancel.
- **Saves from a stale settings window (#1901).** The window writes the whole
  file, so before a save or a reload it merges the file into what it holds
  (`storage::merge`, see `spec/architecture.md`, "Settings write lock").
  Where a server connects to is taken from one side as a whole when the host
  changed. A host this window changed is asked about against the file's; a
  cancelled change goes back to the saved destination, not the one the window
  opened with. Secrets typed for a moved server and not yet stored (shown or
  in `drafts`) are dropped with a notice: the write checks the saved
  destination (`set_secret_for`), which is now the new one. When only the
  FILEHOST URL moves, only its credentials are dropped (#1910).
- **Saved notes after a delete (#1889).** When the settings window hears that
  a password or SASL key was deleted and the file's profile no longer sends it
  where it did when Delete was asked for
  (`runtime::connection::same_secret_destination`), no saved note is changed: it may
  stand for the new destination's secret, saved since. The profile compared is
  the one the note is written to, from a single read of the file. A server or
  SASL note left for an entry that is gone is corrected by the next
  connection's read; a manual FILEHOST note is not.
- **Channel keys after a JOIN (#1878).** Saving a typed key, or forgetting a
  stale one, after our JOIN (`channel_keys::StoreChange::apply`) is done only
  while the file's profile still matches the connection that was joined
  (`channel_keys::still_names`), under the same lock and, for a save, checked
  again afterwards. The connection is compared, not the window's copy of the
  profile: the session keeps its old server after the profile moved.
- **Manual JOIN on an open connection (#1873).** Another client can move the
  profile and save the new server's channel keys under the same names. The
  desktop asks `channel_keys::still_names` before and after reading the keys,
  and sends none unless both answers are yes; a file that is missing or
  unreadable counts as changed. The JOIN itself is sent without a key. A change
  made and undone within one read is not noticed.
- **Accepted limitation.** If some of the entries were deleted before another
  one failed, the notes are not changed; the entries that are gone are
  reported missing at the next connection, as after any outside change.

## D091 — Background blur is one window-wide switch (#1018)

The issue asked for a blur strength slider per pane. GPUI cannot do that: its
only background blur is `WindowBackgroundAppearance::Blurred`, a window-wide
on/off with a strength the OS fixes (macOS `NSVisualEffectView`, Windows
acrylic, Wayland through the KDE blur protocol; X11 has none). A per-pane or
variable blur would need a desktop capture or a CPU blur on every frame, which
the issue rules out. The maintainer chose the switch (issue comments).

- **Setting.** `Appearance::background_blur`, default off, one value for both
  themes, in the Appearance tab under the opacity sliders. Files without it
  read as off.
- **When it acts.** `ChatWindow::render` asks for `Blurred` instead of
  `Transparent` when a pane is below 100 % (a pane with a wallpaper counts, as
  the opacity covers the composed wallpaper and color), the window composites,
  the switch is on and `Window::supports_background_blur` is true. Otherwise
  the appearance is `Transparent` or `Opaque` as before; no blur adds nothing
  to the frame.
- **Scope.** The blur covers the whole window: the gaps between panes and any
  see-through part outside the panes blur too. Text, icons and controls are
  not blurred. The wallpaper image itself is not blurred (that is #950).
- **Unsupported platforms.** `supports_background_blur` (gpui patch) is
  false on X11 and on Wayland without the KDE blur manager. The switch is then
  disabled with the reason; the stored value is kept.
- **Not verifiable under Xvfb.** The effect on macOS and Windows depends on
  the OS and needs a person with that machine.
- **macOS 27.** The bundled GPUI's `BlurredView` used the `Selection`
  material, which has no backdrop layer on macOS 27; with its tint stripped
  nothing was blurred (maintainer report on 27.2). The gpui patch uses
  `UnderWindowBackground` with the behind-window blending mode, as upstream
  Zed does (`vendor/gpui/PATCHES.md`).
- **macOS trial (strength).** The `UnderWindowBackground` blur was too strong
  on 27.2 (maintainer report). Step 1 is a trial build: on every macOS the
  gpui patch calls the private `CGSSetWindowBackgroundBlurRadius` with a fixed
  radius of 20 and no `BlurredView`; off passes 0. Whether it works on current
  macOS, survives repeated on/off (a radius of 0 is reported to disable the
  blur for good) and keeps the shadow and tint is unverified. A strength
  slider (window-wide, macOS only) follows only if the trial holds. The API
  is private and may break in a future macOS; the way back is
  `CGS_BLUR_ON_ALL_MACOS = false`, which restores `BlurredView`
  (`vendor/gpui/PATCHES.md`).
- **macOS strength slider.** The trial held on 27.2 (switching on and off,
  wallpaper and shadow were fine) but a radius of 20 was still too strong, so
  the strength is now set by `Appearance::background_blur_radius` (1–80,
  default 6, kept while the blur is off, files without it read as 6). The
  Appearance tab shows a "blur strength" slider with the radius beside the
  switch only where `Window::supports_background_blur_radius` is true (macOS,
  gpui patch). On Windows and KDE Wayland the OS fixes the strength, so no
  slider is shown and the hint says so. `ChatWindow::render` gives the radius
  to the window with `Window::set_background_blur_radius` when it changes,
  before the appearance, and the macOS window re-applies it at once while
  blurred. The slider is window-wide, not per pane, and independent of the
  panes' opacity, the wallpaper share and the wallpaper blur (#950).

## D092 — Wallpaper brightness and saturation (#1047)

A wallpaper's readability was tuned only by the background's opacity (D088,
D089) and the blur, both applied to the whole pane. Raising the opacity until
the text reads makes the picture look washed out (dark: sooty). Brightness and
saturation change the picture itself, so the same readability costs less of it.
They are separate from the blur, the opacity, the pane opacity (#930) and the
background blur (#1018): none changes another's value or drawing.

- **Formula.** In `media::wallpaper::load`, once per load, after the reduction
  and the blur (`apply`), on the sRGB values as they are (0 to 1, no
  linearisation). Saturation `s` (0 to 200 %):
  `gray = 0.299 R + 0.587 G + 0.114 B`, `c' = clamp(gray + (c − gray) · s/100)`.
  Then brightness `b` (−100 to +100): `b < 0` → `c'' = c' · (1 + b/100)`;
  `b > 0` → `c'' = c' + (1 − c') · b/100`. It is a compression toward one end,
  not an offset: the order of the tones is kept and only the side that meets
  the text color is lost. `s = 100` and `b = 0` skip the pass, so the pixels
  are those of before. −100 is black, +100 white, `s = 0` gray. The channels
  are BGRA in memory; the weights follow R, G and B. About 5 ms for a
  640 × 640 picture (release build), against about 14 ms for the strongest
  blur; measured as in `spec/performance.md`, "Wallpaper brightness and saturation".
- **Range and defaults.** Brightness −100 to 100 (`i8`), saturation 0 to 200
  (`u8`, percent). Unset: brightness −40 in the dark theme and +40 in the
  light one, saturation 80 in the dark theme and 110 in the light one (#1050,
  below). A value outside the range is capped when a
  settings file is read (`clean`, as the blur is) and when it is used, and
  when a theme file (`.cayentheme`) is imported (the blur and opacity of a
  theme file are still refused when out of range).
- **Why ±40.** Contrast of the body text over the worst pixel (white in dark,
  black in light) under the default 50 % background: dark (#E3E6EA on #1F2124)
  2.6 at 0, 4.4 at 30, 5.3 at 40, 6.4 at 50; light (#FFFFFF background, the
  real text color #20262D, recomputed from the issue's assumed #1F2328) 3.8,
  6.2, 7.2, 8.3. ±40 puts both above 4.5. Links and
  NOTICE stay below 4.5 at ±40 in that worst case (dark link 2.9, light 4.0);
  that is not a reason to default stronger. The saturation 80 is a feel, not a
  computation, to be changed after trying it on real pictures. (Dark: opacity
  50 %, unchanged. The light defaults changed in #1050, below.)
- **Light defaults (#1050).** The light theme showed the wallpaper as through
  a white fog: with a white background, "toward white" and "the white
  background laid over it" are the same computation, so brightness +40 and a
  50 % overlay both pushed every channel to 70 % or more. The light defaults
  are now brightness **+40** (unchanged), saturation **110 %** and strength
  **30 %** (stored `background_opacity` 70: the picture shows less than the
  50 % of before, for readability); dark stays −40, 80 %, strength 50 %. The
  saturation is a little above 100 because the white that is mixed in takes
  color out; it is applied before the pull toward white, so the relation of
  natural pictures (the lighter a part, the paler its color) is kept. A user
  who wants more of the picture raises the strength slider. The saturation
  and opacity defaults are per theme (`default_wallpaper_saturation(dark)`,
  `default_background_opacity(dark)`, as `default_wallpaper_brightness(dark)`
  is). Terms: the screen's "strength" (濃さ) is the share the picture shows;
  `background_opacity` is the opposite, the share of the background color laid
  over it (the screen shows `100 − value`), so strength 30 % is
  `background_opacity` 70. A channel's opacity is one value for both themes
  (not a pair like the tone); unset it follows the standard wallpaper's when
  that has a picture, else the default of the theme on show.
  Contrast over the worst pixel (black: brightness +40 gives 0.4, 30 % of it
  over white is 0.82, so every channel of every pixel is at least 82 %; the
  worst case is the gray #D1D1D1, relative luminance 0.638), with the real
  colors, new default (old default, strength 50 %, in brackets): body text
  #20262D **10.0** (7.2), link #0645AD **5.6** (4.0), event #007D00 **3.5**
  (2.5), NOTICE #7A838C **2.5** (1.8). Text and link are above 4.5; the event
  and NOTICE colors are not in that worst case, but are better than before
  (against white: 5.3 and 3.9).
- **Tried and not adopted (#1050).** Raising the brightness while keeping the
  color differences (lift only the luma, `g' = g + (1 − g) b`, and scale the
  differences from gray by a factor so that no channel passes 1), with
  brightness +65, saturation 130 % and strength 100 %, was tried in test
  builds and dropped. Natural pictures are paler where they are lighter (snow,
  cloud, haze); keeping the differences breaks that relation: the faint blue
  of a snow shadow stays a bright vivid blue, the yellow of grass goes toward
  fluorescent, so some pictures look unnatural. The plain "toward white" is
  pale but never breaks: it looks like a scene through haze or frosted glass,
  had the least spread of light and dark, and colored text read best with it.
  Another way to keep color (flattening only the lightness in a perceptual
  color space) was tried and dropped for the same reason. **Do not propose
  this direction again** (maintainer, 2026-11-10).
- **Existing users (#1050).** Light-theme users with a wallpaper see it become
  paler after the update (fields absent read as the new defaults; accepted by
  the maintainer, 2026-11-10). The formula is that of #1047.
- **Where it is stored.** The standard wallpapers (D089) hold `brightness` and
  `saturation` per area and per theme (`RegionWallpaper`), also in the
  `.cayentheme` wallpaper entries. A channel's look (`ChannelLook`) holds
  `wallpaper_brightness_light/_dark` and `wallpaper_saturation_light/_dark`:
  one pair per theme, so the sliders edit the theme on show only and one
  picture used in both themes can be toned for each (maintainer, 2026-11-10;
  a single pair for both themes made a switch between light and dark leave
  the tone unchanged). Unset in a channel follows the standard wallpaper's value when that has a
  picture, also when the channel shows its own picture; with no standard
  picture it is the default of the theme on show. (The blur and opacity of a
  channel's own picture still use the defaults, as before this change.) A value set in the
  channel is its own also when equal to the default. The theme fingerprint
  lists them only when they differ from the theme's defaults, so an applied
  theme does not turn into "edited". No settings version bump: the fields are
  optional.
- **Existing users.** A settings file without the fields reads as the
  defaults, so **everyone using a wallpaper sees it change after the update**.
  The maintainer accepted this (2026-11-10); there is no migration branch.
- **Loading.** `WallpaperRequest` carries the two values and the held picture's
  key (`channel_look::Key`) includes them, so a change reloads through the same
  path as the blur (the slot's `CancelFlag` stops the superseded load). The
  Appearance tab's miniature and the channel settings miniature use the same
  resolution, so nothing is drawn or kept twice.
- **Controls.** Sliders "Brightness" (shown signed) and "Saturation" (percent)
  under "Blur", on the Appearance tab (per selected area and theme) and in the
  channel settings window, where they show the effective value while inherited
  and become the channel's own only when moved. The clear button and "reset"
  return them to unset.

## D093 — Loaded wallpapers stay while the settings use them (#1052)

A channel switch to a different wallpaper released the picture on show and
loaded the next one, so the pane was without a wallpaper for a frame or more
(flicker), also when going back (A → B → A).

- **Decision.** The four areas of the chat window share one `Pool` of
  pictures, one entry per key (file, blur, brightness, saturation), each with
  the number of areas showing it and its own cancel flag. An area's `slot` is
  just a key. A key already in the pool (loading or loaded) is shared: it is
  not loaded twice, and a loaded one is on show at once, in the same frame,
  with no `State::Loading`, also when going back (A → B → A). Only a key never
  loaded starts a background load. The load is cancelled (#986) and its entry
  removed when the last area stops showing it before it ends; a result is
  taken only by a still loading entry of its key, so a stale one is dropped.
  The fit and opacities are not part of the key, so they never decode again.
  A failure is removed when no area shows it, so it is tried again.
- **What stays.** A loaded picture no area shows stays while a setting names
  it; when the picture on show of an area changes (or is removed), the ones
  that no area shows and the settings do not name are released
  (`window.drop_image`). The settings are asked in one place for all areas
  together, each time a release is decided (never kept per area): every
  channel look and the standard resolved for the theme on show
  (`channel_look::resolve`), and the standard of the other three areas. A version left by a
  slider, a changed file or a cleared wallpaper therefore goes at the next
  change, and the pool is bounded by the number of configured pictures. The
  settings window and the channel settings window's miniatures have a pool of
  their own and keep nothing. No LRU or count limit; a user who sets many
  wallpapers pays their memory (about 1.6 MB each). Without a wallpaper
  nothing is loaded or kept.
- **Limits.** Pictures of the theme not on show are not kept. A picture whose
  setting was removed while another channel is on show stays until the picture
  on show of an area changes next.

## D094 — GPUI 0.3.12 through `gpui-pre`, GPUI Kit crates pinned (#1081)

2026-11-22. The application builds on `gpui-pre` 0.3.12 (imported as `gpui`),
`gpui-pre-platform` 0.3.12, `gpui-component` 0.9.1, `native-theme-gpui` 0.7.1,
`native-theme` 0.7.1 and `native-theme-derive` 0.7.1, all pinned with `=`.
`gpui-kit` 0.10.0 is not used until `native-theme-gpui` supports it. The UI
requires Rust 1.95. This replaces D019's pins and `vendor/native-theme`.

- The patches the application needs are re-applied to `vendor/gpui-pre`,
  `vendor/gpui-pre-windows`, `vendor/gpui-pre-macos` and
  `vendor/gpui-pre-linux`, one concern at a time (IME and focus, quit and
  window, files, background blur, clipboard limits, phrase-aware wrapping,
  link tooltips, filler above a short log). Each has its own `PATCHES.md`;
  `vendor/README.md` lists the switch-back conditions. Patches whose fix
  upstream already has (X11 connection loss, SVG colors, macOS blur
  materials) were dropped. `vendor/gpui` (0.2.2) is kept only as the
  reference only; CI tests the split crates (`cargo test -p gpui-pre-linux`,
  `-p gpui-pre-windows`).
- Not re-applied: the Linux `shape-run-cache`. cosmic-text 0.19's cache key
  omits the text direction, so a line after a right-to-left one shows `<` and
  `>` mirrored. Measured with the real text system against master's GPUI
  0.2.2 (`scripts/perf/shape_bench`, `spec/performance.md`), a revisit among a
  few channels costs about 0.7 ms more per 60 lines (1.6 ms against 0.86 ms),
  and new lines are 5–8 % slower; both are a fraction of a frame. Reintroduce it with the direction in the key and a
  real-backend regression test only if shaping shows up in a profile.
- The X11 input context keeps the style chosen from the server's
  `XNQueryInputStyle` reply and does not resend creation-time attributes in
  `set_ic_values` (#227); the split `gpui-pre-linux` has tests for both.
- Verification: Linux (Xvfb GUI checks, E2E, CI). macOS needs a person before
  the merge to master. Windows is checked on the beta build, after the merge,
  and gates the 1.2.0 release, not the merge; its checklist is in #1081.

## D095 — Settings tabs are declared as tables (#262)

**Status:** Accepted

A settings tab lists its items in a table (`ui::settings_items`) instead of
hand-written fields, listeners and validation per setting; the shared code
creates, reads, validates, resets, translates and draws them (see
`architecture.md`, "Declared settings items"). The validation, autosave (D021)
and secret handling stay as they were. Tabs move over one pull request each:
Notifications first, then the plain switches, choices (Keyboard) and the
Experimental tab; Appearance (shared with #622) and Connection/Credentials
(secrets) last. A thin adapter (`kit_items`) maps a table to
`gpui-component::setting` `SettingItem`s, with tests. The Kit draws a whole
`Settings` (sidebar and search) only, so the screen keeps `render_items` until
#622 and #623 move rendering to the Kit; `TextInput` (IME, direct input) stays
the field.

## D096 — The settings window has no Connect or Disconnect button (#1156)

**Status:** Accepted. Supersedes the single Connect/Disconnect button of the
Connection tab (#135, #178).

The settings window edits how a server is reached; whether to connect now is
done in the chat window (toolbar, Connection menu, server context menu, double
click). A registered server's Connection tab therefore has no footer buttons; a server
being added has Save and Cancel (the explicit save of #634 stays; there is no
"save and connect"). Registered servers are still saved as they are edited, and
editing never connects or disconnects. The shortcuts for Connect, Disconnect
and Reconnect keep working while the settings window has focus. The note that
IRCv3 changes apply from the next connection stays while the server is
connected. Typed passwords that are not saved are no longer carried into a
connection from the settings window: the Save button of a password field
stores it, and connecting reads the store.

## D097 — A new server is a single draft, left by Save or Cancel (#1158)

**Status:** Accepted. Refines D096 and the explicit save of #634.

A server being added exists only in the settings window: nothing is written to
the settings file or the credential store before Save, and the draft stays while
the left pane moves between pages. There is one draft at a time. While it is
shown, the Connection tab's "add a server" entry is unavailable and the server
lists (Connection, IRCv3) offer only the draft, so the only ways out are Save
and Cancel (and closing, below). This replaces "choosing another registered
server keeps the draft", which would have needed a way back to a hidden draft.

The footer of a server being added has Cancel and Save (Back was removed in #1160: it only closed the window, as the title bar and Escape do). Cancel drops the
draft and its typed passwords and shows the registered server selected before
it (else the first, else the empty state). A registered server has no Cancel,
Save or Back; it is still saved as it is edited.

Closing the window (title bar, Escape) asks "discard and close / keep
editing" only when the draft differs from how it started (blank or filled from a
preset; a typed value or password counts), from any page. An untouched draft is
dropped without asking. A quit does not ask and drops the draft as before.

## D098 — Local translation with PLaMo 3 Translate, llama.cpp from a git commit (#1162)

**Status:** Accepted (experimental)

Received messages can be translated on request, on this computer, with PFN's
PLaMo 3 Translate (0.8B, Q4_K_M GGUF) run by llama.cpp through `llama-cpp-2`.
It is an experimental feature (Experimental tab, off by default) in the new
GPUI-free `cayenchat-translate` crate (MPL-2.0, D042); the `ui` crate's
`translation` cargo feature turns the engine on. Without the feature the app
builds without CMake or a C++ compiler and the tab says the build has no
translation engine.

- **Not a dependency of PLaMo Translate Desktop.** Its `engine` crate is
  `publish = false`; its design (PFML3 prompts, tokenizing user text with
  special tokens off, resumable download with SHA-256) was only read. The code
  here is written for CayenChat.
- **Git reference.** crates.io's `llama-cpp-2` 0.1.161 (newest when this was
  decided, 2026-11-03) vendors a llama.cpp that has the `plamo3` architecture
  but not the `plamo3` tokenizer: loading the GGUF fails with `unknown
  tokenizer: 'plamo3'`. The workspace therefore takes `llama-cpp-2` from
  `https://github.com/utilityai/llama-cpp-rs` at commit
  `0364f5da1c6a6ee37f507031f116ce4a09b28594` (version 0.1.162), the commit
  PLaMo Translate Desktop pins, and the maintainer approved it in #1162.
  #1377 moved the pin to `8540b18eca093ea9b938ec36b07afffb1857b9e3`, the
  merge of upstream's BSD support (utilityai/llama-cpp-rs#1196, llama.cpp
  v1.1.1, no crates.io release yet), so the engine builds on FreeBSD; that
  commit's `llama-cpp-2` no longer turns on llama.cpp's `common` library under
  `default-features = false`, which the engine does not use.
  `llama-cpp-sys-2` comes from the same checkout. Pinned by commit, never by
  branch or tag. `deny.toml` keeps `unknown-git = "deny"` and allows this one
  repository in `allow-git`. Only the optional `llama` feature of
  `cayenchat-translate` uses it, so a build without the `translation` feature
  has no git dependency in its dependency tree (`Cargo.lock` still lists it).
- **Back to crates.io** when a `llama-cpp-2` release on crates.io loads the
  PLaMo 3 Translate GGUF (check with the ignored test `real_model`); then the
  `git`/`rev` in the workspace `Cargo.toml` becomes a `version`, `allow-git`
  is removed from `deny.toml`, and this decision is marked superseded.
- **Model and license.** The model is never bundled. Asking for it (from its
  row in the model list; until D106 also by turning the switch on) shows a
  summary of the PLaMo Community License (with a link to the
  full text) and downloads the file from the publisher's Hugging Face
  repository, pinned to a repository commit, only after "accept". The download
  uses `ureq` (as `media` and `upload`), HTTPS only, resumes from
  `<file>.part` with a `Range` request, bounds the bytes by the expected size
  and compares SHA-256 before the file gets its name. "Built with PLaMo" is
  shown in the settings group. CayenChat does not give the model to anyone, so
  Article 4's duties on providing it (license copy, notice) do not arise for
  it; the dialog states them for users who pass the file on.
- **CPU only.** The model loads with no devices and no GPU layers, so no GPU
  (Metal included) is touched. The context is 2048 tokens, input at most 2000
  bytes, output at most 768 tokens (and a multiple of the prompt), one request
  at a time, at most 8 waiting. The model loads on the first request and is
  dropped after 5 minutes idle or when the switch goes off.
- **Safety at the sinks.** The model's input is the message text with IRC
  formatting removed and nothing else (no names, history, credentials); the
  user's text is tokenized with special tokens off. The output is drawn through
  `display::strip_formatting` and `display::shown_line` (controls, bidi
  controls, length) and is never logged, sent, searched or written to a file.
  Whether a translation is part of a text selection: it is not (it is a
  separate element under the row).
- **State is keyed by what it guards.** A translation belongs to its message
  (conversation and the message's never-reused sequence); a result is applied
  only to the entry that still waits for that request's cancel token, so a
  cancelled, repeated or removed translation cannot be overwritten by a late
  result. Closing a conversation, the cross, pressing a running translation
  again, turning the switch off or deleting the model cancel it.
- **Second pull request.** "Translate and send" (a key and a dialog) builds on
  `cayenchat_translate::Request`, which already names source and target and on
  `CancelToken`.
- **Windows: long paths.** The pinned checkout's llama.cpp submodule has files
  whose path under `%USERPROFILE%\.cargo\git\checkouts` is over 260
  characters. Cargo fetches it for every build that has the git dependency in
  `Cargo.lock`, translation feature or not, so each Windows CI and package job
  runs `git config --global core.longpaths true` first (`ci.yml`,
  `package.yml`). Without it the dependency fetch stops with `path too long`.
  A developer on Windows needs the same setting (or long paths enabled in
  Windows).
- **One backend per process.** llama.cpp's backend can be initialised only
  once at a time. It is made once on first use and kept for the life of the
  process (`engine.rs`); a `Translator` owns only its model. A `Translator`
  dropped and made again (the switch off and on) therefore never meets a
  backend the earlier worker still holds. The old worker may still be
  finishing its request, so two models can briefly be in memory together.
- **Verified again before every load (#1205).** `ModelStore::is_installed`
  only looks at existence and size (cheap, used by the UI thread). Before the
  worker gives a file to llama.cpp's GGUF parser, `ModelStore::verify` compares
  its SHA-256 with the `ModelSpec`'s (all four models), on the worker thread,
  with the cancel token looked at per 64 KiB chunk (deleting the model or
  closing the translator cancels it, also right after the last chunk). A
  mismatch (or a file longer than the spec) is `Error::ModelDamaged`
  (`Reason::ModelDamaged`, code `model-damaged`), which the translation window,
  the command line and the row text turn into "delete this model in the
  translation settings and download it again"; the file is not loaded and not
  deleted. **No record of a check is kept (round 3 of review).** An earlier
  version kept `<file>.verified` (hash and file identity) to skip the hash of
  an unchanged file, but file metadata cannot prove the content is unchanged: a
  same-size write through a shared mapping, or a replacement that reuses the
  inode and times, passed it, and each fix (a 5 second age rule, limits on the
  record's size and kind) left another hole. The mechanism was removed instead:
  the worker hashes the file each time it opens the model (the loaded model is
  kept by the worker, so this is once per load, not per translation). Cost: a
  full read of the file at each load (the 31B is about 19.5 GB; hashing runs at
  disk speed, not measured on a real model, tests use small synthetic files). A
  file downloaded before #1205 needs no re-download. The download hashes the
  whole partial file to its end, checks the cancel token before the end is
  looked for and before the rename, and a file longer than the spec is a
  mismatch. The metadata of the open handle (size, mtime, on Unix ctime) is
  compared before and after the hash and only to refuse a write seen during
  it; nothing of it is kept. Accepted limits: a write during the hash that
  leaves these unchanged (a mapped write on some systems, a clock too coarse)
  is not seen, and llama.cpp opens the file again after the check, so a swap
  in that gap is not detected (the same user, or a process running as them,
  can do that anyway).
- **Download stalls.** `ureq` 3.5 has `timeout_per_read`, so the download reads
  the body on the downloading thread with every socket read limited to 10
  seconds (headers and body). The cancel token is looked at between reads, so a
  cancel takes effect within that time even when the server went silent, and a
  silent server ends the download with an error (a later call resumes it). No
  helper thread is left behind. The workspace lock uses `ureq` 3.5.2 for it.
- **In every package (#1177).** Test Build, Beta Release and Release packages
  are all built with the `translation` feature, on all four platforms (an
  earlier "not in the regular packages" was only temporary, #1169). The switch
  stays off and the model is still not bundled. Since #2079 the engine is in
  Cayenslate's packages alone, and what follows is about those. The Windows
  ARM64 package is built for baseline ARMv8 (`spec/development.md`,
  "Packaging and releasing Cayenslate"), not for the
  runner's CPU. llama.cpp's MIT license is in `licenses/` and
  `THIRD_PARTY_NOTICES.md`, and the `cargo about` run uses the same features.
- **Windows ARM64: `GGML_NATIVE=ON` with the CPU probes answered in advance
  (#1177).** The issue's "do not use `GGML_NATIVE`" was a means; the aim is a
  binary that is not tied to the runner's CPU. With MSVC ARM the pinned
  llama.cpp (`0364f5d`, `ggml-cpu/CMakeLists.txt`) adds no `-mcpu=native`; it
  only forwards `-D__ARM_FEATURE_*` / `-U__ARM_FEATURE_*` from the probe
  results, and a probe whose result variable is already cached is skipped. The
  maintainers accepted this as meeting the spec: Armv8-A + NEON + FMA. It
  depends on llama.cpp's variable names (`GGML_MACHINE_SUPPORTS_*`), and a
  rename would silently bring back the runner-CPU build, so the job checks
  `CMakeCache.txt` only (one cache; dotprod, i8mm, SVE and SME off, FMA on, no
  other `GGML_MACHINE_SUPPORTS_*` variable) and fails otherwise. Not every
  MSBuild configuration is checked; the rev is pinned by hand, so whoever bumps
  it reads the Windows ARM64 Test Build log and confirms that ggml-cpu is
  compiled with `-U__ARM_FEATURE_DOTPROD` and the other three, and with
  `-D__ARM_FEATURE_FMA=1`. The translation is
  slower there (no dotprod or i8mm).
- **Not done: pick ARM features at run time (#1177).** "Build for Armv8-A/NEON
  and detect the rest at run time" is not possible with the pinned llama.cpp:
  ggml's ARM code is selected by compile-time definitions, so detecting in Rust
  (e.g. winarm-cpufeatures) gives ggml nothing to act on, and ggml's own run
  time selection (`GGML_CPU_ALL_VARIANTS` with `GGML_BACKEND_DL`) covers ARM
  only on Linux, Android and Apple, not Windows ARM (and MSVC cannot build the
  per-feature variants). To reconsider when upstream supports
  `GGML_CPU_ALL_VARIANTS` on Windows ARM built with clang; the engine would then
  be split into DLLs and the package layout would change.
- **FreeBSD: no translation engine.** The pinned `llama-cpp-sys-2` build script
  fails on `x86_64-unknown-freebsd` (`Failed to parse target os`). FreeBSD is
  not supported for translation in this pull request: the FreeBSD CI job
  checks the build without `--all-features`, so CayenChat builds there without
  the translation feature and the Experimental tab says the build has no
  engine. Supporting it would need a change upstream. (That change landed and
  #1377 took it in; the FreeBSD package of #1410 includes the engine, linked
  statically.)

## D099 — Translate and send: a key, a dialog, the draft's own send path (#1167)

**Status:** Accepted (experimental)

The second step of D098. While the experimental translation is on, an optional
key opens a dialog with the chat draft as the original and its translation.
"Send" sends the translation as a normal message (PRIVMSG); nothing is sent
before.

- **The key.** `Settings.translate_send_key` (`off` default, `ctrl_enter`,
  `alt_enter`, `cmd_ctrl_enter`; the last is offered and bound on macOS only),
  on the Keyboard tab right under the NOTICE key and shown only while
  translation is on. The send key and the NOTICE key win when they are the same
  press (`TranslateSendKey::clashes_with`, as D067 does for the NOTICE key): the
  effective key is `off` then and the page warns. It is bound in
  `rebind_shortcuts` next to the NOTICE key, in the same context. It opens the
  dialog only from the focused draft of a channel or private conversation when
  the draft is not empty, not composing and not a `/command`; it does nothing
  inside the dialog (a held key repeats).
- **The dialog** (`translate_dialog.rs`) has an original and a translation
  field (both editable, including IME), a source and a target language button
  and Cancel / Send. The languages come from the Experimental tab
  (`experimental.translate_send_source` / `translate_send_target`, Japanese into
  English by default, separate from the target of received messages); changes
  made in the dialog are for that dialog only. The language buttons cycle
  through `translate::Language::ALL`, so a language the model gains later is
  one more variant; a source equal to the target is the text itself (no request).
- **Automatic update.** Half a second after the last change of the original
  (`AUTO_UPDATE_DELAY`; a conversion still in progress waits again) the running
  translation is cancelled and the new original is translated. Enter in the
  original brings a waiting update forward.
- **A hand-edited translation is never replaced silently.** The first edit of
  the translation by hand cancels what runs and stops the automatic update; the
  dialog says so. "Translate again", or a change of a language, translates now
  and replaces it.
- **State is keyed by what it guards.** A result is applied only while the
  dialog still waits for that request's cancel token; closing the dialog (or
  turning translation off, or losing the connection's network) cancels it. The
  field texts last seen are kept so that a caret move is not taken for an edit,
  and a result written into the field is not taken for an edit by hand.
- **Send path.** Send, Enter and the key go through `ChatWindow::send_text`,
  which `send_draft` also uses (validation, line and length limits, history,
  join notes), so there is no second path. A translation that starts with `/`
  is refused in the dialog (it would run as a command); the model's output is
  reduced to one line of plain text (`display::strip_formatting`) before it
  is put in the field. Send is refused while a translation is running or about
  to start, while the translation is empty and while a conversion is in
  progress. A failure keeps the dialog open with the reason, which wraps inside
  the dialog.
- **Cancel and Escape** send nothing and put the original (as edited in the
  dialog) back in the draft; the draft is untouched until then, and a send
  empties it. Escape does not close while an input method is converting.
- **Language buttons.** Each opens a list of the languages (#1171 replaced the
  cycling button, which suited two languages and not fifty-four): see D100.

## D100 — A translation window of its own, 53 languages (#1171)

**Status:** Accepted (experimental)

The third step of D098. View > Translation Panel opens a window that translates what
is typed or pasted into it. It is not tied to a connection or a conversation,
so it works without IRC and beside a conversation; nothing in it is sent to
IRC or written back to a draft, and it has no Send. The item is in the View
menu only while the experimental translation is on (D098); turning that off
closes the window, and deleting the model stops what runs in it (the window
then says the model is missing, with the way to get it).

- **Shared with "translate and send" (D099), not copied.** The original and
  translation fields, the automatic update, the protection of a hand-edited
  translation, the cancel token that guards a result, and the language lists
  are `translate-ui::pair`, which both views own through a `Host` trait. The
  shared crate owns the panel state, model/language controls, copy actions and
  rendering, as well as the dialog content layout. `PanelHost` supplies
  translation/model state, localized text, theme colors and the app-specific
  window frame. Window lifecycle and the chat draft/send path remain in
  CayenChat's `ui`. The
  window asks the chat window for the translator, so the model, the queue and
  the limits (2000 bytes of input, 768 tokens of output, 2048 tokens of
  context, 8 waiting) are the app's one. A text over the limit is an error
  shown as before (`TooLong`), never cut.
- **Typing waits, pasting does not.** Typing is translated half a second after
  the last key (D099). A paste (`input::Pasted`, emitted after the text is
  inserted, from the key and from the context menu alike) cancels the wait and
  the running request and translates the whole original as it now is. While an
  input method is converting, or after the translation was edited by hand, a
  paste follows the ordinary rules instead (it waits for the commit, or leaves
  the translation). Opening the window reads no clipboard. Only the window
  does this: in "translate and send" a paste waits like typing, so the first
  Enter after it only brings the translation forward and cannot send.
- **53 languages, from the model card.** `translate::Language` lists the 53
  languages of the PLaMo 3 Translate card with its prompt codes (Simplified and
  Traditional Chinese are two); a code the file or the settings hold that is
  not in the list is not a language. Names are in `locales/*.json`
  (`translation_lang_<code>`).
- **Automatic choices follow the official template.** The source "detect
  language" leaves the input `lang` out. The target "Japanese/English
  (automatic)" is the template's `auto`: the input `lang` is `ja/en` and the
  output `lang` is left out, so the model answers Japanese into English and
  English into Japanese (for those two only; any other language needs an
  explicit target). The template refuses `auto` together with a source
  language, so the engine returns `BadInput` for that request, the source
  list offers only "detect language" while the target is automatic, and
  choosing the automatic target resets the source to detection.
  `Request.target` is an `Option`; no language detection library is added.
  The window opens with both automatic, independent of the settings of
  received messages and of "translate and send".
- **Swap never guesses.** Only two explicit languages can be swapped; with an
  automatic side the button is disabled. Swapping changes the two languages
  only: the original always stays as the user wrote it (a translation, edited
  by hand or not, never replaces it) and is translated with the swapped
  languages. Moving focus (Tab) closes an open language list.
- **The input limit holds for every language pair.** A text over 2000 bytes
  is the `TooLong` error also when both languages are the same, never copied
  into the translation.
- **Language lists** are a button with a drop-down of all entries (automatic
  first) that scrolls; Up/Down/PageUp/PageDown/Home/End move in it, Enter or
  Space on the button takes the entry, Escape closes it. The "translate and
  send" dialog uses the same lists, so all languages work there too; its
  default languages in Settings stay Japanese and English.
- **Several lines.** The window's fields are multi-line and grow with the
  window; the model's answer keeps its line breaks, each line going through
  the display gate (`display::shown_line`) on its own. The dialog, which sends
  one IRC line, still reduces both to one line.

## D101 — HTML character references in a translation become text (#1175)

**Status:** Accepted

The model sometimes answers with `&#8212;` where the text should read `—`.
`translate::entities::decode` runs on every translation in the worker
(`worker::translate`), so received messages, "translate and send" and the
window share it and the engine is not involved. It decodes decimal and
hexadecimal numeric references (leading zeros allowed) and every name of the
HTML standard's table, which comes from `markup5ever` (already in the
lockfile; a name expanding to two characters works too), once and left to right:
`&amp;lt;` becomes `&lt;`. It is no HTML parser; tags are not touched, and the
original text, hand-edited text and logs never pass through it.

Left as written: a reference without `;`, an unknown name, a number that is no
character, and a reference to a control, a Unicode noncharacter or an invisible
formatting or bidirectional character (soft hyphen, U+061C, ...). A reference therefore cannot produce a newline or a
control that typing it would not; what it does produce goes through the same
display gate and send checks as any other translation. Cost: a translation
that deliberately contains a reference such as `&amp;` (code, a URL) shows `&`.

## D102 — Translating from other programs: a local socket and `cayenslate` (#1179)

**Status:** Accepted (experimental). The first of two pull requests added the
door and the command; the second (below, "Copy twice") added the
clipboard-watching helper for macOS and Windows and the "copy and close"
button of the translation window. D125 (#1527) has since moved the model to a
daemon of its own, which the command asks itself: it now reads the settings
(and an external server's key) and needs no running app for `translate`.
At this stage `panel` stayed on this door, which also answered `translate`
for a command of an earlier version. D131's final migration (#1693) removes
this panel door and its command handler from CayenChat; only Cayenslate handles
`--panel` now. Since #2080, `cayenslate` is Cayenslate's command alone:
CayenChat's is `cayenchat translate` only, and it makes no link of that name
(below, "Command" and "Distribution").

The app translated for other programs of the same user. The model stayed in
the app (D098); the command and any helper only hand text over.

- **Door.** `cayenchat_translate::ipc`: a Unix domain socket (macOS, Linux,
  FreeBSD) or a named pipe (Windows), one request and one answer per
  connection (header line, then bytes; the format is in the module's
  documentation). `storage::translation_ipc_path` names it:
  `$XDG_RUNTIME_DIR` or the data directory, `/CayenChat/ipc/translate.sock`
  (the test build's directory in a test build; when that path would be longer
  than 100 bytes, which does not fit a socket address (`SUN_LEN`),
  `/tmp/CayenChat-<uid>/translate-<hash>.sock`, or `translate-test.sock` in a
  test build so that the two stay apart, #1533; the normal-build hash keeps
  different long runtime paths apart. Before choosing the normal-build socket
  name, the existing part of the runtime or data directory is resolved, so
  symlinks and `.` spellings of one directory share a name; a not-yet-created
  data directory resolves from its existing ancestor and keeps the same name
  when created, including when a symlink points to it. A test build uses the
  path spelling in `CAYENCHAT_TEST_DIR` directly, preserving distinct short
  aliases; long test-build paths continue to use the shared test-only short
  name.
  The socket directory is held to the same owner checks, #1196), and
  `\\.\pipe\CayenChat-translate` on Windows, to which the transport appends
  `-<the user's SID>`. Never TCP, never the network.
- **Owner only.** The socket's directory is made mode 0700 and must belong to
  the user (a directory of another user is refused), the socket is 0600. The
  pipe's security descriptor grants access to the user's SID alone, remote
  clients are refused and the first instance is created with
  `FILE_FLAG_FIRST_PIPE_INSTANCE`, so a program that took the name first makes
  the app fail to listen instead of being talked to. A socket nobody listens on
  (a crash) is replaced; a regular file at the path is never removed; a second
  CayenChat finds the first listening and does not listen. On Unix, a
  sidecar named by appending `.cayenchat-translate.lock` to the full socket
  filename is opened as a regular file without following symlinks or blocking
  on a FIFO, and held with a nonblocking exclusive lock for the lifetime of the
  listener. Different socket filenames therefore have different locks. A
  second process that cannot take its lock leaves the socket alone; the lock
  makes checking and replacing a stale socket safe when two new processes start
  together. The lock file stays in place so another process cannot lock a
  different inode. The client does
  not trust the path either: on Unix, after connecting and before sending
  anything, it checks that the listening process has its own effective user
  (`SO_PEERCRED` on Linux, `getpeereid` elsewhere), else it refuses (#1538).
  Linux reports a user with no mapping in the client's user namespace as
  `overflowuid`, so a client that runs as that id in a namespace that does not
  map every id cannot tell who listens and refuses every server, as it does
  when `/proc` does not tell. That `overflowuid` is read after the query and
  assumed unchanged in between (accepted limitation): only the host's root can
  change it, and that root can read the text anyway. On Windows it does not trust the name: it opens the pipe with anonymous
  impersonation and, before sending anything, checks that the process serving
  it (`GetNamedPipeServerProcessId`) runs as the same user, else it refuses. A
  pipe that is momentarily busy (the server makes its next instance, already
  made before a client is handed on) is retried, not reported as "not
  running". The listener also holds a named mutex,
  `Global\cayenchat-lock-<pipe name, lowercased>` (owner only), which outlasts
  the last pipe instance while a server is closing (#1526). Pipe names ignore
  case and mutex names do not, so an endpoint is taken only as
  `\\.\pipe\<ASCII name>`.
- **Only while the translation is on.** The door is opened when the
  experimental translation is switched on and closed (the socket removed) when
  it goes off, so with it off nothing listens and the model is never loaded for
  a caller. A caller that finds nobody listening is told "not running, or the
  translation is switched off"; one that connects while the model is missing is
  told so (`no-model`, `unavailable`). Closing the door ends what belongs to
  it: connections already accepted are aborted (a client half way through its
  request or slow to read is not waited for), and every command it took,
  queued or being translated, carries the door's own cancel token, which is
  cancelled, so nothing it took is carried out after the translation is
  switched off, not even once it is switched on again (that opens a new door).
  A command also carries a token of its own connection: a client that closes
  its end before the answer (the transport's `Peer::is_gone`: a peek at the
  socket, `PeekNamedPipe` on Windows; the client sends nothing after its
  request) cancels it, so the request is dropped from the queue or stopped in
  the worker (#1198).
  Stopping and opening again are ordered in `cayenchat_translate::ipc`:
  `Server::start` first waits (at most 5 seconds; aborted connections end within
  moments) until the accept thread and the connections of the previous server
  at the same path have closed their handles, so the next endpoint (Windows'
  first pipe instance) is made after the old one is released, and the app does
  not retry. When they do not end in time it does not open (an error, logged).
  The window never waits for this: `Listening::open` does the opening, the
  waits and the closing on a thread of its own (changes one at a time), and
  dropping it only asks that thread to close the door. The Unix accept waits
  in 250 ms slices, so a thread ends even when its socket file was removed.
  The accept thread's count ends only when the last listening handle is
  released, so a waiting start never sees the endpoint free too early.
- **Two operations.** `translate` (answer with the translation) and `panel`
  (open the translation window with the text, already being translated; no
  answer text). The model's input is the request's text and nothing else (no
  names, history, credentials, diagnostics). The length (2000 bytes), the
  queue (8 waiting) and the one-at-a-time worker are the translation's own;
  at most 8 connections are served at once and a ninth is answered `busy`. A
  header over 128 bytes, a length over the limit or text that is not UTF-8 is
  refused before the text is read; a peer that stalls sending is dropped after
  10 seconds (Unix; a pipe has no such timeout, and only the same user can
  connect).
- **Command.** `cayenchat translate` and Cayenslate's `cayenslate` use the
  shared `cayenchat-translate-cli` crate for parsing and standard I/O. The
  `translate` argument alone selects CayenChat's command, not the executable's
  name (#2080; it used to answer to `cayenslate` as argument 0). The host
  adapter supplies its name for diagnostics, settings defaults, translation, help text and the panel
  operation; it owns persistence, IPC setup and credential lookup; the shared
  CLI crate receives no credential value. The command runs before logging and
  the GUI start and loads neither the model nor credentials itself. STDIN to
  the end
  (at most 2000 bytes, UTF-8, one
  trailing line break dropped), the translation and a line break to STDOUT;
  `--from`, `--to` (codes of `Language`, `auto` for the model's detection),
  `--panel`. A language left out is the one of "translate and send"; only
  `--from auto` detects the source. Failure always says why on STDERR and exits 1
  (usage 2). The translation is passed through `display::terminal_text`
  before STDOUT: the model's answer may follow a hostile text, so escape
  sequences, formatting codes and bidirectional controls are removed; line
  breaks stay and nothing is cut.
- **Deadline (#1190).** The client waits at most `ipc::CALL_DEADLINE` (10
  minutes) for a whole call, `--panel` included, on Unix and Windows alike. A
  watchdog thread aborts the connection (the server's own `aborter`: shutdown
  on Unix, `CancelIoEx` on a pipe) when the time is up, so one deadline covers
  the connection to the last byte and an answer that trickles in does not
  extend it; the call then fails with "CayenChat did not answer within 10
  minutes" on STDERR, exit 1, nothing on STDOUT. The deadline is fixed before
  the connection is made: on Unix the connect itself is non-blocking and waits
  no longer than it (a full backlog), and on Windows the wait for a free pipe
  instance is cut to it. After it passes, the watchdog repeats the abort every
  50 ms until the call ends, because a pipe's `CancelIoEx` reaches only the I/O
  that is pending and a read started later (the body after the header) would
  wait again. The figure is the honest worst case: a first load of the model
  plus the running translation and 8 queued ones, each at most 768 tokens
  (assumed about 30 s each on a slow CPU, so some five minutes), and a large model (#1189) loading for a minute or more. A client
  that gives up leaves the translation it asked for in the app's queue (bounded
  at 8, one at a time); it is not cancelled by the disconnect. A server that
  closes at once (`busy`) before the request is written is still read for its
  answer. Not reproduced on macOS hardware: the cause of the reported silence
  is open; the deadline guarantees the command ends.
- **Server deadlines (#1207).** A served connection has a limit per phase,
  none of them extended by a read or write that succeeds. Each is an absolute
  time fixed by the code that knows when the phase begins, so the start-up of
  a thread or of the watch counts against it: receiving the request (header
  and body together) ends 30 s after the accept (fixed in the accept loop);
  sending the answer, the flush and the end of the connection end 10 s after
  the handler returned. The request is under 2.2 KB and a local client writes
  it at once, so 30 s only has to survive a loaded machine; a normal answer
  is small (the client accepts at most 64 KB) and is buffered by the socket
  or pipe, so 10 s is for a peer that does not read it. The handler has no
  limit here (a large model may take minutes; the client's 10 minutes and its
  going away, seen through the probe, end it). Each phase runs under its own
  `Watchdog` (the client's, reused), which aborts the connection through its
  `aborter` and repeats until the phase ends, so the blocked read, write or
  `FlushFileBuffers` (on Windows it waits until the client has read the
  answer) fails, the thread returns and the slot, the count and the stream
  are given back. A request that completes after its deadline is dropped
  unserved, whether or not the watch had aborted it yet. The per-I/O socket
  timeouts on Unix stay as a second guard. The `busy` answer written on the
  accept thread is a few bytes into an empty buffer and, on Unix, under the
  write timeout. Tested with a silent peer, a body that does not come after a
  timely header, a trickling request, a hang-up half way, a peer that never
  reads the answer and a slow honest translation. Each test waits until the
  connection is counted and checks that the slot came back after about the
  deadline. The trickling request also has an upper bound (#1251): the slot
  comes back within a second after the deadline, before the request has all
  been sent. They run on Unix locally and on Windows in CI (not run on a
  Windows machine by hand).
- **Panel.** A text from outside replaces the original as one undoable edit
  (what was typed can be brought back) and goes through the window's display
  gate (`shown_lines`: controls, formatting codes and bidi controls). The open
  window always takes the text; a second one is never opened for it. A window
  whose original or translation the user edited, or that has text still being
  composed, is raised and asks before anything is replaced (#1734):
  "Overwrite and translate" loads the text and translates it once, Cancel (the
  focused button, and Escape) keeps both fields and drops the text, and a
  later text takes the place of the one asked about. The original counts as
  edited when it differs from the last text from outside; the automatic
  translation of that edit still runs and does not change this. While the
  focused field holds text still being composed, the question waits for the
  composition to end (taking the focus would end it); showing it closes the
  fields' right-click menus.
- **Panel rate limit (maintainer's decision, #1227).** The door cannot tell the
  helper from another process of the same user, so a runaway script could raise
  the app and replace the original again and again. A `panel` request within
  500 ms of the last one carried out on that door is answered `rate-limited`
  (`Reason::RateLimited`, "wait a moment and try again", not the queue-full
  `busy`, #1230) and does nothing; the interval is kept per door, so a new door starts clean, and a
  request turned away by the checks before it does not start the interval.
  Raising the window is unchanged (only the rate is limited, not the
  behaviour), and `translate` requests are not limited: any command of the same
  user can use resources, so limiting only translation would be no boundary.
- **The window's defaults (maintainer's test, #1179).** The window starts
  with the source detected and the target the OS locale's language (English
  when the locale is not one the model has); a text from the helper comes with
  the same, not with the languages of "translate and send". Each language
  choice sits beside the heading of its side (Original, Translation), with no
  "from"/"into" labels and no note that nothing is sent to IRC; the actions
  are one row under the translation. Opening or raising the window activates
  the app and the window, so a text from another program is noticed. The
  menu item and the title are "Translation Panel". The helper's switch is shown
  in the settings once there is a model, and can be changed while the
  translation is on (D106).
- **Distribution (#2080).** CayenChat's packages make no `cayenslate`. The
  Linux package's `postinst` removes `/usr/bin/cayenslate` only when it is the
  `-> cayenchat` link earlier packages made. On macOS the link
  `~/.local/bin/cayenslate` is made and removed by Cayenslate's settings ("Other
  apps"), to the command inside its app: only a link that is known to lead there
  (the file system resolves it, from the link's own directory) is removed. A
  link whose target, as written, is an absolute
  `.../<name>.app/Contents/MacOS/CayenChat` is the one an earlier CayenChat made,
  and is replaced when the user asks, also when the app is gone. Anything else
  is never touched: another installation's link, a regular file. CayenChat does
  not change the old link itself; until it is replaced it starts CayenChat's
  window. Windows puts nothing on `PATH` (`spec/development.md`).
- **Copy twice (macOS, Windows).** `cayenchat copy-helper` (`copy_helper.rs`)
  is the detection helper: a subcommand of the same executable, started by the
  app as a child process while the translation and the switch "Translate when
  copying twice" (`experimental.copy_helper`, off by default, this machine's
  choice like `translation`, left alone by a settings import) are on, and
  ended when either goes off, the app quits or dies (its standard input is a
  pipe the app holds). It is not a login item: nothing runs without the app,
  and nothing is started on its own. A separate bundled program was not made
  because the app's own executable already is on every installation, needs no
  second signing/packaging and has the settings to read the default languages;
  the process is still its own, so it loads no model, GPUI or credentials.
  It watches the clipboard's change (macOS `NSPasteboard.changeCount`, polled
  every 50 ms; Windows `AddClipboardFormatListener`) and needs no
  accessibility or input-monitoring permission. How a double copy is told
  differs by system (below); at one, the text on the clipboard at that moment
  is read once and handed over with `ipc::open_panel` and the "translate and
  send" languages. The third copy starts over. It says nothing when the app
  is not running or cannot translate.
  **macOS (maintainer's decision, #1314):** counting changes alone opened the
  window without two copies (syncing from another device, clipboard managers,
  a password manager clearing the clipboard, menus, a program that changes it
  twice for one copy). A change counts as a copy only if Cmd is down at the
  poll that sees it (`CGEventSourceFlagsState`, asked only when the count has
  moved), and a poll that finds the count moved by two or more reports one
  copy (`command_copy`): a person does not copy twice within 50 ms. Two copies
  within 500 ms are the double copy (`DoubleCopy`); Cmd may stay down between
  them. C is not looked at: without the input-monitoring permission
  `CGEventSourceKeyState` always says it is up, with no error and no dialog
  (checked on a Mac), while Cmd's state needs none. So, unlike Windows, no
  release of C is asked for. The limits, accepted: copying twice from a menu
  does not open the window, nor does a copy whose Cmd is let go before the
  poll sees the change; a program that changes the clipboard twice for one
  Cmd+C still opens it if two polls see the changes (however close they were)
  and Cmd is held through both; and any two changes within 500 ms while Cmd is
  down count (two cuts, or another program's change that falls then).
  **Windows (maintainer's decision, #1271):** one copy can send several
  update messages (right-click menu copies opened the window too, #1179;
  timing them differently did not help, #1267), and how many depends on the
  program and on Windows' own features, so their number is not used and the
  cause was not pursued (#1269). A change counts as a copy only if Ctrl and C
  are both down when its message arrives (`GetAsyncKeyState`). After a first
  one, the helper waits for C to be let go, looking every 10 ms, however many
  messages come in, until 500 ms after the first and not later; not let go in
  time starts over. A change with both down that arrived after C was seen let
  go (not one still queued from the first press), within 500 ms of the first,
  is the double copy (`DoubleCtrlC` in
  `copy_helper/ctrl_c.rs`, which makes no Windows call and is tested on every
  system). So changes while C stays down never fire, and Ctrl may stay down
  between the two. No keyboard hook is set; of the keyboard only the state of
  Ctrl and C is looked at, right after a copy (at the message and during that
  wait). The cost, accepted: copying twice from a context or Edit menu does
  not open the window, nor does Ctrl+Insert or another program's copy key, nor
  a copy whose message arrives only after the keys are up.
  Not chosen: grouping messages by the clipboard's owner (depends on the
  programs installed) and making the hotkey the Windows default.
  **What it reads (maintainer's decision, #1179):** a single copy is never
  read, and neither are two copies further apart: the helper does not look at
  the clipboard's content before a double copy. Two *different* texts copied
  within 500 ms therefore also open the window (a person hardly does that;
  telling them apart would need the first
  text, and so a read of every ordinary copy, which was refused). At a double
  copy the text is read once, from the state at the second change, and kept
  nowhere: it is passed on to the app and to nothing else, never stored,
  logged or printed. Nothing is passed on when the copying program marked the
  content as secret or temporary (`org.nspasteboard.*` types on macOS,
  `ExcludeClipboardContentFromMonitorProcessing` on Windows), when it is not
  text, is blank, or is over 2000 bytes: such a double copy is dropped. Texts
  over 2000 bytes are not converted into a Rust string (Windows checks the
  block's size and NUL before converting; macOS checks the length before
  converting); the system's own copy of the data (delayed rendering, the
  native string) is out of the helper's hands. On macOS the secret markers and
  the text come from one snapshot of the items. No new permission may be asked
  for the detection. The helper starts only with `--exit-with-stdin`, that is,
  only as the child of an app whose setting allows it; run by hand it
  refuses. On macOS each look at the pasteboard is its own autorelease pool
  (no run loop drains one in the helper).
  **The 0.5 s is a guide, kept simple (maintainer's decision, #1179).** The
  promise is only that a single copy is never read. Two copies a little
  further apart than 0.5 s may still count (the polling and a stalled thread
  blur it), and the text read at a double copy is whatever is on the clipboard
  then: the second copy's, or one that came right after. No generation, count
  matching or re-check was added for this, as the text may not be used beyond
  the limits above. Windows times each update message, and looks at the keys,
  when it arrives at the window procedure, on a thread that does nothing else
  (#1267), not by `GetMessageTime`: that is the stamp of the last message
  taken from the queue, and Microsoft's pages call `WM_CLIPBOARDUPDATE` both
  posted and sent. The Windows queue is bounded (16): a change that does not
  fit is dropped. The same language on both sides still opens the window (it shows the
  original as it is), and a test build's helper gets the app's
  `CAYENCHAT_TEST_DIR` so it finds the same settings and socket.
  **Its own key (maintainer's decision, #1179).** The default stays the
  double copy. Settings also let the user record one key combination
  (`experimental.copy_helper_key`, in the form GPUI reports a key, shown only
  while the translation and the switch are on, with "Restore default" back to
  the double copy; `None` is the default; a key the tables cannot register
  reads as the default). Pressed once, anywhere, it opens the window with the
  text on the clipboard then: the user copies first, the key does not copy
  the selection of the other app. The app starts the helper as
  `copy-helper --exit-with-stdin --key <key>`, and restarts it when the key
  changes. In that mode the helper does not watch the clipboard at all: it
  registers a global hotkey (macOS Carbon `RegisterEventHotKey`, events
  taken with `ReceiveNextEvent` on the main thread; Windows `RegisterHotKey`
  on a thread with a message loop) which needs no input-monitoring or
  accessibility permission and shows the helper no other key. It reads the
  text only at a press, with the same limits and secret markers as at a
  double copy, and keeps nothing. The key names map to the systems' codes in
  `copy_helper/hotkey.rs` (macOS virtual key codes, which are key positions;
  Windows `VK_*` with the US OEM keys for symbols); a shifted symbol is its
  key and Shift. A key already taken by another program fails to register,
  and the helper then ends without a message (the double copy is not a
  fallback: the user's choice is visible in the settings row).
- **Window for a text from outside.** The translation window (#1171) is the
  view for such a text: original, translation (both editable), language
  switching and "Translate again" as in "translate and send", and no Send. It
  got a "Copy and close" button, which acts only when there is a current
  translation to copy (not while one is awaited or after it failed) and
  otherwise leaves the window open. It writes the translation as it is at the
  click (the same write as "Copy translation") and closes at once. The
  clipboard is never read back: GPUI reports no result of a write, so a failed
  write (another program holding the clipboard open) is not noticed, and
  anything typed after the click is not part of the copy (accepted,
  maintainer's decision, #1179).
  No separate mode of the "translate and send" dialog was added, since
  that dialog's state (the draft, its destination) does not exist for a text
  that comes from another program.
- **Linux.** No helper (Wayland does not let a program watch another's
  clipboard; X11 is not worth the special cases); `cayenslate --panel` with the
  user's own shortcut (`spec/development.md`).

## D103 — Four model sizes, one model per use (#1189)

**Status:** Accepted (experimental). Extends D098, D099, D100 and D102.

PLaMo 3 Translate is offered in the four sizes of the publisher's GGUF
repositories, all Q4_K_M: 0.8B (the default, and the file already on disk),
2B, 8B and 31B. Each is a `ModelSpec` with its repository commit, file name,
byte count and SHA-256 read from the repository (`model.rs`; 2B 1,807,203,040
bytes, 8B 5,280,445,728, 31B 19,526,593,952). The `LICENSE/en` and `LICENSE/ja`
files of the four repositories have the same SHA-256 at the pinned commits, so
one consent text serves all of them. No quantization choice and no model of
the user's own.

- **A model per use.** `experimental.translation_model` (default 0.8B) is the
  model of received messages and of every use that names none;
  `translate_send_model` and `translate_panel_model` are `None` (follow the
  default) or a size. Files without them run the 0.8B as before. They are
  files of this machine, so a settings import leaves them alone like
  `translation`. `Request.model` carries the choice: `None` is the caller's to
  resolve (the app does it from these settings) and the worker reads it as the
  0.8B.
- **One translator, one model in memory.** The single worker thread, its queue
  of 8, the cancellation and the 300 s idle release stay. The worker loads the
  model a request names; a request for another model drops the loaded one
  first and then loads. So two uses with the same model share the loaded one,
  a 31B is never in memory beside an 8B, and a failed load (out of memory)
  leaves nothing half loaded and the next request for another model works.
  Cost, accepted: uses with different models that alternate reload each time
  (about a second for the 0.8B, longer for the large ones). No cache of
  several models was built; where memory allows, that is a later choice. Sizes
  shown in the settings are file sizes, not the memory needed: the 31B needs
  far more memory than its file, and nothing here measures or limits that, so
  the settings text warns that larger models need much more and are slower.
- **Stale results.** Unchanged: a result is applied only to the entry or pair
  that still waits for that very request (its cancel token), so a request made
  with the old model cannot overwrite the result of the new one. Losing a
  model file (deleting it in the settings) is per model: the settings window
  first calls `Translator::release(model)`, which cancels the requests that
  wait for that model or run with it (whoever made them: received messages,
  the dialog, the window, the socket; an IPC request has a child of its
  connection's door token, so the door stays open) and has the worker drop
  the model if loaded (`release` returns at once and the worker drops the
  model when its running request has stopped, so the file removal that
  follows can still meet a loaded model; on Windows that may fail, tracked
  in #1201). Requests for other
  models and the translations already shown stay. The window and the dialog
  stop only if the model they themselves use (the window's may differ from
  the settings') is the lost one. A process-wide slot lets only one worker
  hold a loaded model, so a translator dropped while its last request still
  runs cannot be loaded beside by the next one. Which models are there is kept per model; a use is ready when its own
  model is (received messages need the default; "translate and send" and the
  window their own).
- **Settings.** Select rows for the default model, the model of "translate and
  send" and of the window ("use the default model" or a size). One row per
  model in the model list: name, file size, state, progress, and download,
  cancel, delete, retry, each model independent (separate file, partial file
  and hash check). Downloads always start from the license text with the
  model's size, never from selecting a model. The license question opens
  right below the row of the model it is for (#1217), only one at a time, and
  the page does not scroll to it. It fades in and folds away on acceptance or
  cancellation, unless the system asks for less motion. A model a use is set
  to that is not downloaded gets a notice (how the switch, the notice and the
  default model behave around downloads is D106). The default model can be
  chosen with the switch on or off. Failing, cancelling or deleting any model,
  the default included, leaves the switch and the other models alone; only the
  uses of that model wait for it. A failed row offers "retry", and a row with a
  partial file (interrupted or failed) offers "delete" to clear it.
- **Memory.** Before a model is opened the worker refuses one whose estimate
  (0.8B 1 GiB, 2B 3 GiB, 8B 9 GiB, each above what loading added when seen:
  0.8 / 2.9 / 8.4 GiB; the 31B, not measured, file + half + 1 GiB) is more than the memory free now (Linux `MemAvailable`, Windows available
  physical memory; macOS and the BSDs only know the physical total), with an
  engine error whose text tells to choose a smaller model. It is a guard
  against paging the machine, not a promise; unknown memory allows the load.
- **Window.** A "Model" button in the translation window lists the sizes (the
  ones not downloaded are listed but cannot be taken). Taking one translates
  again with it, like a change of language (an explicit request, so a
  hand-edited translation is replaced); it changes that window only and writes
  no setting. A text that comes from outside (the double copy, the key,
  `cayenslate --panel`) that names no model keeps the model selected in the
  window it goes into, until that window closes (#1235); a new window (none
  open) starts from the window's setting. One that names a model gets it, and it becomes the
  window's selection. The check for a downloaded model is on the model so
  chosen, not on the setting.
- **Socket and command.** The header of D102 is now
  `cayenchat-translate/2 <op> <source> <target> <model> <bytes>`; the model is
  `0.8b|2b|8b|31b` or `-` for the app's choice (the default of the settings
  for `translate`; as above for `panel`). `cayenslate --model` sets it for both
  operations. A named model that is not downloaded gets `no-model`, never
  another model;
  stdout, stderr and the exit codes are otherwise those of D102. The command
  stays socket-only as in D102: with no running CayenChat it exits 1 with no
  output. A standalone path that loads the model itself is part of the design
  study #1192, which also says how `--model` follows there (its first part,
  #1381: `spec/translate-cli-research-2026-12-10.md`; the state shared by
  several processes, #1382: `spec/translate-shared-state-research-2026-12-10.md`).
- **Checked.** Hash, size, revision and license of all four from the
  repositories on 2026-12-02. The real 2B was downloaded (hash checked), loaded
  and translated with on Linux x86-64, CPU, release build: the four tests of
  `real_model` passed, 2.9 GiB resident once loaded, 0.5–2.3 s per chat line.
  The 8B and 31B were not run (the test machine had 15 GB of memory, 6 free)
  and macOS and Windows were not tried; they are not part of the ordinary
  tests (`CAYENCHAT_TRANSLATE_MODEL`, see `spec/development.md`). No
  speed, memory or accuracy of the larger models is promised.

## D104 — Update effects of the translation window (#1188)

**Status:** Accepted (experimental).

A translation is so fast that a window that is open already shows a new
original and translation without the eye noticing. The translation window
(only it: not "translate and send", not the translation of received
messages) makes the replacement visible without delaying anything.

- **Original.** A text from outside (`cayenslate --panel`, copy twice) lights
  up the original's field: the OS accent color (D105; the theme's selection
  color when the OS reported none) at 30 % over the field,
  held for 500 ms, then faded out over 500 ms (`translate-ui::pair::flash_source`,
  drawn by the panel with `AnimationExt::with_animation` as an overlay that
  takes no mouse events). The setting only turns it off (0), it does not
  shorten it. Typing and pasting do not light it: the eye is on the window
  already (the maintainer's try on a real screen).
- **Translation.** From the start of a request the field draws a mask: one `*`
  per grapheme of the request's text, white space (`char::is_whitespace`)
  kept. The moment the result is known it is put into the field as always,
  and what is drawn goes from the mask to it by graphemes from the start
  (`translate_effect::frame`), linearly in the real elapsed time of each
  frame, over `min(setting, max(200, 4 × graphemes))` ms. Nothing waits for
  it: the request, the result and `Progress` are as before.
- **Draw only.** The mask and the frames are `TextInput::overlay`, used by
  `prepaint` only. They are not in `content`, the undo history, the
  clipboard or a request. An effect ends by itself when the field's text
  changes (and, for the replacement, its selection), so an edit, a paste or
  a click shows the real text at once without hooks in the editing
  actions. While an overlay draws, the field keeps the layout of its own
  text for mapping a click or key to an offset (`wrapped`), so an edit lands
  where the click was. While the mask stands (the result is not there), the
  standalone window refuses "Copy translation" / "Copy and close" and locks
  the field's own copy and cut (see Copy lock), so the older translation is
  never taken for the new one; after the result the full translation can be
  copied at any moment of the replacement.
- **Failure, cancel, stop** clear the mask (`clear_effect`); a new request
  replaces the old mask and an older request's result is dropped by its
  `CancelToken` as before.
- **Setting.** Experimental > Translation > "Translation animation: longest
  time (ms)" (`experimental.translate_animation_ms`, default 600, 0 to 2000;
  `Experimental::animation_ms` keeps a file's value in range).
  0, or the OS's reduced-motion setting (`App::reduce_motion`), shows
  everything at once as before. The highlight's color mix and time (30 %,
  500 ms hold + 500 ms fade) are constants, not settings.

- **Accent color.** The OS accent color (`settings_theme::accent`, D105),
  or the theme's selection color (`crate::theme::current(cx).selected`) when
  it is not available. No separate color setting.
- **Reduced motion.** Only the Kit's own reading of the system's setting
  writes `App::reduce_motion` (`gpui_base::init`, which `gpui_component::init`
  runs); the app has no reader of its own. Opening the translation window
  starts it (`settings_theme::ensure_kit` sets the Kit up as the settings
  window does). Whether an effect shows is decided only by
  `App::reduce_motion` and the longest time when it starts; nothing waits
  for the setting to be read and no effect is held back (#1218; this
  withdraws #1191's "no effect until the setting is read"). On macOS and
  Windows the Kit reads it on the spot, so the first window already has the
  right value. On Linux the portal answers over D-Bus a moment later: an
  effect that starts before the answer shows with the default (no
  reduction), so someone who has reduced motion on may see the effects once
  when the window is first opened just after the app starts. The translation,
  the result and Copy are not affected. Order races between the Kit's
  answers and later signals are the Kit's matter, not handled here. The Kit
  reads the setting only when it is set up and the pinned `gpui-base` does
  not follow changes on macOS and Windows, so if the settings window set it
  up first, a change of the system's setting made afterwards shows from the
  next start (the same as before #1218; accepted, no re-read is added).
- **Copy lock.** Only the standalone window's translation field is locked
  while the pair is not idle (`TranslatePair::set_progress` sets
  `TextInput::copy_locked` when `Host::lock_copy` is true, which only the
  window's host says). The "translate and send" dialog behaves as before:
  the field's text can be copied and cut at any time; its send button keeps
  its own guard.
- **Number field.** The Kit's number field is used as it is: a typed value
  is accepted as typed and only kept in 0 to 2000 (`Experimental::animation_ms`);
  the 100 ms step is the field's `+` and `-`.


## D105 — native-theme reads the OS: portal, macOS and Windows backends (#1202)

2026-12-02. D019 meant the settings window to take the OS's colors and fonts,
but `native-theme` had `default-features = false` since 0.5.7, so
`SystemTheme::from_system()` returned preset values. `crates/ui` now enables
`native-theme`'s `linux-portal`, `macos` and `windows` features (not `native`).

- **Dependencies.** Cargo.lock gains one crate, `configparser`, and `native-theme`'s
  dependency edges onto crates already built (`ashpd` 0.13, `zbus`,
  `async-io`, `objc2*`, `block2`, `windows`, `windows-version`, through GPUI).
  `linux-kde` is enabled too (review of the first version): without it
  `native-theme` 0.7.1 picks no KDE reader. `configparser` is MIT OR
  LGPL-3.0-or-later (the MIT side is within `deny.toml`). Other licenses are
  those of the crates already built.
- **Reach.** The settings window and dialogs draw with the OS's colors and
  fonts (D019's intent), through `settings_theme`; the app's own chat palette
  is untouched, and the Kit is still only used where `settings_theme::current`
  is `Some`. (D107: dialogs with a checkbox or a rule set the Kit up too.)
- **Translation highlight.** The original's highlight uses
  `settings_theme::accent` (the OS accent color, at the same 30 % mix) and
  falls back to the theme's selection color when none is available (not read
  yet, no portal, unset, a failed read). The color is taken when the highlight
  starts and kept for its whole fade (`Highlight::color`); a change meanwhile
  shows from the next highlight.
  - *Linux and FreeBSD:* the portal's `org.freedesktop.appearance
    accent-color` is read with `desktop::watch`'s other settings (a value
    outside 0..=1 is "unset") and re-read on its change signal, so no read is
    started per request. It does not depend on the desktop reader of
    `native-theme`, so KDE and GNOME behave alike, and on the app's light or
    dark pin. Accepted: a change between the first read and the subscription
    is missed until the next change signal or a restart.
  - *macOS and Windows:* no read per request. `ensure_kit` reads the native
    theme once if nothing has (background; macOS on the main thread as
    before); later reads are the existing ones: opening settings, and an
    appearance change (`theme::apply` re-reads when the app's palette
    changed and a valid theme is cached; a fixed light or dark app mode does
    not change with the OS, so it does not re-read then; D107: `ensure_kit`'s
    first read now runs on Linux too). The accent is the OS mode's resolved accent
    (`NativeSettingsTheme::accent`), `None` after a failed read (`Err`) or
    before a first one. Accepted: the resolved value can be the preset's
    where the reader found none (e.g. a failed AppKit sRGB conversion), and a
    change of the accent alone shows from the next of those reads.
- **Dependencies, `linux-kde`.** It stays enabled for the settings window's
  look on KDE; the highlight does not need it.
- **Verification.** Linux build, clippy and tests. Accent changes on GNOME and
  KDE portals, macOS and Windows, and the settings window's look there, need a
  person. Linux release build of `cayenchat-ui` (clean target, `-j 6`),
  master `3a74b205` against this change: binary 89,509,016 → 90,890,328
  bytes (+1.4 MB, +1.5 %), build time 318 s → 318 s. Startup time and the
  other targets were not measured.

## D106 — Getting a model is the first setup, apart from the switch (#1232)

2026-12-03. The switch used to double as "download the default model", which
opened the license far from the switch, below a model's row, so the switch
looked dead. Extends D098 and D103.

- **No model.** While no model is installed, the translation group shows only
  "download at least one model", the model list and its hint. The switch, the
  uses' settings, the copy helper rows and the macOS command row are hidden.
- **With a model.** Everything is shown, whether the switch is on or off. The
  switch only turns the translation on or off: it asks nothing, starts no
  download and stops none (closing the settings window still stops them).
- **Downloads** start from a model's row only. The notice about a chosen model
  that is missing has no button; it points to the list or another choice.
- **The first model.** When a download is verified and no model was installed
  before it, that model becomes the default (the chosen one is not there). On
  the first setup ever it also turns the switch on. Any size will do; the 0.8B
  is not required. A download that fails or is cancelled changes
  nothing. While another model is installed, a new one changes neither the
  default nor the switch, even if the default is missing.
- **"First setup ever"** is `experimental.translation_set_up` (a machine
  setting like `translation`): set by a verified download, by a model found at
  startup, by the removal or loss of an installed model and by the switch.
  "Restore Defaults" turns the switch off and keeps it. So an off stays off
  through restarts, removing every model and downloading again; the saved
  on/off also stays while no model is there (nothing translates then: each use
  needs its model, D103; the translation window, the socket and the copy
  helper keep their contracts).
- **Files changed outside the settings window.** The window reads which model
  files are there again when the Experimental tab is shown, when it is
  activated and when a download is verified, and tells the chat window; a model being downloaded is left to
  its download. Files are not watched.
- **A file gets its name where its result is applied.** The background download
  ends with a verified `<file>.part` (`download::Verified`). The settings
  window, in one step on the UI thread, reads which other models are there,
  renames the file and saves the default and the switch. So a model lost while
  another was downloaded does not count, and of two downloads finishing
  together only the one applied first finds no model. A window closed, or the
  app quit, before that step leaves the partial file and the settings as they
  were; "download" on the row then only verifies it again. Not covered: the
  process dying between the rename and the save (the next start records the
  setup only). An earlier version renamed in the background and passed a
  result that outlived its window on to another window; counting the models
  afterwards went wrong with two such results or a quit (review of #1233).
- **Naming never removes a model file.** A process that shares the model
  directory without taking the lock below (an older CayenChat) may name the
  same model between the check here and this step. A model file that is there
  is then kept and counts as the result; otherwise the partial file is renamed
  over whatever has the name, with nothing removed first, so a failed rename
  loses nothing (review of #1233).
- **One downloader of a model among all processes (#1534).** A download holds
  an OS file lock on `<file>.lock` in the model directory (`File::try_lock`;
  `flock` or `LockFileEx`) from before it looks at the partial file until the
  file has its name (`Verified::install`) or is given up. Another process's
  download waits for it, can be cancelled, shows the partial file's progress,
  and then finds the model or resumes. Removing a model does not wait (it runs
  on the UI thread): while another process holds the lock it removes nothing
  and the row says so. A removal that failed is not a failed download: the
  row offers no retry of a download, so getting the model asks for the license
  first as usual. A lock held by the removing process itself (its own
  cancelled download still waiting for the server) does not stop it. The system
  releases the lock of a process that died; the empty lock file stays. Where
  the file system cannot lock, the download and the removal fail with an I/O
  error. Not covered: CayenChat versions from before this.
- **Older settings** lack the field. A start with a model installed records the
  setup and changes nothing else. On with no model stays on. Off with no model cannot be told apart from never used
  (every file saved since D098 holds `translation: false` by default), so it
  counts as never set up and the first download turns the translation on; this
  also covers someone who switched off and removed every model, in the app or
  outside it, before the update.

## D107 — Switches, checkboxes, sliders and separators are native-theme widgets (#1237)

2026-12-03. A switch that is off looked disabled with the Kit's switch under
the mapped theme, and the checkbox and slider were CayenChat drawings.
`native-theme-gpui` 0.7.1 (D094) has widgets that draw these from the OS's
resolved theme, so its `widgets` feature is on (no new dependency).

- **Replaced.** Every Kit switch of the settings window
  (`settings_theme::switch_field`, one `SettingField::render`), the checkboxes
  of the settings window and the dialogs (`settings_theme::checkbox`), the
  sliders of the settings window and the channel settings (`ui::slider`) and
  the rules between stacked questions (`settings_theme::separator`). There was
  no radio button, progress bar or tab bar of ours to replace. Dropdowns,
  number inputs and text fields stay the Kit's.
- **Relation to D019 and D094.** D019 mapped the OS's checkbox states onto a
  CayenChat drawing and left keyboard focus and a widget migration out. D094
  brought a connector with its own widgets; this uses them for these four
  parts, so D019's checkbox mapping is gone. D019's other settings geometry
  (buttons, input fields) stays.
- **No look of our own.** CayenChat sets no color, size or radius on these
  widgets. A problem of their look or operation is an upstream matter.
- **Fallback.** Without a native theme (not read yet, or the read failed) the
  widgets draw gpui-component's controls, so they need the Kit set up:
  `settings_theme::ensure_kit` does it, also from a chat window dialog. It now
  reads the native theme once on every platform if nothing has (D105 had this
  for macOS and Windows), deferred to after the frame. The first frame of such
  a dialog can therefore be the fallback. A theme read failing after a success
  leaves the widgets on the last native theme.
- **Added around the widgets, because neither they nor the Kit have it.**
  - Slider (`ui::slider`): Page Up and Page Down (ten steps); for the
    fallback, which takes no keyboard focus, a focus stop with the arrows,
    Home and End; and moving the focus to a slider by a handle of ours, for
    the channel settings' own Tab order (the widget keeps its focus handle to
    itself). The wrapper leaves 8 px on each side, so the fallback's thumb is
    not cut; a press there only focuses.
  - A press anywhere on a slider focuses it, taken on the way down: the
    thumb swallows the press, and the arrows would keep moving the slider
    that had the focus. An arrow, Home or End with a modifier is stopped
    before the widget, which would step on it.
  - Checkbox rows keep their own focus handle, click and label text (the
    widget takes no handle of ours), and the box inside is no tab stop. A row
    with a handle takes the focus on a press itself
    (`settings_theme::checkbox_row`), since the box keeps a press on itself
    from moving it. Rows without one (the auto-join list, the channel key and
    password questions) leave the focus where it is on a press on the box.
- **Accessible names** from a channel name (the auto-join list's boxes) go
  through `display::shown_line` with a limit.
- **Known upstream gaps (0.7.1).** The slider's thumb press and modified keys
  above belong upstream. Not worked around: the `adwaita` preset states no
  checkbox corner radius, so the 20 px box takes the general 9 px and looks
  nearly round, like a radio button.
- **Verification.** Tests draw the controls under four presets and without a
  native theme. Linux/Xvfb: light and dark, Tab, Space and the slider keys.
  macOS and Windows presets drawn on Linux compare drawings only; the real
  systems, and following an OS theme change there, need a person.

## D108 — Japanese character code conversion, compared with nkf (#1253)

**Status:** Accepted

2026-12-04. `encoding_rs` follows the WHATWG tables, which map JIS X 0208 as
CP932 does, so characters that Mac and Linux input methods type (U+301C 〜 above
all) could not be written in ISO-2022-JP, Shift_JIS or EUC-JP, while nkf 2.1.5
writes both the JIS and the CP932 character with one code.

- **Sending.** Where CayenChat converts free text to one of those three
  encodings (the connection's or a channel's; `PRIVMSG`/`NOTICE` text and the
  description of a CTCP ACTION, `TOPIC`, `PART`, `QUIT` and `KICK` reasons,
  `AWAY`, `SETNAME` and `USER` real names), seven characters are first replaced with their CP932 counterparts, giving
  nkf's default bytes: U+301C → U+FF5E, U+2016 → U+2225, U+2014 → U+2015,
  U+00A2 → U+FFE0, U+00A3 → U+FFE1, U+00AC → U+FFE2, U+00A6 → U+FFE4. U+00A5 ¥
  and U+203E ‾ are sent as ASCII 0x5C and 0x7E, never with `ESC ( J` (nkf
  `--ms-ucs-map` with `-j` and `-s`; its `-e` writes the full-width codes, which
  we do not follow). U+2212 already goes out as nkf writes it. Half-width
  katakana (D085) and other encodings, UTF-8 included, are unchanged.
- **Not replaced.** What a program compares or reads back keeps its characters:
  names (channels, nicknames), keys, passwords, everything sent to a
  credential service (any recipient of a `,` list is one; the same list that
  redacts it, now in `irc-proto` and re-exported by `irc-core`), and every
  CTCP request or reply except ACTION (a `PING` argument comes back as sent).
  The line codec decides this from the line itself, so typed, raw and
  automatic lines follow one rule. Where a character only a replacement could
  write is not replaced, the codec reports it as unwritable: irc-core checks the
  lines a user sends beforehand and refuses them, as before; a line it does not
  check (an automatic reply) goes out with a numeric character reference.
- **One function.** The replacement and the judgement of what can be written are
  `irc::proto::charsets::encode_text` (vendored `irc-proto`): the line codec
  writes free message text with it and D060's references are chosen with it, so
  what is judged writable is written. Free text of other commands is replaced
  first and the line then encoded like any other command, and a message's text
  is encoded after its target as D036 describes, so in ISO-2022-JP the names
  stay the bytes of their JOIN and no two escape sequences meet between a name
  and the text (#1255, #1257, #1259).
- **Echoes.** An echo of a sent message is matched against what the wire
  encoding reads back (`as_received`). When it matches, the local line and the
  conversation log keep the characters as typed, for `/me` too.
- **Judging as ISO-2022-JP on a UTF-8 connection** (D073, `Iso2022Jp`): the
  same judgement, so these characters get no reference, but the text is not
  replaced. The proxy's table decides: glibc `iconv` and Perl `Encode` use the
  JIS characters (U+301C passes, U+FF5E does not), so replacing would lose text.
  Before, U+301C went to the proxy as the ASCII reference `&#12316;`, which any
  table passes; now a CP932-based proxy may drop it. Accepted.
- **Receiving** is unchanged (`encoding_rs`: the CP932 characters), so one table
  serves both directions and no new one is maintained.
- **Tests.** nkf 2.1.5's output is written into a table test in `irc-proto`;
  nkf is not a dependency.

## D109 — Public image hosts get no metadata and no file name (#1279)

**Status:** Accepted

An image uploaded to a public host is readable by everyone who sees the link,
so for a provider marked `ProviderInfo::public_image_host` (ImgBB) the request
carries neither metadata nor the local file name. The gate is
`upload::http::multipart`; it runs on the background executor with the upload.
The gate re-encodes only BMP and TIFF, as PNG. A host meant to pass files on unchanged (a
future FILEHOST) leaves the mark off. The aim is to keep what cameras and
software record from leaving the computer; data someone hid on purpose in what
is kept is not searched for, nor are crafted layouts (a BMP whose pixel offset
points into its headers is converted as the decoder reads it): the files are the
user's own. The provider's size limit applies to the bytes about to be sent.

Converting a file the user chose (HEIC/HEIF, BMP, TIFF) has limits of its own,
`media::Limits::own_file`: 8192 × 8192 pixels in total, 16384 px a side and
256 MiB of decoded raster (that many pixels at four bytes each). The preview
limits, which are for pictures others send, were used until #1325 and refused
the standard 24 megapixel photos of the iPhone 15 and later (5712 × 4284); 48
and 50 megapixel photos fit too. Nothing is scaled down: what is over a limit is
refused, and a result over the provider's size limit gets the usual size advice.
The 32 MiB limit on reading an attachment still comes first, so a large
uncompressed BMP or TIFF is refused as too large before any conversion.

- JPEG, PNG, WebP: stripped (#1277, #1278). A JPEG keeps its Exif orientation,
  alone in a new segment (#1281).
- GIF: stripped; it can carry XMP and comments, and is common enough that
  refusing it would be a loss. Its colour profile is dropped too (rare, and it
  can run on past its own length). A GIF with a plain text block is refused:
  the block is practically unused, and dropping it would move its graphic
  control to the next image.
- BMP: a Windows clipboard image can arrive as one, so refusing it is not an
  option. Gaps, reserved fields and the colour profile can all hold data, and
  copying only the safe parts meant checking each of them, so the pixels are
  decoded (under the limits above) and sent as a PNG. A colour profile is
  lost, and a BMP over those limits is refused.
- TIFF (#1289): macOS screenshots, scanners and clipboards produce it. Removing
  its tags (location among them) would mean rewriting offsets, so as for BMP
  the pixels alone are sent as a PNG: the first page, turned as the Orientation
  tag says; EXIF, GPS, XMP and the colour profile are lost. Associated
  (premultiplied) alpha, which macOS writes, is divided out as PNG requires;
  `image` does not report it, so `media` reads `ExtraSamples` with `tiff`.
  A compression, colour type or bit depth that cannot be decoded, damage and
  anything over the limits are refused with the advice to convert to JPEG or
  PNG. The limits on pixels and on the raster `image` hands back (256 MiB) are
  those of BMP; `tiff` also counts its own buffer and each strip against its
  budget, so it is given three times that, or ordinary screenshots would be
  refused. Previews refuse TIFF because JPEG-compressed
  strips expand outside the limits (D018); that is accepted here, as in avatar
  editing, since the file is the user's own.
- HEIC/HEIF, AVIF: they can carry a location, and removing it means rewriting
  offsets inside the container, so neither is sent as it is. AVIF is refused
  with the advice to convert to JPEG or PNG.
- HEIC/HEIF is the iPhone's default, so it is converted to JPEG (#1285,
  #1286): before the gate, which treats the result like any JPEG. JPEG because
  the source is already lossy and a PNG would be several times larger. The
  decoder is the system's (macOS: ImageIO; Windows: WIC, #1287; Linux and
  FreeBSD: libheif, #1288); no HEVC decoder is bundled (licence and patents),
  and the conversion lives in
  `ui` (D042). Rotation and mirroring go into the pixels and no metadata is
  passed on. Where the system cannot read the file, there is no converter yet,
  or the picture is over the limits above, the file is refused with the same
  advice. The conversion takes its turn at the decode gate (#1312;
  `spec/performance.md`).
- Windows' WIC needs the Store's "HEIF Image Extensions" and "HEVC Video
  Extensions"; the refusal there names both, since the app cannot bundle them.
  WIC's HEIF decoder hands out the pixels already rotated and mirrored, so they
  are not turned again and the Exif orientation is not read. `image` writes the
  JPEG from the pixels and the RGB colour profile alone, without which
  wide-gamut phone photos come out dull.
- libheif (LGPL) is loaded at run time with `libloading`, never linked, so the
  app starts without it; the `.deb` only recommends `libheif1` and
  `libheif-plugin-libde265` (`Recommends` rather than `Suggests`, so that `apt`
  installs them by default and iPhone photos work). The plugin is the HEVC
  decoder: Debian 13's `libheif1` depends on it, Ubuntu 24.04's (amd64) only
  suggests it, and Debian 12 has no such package because its `libheif1` links
  the decoder itself. The JPEG is encoded from the pixels alone, so unlike with
  ImageIO and WIC no colour profile goes with it: wide-gamut (Display P3) photos
  look slightly less saturated, and HDR is not tone mapped. Transparency is put
  over white. libheif decodes inside the app's process; a crash in it or in its
  codec would take the app down, which is accepted for a file the user chose to
  upload.
- libheif and its HEVC decoder plugins (libde265 and the like) are system
  libraries loaded at run time (#1311). Like the other system libraries the app
  uses, they are not in `Cargo.lock`, so OSV scanning and `cargo deny` do not
  cover them; their security updates are left to the OS's package management,
  as are those of ImageIO and WIC. libheif and libde265 are named in
  `THIRD_PARTY_NOTICES.md`.
- No minimum version of libheif or the decoder is set or checked:
  distributions such as Debian and Ubuntu backport security fixes without
  raising the upstream version number, so a floor would refuse patched libraries,
  and a version above it would not show that a library is safe. A libheif that
  lacks a function the app uses is already not used.

The avatar upload goes through the same gate and keeps its own fixed name,
`avatar.<ext>`: the app encodes that picture itself. The gate goes by
`Attachment::avatar`, never by the name of the file the user supplied.

## D110 — Image previews show loading, failure and "no preview" (#1320)

**Status:** Accepted

- **Loading.** A load still running 200 ms after it started is shown: a
  spinner in the reserved box once the link is confirmed to be an image
  (D081), and before that one line with a spinner. Faster loads and cached
  images show nothing in between. It lasts until the thumbnail is decoded. The
  UI's timer calls `PreviewCache::mark_slow`, keyed by the load. A request
  waiting for one of the two load slots shows no spinner (and, unless it is a
  retry, nothing) until it starts. No progress percentage.
- **Reasons.** `Lookup::Failed` carries the `LoadError`, and the line says
  which: the fetch failed (network or timeout, HTTP status, redirects), or the
  link cannot be previewed (address not allowed, not an image, unsupported
  format, over a limit, unreadable). The texts are fixed; nothing a server
  sent is shown but the status number.
- **Retry.** Only transient failures (`LoadError::is_transient`) offer it. A
  click queues the load again regardless of the automatic attempts
  (`PreviewCache::retry`); the automatic rule is unchanged. A retried record
  shows the loading line (or box) at once, so the row does not collapse, and
  its spinner only after the same 200 ms.
- **Spinner.** `native_theme_gpui::widgets::Spinner`. An animation redraws the
  view it is in every frame, so rows only mark a slot and `SpinnerOverlay`, a
  view of its own over the channel log, draws the visible ones: the cached log
  pane is not drawn again while they turn. With no visible slot it asks for no
  frames. The spinners are painted over the log pane's own contents (the
  "latest" button included, should one fall under it).

## D111 — Uploads are shrunk to a longest side, or not sent (#1331)

**Status:** Accepted

An upload can be asked to fit a longest side, with a JPEG quality for what has
to be encoded as JPEG. The aspect ratio is kept and nothing is enlarged. A
picture already within it is not decoded or re-encoded, so a JPEG is never
recompressed for the quality setting alone; HEIC/HEIF, which are converted
anyway, take the quality at any size. When a picture cannot be shrunk as asked
(damaged, over the limits, an animation), the upload fails with the reason:
the original is never sent instead.

- JPEG stays JPEG and PNG stays PNG, with their colour profile; the orientation
  goes into the pixels and no other metadata is written. D109's gate still
  applies to the result.
- WebP stays WebP and its profile, but lossless: `image` has no lossy encoder.
  A BMP or TIFF over the side becomes a PNG, without a colour profile.
- No GIF is shrunk: one over the side is refused, one within it is sent as it
  is. Accepted limitation: this includes still GIFs, which are rarely that
  large. The decoder stops at the first image, so shrinking would need our own
  walk of the blocks to tell that no frame, text or damage is dropped, beside
  the one the upload's metadata removal does.
- Animated APNG and WebP over the side are refused rather than made still;
  within it they are sent as they are. A HEIF image sequence (by its major or
  any compatible brand, even beside a still picture) is refused at any size, as
  converting it keeps one picture.
- Brands are read from the first 4 KiB of the `ftyp` box only, whatever size
  it declares (a size of 0 included; #1352), so a crafted declared size cannot
  make every check scan the whole file or read the picture's bytes as brands.
  A HEIF whose box lists more brands past that, none of the read ones a
  sequence brand, cannot be told from a sequence and is not converted for a
  public host: it is refused with the advice to convert it. Accepted
  limitation: an AVIF that names `avif` only past those 4 KiB is taken for a
  HEIF, so it is not previewed; real files carry a handful of brands.
- A PNG's colour chunks are taken from before its palette and pixels, the first
  of each with a right checksum and length. Accepted limitation: keeping colours
  is promised for normally made files. A crafted one (say, a repeated chunk whose
  first copy holds an invalid value) may change colour; that affects only its
  sender and no privacy, so the contents are not checked.
- A HEIC with transparency still goes over white (D109).
- HEIC/HEIF are shrunk inside their conversion: ImageIO's thumbnail size, WIC's
  scaler, and a box filter over libheif's plane.
- Decoding uses `Limits::own_file`, the limits for the user's own files (#1325).

## D112 — One entry to the file choosers, typed paths where none opens (#1337)

**Status:** Accepted

- Choosing files, folders and save destinations goes through `ui`'s
  `file_dialog`; `clippy.toml` disallows GPUI's path prompts elsewhere. An
  answer is chosen, cancelled or failed to open. Every error, a dropped channel
  included, is a failure; the kinds are not told apart, as what follows is the
  same.
- On Linux and FreeBSD a failure opens a dialog window where the path is typed
  (`path_entry`), with the library's error as a detail. macOS and Windows show a
  message of ours, never the library's.
- A typed path is absolute (a leading `~` is the home folder). To open, it is an
  existing item of the asked kind with an accepted extension. To save, its
  folder exists, and only a regular file is replaced, after a question. One path
  is entered even where several could be chosen.
- The question about a file already there says what the caller does to it
  (#1351): the theme export writes over it, the debug log adds to its end and
  the settings export renames a new file over the path. The typed path is
  what the caller gets, so the question is about the path that is saved to.
  When that path is a link to a regular file, the question also names the
  file it leads to and says whether that file is written over, added to, or
  left as it is while the link itself is replaced. A link to nothing is asked
  about too: the theme export and the debug log go through it and create a new
  file, so the question asks to follow the link and create a file without
  naming a target; the settings export replaces the link itself and says so
  without naming a target. Displayed paths go through
  `display::shown_line`.
- A name chosen in the system's chooser without the caller's extension gets
  it afterwards, so the chooser asked about another name (#1404). When
  something saving replaces is at the name with the extension, the same
  question, with the same details, is asked in a dialog of the window that
  asked for the path before the caller gets it; Cancel, or the dialog being
  replaced by another, is a cancel. The check reads the disk off the UI
  thread. A name chosen with the extension, or one typed in the path entry,
  was already asked about.
- **Not answering with the file a link leads to:** that path then reaches
  what each caller does after the question, which differ: an extension added
  later could name a different file, the debug log would keep the file
  instead of the link in the settings (and a name that is not UTF-8 cannot be
  saved there), the settings export could replace the settings file in use
  through a link to it (against D059), and the path would be shown afterwards
  without the question's care. A dangling link's eventual destination is not
  shown: correctly resolving a chain would require following links ourselves,
  which is disproportionate for this low-severity display issue. If its parent
  folder does not exist, saving fails after confirmation through the existing
  error handling.
- That check is early feedback only. The writer of a save destination guarantees
  it (#1350): `file_dialog::open_regular` judges a regular file from the opened
  handle, on Unix with `O_NONBLOCK` so a FIFO never makes it wait, and
  `replace_file` empties the file only after that. A path from the system's
  chooser, or one replaced after the check, is held to the same rule. Links
  are followed. Settings export renames a temporary file over the destination
  instead, which writes through nothing.
- Accepted limits: the writer checks the kind only, not that the file written
  is the one the question was about. Each case below needs a local process of
  the same user to change the destination between the question and the
  write; that process can write the file directly without swapping anything,
  so tying the write to the question would protect next to nothing, and it
  took recording and comparing device and inode, holding the file open,
  `O_PATH` and per-OS branches (decided on #1400):
  - Swapped, after the question, for a link to another regular file: that
    file is written.
  - Deleted while the question waits and made again under the same name,
    its inode reused included: the new file is written over.
  - No read permission is asked of the destination, as nothing is held open
    to compare with, and no OS has a weaker branch of such a comparison.
  A destination swapped for a FIFO, a device or anything else that is not a
  regular file is still refused by the writer.
- **Not the portal alone:** GPUI's chooser there is only the XDG desktop
  portal, which needs a D-Bus session bus, the portal and a backend with a file
  chooser. Lightweight window managers, for example, may start none of them,
  and settings export, image upload and the rest would then be impossible. The
  `.deb` recommends the portal and a backend, but a recommendation can be
  skipped and does not start a session bus.
- **No built-in file browser:** listing and moving through folders, with its
  keyboard and accessibility behavior, is much UI to maintain for desktops
  missing a part, and a typed path is enough to finish the task. Reconsider it
  if users find it is not. External choosers (zenity, kdialog) and path
  completion are left out too.
- Accepted limitation: GPUI reports a failing portal backend as a cancellation,
  so no dialog follows it (#1344).
- **Keyboard operation of fallback prompts (#1404).** The fallback prompt
  focuses Cancel first. Tab and Shift+Tab move between its buttons; Enter and
  Space choose the focused button, and Escape remains Cancel. This lets the
  extra overwrite question after a system chooser be completed without a
  pointer, while preserving a safe default. The focused button is visibly
  marked, and keyboard actions follow GPUI's actual focus so pointer focus
  changes cannot leave a stale keyboard selection.

## D113 — XIM errors are sorted into a bad message and a lost connection (#1356)

**Status:** Accepted

- On X11, an error about one XIM message (an invalid reply, one that does not
  parse, `XIM_ERROR`, an X11 error reply to one request) drops that message and
  keeps the connection. One such error used to turn the input method off for the
  rest of the run, with the candidate window possibly left on screen.
- XIM preedit deltas are applied only when their character and feedback ranges
  are valid. A retained preedit is limited to 16,384 Unicode scalar values;
  an invalid or oversized update is ignored without redrawing stale state.
- COMPOUND_TEXT decoding preserves source character positions: unsupported
  characters are displayed as U+FFFD, consuming one or two source bytes as
  designated by the character set, so later XIM deltas still address the
  corresponding characters and following characters are not lost. An empty
  preedit draw or an end callback deletes text only while it still has a
  composition mark; losing the XIM connection instead keeps the visible text
  and collapses its clause selection to the end.
- A vanished XIM server or a failing X11 connection gives XIM up, with the
  reason in the log. The composition is ended: the text shown as preedit stays
  in the field as ordinary text, its clause selection is collapsed to the end
  of the preedit, and a server that is still there is told to reset and destroy
  the input context and disconnect, without waiting. A late end callback only
  removes an existing composition mark; it does not act on an ordinary edit
  selection.
- The log gets the kind of error (and the `XIM_ERROR` code, IM and IC ids and
  their valid flag), never what was typed or the server's detail text. A
  connection given up while the server can still hear us is told `DISCONNECT`
  once `XIM_CONNECT_REPLY` has come, also before the input context exists.
- The input context's focus handling is D114 (#1357) and reconnecting is D115
  (#1358). Between giving XIM up and a reconnect, input goes on without the
  input method.

## D114 — Bind XIM input contexts to their editors (#1357, #1605)

**Status:** Accepted

- Create the first input context (IC) on window focus. Ordinary X11 focus
  changes still use `SET_IC_FOCUS`, `UNSET_IC_FOCUS` and `FocusWindow`.
  A click that keeps a visible composition destroys that IC before creating
  its replacement. IBus can commit the same text after a reset reply.
- A commit identifies its IC. When typing moves to a different editor,
  keep the previous IC for late replies and create a new one. A pane can
  transfer focus directly to its own editor without breaking a composition.
  Keep at most eight ICs per connection. Destroy the oldest when necessary
  and ignore its later replies. A retired IC cannot run key bindings in
  another editor. A retired IC is only for late replies; it is never used
  for new input again, and returning to an editor creates a new IC (#1671
  measures whether reuse is worth its cost).
- An IC remembers the destination of the first text-producing key whose result
  is pending, with the selection it was typed at. Modifier, mode-switch,
  control/alt/platform-modified, and other non-text keys do not claim this
  origin. Later keys, such as an Enter pressed after the user moved the
  selection, do not replace it. Composition text and its commit use the origin.
  A commit immediately following
  `PreeditDone` can still use it; if new text input starts first, that key
  replaces the ended composition's origin. The commit or that text-producing
  key coming back unhandled releases the origin. Accepted limitation: with
  several keys unanswered, only the first one's position is kept.
- During replacement, hold up to 256 key events in order with their original
  GPUI targets. Drop excess events and discard the queue on connection loss.
  The editor owns the selection and marked text. Returned keys can run
  actions only while their original editor and focus generation still match.
- Only one `CREATE_IC` can be outstanding on a connection. A connection whose
  handshake step or `CREATE_IC` gets no answer for 5 s, checked after
  each batch of X events is handled (so at the latest at the next focus
  change or key, and never before an answer already received; during the
  handshake any message from the server restarts the 5 s), is given up like a
  lost one (D113) and made again after the wait of D115, with its own new input
  context (#1369). An `XIM_ERROR` received while waiting for `CREATE_IC` that
  names this input method and no input context is its refusal: the log says
  so with the error code, and the connection is given up at once the same way.
  Any other `XIM_ERROR` is dropped as in D113, its log now with the IM and IC
  ids and the flag that marks them valid; zed-xim keeps them in
  `ClientError::XimError`.

## D115 — XIM reconnects at the next focus, with growing waits (#1358)

**Status:** Accepted

- After XIM is given up (D113, or a stalled or refused input context, D114),
  or when it could not be connected at startup,
  each `FocusIn` tries to connect again, unless the wait after the last failure
  is not over. The waits are 1 s, 2 s, 4 s and so on, doubling up to 60 s, one
  step per failure in a row (a failed attempt or a connection given up). The
  waits start over once an input context has been created.
- The attempt happens on the focus event, not on a timer: nothing runs while no
  window is focused, and a user who starts an input method later gets it at the
  next focus after the wait.
- A new connection starts with a new handler and one initial IC (D114). The
  given-up connection is dropped. The log shows each failure with the wait that
  follows (`XimReconnect::interval` in `xim_handler.rs`).
- Accepted limitation: the connection attempt is synchronous on the UI thread,
  as at startup; it reads a root window property and opens the transport.
- Checked with a recording client. Xvfb + fcitx5 was not run: fcitx5 is not
  installed in the development environment.
- A failed attempt must not leave anything behind and must not stop later ones:
  `X11rbClient` owns its 1×1 `InputOnly` window, makes it only after finding
  the server's selection owner, and destroys it on `Drop` (also when a request
  fails, or the connection is given up). A listed server without an owner, and a
  `SelectionNotify` with property `None`, are `NoXimServer` and so a failure
  counted by the waits. The waits restart once, when the input context appears.
  Tests in `vendor/zed-xim/src/x11rb/tests.rs` (`scripts/test-zed-xim.sh`)
  check the window is destroyed and repeated failures leave none.
  The test runner gives each test a fresh Xvfb process: serializing tests on
  one server did not prevent intermittent `ConnectionReset` errors at
  `RustConnection::connect(None)`, and the cause remains unknown.

## D116 — OpenAI-compatible server backend for translation (#1389)

**Status:** Accepted (experimental)

`cayenchat-translate::openai::OpenAiBackend` is an additional backend for the
API contract demonstrated in `spec/llama-server-translation-compatibility-2026-12-11.md`.
The existing llama.cpp backend remains the default. A caller supplies a server
root (or `/v1` root), a model ID and an optional bearer key; UI settings and
selection of this backend are the next step (#1390).

- The backend sends a normal user chat message, `chat_template_kwargs` only
  for named source/target languages, and the demonstrated deterministic
  sampling, output limit and `<|plamo:tag|>` stop sequence. It refuses
  `<|plamo:` in input so user text cannot inject PFML3 control tokens. It
  requires an assistant message and the exact requested model ID in the
  response; malformed or oversized responses fail through `Error::Engine`,
  and a different model is `Error::ModelMismatch`.
- One 120 s deadline covers the whole exchange (connect, waiting for the
  reply, reading it); inside it, connecting has 15 s and the whole response
  body 10 s after the headers. The body is capped at 64 KiB.
- Connection failures, timeouts (including a stalled response body), and
  non-success HTTP status are `Error::Server`; malformed bodies (including
  invalid UTF-8) use a fixed `Error::Engine`. Neither the URL, server response
  body nor the bearer key is included in an error or log. Redirects are not
  followed.
- HTTP uses Hyper rather than ureq, because `ureq-proto` traces the request
  bytes, `Authorization` header included, at trace level whatever logger the
  caller installs. The TLS provider (`ring`) is chosen per client, since the
  workspace enables two and sets no process default; plain `http://` does not
  load the system CA store. Each request runs its own current-thread Tokio
  runtime on a scoped thread, so the synchronous API may be called from any
  thread, including a task of another Tokio runtime (which it blocks).
- Cancellation is checked before sending and once after the bounded HTTP
  operation, before any of its errors is reported; a running request may take
  up to its deadline to return before cancellation is observed. The backend
  has no GPUI dependency.

## D117 — Choosing the external translation server in the settings (#1390)

**Status:** Accepted (experimental)

The GPL-3.0-only `translate-ui` crate owns reusable model-row state and
rendering, plus the external server fields and safe key-status presentation.
Each host supplies its own input fields, localized labels, theme colors and
operation callbacks. Model paths, downloads and removals remain host
operations; server URL/model persistence and API-key reads and writes also
remain host operations. Shared settings presentation never receives a
credential store or API-key value. The only key information it may display
is whether a key is saved for the current address or another address.

The translation group of the Experimental tab starts with "Translate with":
this computer (the PLaMo 3 Translate model, the default and what older
settings files read as) or an external OpenAI-compatible server (D116).

- **Settings.** `Experimental.translation_backend` (`local` / `external`),
  `translation_server_url` and `translation_server_model`, kept as typed
  (trimmed). Like the other translation settings they belong to this machine:
  a settings import leaves them as they are, so an import never starts sending
  text to a server. "Restore Defaults" goes back to the local model.
- **API key.** Saved and deleted with its own buttons straight into the
  credential store (`SecretKey::TranslationServerKey`,
  `translation/server/api-key`), moved with the other secrets when the store
  changes. The field is emptied once saved and never shows a saved key. A key
  is saved only for the address in the field, and only when that address can
  be used; nothing is written otherwise. The store entry holds that address
  with the key, and the key is sent only to exactly that address: changing the
  address never sends the old key, whatever the settings file says. The
  address is saved together with the key. The settings file holds only
  `translation_server_key_saved` and the address the key is for, so the tab
  can say whether a key is saved for the address in use (or for another one)
  without reading the store, and the chat window reads the store only when a
  key is saved for its address. Saving or deleting the key reaches the chat
  window at once (no restart). The translation worker reads the key when it
  connects through the store thread (D087), so a move of the secrets to
  another store is followed; a failed read is a fixed server error, and the
  next translation reads again.
- **HTTPS.** `openai::check_server_url` accepts `https`, and `http` only to
  loopback IP literals (`127.0.0.0/8`, `::1`), with no user name,
  password, query or fragment. `OpenAiBackend` applies it itself, so an
  address read from a hand-edited file sends nothing; the settings window
  names the problem under the fields, and the uses are not offered until the
  address and a model ID are usable.
- **No download.** With the external server the model list, the license and
  the model choices of the uses are not shown; the switch, the languages,
  the animation time and the copy helper are. The translation window has no
  model button then. The text sent to the server is said in a warning line
  above the fields. A build without the engine (D098) can use the
  server too; with the local choice it still says it has no engine.
- **One shared backend.** `Translations::translator` makes the one translator
  for the backend of the settings (`Translator::external` for the server), so
  received messages, translate and send, the translation window (with the copy
  helper) and `cayenslate` use the same queue, cancellation and result
  clean-up as with the local model. The model a use names is ignored by the
  server's translator, and releasing a model file does not touch it. A change
  of the backend or of the server's address or model drops the translator:
  what it ran or queued answers `Cancelled` and settles as for a removed
  model. Saving or deleting the key does the same. With no key saved for the
  current address, the server is contacted anonymously.
- **Errors.** `Error::Server` (an address that is refused, no connection, no
  answer in time, an HTTP error status such as a wrong key) and a reply for
  another model are shown as "the translation server could not be reached or
  refused the request"; `cayenslate` gets the reason `server`, also when the
  server is not set up. The texts name no URL and no key.
- **Not covered.** The model a server runs is not checked against PLaMo 3
  Translate beyond its name in the reply; a server that is not PLaMo with its
  chat template may translate badly or not at all (D116's contract).

## D118 — CPU is the translation backend baseline (#1391)

**Status:** Accepted (CPU remains the default; GPU remains opt-in)

Keep CPU as the default translation backend. The current engine can load on a
GPU when explicitly selected through `Translator::set_device`; a GPU load or
context initialization error falls back to CPU, and `Translator::active_device`
reports the device actually in use. GPU performance, runtime requirements and
distribution constraints are recorded in
`spec/translation-gpu-research-2026-12-11.md`; that study found no same-model,
same-input GPU measurements to justify a different default. GPU use may be
reconsidered as a default after reproducible measurements. CPU remains the
required baseline and default, independent of detected hardware.

The existing Linux x86-64 release measurement for 2B Q4_K_M is 2.9 GiB RSS
after load and 0.5–2.3 seconds per short chat line (D098/D103). The CPU model
and RAM capacity were not preserved, and the record lacks a first-load
breakdown and generation tokens/second, so it is reference data only, not a
GPU comparison. The research spec gives the measurement protocol and records
the GPU environments that remain unverified.

## D119 — FILEHOST destination, credentials and approval per connection (#1395)

**Status:** Accepted

Each server profile chooses its FILEHOST destination: the endpoint the server
announces (automatic, the default), an endpoint entered in the settings
(manual, which wins over any announcement), or none. The choice, the manual
URL and Basic user name, and the approval are saved with the profile
(`ServerProfile::filehost`); `ServerProfile::filehost_plan` turns them and the
current announcement into the endpoint, the HTTP authentication and the store
entry its secret is read from.

Credentials never go somewhere the user did not pick them for:

- The manual endpoint gets HTTP Basic or Bearer from its own store entries,
  `connection/<id>/filehost-basic` and `connection/<id>/filehost-bearer`.
  They are separate entries, so a Basic password is never sent as a Bearer
  token or the other way round, and they never go to an announced endpoint.
- An announced endpoint gets only credentials whose SASL mechanism has an
  HTTP counterpart: PLAIN's account and password as HTTP Basic, and
  OAUTHBEARER's token as Bearer once the client has that mechanism (it has
  none today). SCRAM and ECDSA-NIST256P-CHALLENGE never send their secret, so
  nothing is derived from them; the settings say so, and the upload carries
  no authentication.
- An announced endpoint is used only after approval. The approval records
  the IRC host, the endpoint, the authentication and the Basic user name; a
  different host, announcement, SASL mechanism or account asks again
  (#2018). The prompt that shows
  the destination and whether credentials go with it belongs to the upload
  flow that uses FILEHOST (#1396); this decision fixes what it binds. The
  manual endpoint needs no approval, since the user entered it. An imported
  settings file carries no approval and no saved-credential notes (D059).
- The approval holds on the IRC host it was given on (the host alone, spaces
  and case aside; not the port or TLS choices). Reading the settings drops one
  whose host is not the server's, so changing the host and back asks again,
  after a restart or a merge with another client's write as well. An approval
  saved before the host was recorded cannot be checked: it is dropped, and
  the next upload asks once more. An announcement is used only while its
  connection's host is the one the settings name. Just before an announced
  upload is sent, the settings file is read again: nothing is sent when it
  names another host by then, and a confirmation that relied on an earlier
  approval is offered again when the file no longer holds it (the host was
  changed and changed back, say) (#2018).

HTTP certificate verification does not follow the IRC
`verify_tls_certificates` setting: `upload::post_filehost` always verifies
against the Web PKI roots. A manual endpoint is checked as it is used, by the
same `is_filehost_endpoint` the upload applies; the settings show the same
check as a warning. Changing the manual URL keeps the saved credentials,
like changing the password itself: it is the user's own choice of
destination, made in the settings.

**No credential in the manual URL (2026-12-25, #2019).** A URL with a user
name, password or token-like parameter is not only refused at upload but not
kept: the settings do not take it over, and one already in a file is reduced
to `https://removed@host/path` when loaded, so no save or export writes the
secret again. Clearing the URL instead was rejected, since images would then
go to the application-wide provider without the user choosing it.

## D120 — Explicit translation device selection and CPU fallback (#1392)

**Status:** Accepted (CPU default; explicit GPU preference)

The GPUI-free translation worker accepts a `Device` preference. It attempts a
GPU model load when `Gpu` is selected and retries on CPU if GPU initialization
or the context for a translation request fails. The worker retries that same
request on CPU only for a GPU context initialization error; other inference
errors are returned without retry. The GGUF hash is verified before every
model open, including the CPU reload after a GPU context failure. It remembers a
fallback per model only while the selection that started the GPU load remains
current, avoiding
repeated failed GPU initialization after idle unload without carrying an old
attempt across a later selection. Cancellation before the CPU retry skips that
load. The selected preference (`Translator::device`) and the loaded model's
actual device (`Translator::active_device`) are separate. Changing preference
takes effect on the next request; an already running request is not
interrupted. The user setting is D122 (#1468); platform specific GPU build
enablement remains follow-up work (#1393). Both fallbacks, at load and at a
request's context, log a warning with the GPU's error, never the text (#2119).
The clients that start `cayenslated` discard its standard error, so its warning
is read by running the daemon by hand; it keeps no log file.

## D121 — Backend modules are loaded only from a verified manifest (#1467)

**Status:** Accepted

`cayenchat-translate` has an opt-in dynamic build (`RUSTFLAGS="--cfg
cayenchat_dynamic_backends"` on top of the `llama` feature; not a Cargo feature,
so `--all-features` cannot enable it): it builds llama.cpp with the `dynamic-backends` feature of the pinned
`llama-cpp-2` (the binding itself is unchanged) and depends directly on
`llama-cpp-sys-2` of the same rev. The CPU and every GPU backend are then
shared libraries, and loading one runs its code. When `ggml_backend_reg_count()`
is 0, the engine therefore does not let `LlamaBackend::init` search for modules
(it would look at the executable's and the current directory). It loads, before
`init`, only the files that match `manifest.json` in one trusted directory
(`backends` next to the executable; `../lib/cayenchat/backends` for a Linux
executable in a `bin` directory, as installed by the package, #1481; or
`Contents/Resources/backends` of a macOS app bundle, whose `Contents/MacOS`
may only hold signed code, #1480;
`set_backend_directory` overrides it), each
by `ggml_backend_load`:

- The manifest's `key` must equal the key of the build, which is
  `CAYENCHAT_BACKEND_KEY` at build time. Only the packaging step knows every
  input of compatibility (llama.cpp rev, target ABI, CMake options, profile);
  without the variable no module is trusted.
- Each module is a file name (no path components, no link) in that directory
  and its SHA-256 must match. A malformed entry voids the manifest; a module
  that does not match is skipped.
- Order: the best-scoring CPU variant (`ggml_backend_score`, as llama.cpp's own
  search; only one is registered) is loaded first, and the registry must then
  have a CPU device. A GPU module is loaded only after that, and only once a
  translation asks for a GPU (#2065), each on its own; one that fails to load
  is skipped and the CPU translates (D120). No GPU library is opened before the
  CPU is known to work, nor by a process that translates on the CPU, so a
  driver that crashed the daemon is not touched again after the user chooses
  the CPU.
- Paths go to `ggml_backend_load` as bytes, so a non-UTF-8 path does not panic
  as `load_backends_from_path` would. On Windows the loader converts the
  `const char *` through the ANSI code page, which cannot spell every folder.
  So the engine opens the verified module by its full wide path first and hands
  `ggml_backend_load` the bare file name, which Windows answers with the module
  of that name already in the process (#1479). The process's DLL search is
  limited to the application directory, System32 and the module directory
  (`SetDefaultDllDirectories`, `AddDllDirectory`), which keeps the current
  directory out of the search for a module's dependencies. Both Windows parts
  ran on a real x86_64 machine, from ASCII and Japanese folders (#1479).

A GPU module may be part of the same build: `cfg(cayenchat_vulkan)` on top of
the dynamic build adds the binding's `vulkan` feature. Cayenslate's Linux,
Windows and FreeBSD x86_64 packages do so and ship it (D130, #2065, #2071).
CayenChat's packages had CPU (and Metal) modules only, and none since #2079:
the packages named below are Cayenslate's from then on.

A separately installed add-on (#2110) is one GPU module in
`backends.d/<cuda|hip>/` beside the trusted directory, with its own manifest.
Each passes the same checks against the same key, on its own, so a stale or
broken one is left out and the bundled CPU and Vulkan stay. Its manifest may
list only that backend's module file, and neither directory level may be a
link. Only an installation's own layout has add-ons: a directory set by the
caller is trusted alone. An add-on is asked for its backend's name before it
is registered, after the score and API version checks ggml's loader makes (in
its order: skipping them crashes on a module built for another processor or
API), and one that is not CUDA / ROCm (a renamed copy of another
backend) never is: taking a backend out of ggml's registry again would abort a
thread that is listing devices. Add-ons are read
only when a GPU is first asked for. When a CUDA or ROCm
device exists, only those devices are used, because llama.cpp would otherwise
split the model over two views of one card
(`spec/translation-gpu-ci-distribution-2026-12-11.md`).

The build is opt-in because the pinned binding's `build.rs` finds the cargo
target directory from `OUT_DIR` by a fixed depth and fails with Cargo 1.100's
new layout when it builds shared libraries, and because the CPU is a module
too: a build with it needs a verified CPU module, or no module is loaded and
the local engine reports an `Error::Engine`. The default `llama` build stays
statically linked, so the CPU always translates and nothing is searched or
loaded. The Linux x86_64 (#1469), Windows x86_64 (#1479) and macOS ARM64 (#1480)
packages turn the cfg on together with the manifest,
the key and a build layout the binding accepts; settings are #1468. The check
does not cover someone who can write to the trusted directory after it; the
directory belongs to the installation. Windows ARM64 stays statically linked: the cfg adds no dependency there. The
DLL search limit is process-wide and lasts until exit, and when it cannot be set
no module is loaded. `set_backend_directory` must be absolute (a relative path
is refused), so the checked and the loaded path are the same. Falling back to
a CPU without a manifest is not possible in this build. The maintainer chose
this (option A, #1467): a CPU module that is missing or does not verify is a
broken installation, so it is not loaded, translation fails with an
`Error::Engine` that names the reason, and nothing else is affected. Shipping
the CPU module and its manifest from the same build is #1469 (Linux x86_64),
#1479 (Windows x86_64) and #1480 (macOS ARM64).

## D122 — The device of the local translation is a setting, and the settings show what runs (#1468)

**Status:** Accepted

`Experimental::translation_device` (`cpu` | `auto` | `gpu`, file field
`translation_device`, no settings version bump: a file without it reads as
`cpu`) is chosen in the translation settings for the local model. The default
stays the CPU (D117, `spec/translation-gpu-research-2026-12-11.md`): a GPU is
never used unless the user chooses it. `auto` and `gpu` both ask the
`Translator` for `Device::Gpu` (D120); the difference is only what the settings
say. `auto` means "a GPU when one can be used, else the CPU" and the CPU
running is not a problem; with `gpu` a CPU that runs instead is shown as a
fallback (warning colour). The value is machine specific, so a settings
import keeps this computer's value (the CPU when it has none).

`translation::Translations` keeps the choice and applies it to the one shared
`Translator` — to the one that exists (`Translator::set_device`, next request,
nothing running is cancelled) and to the one made later — so received messages,
the translation window, translate and send, the copy helper and `cayenslate`
all follow it. An external server ignores it. The settings window shows the
device a loaded model actually uses (`Translator::device_in_use`, read when the
row is drawn): `NotLoaded`, `Cpu`, `Gpu`, `FellBack` (the GPU was tried for the
loaded model and failed; shown with `gpu` only) and `GpuNext` (`gpu` was chosen
while the CPU runs: the next translation tries it). The device and the fallback
are one value under a lock of their own, held only to copy it, so drawing never
waits for the worker (which may be freeing a model). The row changes in two
ways only, and nothing polls: the translator tells the chat window when a model
was loaded or dropped (`Translator::on_device_change`, outside the worker's
queue lock; which use loaded it does not matter), which redraws the settings
window; and the settings window redraws itself after saving a change of the
choice, which the worker does not announce.
Applying the settings again with the same choice leaves the translator alone,
so a recorded GPU failure is kept and the model is not loaded again to retry
the GPU; only changing the choice retries. The row is offered where a model is
installed; a build without the engine shows only the "no engine" note, and a
build without a GPU module always runs on the CPU, which `auto` reports as the
CPU running and `gpu` as a fallback.

## D123 — irc-core owns the link to the server (#266, #1465)

**Status:** Accepted

The `irc` crate (D007) is removed, with its vendored copy. `irc-core` keeps
`irc-proto` (vendored) for the lines and their codec, and owns the socket, TLS,
`PING`/`PONG` and the outgoing queue itself (`transport.rs`).

The reason is the order in which a connection ends: queue `QUIT`, write the
queue, close the write side, read the server to its end, drop the socket. With
`Client` the sending side could not be closed (its state and pinger kept the
queue open, #234), and after registration, ISUPPORT and the member lists had
moved to `irc-core` (#1463, #1464) the library only carried the connection.

Kept as before: the roots and the unverified mode, the 180 s `PING` with 120 s
to answer (#272), the queue limits of 1024 messages and 1 MiB with `QUIT`
always admitted (#678), and the 1.5 s (1 s before sleep) wait after `QUIT`.

Closing the write side right after `QUIT` assumes the server handles the lines
it has received before it acts on the end of file, as the order of the stream
suggests. A server that throttles a backlog and drops it at end of file would
show its own reason instead of the `QUIT` message.

## D124 — FreeBSD is distributed as one `pkg` package per release series (#1435)

**Status:** Accepted

The `.tar.xz` of #1410 is replaced by `.pkg` files installed directly with
`pkg install ./<file>.pkg`; no repository, signing or Ports entry. One binary,
built on the oldest supported FreeBSD 14, is packaged twice, on 14 and on 15:
`pkg` installs a package only on its own major release, and overriding the ABI
would claim a compatibility nobody checked. The package name is `cayenchat`
(`cayenchat-test` for a Test Build, with the same files, so they exclude each
other like the `.deb`s). A release's version is the Cargo version
(`1.0.0.rc1` for `1.0.0-rc.1`); a beta or Test Build appends
`.beta<UTC time>`, so each newer file upgrades and the release of that version
supersedes them. `pkg install ./<file>.pkg` replaces the installed version with
the file's, older or newer, so a tester can also go back. Details in
`spec/development.md`.

## D125 — One on-demand translation daemon per user: `cayenslated` (#1522)

**Status:** Accepted; implemented: the daemon and its client (#1526), and the
app and `cayenslate` as its clients (#1527), both below. The daemon was in
every package of both products (#1527, a maintainer's change of the split:
`master` stays releasable); since #2079 (#2066) it, llama.cpp's libraries and
CPU modules are only in Cayenslate's, and CayenChat uses the installed
Cayenslate. Checks and measurements (#1528), on Linux x86_64 only, made with
the CayenChat Test Build of that time:

- The Test Build `.deb`'s daemon, unpacked, loads its libraries and CPU module
  from beside itself after the manifest check and translates.
- A build with `test-build` (an isolated Test Build) and a normal one started
  from the same environment get a daemon each, with its own endpoint, lock and
  model directory; neither sees the other's models.
- A Test Build that is not isolated shares the settings and so the daemon with
  the installed app: whichever daemon runs first serves both until it exits
  idle, and is not replaced.
- A daemon at another version's endpoint is left running
  (`a_daemon_of_another_version_is_left_running`).
- The measurements against loading the model in each client are in
  `spec/performance.md`.

On macOS the package job signs the bundle ad hoc and verifies it on the CI
runner; starting it from a download on a user's Mac, and everything above on
macOS, Windows and FreeBSD, is not checked. The Windows packages are not
signed.

The local translation engine moves out of the app into a process that CayenChat,
a standalone translation app and `cayenslate` share, so a model is not loaded
once per program, memory returns to the OS when nothing translates, and a crash
of the engine or a GPU module does not take down IRC or the GUI. It replaces
the recommendations of 6.1 (one IPC destination per app) and 6.3 (accept each
app loading the model) of `spec/translate-shared-state-research-2026-12-10.md`.

- **A separate executable.** `cayenslated` depends on `cayenchat-translate`
  (MPL-2.0) alone of the translation code, and holds llama.cpp, model loading,
  GPU module loading (D121) and the CPU fallback (D120). `ui` no longer links
  llama.cpp. It is not a subcommand of `cayenchat`, so that other programs can
  start it.
- **One destination per user, started on demand.** For example
  `cayenslate/daemon-v1.sock` (Unix) and `cayenslated-v1-<SID>` (Windows),
  reachable by the owner only, never TCP. A client connects; if that fails it
  starts the daemon, waits briefly and connects again. The daemon takes a
  `try_lock` whose identity is derived from the complete IPC destination, holds
  it while it runs and exits at once when it cannot take it, so clients that
  start together for that destination get one daemon. Different destinations
  must not contend: the protocol version and the normal/Test Build namespace
  are part of both endpoint and lock identity. On Windows the Test Build
  distinction is in the named-pipe name as well as any directory choice.
- **Versions are separate destinations.** The protocol version is part of the
  name (`-v1`): an incompatible format gets a new name and its daemon runs
  beside the old one, with an independent lock. No negotiation, and a running
  daemon of another version is never stopped or replaced. An isolated Test
  Build keeps using its own namespace, including on platforms where endpoint
  names are not derived from a directory.
- **One request per connection.** The framing of the existing `ipc` module (one
  header line, size limits, an owner-only endpoint). Closing the connection
  cancels; no request IDs, no multiplexing. The operations are `translate`,
  `release` (let go of a model before it is deleted) and `leave` (below; D131
  added the settings, server and model ones). The queue and "one model at a
  time" are those of the existing `Translator` inside the daemon. Translated
  text is never written to a log or a file.
- **No settings.** The daemon reads none: each request carries the model and the
  languages. Downloading, license consent and deletion stay with the GUI; the
  daemon reads the shared model directory and keeps the SHA-256 check before
  every load (D098).
- **Idle exit.** With nothing running or waiting for a set time the process
  exits. After a crash the client shows the failed translation and the next
  request starts it again; repeated crashes are spaced out.
- **Leaving with the app (#1976).** CayenChat and Cayenslate's window program
  send `cayenslated/2 leave` once when they quit. The daemon then exits, the
  same way as when idle, as soon as no connection is served and no model is
  being got or checked. The request is kept: running and waiting translations
  and model work finish first, and requests that come in the meantime are
  answered but do not take it back, so that a daemon does not stay in the
  quit app's folder (on Windows it would be in the way of overwriting the
  folder to update) while the other product goes on translating. It is only
  sent to a daemon that is there (none is started), failures are ignored and
  the quit waits at most 500 ms. The other product may still be open: its next
  translation starts a daemon again and only loads the model anew. The protocol version stays `/2`; a daemon from before
  `leave` answers an error and behaves as before. This also keeps an old
  daemon from serving an updated app in most cases, though nothing is forced.
  Not done: counting the products in use, a standing connection, sending it
  from the `cayenslate` command (each run would reload the model), and ending
  a daemon that does not respond from outside (it ends itself, below).
- **A failed download is told before leaving (#1980).** Why a download failed
  is kept only in the daemon's memory, so that a later daemon shows no old
  failure. So that the windows watching the download are still told, a failed
  one keeps the daemon for five seconds more, like work; they look twice a
  second. Not covered: a window opened after that shows only the partial file
  and the download button, as after the idle exit.
- **The other entries.** `cayenslate panel` (`--panel`) stays on CayenChat's
  own socket (D102). `translate` goes to the daemon from the app and the
  command alike, so the command does not load a model itself (the in-process
  load of `spec/translate-cli-research-2026-12-10.md` 6.4 is not needed). An
  external server (D116, D117) is another backend the client's `Translator`
  picks; the daemon sees neither its address nor its key.
- **Not done.** No system service or anything needing administrator rights, no
  TCP, no version negotiation, no multiplexing, no settings or model management
  in the daemon, no separate repository.

What follows from it, checked against the code:

- The queue (8 waiting), the connection limit and "one model in memory" (D102,
  D103) become shared by all clients: one client's requests can get another
  `busy`, and alternating models reload.
- `release` cancels the requests for that model from every client. It reaches
  only the daemon of the client's own version; another version's daemon may
  hold the model until it exits, so two copies can be in memory and a deletion
  on Windows can fail meanwhile (#1201).
- The device choice (D122) is a setting too, so it can reach the daemon only
  with the request.

Decided while moving the app and the command to the daemon (#1527):

- **One path.** `Translator::daemon` is a backend of the client's `Translator`,
  beside `Translator::external`, so the queue, the cancellation and the
  settings' backend and device are the same for every use. The app and
  `cayenslate` build it the same way (`ui`: `translate_daemon.rs`,
  `translation::backend_translator`). The daemon's answers are already cleaned
  (#1175), so the client does not decode them again.
- **The daemon's executable** is Cayenslate's `cayenslated` (#2066; it used to
  be only the one beside the client's own). It is looked for, in this order:
  beside the client's executable, links resolved (development builds,
  Cayenslate's own programs and CayenChat packages from before #2079); at the path Cayenslate noted; at the system
  package's place (`/usr/lib/cayenslate/` on Linux,
  `/Applications/Cayenslate.app` on macOS, `/usr/local/lib/cayenslate/` on
  FreeBSD; none on Windows, and never in a test build, whose daemon must be a
  test build). Cayenslate (the
  window, its helper and the command) writes the absolute path of the daemon
  beside it to `<data directory>/cayenchat-shared/cayenslated-path` when it
  starts, by rename; test builds use a place of their own
  (`storage::translation_daemon_record_path`). The record counts only when it
  is an absolute path of an existing file named `cayenslated`
  (`.exe` on Windows). On Windows, where the zip can be anywhere, starting
  Cayenslate once is enough; the registry and the disk are not searched.
  Programs of the same user that rewrite the record are not guarded against:
  they can run anything already. Nothing found or missing is kept for good:
  the look is repeated at most every two seconds when a view asks, and the
  client asks for the path each time it starts a daemon. Without a daemon
  neither the local model nor an external server translates (both go through
  it): the settings then say that Cayenslate is needed, where to get it and to
  start it once, and the saved choices and model files are left alone. A
  daemon of another protocol version refuses the settings request, which is
  reported as a request to update both products (`Error::Incompatible`).
- **The switch.** `cayenslate` reads the settings and refuses when the
  translation is off (D102's promise). It translates with the settings'
  model, device and backend, so for an external server it reads the saved API
  key from the credential store (the one saved for that address, as the app
  does). `--panel` still asks the app, which also still answers `translate`
  on its socket, for a `cayenslate` of an earlier version.
- **Release.** A model file that is deleted or found missing is released at the
  daemon, off the UI thread, and a removal waits for that. When the daemon
  refuses (too many connections) or cannot be asked, the file stays, the
  settings say so and it can be removed again. Switching the
  translation off or choosing an external server does not release it: other
  clients may be using it, and the daemon frees it when it exits idle.
- **Choosing the device again** retries a GPU that failed, as before (D122),
  although "auto" and "GPU" are the same device to the daemon: the app's next
  request for each model says `gpu-retry`, as does a new translator of the app.
  `cayenslate` never does, so each run does not try a broken GPU again.
  The app consumes that retry after the daemon accepts the request, even when
  translation then fails; only a request the daemon did not take keeps it for
  the next attempt.
- **The device in the settings** is what the last answer of the daemon to this
  app said (with the fallback), and "not loaded" after the idle time or before
  the first answer.

Decided while building the daemon (#1526; `crates/cayenslated` is the
executable, `cayenchat_translate::daemon` what it serves and its client):

- **Protocol.** (Version 1 as built here; D131 moved it to `/2`, where the
  model and device may be `-` and `settings` exists.)
  `cayenslated/1 translate <source|-> <target|-> <model>
  <cpu|gpu|gpu-retry> <bytes>` and `cayenslated/1 release <model>`, answered by
  `ok <bytes> [<cpu|gpu|cpu-fallback>]` (where the translation ran) or
  `err <reason> <bytes>`. The model is always named. The device belongs to the
  request and is chosen when the worker takes it up, only if it differs from
  the one chosen, so a refused or waiting request does not change what the
  running one reports, and asking for the same GPU again does not retry it.
  `gpu-retry` (#1527) is `gpu` that also forgets the failure of this request's
  model, at the same moment, so other models and running requests are not
  touched. Clients alternating between devices make the model load again each
  time.
- **The destination** is `storage::translation_daemon_path`: the runtime, else
  data, directory's `cayenslate/daemon-v1.sock` (a hashed name under
  `/tmp/cayenslate-<uid>/` when too long for a socket), and
  `\\.\pipe\cayenslated-v1` on Windows, where a Test Build's name also holds a
  hash of its test directory. The client passes it, and the model directory,
  on the daemon's command line, so the daemon needs no knowledge of a build's
  directories.
- **The lock** is the one the `ipc` transport already holds while it listens: a
  `flock` beside the socket named after its whole name, or the pipe's named
  mutex. It, not whether the endpoint takes clients, says that a daemon is
  there: `release` returns success without an answer only when the lock is
  free, and otherwise waits for a daemon that is leaving. A client likewise
  starts no daemon while the lock is held, and waiting in vain for that one is
  not a failed start.
- **Idle exit** after 5 minutes (`IDLE_UNLOAD`) without a connection. The
  daemon first stops taking clients (removes the socket, or makes no further
  pipe instance), serves those already connected, lets go of the model and
  only then gives up the lock, so no request is cut off by the exit.
- **Failures.** A request is never sent twice. A daemon that did not start, or
  stopped before answering, is one failure however many of the client's
  requests it takes along. The first costs nothing; further ones in a row
  double a pause before the client starts the daemon again, up to 60 seconds. `release` starts no
  daemon. The daemon serves 16 connections, more than the queue, so a
  `release` gets through when translations are refused as busy.
- **A stuck engine ends the process (#1977).** A load or computation that does
  not return cannot be stopped, and it kept the processor and the memory
  (#1736; the cause is not known, and this does not fix it). `cayenslated`
  ends itself after 60 seconds (`STALL_EXIT`) when the local model's request
  that nobody waits for any more (its client left, which is also how it
  cancels, or a `release`) has not returned, when dropping a model that was
  released or has been idle has not (a `release` that arrives during that drop
  can only queue), or when the idle exit cannot let go of the models. The time runs
  from when the work was no longer wanted: a translation a client still waits
  for is never cut short, however long it takes (the client's limit stays 10
  minutes). A thread other than the worker waits, only while there is such
  work, so nothing polls. The process ends without exit handlers or static
  destructors (`_exit`, `TerminateProcess`), which could wait for the stuck
  thread; the system releases the lock, and a socket left behind is replaced
  as after a crash. One line without any text goes to standard error. Other
  requests waiting then and a running download are cut off: nothing could be
  translated behind a stuck worker, and a download resumes. The client never
  kills the daemon (#1737).
- **Owner check by the client.** On Unix the client asks the system who runs
  the server it has connected to (`SO_PEERCRED`, `getpeereid`) and sends
  nothing to another user's; the path is not trusted, since a directory above
  it may be somebody else's. The Windows transport already checks the server's
  user.
## D126 — WebUI とデスクトップの共有表示モデル境界 (#1596、日本語版)

[英語版の D126](#d126--shared-presentation-model-for-the-webui) と同じ決定。

デスクトップ UI と将来の WebUI は、同じ protocol-independent な
`model` / `app::AppState` を表示状態の基準にする。初期表示とリアルタイム更新は
同じ状態モデルを使い、IRC 固有の `irc-core` event は backend adapter が
`app::events::Event` に変換して `AppState::apply` に渡す。UI ごとに IRC event
解釈や表示状態を複製しない。

`AppState` は内部 index、pending request、runtime effect を持つため wire schema
ではない。現在の `AppState` は desktop の選択・未読状態も保持するが、それらは
frontend ごとの interaction state であり共通表示値ではない。ブラウザ境界が必要と
する projection は transport の責務とし、credential、filesystem path、native
window state、attachment bytes、IRC parser / wire type を含めない。ネットワーク接続、
永続化、credential、file chooser、notification と window/runtime 操作は host 側に
残す。HTTP 配信、Host / Origin 検証、認証はこの共有モデル境界に含めず、親の通信基盤
で扱う。

実装順と各段階の確認項目は `spec/architecture.md` の同名節および
`spec/webui-wasm-research-2026-12-11.md` に記す。共有型の利用に projection は
必須ではない。現行 GPUI pin では wasm renderer の成立を仮定せず、制約と未検証項目は
`spec/webui-wasm-research-2026-12-11.md` に従う。

## D132 — ローカル専用 WebUI HTTP 境界 (#1570)

HTTP API は独立した `webui-server` transport crate に置き、既定では停止する。
有効時も `127.0.0.1` のみで待ち受け、`GET /api/snapshot` と D133 の購読を提供する。
認証は設けず、設定画面で同じコンピューター上の他プロセスが会話ログを読める
ことを知らせる。reverse proxy は利用者が設定した厳密な `http://` または
`https://` Origin だけを許可する。CORS grant を返さず、すべての応答に
`Cache-Control: no-store` を付ける。読み取り専用は初期リリースの機能制限であり、
書き込み要求は HTTP の入口で拒否する。共通のイベント購読には持ち込まない。

`/api/snapshot` の応答本文は WebUI 専用の snapshot モデルを持たず、D128 の共通ストリームを購読した
ときに最初に届く現在値（同期）をそのまま符号化する。GET ごとに短い購読を開いて
同期を受け取り、閉じる。件数・バイトの上限と、所属ネットワークを持たない会話を
送らない規則はストリームのものを使う。ネットワーク名だけは接続先ホストを含むため、
ホストが表示名か汎用名に置き換える。ホスト設定、credential、パス、account
metadata、attachment bytes、IRC wire 型は購読の対象外で、本文にも入らない。

本文には ID の有効範囲を示す `id_space` を含める（#1747）。HTTP サーバーは設定の
変更で作り直されるため、サーバーではなく ID を採番する `AppState` が持ち、同期の
終端で配る。`SubscriptionId` は購読ごとに変わり、番号はホストごとに同じ値から始まる
ため流用しない。値は標準ライブラリの乱数鍵付きハッシャーから作り、依存を増やさず
wasm でも動く。詳細は `spec/chat-stream.md`。

`Host`、`Origin`、絶対形式の要求先、設定した reverse proxy は、一つの解析
（`Origin`: scheme・小文字のホスト・実効ポート）を通して同じ値として比較する。
`host`、`host:port`、`[ipv6]`、`[ipv6]:port` 以外（ユーザー情報、符号付きや空のポート、
括弧の後ろの余分な文字）は値を持たず、どの経路でも受理されない。

## D133 — WebUI から共通ストリームを購読する (#1572, #1792)

当初は WebUI に差分の適用処理を重複実装しないため、接続ごとに現在値を組み立て、
変更のたびに D132 と同じ JSON 全体を SSE で配信していた。#1792 では制御文字を
含む発言 3,500 件が JSON の 8 MiB 上限を超え、初回同期と再接続がともに失敗した。

現在はブラウザでも共通の `ChatStateSync` を使える。`GET /api/events` 一つで
D128 の初回同期と以後の変更を順に渡す。公開可能な項目だけを共通の境界で
CBOR に符号化する。JavaScript はフレームを組み立て、Rust 側が受信する。
初回同期は複数フレームに分けられ、`SyncEnd` で表示を切り替える。切断時は
再購読し、単独で送れないレコードや不正なフレームではエラーを表示して停止する。
D132 の JSON は独立した参照用出力として残す。サーバーと WebUI の配布物は
同時に更新する。詳細は `spec/architecture.md` の「Live WebUI updates」を参照。

## D134 — GPUI-free shared session runtime (#1720)

The reusable host operations used by the desktop live in the MPL-2.0
`cayenchat-runtime` crate. It owns profile-to-connection configuration,
per-profile connection and lifecycle state, credential reads, connection
startup and bounded event batches, IRC conversation identity routing into
`AppState`, translation of IRC connection, roster, message and history events,
selection of persistence actions from app effects, and asynchronous
conversation log persistence. The host supplies localized wording and its
mention policy. Saved channel keys and missing-credential state are prepared
from the profile and credential store. GPUI remains the desktop executor and
handles presentation effects and UI scheduling. Keep
the runtime dependency graph free of GPUI and native UI crates. See
`spec/architecture.md`, "Shared presentation state and host boundary".

## D139 — Cayenslate's own window and command (#1586, part of #1568)

**Status:** Accepted; implemented for #1586 (part 2 of 4 of #1568). Packaging,
versions and release workflows are #1588; coexistence rules (copy detection,
settings isolation in depth) are #1587.

This decision was numbered D126 until #1986, the number of the
[shared presentation model](#d126--shared-presentation-model-for-the-webui);
older commits, issues and pull requests may still call it that.

Cayenslate is usable without installing or starting CayenChat. Two new crates
sit on the shared boundary of #1585, next to `cayenslated`:

- **`cayenslate`** (MPL-2.0): a library with the product's settings, the
  translator they choose, and the `panel` call, and the executable
  `cayenslate`, the command line. It is a program of its own, not a link to
  an app: it reads `args[1..]` without a subcommand. Options,
  standard input/output, exit statuses and the language defaults (Japanese
  into English) are those of `cayenchat-translate-cli`, so they are the
  command D102 describes. It depends on `model`, `translate`, `translate-cli`
  and `storage` (paths and the credential store); not on `irc-core`, `app`,
  `upload`, `ui-common`, GPUI or `ui`.
- **`cayenslate-gui`** (GPL-3.0-only): the translation window
  (`translate-ui::panel` through a `PanelHost`), a settings window (the shared
  model rows and server fields, the PLaMo license question before a download,
  the device, the backend and the API key), and the socket `cayenslate --panel`
  knocks on. It uses `model`, `translate`, `translate-ui`, `ui-common`,
  `storage`, `cayenslate` and GPUI.

What was decided:

- **Settings are Cayenslate's own.** `Cayenslate/settings.json` in the
  configuration directory (`cayenslate-settings.json` in a test build's
  directory): the model, backend, device, languages of the command, the
  external server and where its key is saved. CayenChat's `settings.json` is
  never read or written by Cayenslate, and the other way round. A file that
  cannot be read is an error for the command, and makes the window refuse to
  save, so it is not replaced by the defaults unseen. There is no on/off
  switch: the program exists to translate.
- **Shared, not copied.** The daemon's destination and the model directory are
  the same as CayenChat's (D125): one daemon, one copy of each model. A model
  downloaded by one is used by the other. Which models a person downloads and
  the licence consent are as in CayenChat (the consent is the file).
- **Its own socket.** `cayenslate --panel` knocks on
  `cayenslate/ipc/panel.sock` (`\\.\pipe\Cayenslate-panel` on Windows), never
  on CayenChat's door. When nobody listens it starts `cayenslate-gui` from
  beside itself and sends again for up to 15 seconds. The window answers
  `panel` only (`translate` is refused: the command asks the daemon itself)
  and keeps D102's 500 ms interval, size limits and owner-only endpoint. The
  window's model for a text that names none is the open window's selection,
  else the settings'.
- **The API key** is kept in the credential store through
  `storage::CredentialStore` under the same item as CayenChat's translation
  server key, bound to its address by `storage::bind_translation_key` (moved
  there from `ui`, so both use one rule). It never reaches the settings file.
  Superseded by D129 (#1587): each product has its own saved key.
- **Window.** Closing the last window ends the program; the settings open with
  Ctrl+, (Cmd+, on macOS) and on their own at the first start, when there is
  neither a model nor a server. The settings window uses the shared model rows
  and server fields and the buttons of its own file rather than the Kit
  (`gpui-component`) of CayenChat's settings window, which is part of `ui`;
  moving the settings pages onto the Kit is left for later.
  Superseded (#1689): Cayenslate's settings window is drawn with the Kit's
  `Settings`, sharing rows with CayenChat through `translate-ui::kit`.
- **Not done here.** No copy-twice helper (added by D129, #1587), no packaging,
  no tags or versions of its own (#1588), no About window, and no editor for the command's
  default languages (they are in the settings file).

## D129 — CayenChat and Cayenslate side by side (#1587, part 3 of #1568)

**Status:** Accepted; implemented for #1587. Packaging and versions are #1588.

Either product runs alone, or both together, for one user. What is shared is
what D125 and D139 already share: the daemon `cayenslated` (one destination,
one copy of each model in memory) and the model directory
(`storage::translation_model_directory`); a model one downloads the other
uses. Everything else is each product's own. Decided:

- **Settings.** `Cayenslate/settings.json` (D139) and CayenChat's
  `settings.json` are never read or written by the other product; a broken one
  does not stop the other (`cayenslate` settings test, `storage` path test).
- **The API key of an external server** is saved under its own credential item,
  `SecretKey::CayenslateServerKey` (`cayenslate/server/api-key`), not
  CayenChat's `TranslationServerKey`. Deleting, replacing or moving to another
  credential store in one product leaves the other's key alone (CayenChat's
  move of secrets lists only its own keys). A key an early Cayenslate saved
  under CayenChat's item is not moved: Cayenslate had not been released, and
  the key is entered again.
- **Writes to the credential store.** The credential file (and, on macOS,
  the one vault entry that a process reads once and wrote back whole) is
  shared, and a write reads it, changes one secret and writes the whole.
  Two programs that read the same contents each wrote back their own change
  and the later one deleted the earlier (the IRC passwords too). So a write
  holds a lock across programs from the read to the write: an advisory lock
  on a file beside the credentials (`credentials.lock`,
  `credentials::ProgramsLock`), released when the write ends or the process
  does. On macOS a write also starts from the vault as the store holds it now
  (`VaultBackend::reload`), not from the copy read at the first look; lookups
  still read once. Cost: a write asks the store once more, and waits for a
  write of the other program, which on macOS may wait for the user to answer
  a Keychain prompt. A lock that cannot be taken refuses the write
  (an error, nothing is overwritten); a lookup then keeps an old entry where
  it is for a later try. `storage/tests/two_programs.rs` runs six processes
  that write at the same moment over one file.
- **Historical copy-twice behavior (superseded by D131, #1693).** At the time,
  one copy opened one window, and the text
  goes only to the product whose switch allowed it. The helper
  (`translate-ui`'s `copy_helper`, D102) is shared code, and each product
  starts it from its own executable (`cayenchat copy-helper`,
  `cayenslate-gui copy-helper`) while its own copy-twice setting is on
  (`experimental.copy_helper`; Cayenslate's `copy_helper`, off by default,
  macOS and Windows only; its `copy_helper_key` (#1691) replaces the double copy with one hotkey, recorded with the shared `key_recorder`, and the settings window shows when the helper ended by itself, e.g. the key is taken, as not running). The helper is told its product's
  door and hands the text to that door and no other: CayenChat's setting
  never sends text to Cayenslate, whose server may be an external one the
  user has not allowed for this, nor the reverse. Neither product's refusal
  is passed on to the other. Only one helper of the user watches at a time:
  they share a lock file (`copy-helper.lock`, `copy_helper::take_the_watch`);
  the one holding it watches, and the others wait and the first takes over
  when the holder's product quits (the lock goes with the process, also when
  killed). A helper that cannot open or lock the file does not watch and
  exits with an error, as it cannot tell whether another one does. With both running and both switches on, the product whose helper took the lock first
  (not necessarily the one started first) gets the copies, and the other's switch has no effect until it quits; the
  settings' texts say so. Reason: two watchers would send one copy to both.
  Cost, accepted: a helper waiting for the watch is a process that does
  nothing; a hotkey (`--key`) was also under the one watch. The final design
  keeps the shared lock for compatibility with old CayenChat helpers, but only
  Cayenslate starts a helper. CayenChat no longer has copy-helper settings or
  a panel door; see [`spec/translation-service.md`](translation-service.md).
- **Historical panel handoff (superseded by D131, #1693).** Each product reads the
  model directory at its start and when its own settings change it. A panel
  request for a local model checks that model's file first (one stat per
  request) and, when it differs from the cache, reads the directory again, so
  it went on or was refused by what was there then, in both directions.
  CayenChat's handoff was removed; Cayenslate checks current model state when
  serving its panel. Nothing is scanned per frame.
- **Ending, updating, removing.** Closing one product ends only its own
  processes (the daemon exits idle by itself, D125); the other's window,
  door and settings are untouched. A daemon of another protocol version runs
  beside this one (D125). Removing a product removes its own settings only; the
  shared models and the daemon stay for the other.
- **Checked here (Linux).** `cargo test -p cayenchat-storage` (processes over
  one credential file, also at the same moment; distinct settings paths, doors
  and keys; vault write after another process's write), `-p cayenslate`
  (settings isolation), `-p cayenchat-translate-ui copy_helper` (one helper
  holds the watch and the next takes over; the helper's arguments), and the
  existing daemon process tests for two clients of one daemon
  (`cayenslated/tests/process.rs`). The daemon tests show that the daemon
  answers two clients, not a translation with a real model. Not checked: a
  real double copy on macOS and Windows with both products running, and the
  macOS Keychain; the macOS and Windows build of the moved helper (this
  environment cannot cross-build them).

## D130 — Cayenslate is built, versioned and released apart from CayenChat (#1588, part 4 of #1568)

**Status:** Accepted; implemented for #1588. The how-to is "Packaging and
releasing Cayenslate" in `development.md`.

Decided:

- **Own version, tag and release.** `cayenslate` and `cayenslate-gui` have a
  `version` of their own (not `version.workspace`) and must agree
  (`scripts/release/product-version.sh`). The tag is `cayenslate-vX.Y.Z`;
  CayenChat's stays `v*`, which does not match it, so neither workflow starts
  for the other's tag. A Cayenslate release is never GitHub's "latest" (that
  is CayenChat's, which `releases/latest` and the WinGet generator rely on),
  and its notes start at the previous `cayenslate-v*` tag. Its rolling beta is
  the `cayenslate-beta` release, at most once a day (2026-12-25; first decided
  without one). The shared daemon `cayenslated` keeps the workspace version; it is
  built into Cayenslate's package alone (#2079; CayenChat's had it too until
  then), and a daemon of another protocol version runs beside this one (D125).
- **Own files, so both install, update and uninstall independently.** The
  Debian package `cayenslate` has no path of `cayenchat-ui`: programs and its
  copy of the daemon are in `/usr/lib/cayenslate` (the command and the window
  look for the daemon beside themselves), and the maintainer scripts link
  `cayenslate` and `cayenslate-gui` into `/usr/bin`. CayenChat's package makes
  no `cayenslate` (#2080). Cayenslate's `postinst` still replaces the
  `cayenslate` -> `cayenchat` link an earlier CayenChat package left (and no
  other file), and its `postrm` does not make it again (Linux only; FreeBSD's
  is under "Platforms"). Windows is a folder
  (`cayenslate-<version>-windows-<arch>.zip`) and macOS is `Cayenslate.app`
  (`com.cayenchat.cayenslate`; the Test Build another name and identifier),
  each with the window, the command and the daemon beside each other.
- **What is shared is only what D125/D139/D129 say**: the daemon's socket,
  the model directory and the copy-twice watch lock, at run time. Nothing is
  shared on disk by the packages; removing one product leaves the models and
  the other product untouched.
- **Backend modules are not shared; the GPU is Cayenslate's (#2065).** The
  dynamic backend modules (D121) are found relative to the executable of the
  product that carries them, so one product never loads the other's. The Linux,
  Windows and FreeBSD (#2071) x86_64 packages of Cayenslate carry every CPU
  variant and a
  Vulkan module from the same build as the daemon (`cfg(cayenchat_vulkan)`,
  the pinned binding's `vulkan` feature; no second CMake build, so one key
  covers them all): users only need the GPU driver. No Vulkan loader or driver
  is packaged, and the `.deb` only recommends `libvulkan1`. Unlike the earlier
  plan (GPU modules in a manual workflow only), these regular packages build
  the module: a failure stops Cayenslate's distribution, not CayenChat's,
  which has its own workflow and ships no GPU module. Vulkan is the only GPU
  module, on FreeBSD too (no CUDA or ROCm); there the package depends on
  `vulkan-loader`, which the window needs anyway, and the driver is the
  system's. Windows ARM64 (no modules with the pinned binding) and macOS
  (Metal) link statically. The
  default device stays the CPU (D122), and Vulkan is not initialised until a
  GPU is asked for (D121). A driver that fails there is skipped (llama.cpp
  catches it); one that crashes takes the daemon with it, and the next daemon
  translates on the CPU once the user chooses it. The settings window shows
  the device the last translation of its program ran on, as D122 describes.
- **Platforms.** Linux x86_64 (`.deb`), Windows x86_64 and ARM64 (`.zip`),
  macOS ARM64 (`.zip`) and FreeBSD x86_64 (`.pkg` for 14 and 15), like
  CayenChat's. FreeBSD was left out at first and added in #2070, so that
  FreeBSD keeps translation when CayenChat stops shipping the daemon (#2066).
  It is built and checked as D124's packages are (the engine's modules since
  #2071, above), with the programs in `/usr/local/lib/cayenslate` and the two
  commands linked into `/usr/local/bin`, as the `.deb` does. The packages have
  no scripts: CayenChat's FreeBSD package no longer has the `cayenslate` link,
  so the two share no path. A CayenChat package from before that still has it,
  so CayenChat is updated before Cayenslate is installed (documented, not
  worked around in a script).
- **Update and removal.** Neither product checks for updates itself, so
  "updating" is installing a newer package (the `.deb` upgrades in place; a
  zip or app is replaced as a whole). WinGet, `scripts/winget` and the
  README's links name CayenChat's `v*` tags only.
- **App icon (#1728).** `assets/icons/cayenslate.svg` is the canonical art:
  CayenChat's background and cap with a text card carrying Lucide's `languages`
  glyph (ISC, `THIRD_PARTY_NOTICES.md`). It is embedded in the Windows exe of
  the window, bundled in `Cayenslate.app`, installed in hicolor by the `.deb`,
  and set on the window on X11.
- **Accepted limitations.** Cayenslate has no About window and no version
  display yet (D139). The licenses are only in the package (`LICENSE`,
  `THIRD_PARTY_*`, `licenses/`). The GPU is used through Vulkan on Linux,
  Windows and FreeBSD x86_64 and through Metal on macOS. A FreeBSD 15.2
  beta user [reported Vulkan translation on a Radeon R9 280X](https://github.com/koshian/cayenchat/issues/2096).
  Windows ARM64 has the CPU only, and there are no CUDA or ROCm modules.
  The shared engine still sends `User-Agent: CayenChat/<version>` to an external
  server (D125 shares the implementation). GitHub's generated notes of a
  Cayenslate release list all pull requests between its tags, CayenChat's
  too; edit the body.

## D135 — Headless daemon beside the desktop app (#1721)

`cayenchatd` is a separate MPL-2.0 binary (`crates/headless`), not an option of
`cayenchat`: the desktop binary links GPUI and the system's display libraries,
which a NAS or VPS should not need. It shares the settings, credential store
and log files with the desktop app and adds no settings of its own; only the
directory of the WebUI files is a command line option. It never writes the
settings. It serves the WebUI files itself so that the supported setup needs no
separate web server, still on loopback only and without authentication; SSH
forwarding or an authenticating HTTPS reverse proxy is how it is reached from
elsewhere. It is distributed for Linux x86_64 as its own archive, built on
Ubuntu 22.04 to keep the glibc requirement low. It is not an IRC bouncer.

## D136 — Cayenslate's copy helper in the background (#1695)

**Status:** Accepted

The issue and [the translation service design](translation-service.md) ask for
watching while Cayenslate is not running, only when the user turns it on.

- **One process follows the settings.** The background helper
  (`copy-helper --resident`) reads the settings file and the system's
  registration every second and ends itself when they no longer ask for it or
  ask for another key; it reads them again at each double copy or key press,
  before it reads the clipboard. The
  window never has to find or kill it. A lock of its own keeps one of them.
  Cost, accepted: a small file and the registration are read once a second
  while it runs.
- **The window keeps its own helper too**, whether or not a background one
  runs. The watch lock lets one of them serve, and the window's takes over
  when the background one ends (turned off in the system, say), so the window
  need not track whether it is alive. Cost, accepted: a second idle process
  while the window is open.
- **The window starts the background one at once**, also on macOS, where the
  agent's registration starts one too; the lock makes the second one wait and
  end.
- **macOS uses a launch agent**, not the app's login item: the login item would
  start the window. It is a plist written to `~/Library/LaunchAgents`, naming
  this executable, like the Windows `Run` value. Registering an agent inside the
  bundle with `SMAppService` failed on an ad hoc signed package ("Operation not
  permitted"); `SMAppService` is only asked whether the user turned the plist
  off. An app running from App Translocation is not registered.
- **A registration the user turned off** in the system's settings is left as it
  is, and the helper runs with the window only. CayenChat's explicit startup
  checkbox keeps its own behavior on Windows.
- **The text** reaches the window by `cayenslate --panel`'s road
  (`cayenslate::panel::open_panel`): sent once, never to another program.

## D137 — A Ruby terminal client to verify core portability

**Status:** Implemented as a [source example](../examples/ruby/README.md).

D042 permits other front ends and D134 shares session operations. A second
GPUI screen can still depend on GPUI-specific behavior, and the headless
daemon does not exercise interactive input. Verify both boundaries with a
working Ruby terminal client, included as source. The `ffi` gem calls a
small language-neutral C ABI exported by a Rust `cdylib`. Grow that API from
actual client operations. See the [completion checks](architecture.md#portable-chat-core-d137).

## D138 — Separate pane redraws from ordered state changes (#1843)

**Status:** Accepted for incremental migration. Start with the member list.

GPUI can coalesce notifications. A redraw can read the latest state, but a
selection must forget a departing nickname before another person takes it,
even within one batch. Keep ordered updates synchronous. Let each pane's
source decide when its displayed inputs changed. Reuse the existing GPUI
subscriptions and the [shared screen](shared-chat-screen.md). Keep the core
independent of GPUI and avoid a second desktop copy of the chat.
