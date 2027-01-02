# Architecture

This document describes the architecture. Keep it concise and update it when major boundaries change.

## Core rule

IRC/network logic must not depend on the GUI framework.

## Workspace

The crates under `crates/`. "Uses" lists the direct dependencies on other
workspace crates in normal builds (dev-dependencies left out; `cayenchat-`
prefixes dropped).

| Crate | License | Responsibility | Uses |
| --- | --- | --- | --- |
| `model` | MPL-2.0 | Protocol-independent domain types | none |
| `build-info` | MPL-2.0 | The commit and CI run of the build, fixed at build time | none |
| `build-info` | MPL-2.0 | The commit and CI run of the build, fixed at build time | none |
| `irc-core` | MPL-2.0 | IRC transport and protocol | `build-info`, `model` |
| `storage` | MPL-2.0 | Settings, files, logs and the credential store | `model` |
| `media` | MPL-2.0 | Fetching, decoding and caching of pictures | `model` |
| `upload` | MPL-2.0 | External image and file hosting | `media`, `model`, `storage` |
| `app` | MPL-2.0 | Chat state, commands, events and the common stream | `model` |
| `runtime` | MPL-2.0 | Host operations that join IRC, storage and `app` | `app`, `irc-core`, `model`, `storage` |
| `headless` | MPL-2.0 | Host without a window: `cayenchatd` and the embedded client | `app`, `irc-core`, `model`, `runtime`, `storage`, `webui-server` (optional) |
| `webui-server` | MPL-2.0 | Local read-only HTTP transport of the WebUI | `app`, `model` |
| `translate` | MPL-2.0 | Translation engine, model files, daemon protocol, local IPC | `build-info`, `model`, `storage` |
| `translate-cli` | MPL-2.0 | Command line shared by both products | `model`, `translate` |
| `cayenslated` | MPL-2.0 | The translation daemon executable | `translate`, `storage` |
| `cayenslate` | MPL-2.0 | Cayenslate's command line and settings | `model`, `translate`, `translate-cli`, `storage` |
| `ui-common` | GPL-3.0-only | GPUI components with no chat or translation knowledge, the About window | `model` |
| `panes` | GPL-3.0-only | GPUI chat screen shared by desktop and WebUI | `app`, `model`, `ui-common` |
| `translate-ui` | GPL-3.0-only | GPUI translation views and settings rows of both products, copy helper | `model`, `translate`, `ui-common` |
| `ui` | GPL-3.0-only AND Apache-2.0 | CayenChat's desktop application | `app`, `irc-core`, `media`, `model`, `panes`, `runtime`, `storage`, `translate`, `translate-cli`, `translate-ui`, `ui-common`, `upload`, `webui-server` |
| `webui` | GPL-3.0-only | The browser (wasm) host of the shared chat screen | `app`, `model`, `panes`, `ui-common` |
| `cayenslate-gui` | GPL-3.0-only | Cayenslate's window and settings | `build-info`, `cayenslate`, `model`, `storage`, `translate`, `translate-ui`, `ui-common` |

Dependency direction:

- `app` and `irc-core` do not depend on each other. `runtime` turns IRC events
  into `app` events and applies them, and builds IRC connections from saved
  settings; the hosts (`ui` and `headless`) drive it and also use `irc-core`
  directly for what stays with them.
- `ui-common` is the base of the GPUI crates. `panes` adds the chat screen and
  `translate-ui` translation; neither depends on the other. `ui` is CayenChat,
  `webui` its browser screen and `cayenslate-gui` is Cayenslate.
- Cayenslate's crates have no `irc-core`, `app`, `runtime`, `upload`, `media`
  or `ui`. The two products share the daemon and the model files, not code of
  the chat.
- Only `cayenslated` enables the llama.cpp engine (`translate`'s `llama`
  feature, through its own feature of that name). CayenChat's packages have
  neither `cayenslated` nor llama.cpp (#2079); they are Cayenslate's alone.

### License boundary (D042)

The licenses are in the table above. Each crate states its own `license` in
`Cargo.toml`, and the MPL-2.0 crates carry a `LICENSE` notice in their
directory. An MPL-2.0 crate must not depend on `ui` or on GPL-only code, and
code from other projects is not copied into one. Moving code out of `ui`
into an MPL-2.0 crate relicenses it (allowed by `CONTRIBUTING.md`). A new
GPUI-free crate meant for other front ends is MPL-2.0 as well.

Every `.rs` file under `crates/` (including `tests/` and `benches/`) starts
with an `SPDX-License-Identifier` comment on line 1, before any `//!` module
doc: `MPL-2.0` in the MPL-2.0 crates and `GPL-3.0-only` in the others.
`crates/ui-common/src/input/text_input.rs`,
adapted from GPUI, keeps its Apache-2.0 provenance and license notice. `vendor/` keeps its upstream
licenses and gets no identifier. `ui-common` contains reusable GPUI components
and must not depend on chat, IRC, upload, storage, or credential code.
`scripts/check-spdx.sh` enforces this in CI
(the `changes` job, which runs for every pull request); a file moved between
crates gets the identifier of its new crate.

## Responsibilities

### Portable chat core (D137)

**Goal.** A developer building a GTK, Qt or native desktop client can learn
CayenChat's behavior from the public core API and its documentation. The GPUI
client shows how to present it. If a port has to read `ChatWindow` to discover
where a message goes or when a channel key may be saved, expose that rule
through the core API.

The [shared screen](shared-chat-screen.md) demonstrates reuse of GPUI panes
across desktop and WebUI. The [Ruby terminal client](../examples/ruby/README.md) demonstrates reuse of
the application across languages and UI toolkits. These are separate goals.

| Responsibility | Owner |
| --- | --- |
| Conversation identity, connections, authentication, retries and persistence | Rust session and protocol code in `runtime`, `irc-core` and `storage` |
| Chat values, per-view selection and unread state, commands and effects | `model` and `app`, with the host executing each effect once |
| Calling Rust from another language | A thin C ABI over the GPUI-free core, with opaque handles and documented buffer lifetimes, errors and cleanup |
| Keyboard input, editing, focus, layout, rendering, safe output and integration with the event loop | Each UI using its own toolkit |

Ruby loads the Rust shared library in process with `ffi`. It issues
operations for its view and reads the host's chat data after each batch.
Remote clients use the [common stream](chat-stream.md) to update a local
copy of the same model. Selection and unread marks belong to
the requesting view. The binding exposes these separately from shared
conversation data. It must not serialize all of `AppState` on each change
or introduce a Ruby-specific chat model. The client runs without HTTP,
the desktop application or `cayenchatd`.

#### Portability roadmap

Use the Ruby prototype early to try one end-to-end operation, then extend it
as shared operations become available. Steps 2–8 cover behavior other front
ends should be able to reuse even if the terminal lacks a particular widget
or feature. Expose only the operations a client uses through the C ABI.

| Step | Work | Evidence |
| --- | --- | --- |
| 1 | Define the portable core and the GPUI reference implementation. | D137 identifies which decisions belong to the core and how to verify them. |
| 2 | Share mention and keyword detection. | Tests cover formatted text, a nickname inside a URL, excluded keywords, own messages and NOTICE. Hosts can still opt out of notifications. |
| 3 | Share combined log generation. | Merge conversation and system lines by `ordered_at` then `sequence`. Check late history, exclusion of the selected conversation and the row limit. |
| 4 | Share input history and local commands. | Moving past the newest entry restores the unsent draft. Credentials never enter history. `/help` and `/charset` stay local. |
| 5 | Consolidate sending for messages, commands and confirmed pastes. | The core resolves the destination. A pasted `/command` stays literal and goes to the conversation where the paste began. |
| 6 | Share credential and channel key decisions. | A changed connection policy cannot inherit incompatible secrets. A key is saved only after the matching JOIN succeeds. Late results cannot overwrite a newer decision. |
| 7 | Remove duplicate connection event handling. | Desktop and headless hosts share disconnect, refusal and retry decisions. Each host schedules its timers and handles requests for user input. |
| 8 | Separate text preparation from drawing. | URL shortening and character reference decoding preserve the mapping between display, copy and source ranges. Fonts, icon spacing and drawing stay with the UI. |
| 9 | Verify the independent client and include its source. | The Ruby client passes the interactive checks below using the public API. |

For steps 2–8, identify the shared implementation, its production callers
and tests that run without GPUI. Reuse existing commands, effects and stream
operations. If a part stays local, explain the toolkit-specific reason.
For example, the focused editor decides how to handle Enter. Avoid a common
widget framework or an abstraction over all event loops.

#### Completion checks

1. **Build from source.** From a clean checkout, follow the included
   instructions to build the shared library and run the Ruby client in a
   terminal without a display server. Check the library's dependency graph
   for direct and transitive GPUI dependencies and verify none are built.
2. **Use it for a conversation.** Load an existing CayenChat profile, connect,
   join a channel, see its members, switch conversations, send and receive
   messages, visit an unread conversation and quit cleanly. An incoming
   message must appear while the user is editing a draft.
3. **Compare behavior.** Exercise the same cases in the desktop and terminal
   clients against a test IRC server. Change the selection after submitting a
   message. It must still reach the original conversation and appear once on
   confirmation. Compare JOIN success and refusal, unread and mention handling,
   and recovery after a disconnect using the commands sent and resulting state.
4. **Check the boundary.** Review the evidence for each of steps 2–8,
   including features outside the terminal UI. Verify that Ruby calls the
   public API for command interpretation, credentials and reconnection.
   Check that secrets stay out of input history
   and logs, and that remote text cannot execute terminal control sequences.
   Test repeated open and close, failed operations and release of returned
   buffers through the binding.
5. **Include the working client.** Keep the Ruby source, dependency list,
   binding, public API documentation and reproducible build, run and test
   instructions in the repository. Binary packages, translation and inline
   image previews are optional for this goal.

### Shared presentation state and host boundary (D126)

The [shared chat screen goal for 1.3.0](shared-chat-screen.md) defines the
release criteria. The sections below describe the current implementation.

`model` owns the protocol-independent values that describe networks,
conversations, members and retained messages. `app::AppState` owns one `app::ChatState`
with networks, connection status, conversations, membership and bounded
logs. `AppState::chat` borrows those values without copying or subscribing.
The host coordinates effects, groups and history requests. On desktop,
`ChatWindow`, `ChannelLog` and `MemberList` hold handles to the same GPUI `Entity<AppState>`.
The host finishes each state update before running effects or calling back
into a pane. Pane invalidation still compares the inputs each pane draws.
GPUI ownership stays in `ui`.

During the [pane migration](decisions.md#d138--separate-pane-redraws-from-ordered-state-changes-1843),
test each source with two independent selections on the same state. A host
supplies appearance and capabilities. A source reads the selected data for
its `ViewId` and owns the redraw decision. GPUI's `Entity::update` requires
explicit notification for observers, whereas dropping an `as_mut` borrow
notifies automatically. Keep stream polling silent. Exercise production
event and command paths in tests, including updates with no window redraw.
The browser can draw directly from a synchronized snapshot. Cache lifetimes
and notification mechanisms are local to each host.

Frontend interaction state (selection, unread and
highlight marks, notified lines to visit, the channel a typed join waits to
select) is not a shared display value. `AppState` keeps it in one
`app::views::ViewState` per `ViewId`; the desktop window is `ViewId::PRIMARY`,
and `AppState::open_view` adds the view of a second subscriber. A command goes
in through `dispatch_in(view, …)` and an event marks or visits in every view,
but a join selects only in the view that asked for it, and `Command::SendText`
resolves the destination from the requesting view and names it by
`ConversationId` in `Effect::SendMessage`. Pending sends, connection state and
logs stay shared, so a confirmation or failure reaches the same line once.
Saving, desktop notifications and sending stay with the host, which applies an
event once whatever the number of views.
The GPUI-free `runtime::ConversationIds` assigns IDs across networks,
including the offline channels passed to `AppState::with_networks_and_ids`.
It resolves each event once and delivers an `events::RoutedEvent` to
`AppState::apply`. The desktop adapter uses that same runtime path; only test
fixtures offer the older name-based setup helpers.
Desktop and WebUI use the same `model` values and `app::ConnectionStatus` for
initial display and subsequent updates, while each frontend owns its own
selection and unread interaction state. A WebUI must not construct a second
interpretation of IRC events.

The boundary is semantic, not a promise that `AppState` is a wire format.
Its private indexes, pending requests, desktop selection/unread state, host
effects and runtime helpers remain internal. A browser-facing projection is
only a transport concern if one becomes necessary; it explicitly selects
bounded display data and excludes credentials, filesystem paths, native
window state, attachment bytes and IRC parser/wire types. `irc-core` remains
behind a backend adapter that maps protocol events into `app::events::Event`;
it does not depend on a UI or browser transport. Host-specific operations
(network connection, persistence, credentials, file selection, notifications
and window/runtime integration) stay in the host layer. The GPUI-free
`cayenchat-runtime` crate is the reusable part of that layer: it loads saved
settings, stores each profile's connection and lifecycle state, maps server
profiles to IRC connection configuration, reads only credentials marked as
saved, starts connections and drains their events in bounded batches,
translates IRC connection, roster, message and history events into shared app
events (with wording supplied by the host), and applies
IRC conversation identity updates and those events to `AppState`. Hosts that
highlight IRC messages use `runtime::mentions::find_mentions` with their
notification rules for both live and historical lines.
`runtime::connection::rebuild_config` checks the current profile before
reusing credentials. `Session::confirm_key_join` decides when to save or
forget a channel key. Hosts perform the store operation with
`channel_keys::StoreChange::apply`, which refuses once the saved profile no
longer names the joined server (D090), and call `Session::finish_key_write`
to check whether the connection may still use that result. Across reconnects, `channel_keys::KeyNoteOrders` tracks
the newest successful write per profile and channel in store queue order.
`KeyScan` writes down the saved marks of a file without them, using channel
names and presence alone.
On the credential worker, `connection::PasswordSave::job` writes the selected
passwords. Record each success on its original profile as a password even
if the SASL mechanism now uses a key. Passwords and SASL keys typed for a
registered server are written only through `connection::set_secret_for`,
which checks that the saved settings still name the same destination (D090);
the settings window deletes them through `connection::delete_secret_for`.
A host
passes every resulting `app::Effect` to `logs::ConversationLogs::persist`, which
alone decides what is written, held for the server's confirmation or dropped,
and then acts on the effects that concern its frontend. An ended connection is
given to `Session::observe_connection_event` (records a close of ours and
classifies a refusal) and `events::apply_session_end` (state). Both hosts use
`session::BatchEnd::ordered` to deliver one event at a time. The iterator
borrows only the summary while the host applies each event and its effects.
An intermediate roster is delivered as `RetainPresent`: a desktop selection
or prompt expires if its member left, even when the same nick returns in
the final roster. Only the final roster updates the application state.
`events::translate_roster_event` consults the host once on JOIN refusal.
A key prompt consumes the notice but still clears the pending JOIN.
`BatchEnd` preserves a refusal across a trailing disconnect and supplies
a missing disconnect when the worker stops. Once the batch
is applied, `SessionEnd::finish` clears the JOIN selection, releases the
worker and decides the next step (retry, give up, or ask for a
password). Saved channel keys and password completeness are prepared by the
runtime from the profile and credential store. The desktop's GPUI driver keeps
dialogs, wording, timers and presentation effects, and uses these runtime
operations rather than implementing a second connection/configuration/logging
path.

#### Confirming a stored read (#1959, #1961)

The store names secrets by profile ID alone, and a host's copy of the settings
can be older than the file, so what a connection read may belong to a
destination another program has just saved. After the read, the desktop's
startup, Connect and Reconnect (by hand or automatic) and the daemon's startup
therefore ask the settings file, through `connection::stored_read_confirmed`,
about the profile the store was read for (not one changed since, whose channels
may no longer name a key that was read):
the profile must still be there with the same destination and authentication
(`ServerProfile::same_destination`), or the server is not connected. A missing
or unreadable file confirms nothing. Profiles with nothing marked as saved are
not checked, and neither is the embedded client, whose settings need not be a
file. The check only decides: it changes neither the host's settings nor its
chat state, and trying again is refused again. The file's destination is used
once it arrives the usual way (a settings window's save or reload that applies
the servers, or a restart), which renames the server with it. A refused Connect
or Reconnect by hand is told every time; an automatic retry's notice follows
the usual suppression of repeats.

This is one comparison, not a transaction: a destination changed and changed
back during the read, or changed after the check, is not seen. Binding stored
secrets to their destination is planned for 2.0 (#1958).

The desktop's credential dialog reads the channel keys again when it is
submitted, and asks the file the same way (#1963). The typed passwords still go
where the dialog's connection goes, but unconfirmed keys are left out, as for a
manual JOIN.

### Embedded interactive host

`cayenchat_headless::host::Client` drives the same IRC workers, lifecycle,
credential loading and log writer as the daemon. Each client owns its
in-process host and one primary view. Set `default-features = false` on the
headless dependency to omit the daemon, WebUI server and HTTP listener.
The default `daemon` feature keeps the usual `cayenchatd` build.

The [crate documentation](../crates/headless/src/lib.rs) says which types an
embedding client may depend on, including how far into `app` and `runtime`,
and which typed failure each operation returns. A failure a front end has to
branch on gets a variant there, not only a message.

For a GUI, keep the Tokio runtime running independently of the GUI loop and
enter it for client calls. For example, enable Tokio's `rt-multi-thread`
feature in the GUI crate, build a runtime with
`Builder::new_multi_thread().enable_all().build()` and keep the guard from
`runtime.enter()` on the GUI thread. Entering a current-thread runtime
alone does not drive its tasks while the GUI loop runs.

Call `Client::drain` on the GUI thread once at startup and whenever its
`Waker` posts a window event. The waker can run on any thread. Schedule
a later drain (e.g. with GLib's `g_idle_add`). Never call the client
directly from the waker. The inbox registers the waker when empty.
At the 16-message limit the client schedules another
turn so a burst cannot strand work or starve input. A terminal can instead
use `poll` to wait for a bounded batch. `Client::chat()` borrows the host's
`ChatState` until the next mutable call. It exposes retained details for
all conversations without a local subscription. The C example exposes
only the latest 100 lines of the selection, including during live updates.
Its string buffer is valid until the next call on that handle or close.
Unread and attention flags come from the view. A successful `Client::select`
updates the selection and clears both flags for that conversation before
returning. The desktop and interactive host provide the
same notification rules to `runtime::events::MessageContext`. The daemon
opts out. The C ABI is a Cargo example, so the daemon needs no Ruby.

Use the IDs from `client.chat().networks()` for `Client::connect` and
`Client::disconnect`. The latter shares `Session::disconnect` with desktop,
including retry cancellation and draining the worker's final events.
Startup, manual connects and retries use `connection::ReconnectRead` on
the embedded client's fixed settings and a copy of the saved credentials
(`connection::credential_snapshot`). `Client::open` takes the copy for
the startup profiles only, on the calling thread. The store is keyed by
profile ID alone and shares no transaction with the settings file, so a
later read could send what another program saved for a new destination
to the old one. Other profiles therefore never use saved credentials.
Changes to either need a new client. A change while `open` is reading can
still be mismatched: the settings are the host's, not a file to ask again
(see "Confirming a startup read"). Closing that needs credentials bound to
their destination.

After `open`, `connect` and each batch, check `password_request(network)`
for each network. Pass the original request to `answer_passwords`, supplying
only the passwords indicated by `request.missing.server` and
`request.missing.sasl`, or disconnect to cancel. Requests stay pending
independently of the latest status error (`take_problem`, or
`take_failure` for the terminal). An answer goes to one connection attempt
and is never saved. A retry can therefore prompt again. A SASL private
key cannot be asked for, so only a startup profile can use one. The
daemon goes the same way on its startup configuration, but has nobody to
ask, so what is missing is reported and not retried. See the
[event-driven example test](../crates/headless/tests/interactive.rs).

For a rejected registration nickname, get `nickname_request(network)`
and pass that request to `answer_nickname`, or disconnect to cancel.
For a matching 475, `channel_key_requests()` lists the outstanding
questions. Answer the original request with `answer_channel_key` and
a secret or dismiss it with `None`. The retry uses the originally sent
name, regardless of the server's spelling or the current selection.
It does not save the key, put it in history or request a view change.
Disconnect invalidates both kinds of requests. Session cleanup also
forgets unanswered JOINs before the next connection can receive a 475,
even one sent before registration (D052). The Ruby example uses
the underscore fallback for the dialog setting and reports JOIN errors.

Both interactive hosts use `runtime::send::typed` to reserve the view's
JOIN selection before a saved-key lookup. Open an already joined target
immediately. Otherwise confirmation moves the view only if the user has
not moved elsewhere. After lookup, `send::join_channels` tracks refusals
only for queued names and cancels unsent names only for that request.
The editor records successful submissions against the original peer.
Both clients track automatic JOINs with `Session::track_auto_joins` and
consume refusals with `Session::refused_key_join`. The desktop also
reads stored keys asynchronously for manual JOINs.
The terminal can only reuse channel keys loaded at connection time.
The terminal has one draft, so any key gives up the pending selection,
and it reads keys before each network poll: the destination and masking
of a draft or paste stay.
A host composing a `/join` for a chosen network, such as the desktop's
join dialog, sends it with `send::join_command`.

### Headless host (#1721)

`headless` (binary `cayenchatd`) is the second host: the desktop's work without
a window or a person. One task owns `AppState` and takes, one at a time, the
bounded event batches of the IRC workers, lifecycle timers and WebUI requests.
It connects the profiles marked to connect on startup with the desktop's
settings and credential store, which it only reads, once, at startup: it keeps
a copy of those credentials (`connection::credential_snapshot`) and prepares
every connection from it as the interactive host below does
(`Host::authenticate`). What needs a
person is reported on standard error and not done: a missing SASL secret or a
refusal is not retried, and a taken nickname gets a suffix instead of a dialog.
It persists the log effects through `logs::ConversationLogs`, finds no mentions,
shows no notifications, avatars or WHOIS, and does not share an avatar with
peers. SIGTERM, SIGINT and SIGHUP (Ctrl+C elsewhere) send QUIT, log our
leaving and finish the queued records.

What both hosts do alike is in `runtime::host`: the configured networks, the
startup profiles, a network's public name, the history a reconnect resumes,
rosters superseded within a batch and quitting. The WebUI settings start the
listener through `webui_server::Server::start`.

Both hosts also start connections through `runtime::start` (#1829). With the
complete configuration a host calls `begin`, then `connection::connect`.
On success the connection is installed and the host gets a `Pump` with its
receiver, generation and watchdog. Check `Session::accepts_events` before
each delivery, including worker closure. On startup failure call `failed`,
which returns what to log and the retry to run. A reconnect first adds
`host::resume_history`. `begin` takes which start this is:

- `Fresh` closes what the session had, carries over what the last connection
  learned, restarts the network's conversations from the configured channels,
  and keeps the configuration reconnects start from, without passwords
  (`forget_secrets`). The channel keys stay in it: reconnects join with them,
  and key tracking reads which JOINs sent one.
- `Reconnect` replaces the connection and starts a new generation, leaving the
  logs and the kept configuration, which may have changed since the
  configuration in use was made.

A reconnect uses `runtime::connection::ReconnectRead::begin`
with the last configuration and an optional refusal. Run its `job()` on
the store worker and pass the result to `finish` with the current session
and profile. A replaced attempt, a disconnect or a changed destination
must not supply credentials or update the saved marks. The refused secret
is skipped. The other password the refused connection sent is kept for the
retry and not read from the store. Only a
successful store lookup can correct a saved mark, and a connection's
correction stays in memory (D068). Report read errors and
ask for the missing passwords. A missing SASL signing key requires settings
instead of a password prompt.

Wording, dialogs, focus and timers stay with the host.

Both packages supply the same browser files to `webui-server`. Only the fixed
paths for `index.html` at `/` and the wasm-bindgen output under `/pkg/` exist,
under the same Host/Origin and GET-only rules as the API. Connections for
these files close after the response.

When enabled, the desktop reads the files once in the background. A settings
change invalidates an outstanding load. The settings page opens the running
listener's root URL in the default browser. With no usable files (e.g. a
plain Cargo build), the desktop serves the API and shows the snapshot URL
without the browser button. The daemon requires the files when enabled and
also accepts an explicit directory (see [Headless operation](../HEADLESS.md)).

### Local read-only WebUI HTTP service (#1570)

`webui-server` is the GPUI-free transport boundary. It is disabled by default
and, when enabled, binds to IPv4 and IPv6 loopback on the same port; a protocol
that is unavailable is skipped, but a port conflict on either side fails the
start and drops both listeners. `localhost` and each successfully bound loopback
address are separate allowed origins. `GET /api/snapshot` returns the
current values a subscriber of the [common stream](chat-stream.md) (D128)
receives on subscription: the host opens a short subscription on `AppState`,
takes its sync (the first conversations carry members and lines) and closes it,
and a background executor applies it with `stream::ChatStateSync` to a fresh
`app::ChatState`. Only a completed sync can be encoded as JSON.
There is no snapshot model of the server's own, and the stream's
bounds and its rule that a conversation is sent only with its network apply.
The stream names a network by its connection host, so the host replaces the name
with the profile's display name, or `Network` when none is set. Configuration,
credentials, paths, account metadata and protocol types are not part of the
stream. The JSON response is capped at 8 MiB, uses `Cache-Control: no-store` and
does not grant CORS access. Writing methods are refused at the HTTP entry; the
stream itself is not read-only.

`Host`, an `Origin` if present, the absolute-form request target and the
configured reverse-proxy origins are all read by one parser (`Origin`: scheme,
lower-cased host, effective port) and compared as values. All of the request's
values must equal one allowed origin: the loopback endpoint or a proxy origin.
An omitted default port equals the explicit one. Only `host`, `host:port`,
`[ipv6]` and `[ipv6]:port` have a value; user information, signs, empty or
non-digit ports and text after a bracketed host are refused, in the settings
and in requests alike. Duplicate headers are refused. The proxy setting accepts
exact `http://` or `https://` origins. It does not make the service listen on a
non-loopback address or provide authentication. Enabling the service warns that
other processes on the same computer can read the conversation snapshot. One
host path (`ui::webui::WebuiService`) starts, replaces and stops the listener
for the settings and reports its applied address or startup/runtime failure to
the settings page. Header reads are limited to five seconds and every
non-streaming request ends within thirty seconds. Live connections have a
write deadline (below).

The optional JSON export and live stream share an explicit field allowlist
(`app::stream::wire`, #1746). The JSON export contains

- `id_space`, the scope of every ID and sequence below (#1747, see the
  [chat stream contract](chat-stream.md)): an opaque string to compare;
- network `id`, `name` and `status`; conversation `id`, `network`, `kind`,
  `name`, `joined` and `topic`;
- `members`: `nickname`, `symbol` and `operator`, so a nickname is never read
  as a rank;
- `messages`: `sequence` (the line's identity, which a correction keeps),
  `time` (`HH:MM` to show), `ordered_at` (milliseconds since the Unix epoch),
  `sender`, `text` and, left out when false or empty, `activity`, `alert`,
  `notice`, `action`, `delivery_failed`, `highlights` and `links`;
- `omitted_before` (older lines the sync did not include) apart from
  `history_gap` (lines lost across a resumed sync, which only a live stream
  asks for), and the whole view's `omitted` counts.

`members` and `messages` are `null` outside the detail scope and empty when
there are none. 64-bit values (`sequence`, `ordered_at`, `omitted_before`)
are decimal strings, never JSON numbers. Strings are cut at 1,024 bytes;
`highlights` and `links` are byte ranges of the sent `text`, so a highlight is
shortened with it, and a link that was cut, or whose URL is over that limit, is
left out. Host names, accounts, private peer keys, message IDs of the source,
credentials and diagnostics have no field.

The desktop and browser work in #1597 and #1598 established the shared
presentation types. The [chat stream contract](chat-stream.md) (D128)
defines the next step for #1239. Both frontends consume the same current
values and changes. The backend adapter assigns conversation IDs. The
host supplies initial values on subscription and handles resynchronization
on that same stream. The existing backend events and `AppState::apply`
describe the current implementation. D128 specifies the migration target.

When the JSON body exceeds 8 MiB, the export fits complete pairs of members
and messages in display order, reporting gaps in `omitted.detail`. If the
summary alone exceeds the limit it returns 503. The browser uses only the
live stream, so its initial display is independent of this export (#1792).

### Live WebUI updates (#1572)

`GET /api/events` is a binary HTTP stream, checked by the same
Host/Origin rules as the snapshot, GET only, `no-store`, no CORS grant. One
connection is one subscription of the [common stream](chat-stream.md) (D128),
the stream the snapshot is the first sync of. Its parts:

- **Host** (`ui::webui::serve_events`, on the UI thread; `cayenchatd` does the
  same): subscribes through `webui_server::subscribe` (members and lines of
  the conversation the request selects, if any, then of the first ones, 16 in
  all; the snapshot's scope without a selection), registers `AppState::watch_subscription` and answers. The wake
  hook only signals (`tokio::sync::Notify`), so the host waits for news rather
  than polling on a timer. After a signal it waits 250 ms so a burst becomes one
  update, drains the queue (`poll`, which also replaces the network name as the
  snapshot does) and hands the items to the connection. The UI thread does a
  bounded queue drain and nothing else. The host runs on GPUI's executor, not
  in a Tokio runtime, so what it calls on the feed (`news`, `send`) uses no
  Tokio timer. `poll` also widens the subscription (`AppState::follow`, which
  wakes it) to each conversation that appears after the sync, so a joined
  channel or a new private chat carries members and lines like the first 16;
  past that limit it is listed without them.
- **Selection** (#1785) and **resume points** (#1788): only `/api/events` takes
  a query, exactly `id_space=<16 lower-case hex>&conversation=<decimal u32>`,
  optionally followed by `&resume=<u32>.<u64>,…` (a conversation and the
  sequence its held log ends at, each conversation once, at most 16); anything
  else is 404, as is any query on `/api/snapshot`. `id_space` is the one of the
  values the browser read the IDs from. When it is not the host's (a restart),
  the selection and the resume points are ignored; a selected conversation
  that does not exist is ignored too. The resume points become
  `Scope::resume_after`, from which the sync sets each conversation's
  `history_gap`. The query changes nothing but that one subscription's sync:
  not the host's selection or order, nor another connection. Changing it takes
  a new connection, so it is under the same Host/Origin checks and stream
  limit.
- **Connection** (HTTP thread): `events::pump` encodes the subscription's
  initial values and subsequent changes in order. It keeps no chat history.
  The `application/octet-stream` response carries a sequence of frames. Each
  starts with a big-endian u32 payload length followed by whole CBOR records
  (`app::stream::wire`, feature `stream-wire`). Batches split between records
  at 8 MiB per frame. Zero is a keep-alive every 20 s. A record that cannot
  be sent alone ends the connection with length 0xffffffff and no payload.
- **Browser**: after GPUI finishes graphics initialization and opens the
  window, one same-origin Fetch request supplies both the initial sync and
  changes. The loader reassembles frames across HTTP chunks and hands
  bytes to `WebSession::receive`. Rust applies the subscription through
  `ChatStateSync`. The old view stays visible until `SyncEnd`. A malformed
  frame or invalid length shows an error and stops retries. `feed_frame`
  accepts a record only in the exact bytes `wire::append` writes, a sync only
  when each network, conversation and detail comes once and after what it
  belongs to with members and lines paired, and a replacement only when its
  lines are inside the replaced range. Deploy the
  server and browser assets together. Earlier SSE clients are incompatible.
  When the selection needs details, the loader aborts the old request and
  ignores its remaining bytes. It asks once per missing selection. After
  a disconnect it shows a notice and retries after 3 s with a fresh query
  from the current selection and `ChatState::resume_points`.

Resynchronization is a new subscription. When the host falls behind
(D128 §5: 4,096 changes or 4 MiB queued) the subscription is cut off, the host
ends the feed, the response ends, and the loader reconnects and receives a
fresh sync with the newest 500 lines per detail conversation. When
lines after the resume point fell outside that window, the log of the selected
conversation shows a notice (the common stream's `history_gap`); older lines a
first sync leaves out (`omitted_before`) show none. The lost lines are not
fetched.

Bounds and release: at most 4 live streams (the state allows 8
subscriptions; the rest remain for snapshots), 4 batches and 2 frames queued
between the parts, a peer that does not read for 30 s is dropped, with its
connection. The deadline is on the socket itself (every connection's writes
go through `WriteDeadline`, which fails a write blocked for 30 s), so it
holds whatever the stream is doing, even when it has already ended (a cut-off
or the size cap) while a large frame is still unsent; the socket closes and
the slot among the 16 is freed. A stream has no total deadline (the 30 s
limit stays for other requests). Whatever ends
a connection (the browser closing it, a write stall, the size cap, the server
stopping, a cut-off) ends the host's task, which calls `unsubscribe` and frees
the queue. A WebUI connection never touches IRC sessions or the desktop's own
state: only the subscription's queue is its cost. The live window of a
conversation is not capped at 500 lines: that is the size of the first sync,
and lines added since then stay in the values until the stream is reconnected.

The WebUI runs in a browser on the same machine as the CayenChat desktop host;
the desktop host runs on macOS, Windows and Linux, and the headless one is
distributed for Linux. A browser needs WebAssembly,
WebGL2 and streaming Fetch support, and must reach the host through the same origin.
Chrome for Testing 155 and Firefox ESR have been checked on Linux under Xvfb.
The host may also be the
headless daemon above. The WebUI does not send
messages or IRC commands or expose settings.
Its browser selection and scroll position are local and do not control the
desktop UI.

### Browser screen (#1386)

Desktop `ChatWindow::render_chat_screen` and `webui::WebSession::render` supply data,
features and frames for host listeners and backgrounds to
`panes::screen::ChatScreen`. It builds the conversation log, input, member
list and tree, then lays out the columns,
the panes within them and the two shared splitters. The host chooses the size limits
and handles resize callbacks. Desktop also supplies a source for the optional
second `LogPane` (the combined log), a handle for resizing the logs, and
persists its layout. The web session applies the stream and owns connection
notices and local interaction state. Its layout stays in memory. The tree's
element ID includes the session's ID scope so a press cannot cross a restart.
The click listener also checks the scope before a new frame has been drawn.

`panes::header::ConversationHeader` resolves the conversation, network,
connection status and topic from a screen's selection and `ChatState`.
Desktop presents the result through the existing window title, including
local profile labels, member counts and known modes. The OS title gate
still applies. An inline header shows the bounded names, status without
the disconnection reason, topic and host notices in the browser.

The browser is to look like the desktop app running as it is, without
changing how the shared components behave. Its screen has the selected
conversation's log (with its server, status and topic) over an input pane and
the combined log on the left, and the member list over the channel tree on
the right. It starts each log at its newest line, and takes the desktop's
default light or dark colors (`panes::palette`, which the desktop theme also
falls back to) by the browser's color scheme. It
differs from the desktop where the plain shared sources write as text what the
desktop shows elsewhere: each server's status under its name (an icon on the
desktop) and the member count above the member list (in the desktop's window
title). Neither is dropped to look closer to the desktop. It is
read-only: the input pane only says that nothing can be sent.

The browser's combined log (`panes::log_pane::BoundedCombined`) merges the
conversations whose lines it holds, except the selected one, by the order of
`app::combined`. A double click selects the conversation and shows the line.
It does not have the system lines, which the stream does not carry, nor the
conversations beyond the detail limit (16). The two logs split the height
evenly; unlike on the desktop, the split cannot be dragged. The desktop's
Appearance settings (colors, fonts, wallpaper) are not sent to the browser.

The web session holds a
`ChatState` updated by the shared stream consumer. Values are staged until
the initial sync completes. Subsequent changes update the state in place.
The decoder checks frame syntax and sync boundaries before applying a frame.
Nothing is persisted, notified or sent to IRC.

The GPL-3.0-only `panes` crate contains chat-specific GPUI components.
It uses `model`, the tree and selection types from `app`, GPUI and the generic
splitters from `ui-common`. Desktop and WebUI pass a visible `Message`
to `panes::log::MessageLine` for the sender prefix, displayed text,
link and highlight positions, styling and wrapping, in the combined log too
(`MessageLine::combined`). The same crate owns
the time column, row layout, link icon spacing and Japanese phrase wrapping.
`app::compact_urls::Compact` shortens URLs, decodes numeric character
references and maps source, display and copy ranges. The panes supply
their own URL padding. Desktop uses the full text with its display
settings; the browser chooses bounded lines without interactions.
Both draw a normal message as `alice: text`, an action as `* alice text`
and activity without a sender. Desktop adds interactions, grouping, previews
and translation controls. Browser links have no click handler. The browser
uses the supplied byte ranges for links and highlights only if display
sanitization left the text unchanged.

Both hosts provide a `MemberSource` to the screen. Its `MemberPane` uses
the same drawing code for a live desktop roster and a browser roster.
Desktop keeps the pane cached by the member controller's entity ID. The pane
observes the controller. Its own notifications must not notify the parent
window again because that window already invalidates the controller.
For screens with a plain server/channel tree, `ChatScreen::from_selection`
uses one `panes::selection::ChatSelection` for the inline header, log and
roster. `ConversationTree` takes the same selection. It keeps the virtual
list's position and sends the displayed ID and its scope back to the host.
The input capability is supplied separately. The selection shares a handle
to the current `ChatState`; it owns no parallel copy of the chat data.
The tree holds a weak reference between frames so changes can reuse the same
log storage. The browser scopes the scroll
position to the conversation and the host's ID space.
The pane draws the visible range of a borrowed channel roster in a GPUI
`UniformList`. When the host knows our nickname, our row comes first.
A private conversation shows the peer and, when known and distinct, ourselves.
The browser knows only the peer, so it shows the name without a total.
An omitted roster also has no count. Rank and name pass through
`display::shown_line` and stay on one line. The browser supplies the heading
color. The plain roster limits names to 256 characters. Desktop's
`MemberList` receives avatar inputs from the host and adds selection,
tooltips and actions.

The channel tree uses `ChatState::server_channels` for the order of servers
and their conversations. Desktop adds local groups and folding. Both hosts
pass a `DisplayTree` to `panes::tree::visible_rows`, which keeps the selected
channel under a folded heading and counts its position before folding.
A host that folds the selected channel away too (a desktop setting, D075)
passes `Selection::None` and marks the heading itself.
`tree::sync` anchors the virtual list by row kind and ID, independent of
server position. The browser resets the anchor when the ID scope changes.
`panes::tree::ChannelTreePane` builds the virtual list and the server and
conversation rows. It binds clicks to the displayed conversation ID.
Desktop supplies a cached source with group editing, drag targets, menus
and a scrollbar. The browser supplies the same `Rc<ChatState>`, ID scope and
selection as the member list, plus a selection callback. It draws the new
data in the same frame as the rest of the screen. Neither common pane
has a reference to the window or session.

For both hosts `ChatScreen` builds `panes::log_pane::LogPane`. The pane
lays out a virtual list and its notices and overlays. A desktop controller
supplies the visible row callbacks, scroll controls and decorations. The
browser supplies `BoundedLog` with the same selected ID and shared chat
values as the roster. It does not construct the list or draw individual rows.
The pane uses `ui-common::log_list::LogList` to reconcile rows by sequence
and keep their measured heights. A new browser log starts
at its newest line. `sync_snapshot` on resync and `sync_changes` on changes follow the
end if it was visible and remeasure corrected lines.
In the same `id_space` the selected conversation stays selected and the line
being read is found by its `sequence`, never by its text; if it is gone the
view moves to the next line that stayed, else the one before it. In another
`id_space` (a restarted host) nothing is carried over by number. The tree
lists each server with its status and then its conversations (the host's
channel groups are not in the stream), and the pane boundaries are
`ui-common::splitter`. The member list is a virtual list of all members, under
their count; a conversation whose details were not sent gets no count, so it
does not read as having no members. `app::combined::CombinedOrders::rows`
merges conversation and system lines for a view. The desktop controller
and row formatting stay in `ui`, which depends on GPUI Kit and cannot be
built for wasm32.

The selected conversation, scroll positions and pane sizes live only in the
browser. The query can request details without moving the desktop selection.
Servers cannot be selected (the stream has no server log).

`cayenchat-webui`'s screen tests build the view natively in GPUI's test window
from what a real `webui-server` listener answers over HTTP for a host
`AppState`, and check the four panes (also in small windows), switching by
click and the independence of the two selections.

Verify the transport allowlist, bounds and exclusion of host and protocol
data at the boundary. Serving, Host/Origin validation and authentication
remain separate from the presentation model. The desktop UI
dependency graph enables the multithreaded web feature through GPUI Kit, which
requires an unavailable stable-wasm atomic-wait feature. The minimal WebUI
uses a separate, single-threaded browser entry without the Kit dependency; see
`spec/webui-wasm-research-2026-12-11.md`.

### model

Small domain types shared by the application, such as networks, conversations, users, messages, IDs, and connection state.

`model::names::NameRule` is the one definition of "the same nickname or
channel". It names no protocol: it says whether ASCII letters compare without
case and which other characters fold to one another, and its default compares
names exactly. Which rule applies is the backend's choice. IRC's choice lives
in `irc-core`: `CaseMapping` reads the server's `CASEMAPPING` token (`ascii`,
`rfc1459-strict`, `rfc1459`; an unknown value counts as `ascii`, which merges
the fewest names), and `CaseMapping::rule` turns it into the `NameRule`.
Nicknames and channel names both use the network's rule, so on `ascii` the
nicknames `foo[m]` and `foo{m}` are two people: neither is "us" for the other,
and they do not share presence, account, metadata, avatar or private
conversation keys. RFC 1459 applies
until the server advertises one (the UI's IRC adapter configures each network
with it, `NetworkConfig::name_rule`), and again on each new connection. The
worker sends `Event::NameRule` when the mapping changes;
the IRC adapter rebuilds its channel and peer indexes from the original
spellings on that network. Applying the event updates the comparison
rule for display and drops obsolete avatar keys. If a mapping change makes two
existing channel rows share an index key, a PART or own KICK resolves among
currently joined rows matching the current `NameRule`: an exact spelling wins;
without one, the row is cleared only when there is a single matching joined
row. This keeps an exact but unjoined row from shadowing the row a JOIN
actually activated. The worker
decides "is this nickname ours" in one place (`Worker::is_own_nick`, or the
`CaseMapping` passed to the free functions that cannot reach it), and the UI asks
`AppState::name_rule` (`is_own_nickname`, avatar, member-selection and log
keys). In `irc-core` the worker alone owns the value and passes it as an
argument on each call to CTCP and history (channel names only); only the
modules that key stored state by it (presence index, accounts, channel modes,
regain, charsets, peer avatars, metadata) keep a copy, and the worker re-keys
them through `rekey` when it changes. Presence re-keys channels and nicknames
(two nicknames the new mapping folds alike keep one presence entry, while
joined channels keep a membership per own JOIN spelling); accounts,
peer avatars and metadata drop what they keyed, which is empty in practice
because the server announces the mapping before anyone is seen, so a mapping
announced late forgets avatars already learned for the network. WHOIS's joined
marks, request keys and window keys follow it too. Rebuilding the index reads only
names and IDs. Configured channels are added before the server advertises
anything and are never merged then (only an identical name is the same
conversation); `set_name_rule` decides which one the index reaches. Channels
the mapping keeps apart stay separate conversations with their own logs,
rosters and send target; where names fold alike, the first conversation keeps
the folded index entry. Channel activity uses that folded index for the screen
line, and its file-log effect keeps the channel spelling received from the
server. When our own PART clears a joined row, `parted_channel` chooses the
joined conversation (an exact announced spelling wins; otherwise only a
unique folded match is used). The app receives the departure and its activity
as one event, so the activity is appended to that row before other server
events can interleave.
When a late mapping folds already joined channels together, `irc-core` keeps
their rosters and presence memberships separate by the spelling used for each
own JOIN (it does not merge them). An own PART or KICK removes only that
membership, so the remaining row keeps receiving member changes and NAMES.
Roster events use the matching JOIN-owned spelling; if a received spelling has
no exact joined match, it is applied only when the folded match is unique.
NAMES updates an existing membership and never creates another joined spelling.
Which conversation the app clears and which one a selection is tidied for is
the adapter's decision (conversation IDs), not `irc-core`'s.
The saved tree order and rank are still ASCII-folded (earlier
behaviour, unchanged). `irc-core`'s `text::same_nickname`, `nickname_key` and `mention_ranges`
take a `NameRule` (or a `CaseMapping`, which converts into one).

`model::uri` checks the structure of URI references a server sends (FILEHOST
endpoints, upload `Location`) before a URL parser can normalize them.

Keep dependencies minimal.

### irc-core

IRC transport, protocol handling, capability negotiation, TLS, reconnect behavior, and protocol-facing state.

Must not depend on GPUI.

`RPL_ISUPPORT` `draft/FILEHOST` and `soju.im/FILEHOST` are tracked per
connection, read only from the token parameters (never the trailing
description). A value that is not an absolute `https` URI with a host
(`model::uri::is_https_uri`) counts as no endpoint for that spelling, as both
specifications say to ignore unsupported URIs, so an invalid draft value never
hides a valid soju one. The
draft token takes precedence when both are set; `-TOKEN` withdraws only that
spelling, allowing the other to take over. Unprefixed `FILEHOST` is ignored.
The effective endpoint is emitted as `Event::FileHost` only when it changes,
and no endpoint survives a reconnect: a new connection starts with none until
the server announces one again.

No line with a CR, LF or NUL reaches the socket (CRLF injection, #554), however
it was made. The checks where a line is made (`checked_command`,
`validate_message_text`, `valid_channel`, ...) stay for their clear errors, but
they are not what protects the server. One gate does: `LineCodec::encode` of
the vendored `irc-proto`, where every line (the worker's, configured JOINs
included, and the link's own PING and PONG) is written to the
socket. It scans the already formatted line once, with no allocation, and drops
a line with a CR, LF or NUL before the final CRLF whole; the lines after it go
on and the link stays. The codec reports each drop through
`BodyCharsets::refused_line` (a count and a wake-up, no content), and the
worker shows "Send failed: N line(s) with a line break or NUL were refused".
The transcript is written when the line is queued, before the codec runs, so
`Transcript::line` checks the complete formatted line for CR, LF or NUL before
redaction can trim line endings or shorten tags. Any such line is shown only as
`[refused: line break or NUL]`; otherwise normal secret redaction and tag
shortening apply. A dropped line is never logged with its contents.

### storage

Persistent configuration, preferences, and history/log storage.

Persistent formats should be explicit and versionable.

Also owns the application's only credential store (`storage::credentials`).
Secrets never enter the preferences file.

Every file it writes (settings, window layout, channel order, and local
credentials) goes through `private_file::write`: a fresh `0600` temporary
file of the call's own, then renamed over the old one, so an interrupted or
concurrent save leaves a whole file. Missing parent directories are created with mode `0700`.
Settings that cannot be loaded at startup are copied to
`settings-unreadable-<seconds>.json` before the defaults are used. Saves do not
write over a file they cannot read; an import replaces it (Settings write
lock). The credential and layout files are flushed to
disk before the rename, which waits for the disk, so the chat window writes
the layout on the background executor, one write after another, and quitting
waits for the writes under way. Settings and channel order are saved from the
UI thread and are therefore renamed without the flush: a crash of the process
cannot leave half of either file, a power loss may.

### media

Inline media display without GPUI or protocol types: which links are image
preview candidates and which explicitly supplied avatar URLs may be fetched
(`policy`), fetching (`fetch::Fetcher`; `HttpFetcher` for public HTTP(S)
links), decoding into small thumbnails (`decode`), and the bounded record of
loads (`cache::PreviewCache`, one instance for previews and a separate small
one for avatars). It does not upload and does not use `upload` (`upload` uses its URL policy).
It also shrinks the user's own pictures before an upload (`resize`, D111).

### upload

IRC's external image hosting: the `ExternalUploader` trait, provider
registry, provider implementations (ImgBB) and a fake for tests. Reply URLs
must pass `media::policy::publishable_url` before they reach a draft
(`checked_url`). `ExternalUploader::upload` takes only a `Prepared` image,
which only `upload::prepare` makes, and `prepare` requires an
`ImageMetadata` (`Remove` or `Keep`), so no image is sent without that choice
having been made (#1831). `Remove` strips the image with
`strip::strip_metadata`, gives the name the extension of the new format (a
BMP or TIFF becomes a PNG) and makes nothing of an image it cannot strip.
`Keep` leaves bytes, format and name as they are. A confirmation describes the
`Prepared` it got and the upload sends that same one; `prepare` judges no size
limit, so the confirmation can say how large an image over it is.
A provider whose `ProviderInfo::public_image_host` is set
(ImgBB) gets no metadata and no file name (#1279), whatever is asked:
`prepare` strips for it, and `http::multipart`, which builds its request body,
passes the image through `prepare` again and names it `image.<ext>`
(`avatar.<ext>` for the avatar editor's own encoding, `Attachment::avatar`);
when the image cannot be stripped nothing is sent (`UploadError::NotSent`,
shown to the user with the reason). The same function holds every provider
to `max_bytes` on the bytes about to be sent, since a PNG made from a BMP or
TIFF can be larger than the original (`UploadError::TooLarge`, shown as the
usual size message).
`post_filehost` (crate-private, reached for images only through
`ExternalUploader::upload`) sends raw bytes with `Content-Type`, `Content-Disposition` (an
ASCII `filename` fallback and UTF-8 `filename*`, percent-encoding the original
name so quotes, non-ASCII characters and control characters cannot split the
header),
and `Content-Length`; it requires HTTPS and a 201 response with exactly one
`Location`. Before `Url::join` can repair it, that value must pass
`model::uri::is_https_reference`: a non-empty RFC 3986 reference that is
relative or `https` with an authority, any authority naming a host, with
complete escapes and one fragment at most. Relative ones are resolved against
the upload endpoint, and `checked_url` is applied to the resulting public link.
Optional `Accept-Post` checking uses OPTIONS: the reply must succeed, and when
it carries `Accept-Post` (any number of lines), one of its media ranges
(`*/*`, `type/*` or the type) must admit the content type, along with every
parameter the range names before a `q` weight (quoted values are unquoted,
`charset` compares case-insensitively). A line that does not parse as media
ranges admits nothing; without the header the upload goes ahead. Redirects are disabled, TLS
certificate verification stays enabled, and the endpoint resolver permits only
public IP addresses. Requests are bounded by `MAX_ATTACHMENT_BYTES`. The call
blocks, and the endpoint must pass `publishable_url`, which allows only the
default port (`is_filehost_endpoint`, which the settings also use to warn
about a manual endpoint). An optional `FileHostCredential` adds an
`Authorization` header (Basic per RFC 7617, Bearer per RFC 6750) to the
OPTIONS and the POST; a user name with a colon or a control character, or a
token outside the `b64token` syntax, is turned away before any connection,
and no error or `Debug` output contains the secret. Certificate verification
never follows the IRC connection's `verify_tls_certificates` (D119).
The UI's per-server **Prefer FILEHOST for images** choice uses that
connection's manual or currently announced endpoint when one exists. The
connection's announcement is cleared when it ends, closes or a replacement starts,
and is not used once the settings name another host than the connection's
(`Session::announced_filehost`). An approval is bound to that IRC host (D119),
and after reading an announced endpoint's password the UI also checks that the
settings file still names it.
The confirmation holds for the connection state it was offered in: the
session's generation, whether it had an IRC connection, and the FILEHOST plan.
A connection that ends, whether closed by the user or by the server, starts or
is replaced, or a destination that changes or is withdrawn, ends it, for a
manual endpoint as for an announced one. On confirming, the UI checks this,
then reads the plan's credential from the store (none is held while the dialog
is open, so one removed meanwhile is not sent and the upload stops with the
missing-credential message), and checks again before it saves an approval or
sends. A confirmation that no longer holds approves and sends nothing: the
original attachment is offered again against the current plan. Other
connections do not affect it. An
unannounced or disabled FILEHOST leaves the existing ImgBB path available.
A FILEHOST failure is reported as that failure and is never retried at another
host. The image confirmation shows the endpoint and whether credentials will
be sent; confirming an unapproved announced endpoint records approval for that
endpoint and authentication identity. Metadata removal defaults on and can be
turned off for this upload alone. When off, FILEHOST receives the original
image bytes, format and name. `Attachment::image` keeps the name as given,
control characters included; the dialog shows it through
`display::shown_line` and the HTTP layer encodes it as above. A file name that
is not valid UTF-8 is read with `to_string_lossy`, so its invalid bytes reach
the host as U+FFFD: `filename*` carries UTF-8 only. When on, `upload::prepare`
is the gate (`ImageMetadata::Remove`): it removes metadata from supported
formats, converts BMP/TIFF using the bounded `media` decoder, and refuses
unsupported or malformed formats before the request. FILEHOST uploads do not
use the ImgBB resize settings.
A file that is not an image (#1397) goes only to FILEHOST, whenever the draft's
connection has one, whatever the image preference: images are classified and
read into memory under `MAX_ATTACHMENT_BYTES`; larger images are refused. A
non-image is copied at selection, up to `MAX_FILE_BYTES`, to an unlinked
private temporary file; the snapshot is classified and later streamed so the
confirmed content cannot change (a short copy is an error). The initial
classification reads at most `SNIFF_BYTES`, and a changed source that becomes
an image during copying is sent through the image path, where the image size
limit still applies. No image is sent as a file to skip metadata removal.
`ExternalUploader::upload_file` streams a non-image with
`post_filehost_file`: the original name, `application/octet-stream`, its
snapshot length as `Content-Length`, up to `MAX_FILE_BYTES` (1 GiB, a local
guard; a 413 reply is reported as the host's size refusal). The body has a
send time that grows with its length instead of the two-minute overall limit
images keep, a 60-second limit on one blocked socket write (a stall, not a
slow link), an `Expect: 100-continue` wait and a two-minute response wait.
The attachment flow's per-job `cancelled` flag stops it between reads; a
cancelled upload stuck in a blocked write ends at that write limit. Image
metadata handling does not apply to such files. The chat window's flow holds
`model::Outgoing` (an image or a file); the confirmation also names the size,
the conversation whose draft receives the link, and that anyone with the link
may fetch the file, and the link goes into the draft fixed when the file was
chosen. A copied single file pastes as text where there is no FILEHOST.
`strip::strip_metadata` (#1277, #1278,
#1279, #1289) removes metadata from JPEG, PNG, WebP and GIF without re-encoding,
and from BMP and TIFF by converting them
(JPEG keeps only JFIF, ICC and Adobe
segments; PNG drops `eXIf`, `tEXt`, `iTXt`, `zTXt`, `tIME`; WebP drops `EXIF`
and `XMP ` and clears their VP8X flags and fixes the RIFF size, keeping `ICCP`
and animation chunks, and rejects a file without image data (an empty
`VP8 `/`VP8L`, or an animation flag without `ANIM` of 6+ bytes and an `ANMF`)
or with an `ANMF` frame whose sub-chunks do not fit or that holds `EXIF`/`XMP `;
GIF keeps only a graphic control of its fixed size (any other size is an error)
and the loop count, written into a new extension, so comments, XMP and the
colour profile go, and is refused when it has a plain text block;
data after EOI/IEND/the RIFF payload/the GIF trailer is dropped. BMP and TIFF
are the formats that are decoded: `media::decode::to_png`, under the limits for
the user's own files (D109), writes their pixels alone to a PNG, which is sent as
`image.png`; of a TIFF, the first page, turned as its Orientation tag says,
with associated alpha divided out (D109). A file that cannot be read is an error, never sent as the original bytes.
HEIC/HEIF and AVIF can carry a location and are not walked, so they are
refused (D109); `ui` converts HEIC/HEIF to JPEG before it gets here where the
system can. The purpose is that no metadata leaves the computer,
not to validate images: for WebP, "cannot be read" means that chunk lengths and
padding, at the top level and inside `ANMF`, do not add up to the end. Chunk
order, still and animation chunks mixed in one file, and other faults that only
affect decoding are not checked (#1278); the same standard applies to the other
formats. This removes what cameras and software record, not data hidden on
purpose in what is kept (pixel streams, the colour profiles of JPEG, PNG and
WebP, reserved bits of kept blocks), which is not searched for. The files are
the user's own, so crafted layouts, such as a BMP whose pixel offset points into
its headers, are not checked for either.
The one exception to the removal is the JPEG Exif orientation (#1281):
if the first Exif segment says 2–8, a new APP1 holding only that value replaces
it, so phone photos stay upright; no original Exif bytes are copied, and 1, an
unreadable value or an incomplete IFD0 adds nothing. PNG and WebP orientation is
not kept. This crate is not
part of the IRC wire implementation and must not depend on GPUI or `irc`.
Protocols with native media must not route through it.

### translate

The [translation service design](translation-service.md) (D131) sets the
responsibilities: `cayenslated` keeps the engine settings, the models and the
external server's settings and key, and the standalone panel and clipboard
shortcuts are Cayenslate's alone.

`openai::OpenAiBackend` sends requests to an OpenAI-compatible chat-completions
server without GPUI, and the daemon is what calls it: a client names the
destination its product allows, and the daemon sends only if its own setting is
that destination. It uses the API contract in D116, maps transport and response
failures to fixed `Error` messages, and checks cancellation before and after
the bounded HTTP operation. The server address is gated where it is used
(`openai::check_server_url`, D117): `https`, or `http` to loopback IP
literals only; any other address sends nothing.

`cayenslated` (`crates/cayenslated`, MPL-2.0, feature `llama`) is the on-demand
translation daemon of D125, one per user: a thin executable over `daemon`,
which serves translations over the `ipc` transport at a destination of its
own; `daemon` also holds the client that starts it when needed. The local model
runs only there. CayenChat and Cayenslate use `Translator::daemon_defaults`
(the daemon's model and device) or `Translator::daemon_server` (the external
server), with the same worker, queue, cancellation and result clean-up as a
model in the process, so every use of the `ui` crate's one shared translator
follows the backend the settings choose (#1390; the settings also show the
device the loaded model actually runs on, D122, #1468). CayenChat and
Cayenslate find the daemon in one place, `daemon::installed`: the executable
(beside their own, else the one Cayenslate noted, else the system package's,
D125, #2066), the destination and the model directory; none but
`cayenslated` links llama.cpp. When they quit, CayenChat and `cayenslate-gui`
send `leave`
(`Client::leave`) so the daemon exits once it has nothing left to do, without
waiting for its idle time (D125, #1976).

Local translation of messages (#1162, D098), without GPUI or IRC types
(MPL-2.0): the PFML3 prompt as segments (`prompt`), the model file and its
store (`model`), a resumable SHA-256 checked download (`download`; one writer
per partial file among all processes, through a file lock beside it: a download
started while a cancelled one is still waiting for the server, or another
process's is running, waits for it, and a removal does not touch another
process's download, #1195, #1534; a verified file gets its name only from
`download::Verified::install`, which the daemon runs while the download is
still the model's work, D131 stage 2, #1692), and
`Translator`, one background thread with a bounded queue that loads the model
for the first request and drops it when idle. The llama.cpp engine is behind
the `llama` feature (`cayenslated`'s feature of that name); without it
`Translator::submit` of a model in the process refuses with
`Error::Unavailable`, as the daemon then answers. Requests name source
and target (each `Option<Language>`; `None` is the model's own omission:
detect, and Japanese/English switching, D100) among the 53 languages of the
model card, and carry a `CancelToken`. The GPL-3.0-only `translate-ui` crate
owns bounded received-message translation state, the original/translation
pair, the translation panel's input fields, state, controls and rendering, and
the translate-and-send dialog's input fields, pair initialization, language
controls, focus movement and content rendering (`translate-ui::panel` and
`translate-ui::dialog`). Their constructors create the `ui-common::TextInput`
fields directly; the panel focuses its original field when first rendered. The
dialog host keeps its overlay, draft restoration,
send/cancel actions and platform button ordering.
The panel's `PanelHost` API supplies the translator, animation setting,
server/model availability, localized text, theme colors and app-specific
window frame. Window creation and management, draft restoration and chat
sending stay in the host. Its dependencies
are `model`, `translate`, `ui-common` and GPUI; it has no IRC, chat-specific
UI, upload or credential dependency. CayenChat's `ui` keeps settings
persistence, credential access, IRC message lookup, settings-window
integration and host actions; `translation_settings.rs` supplies its model
rows, editable server fields, localized labels, themed model-button renderer
and operation callbacks to the reusable `translate-ui::settings` views. A host may provide
its own text inputs and key controls while using the same shared server
settings section. Shared settings presentation state and views must not depend
on `storage`, IRC, chat UI, upload or credentials. A host supplies settings
snapshots, persistence and API-key access; the model files are the daemon's
(`daemon::Client::models`, `fetch_model`, `cancel_model`, `remove_model`,
reached through `translate-ui::models`), so no GUI downloads, checks or
deletes one.

`translate-cli` is the command library of `cayenchat translate` and
`cayenslate`: argument parsing, bounded standard input/output and
terminal-safe output. It depends on `model` and `translate`; each host supplies
its name, language defaults, translation, help text and panel behavior, as well
as settings and credentials. In particular it does not depend on `storage`, IRC,
chat UI or upload, and it starts no GUI. CayenChat's `cli.rs` adapter takes the
`translate` subcommand and answers `--panel` with how to run Cayenslate (D131).
The macOS `cayenslate` link is Cayenslate's (`cayenslate-gui`'s `cli_link.rs`,
#2080).

The `ipc` module is the local door for other programs of the same user (#1179,
D102): a Unix socket or Windows named pipe reachable by the owner only, one
request and one answer per connection. The daemon uses its transport, and
`cayenslate-gui` implements its `Handler` trait for the `panel` socket that
`cayenslate --panel` knocks on. CayenChat listens on no such socket.

Cayenslate, the product that translates without CayenChat (#1586, D139), is
two crates on the same boundary: `cayenslate` (MPL-2.0; its settings file, the
translator they choose through the shared daemon or an external server, the
`panel` call that starts the window, and the executable `cayenslate`, the
command line over `translate-cli`, not a link to an app) and `cayenslate-gui`
(GPL-3.0-only; the `translate-ui::panel` window through a `PanelHost`, the
settings window and the `panel` socket). Their dependency tree has `model`,
`translate`, `translate-cli`/`translate-ui`, `ui-common`, `storage` (paths and
the credential store) and GPUI; it has no `irc-core`, `app`, `upload`, `media`
or `ui`. They share the daemon's destination and the model directory with
CayenChat and have a settings file and a `panel` socket of their own.

`copy_helper.rs` of `translate-ui` (with `copy_helper/macos.rs` and
`copy_helper/windows.rs`) is `copy-helper`, the clipboard watcher that
Cayenslate (`cayenslate-gui copy-helper`) starts as a child process (#1179,
D102, D131): it hands the text to Cayenslate's door only, and one helper of the
user watches at a time (a lock file). With `--resident` it outlives the window
and starts at login (`cayenslate-gui`'s `background`, D136); the login
registration calls both products use are `ui-common`'s `login_item`. The
clipboard of each system is a
`Source`, and no content is read before a double copy. That decision is
`DoubleCopy` on macOS (two changes of the clipboard's count within 500 ms) and
`DoubleCtrlC` (`copy_helper/ctrl_c.rs`, #1271) on Windows (two changes with
Ctrl and C down, C let go between them), neither of which calls the system. With a key of the user's own (`--key`; `copy_helper/hotkey.rs` turns it into each system's key code) the helper registers a global hotkey instead and reads the text at each press.

### app

Application state and orchestration: conversations, per-view selection and unread state, commands, event routing, network lifecycle, and services.

Must not contain rendering code, and depends on neither `irc-core` nor
`storage`: `runtime` joins it to them.

The state `AppState` publishes to the UI (connection status, conversations,
logs, participants, selection) names no protocol stage or notation and no
host facility (credentials, connection handles, paths, settings, wire or
storage formats) (#1503). A backend's adapter translates on the way in:

- `ConnectionStatus` is `Connecting`, `SigningIn`, `Online` or
  `Disconnected` with a text to show (IRC: `SigningIn` is registration,
  `Online` is after `001`).
- `Conversation::mode_label` is shown as it is; the adapter writes its own
  notation (IRC: `irc-core` sends `+nt`).
- `Member` carries the display name, the rank mark to show before it and
  whether it is listed with the operators; `ConversationKind::Private` has a
  peer key the adapter folded.
- `AppState::name_rule` is how the network compares names, a
  `model::names::NameRule` the backend supplies (IRC: `irc-core` converts
  `CASEMAPPING`). `app` chooses no protocol's default.

What a backend reports changes that state through one entry,
`AppState::apply(network, events::RoutedEvent, &EventContext) -> Vec<events::Effect>`
(#1504). It runs nothing itself:

- The IRC adapter translates each protocol event. `runtime::events` reads
  protocol syntax (CTCP ACTION, formatting codes, what mentions us) and builds
  the events; each host supplies the wording in the user's language and keeps
  what needs it (`ui`'s `irc_events.rs` on desktop). Events that change no
  conversation stay in the host (WHOIS replies, our own avatar, `FILEHOST`, a
  rejected command).
- `apply` updates conversations, server logs, members, unread and highlight
  marks, and what one network's events depend on (`events::NetworkSession`:
  our nickname, user accounts, joins and sent messages waiting for an answer).
- What only the host can do comes back as effects, carried out in order:
  write conversation-log lines, show a desktop notification, hold or release
  our own message's log line, drop UI state of a member or channel that is
  gone, catch the window up with a channel a typed join selected.
- The host passes what decides effects with each call (`EventContext`: the
  notification rules and whether the window is in front of the user).

A connection that the host starts has its own operations, because no backend
reports it yet: `connection_pending` (announced, nothing to connect with yet),
`connection_starting` (forgets the previous connection, and with `Restart`
starts the conversations and logs again; `runtime::start::begin` calls it) and
`connection_not_started` (given up). The first and the last do nothing to a
connection that reached the server's sign-in, so announcing and giving up
cannot end one without what `apply` does at its end. Hosts have no
other way to set the connection status, and the steps a backend's events
drive (roster, delivery results, history, avatars) are not public: they go
through `apply`. Fixtures that need them use the `test-support` feature. A
line that only adds to the server log or a conversation is still written
directly (`append_server_message`, `append_conversation_activity`), as it has
no other state to keep in step.

What the user asks for goes through the other entry,
`AppState::dispatch(Command) -> Vec<commands::Effect>` (#1505), which also runs
nothing itself:

- A command is an operation that reads or changes `AppState`: selecting and
  navigating, moving conversations, channel groups, opening and closing a
  private conversation, removing a channel, sending text to the selected
  conversation, and what a typed `/join` selects.
- What only the host can do comes back as effects: show a line, follow an
  unread channel just opened, save the tree's layout, drop UI state of a
  conversation that is gone, send a message, say why nothing was done. The
  window is the adapter that carries them out (`ChatWindow::carry_out`, and
  the callers that hold the draft or the window); focus, the title and menus
  are its own.
- `runtime::input_history` keeps the sent drafts of one editor and filters
  credentials. The host passes the private peer at send time. The local
  `/help` and `/charset` parsers live in `runtime`. The host displays the
  result and persists changes. `runtime::send::typed` resolves the view's
  network and the IRC destination at submission. It returns a plain JOIN
  for the host to look up stored keys. `runtime::send::paste` sends literal
  lines to the original network and conversation after confirmation.
  Both use the adapter's current spelling and keep the ID for the echo.
- `runtime::reply_guess::ReplyGuess` guesses, from the elapsed time and the
  command name only, whether a 417 or 400 answers something the user just
  said (D063). A host that wants this holds one, records its sends and asks
  per reply; it is not part of `Session`.

When a connection is retried, watched and given up is decided by
`app::lifecycle::Lifecycle` (#1506), one per server, which each host's
`runtime::Session` holds next to the `Connection` (`ui` names that type
`ServerSession`). It is not part of `AppState`, which
holds nothing about the host's connections. It reads no clock and opens
nothing:

- The host reports what happened (a connection started, the transport
  answered, registration, a lost or closed connection, Disconnect, sleep,
  wake-up, a timer that came due) and carries out the answer: start a timer
  for the given time, connect again, report a stalled opening, end the
  connection, quit for sleep or check that the server is there.
- The waits (retries after 3, 6, 12, 24, then 30 s; stall reports 5 and 15 s
  after a connection starts) are its own. Both hosts use
  `Session::timer_wait` for a `StartTimer` effect and ask the returned
  `TimerWait` for the remaining duration when the task starts. A stall
  counts from the actual connection start, even if the task was delayed.
  Pass the timer back to `Session::timer_due` after the wait. Timers are
  never cancelled.
- Hosts with OS sleep notifications call `Session::prepare_for_sleep` on
  each network before waiting on the workers under one shared deadline.
  On wake, follow `Lifecycle::wake`. Reconnect only when requested and
  use `Session::registered` for a liveness check on an existing connection.
- Two numbers make late results stale. The **generation** numbers the current
  connection: the event pump, the stall timers, channel-key reads and writes
  and the FILEHOST confirmation compare it, so every path that changes the
  destination (host, port or TLS) must go through `close` or `connecting`.
  The **attempt** numbers what leads to the next connection: a scheduled
  retry and a credential-store read for a reconnect are stale after a newer
  attempt, Disconnect, Connect, Reconnect or a sleep that holds the retry or
  the read.

Making connections, preparing their configuration and reading stored
credentials are `runtime`'s, not `app`'s; what each host keeps is listed under
[Shared presentation state and host boundary](#shared-presentation-state-and-host-boundary-d126).

### runtime

The GPUI-free host layer between `app` and `irc-core` (D134): saved settings
and credentials into connection configurations, sessions, IRC events into
`app` events, sending, conversation logs. It draws nothing and owns no
executor or wording; `ui` and `headless` supply those. Its operations are
described under
[Shared presentation state and host boundary](#shared-presentation-state-and-host-boundary-d126).

### headless, webui-server, panes and webui

See [Embedded interactive host](#embedded-interactive-host),
[Headless host](#headless-host-1721),
[Local read-only WebUI HTTP service](#local-read-only-webui-http-service-1570)
and [Browser screen](#browser-screen-1386).

### ui-common

Reusable GPUI presentation primitives shared by CayenChat and Cayenslate
(D127). It owns generic dialog frames and buttons, common theme tokens, locale
catalog loading and placeholder formatting, list navigation, the list of
measured rows, pane splitters, the key recorder, the login registration (D136),
keeping the focused field of a settings page visible (`focus_reveal`,
`page_focus`), and the reusable `TextInput`, including text editing, selection, wrapping and GPUI IME
handling. Product adapters provide their own
bundled English and Japanese catalogs, locale directories, and mapping from
saved language preferences to `UiLanguage`. Locale directories are tried in
order until both reading and JSON parsing succeed; missing keys fall back only
to that product's bundled catalogs. The reverse lookup uses the same catalogs.
With the `about` feature (the desktop products, not the browser screen) it also
holds the About window (`about`, #2135): the layout, the build rows, "Copy Info"
and the OS version. A product gives its texts and rows and an `AboutHost` for
what its windows do their own way. The report is the rows with the OS, CPU and
display server, so a product puts into a row only what may leave the computer.

This crate depends on `model` only for protocol-independent Japanese phrase
selection and has no dependency on `app`, `storage`, IRC, or upload.

#### IME key handling (#1430, #1635)

For ordinary editing, follow the platform's text navigation and selection
bindings. During composition, let the platform input system interpret keys
according to the user's IME settings. For example, Mozc's MS-IME and ATOK
keymaps swap the roles of Left/Right and Shift+Left/Right for moving between
segments and changing their length. Preserve the modifiers and never swap
these actions in the application.

A key consumed by the input method must not also move the editor selection,
trigger a shortcut or send a message. Handle keys the input system passes
back through normal dispatch. Render the preedit text and highlight the target
segment reported by the input system. When there is no target segment, show
the reported caret position when available. Do not infer the segment or
caret from the key pressed.

On X11, XIM supplies both feedback ranges and a caret in `PreeditDraw`. Keep
the feedback range when it identifies a target; otherwise pass a nonnegative
caret within the preedit's character count as a collapsed selection through
the existing UTF-16 input-handler path. An XIM provider may report a synthetic
caret: IBus 1.5.32's XIM bridge reports the preedit length rather than its
internal caret, so consuming that value does not fix caret movement for that
provider. Do not infer movement from key events or apply a second editor move.

When checking a conversion regression, compare the same input sequence in
another editor using the same IME and keymap. Check both segment movement
and resizing, then confirm that accepting the conversion commits the text
once and leaves it in the draft.

### ui

GPUI desktop interface, the CayenChat application. Chat panes shared with the
browser are in `panes`, and translation views in `translate-ui`.

Consumes application state and emits application commands. Protocol details should not leak into UI components unless they are genuinely user-visible IRC concepts.

`ui` maps storage language settings and CayenChat's locale search paths to
`ui-common::localization::Catalog`, while retaining the generated typed message
keys. The chat uses `ui_common::TextInput` directly. Nickname completion
supplies its IRC token range and candidates from the host; the shared editor
only cycles and replaces them. Attachment handling, Amazon link shortening,
multiline-paste confirmation and inserted-link spacing remain chat behavior
supplied through focused editor hooks such as `input::PasteHooks`. The host
explicitly enables the upload menu for message drafts. Settings fields resolve
the current host palette and native input metrics at render time, so retained
fields follow appearance changes. `ui::input` supplies localized context-menu
labels and maps the shared key table to the settings Kit's actions; there is no host wrapper
around the whole input component. The failed-link wording comes from
`failure_reason::localized`.
Native checkbox rows remain a thin adapter around the shared dialog buttons and
frames.

Choosing files, folders and save destinations goes through one entry, `file_dialog` (D112). It handles a system chooser that could not be opened (on Linux and FreeBSD by asking for the path, `path_entry`), so callers only learn whether something was chosen. `clippy.toml` disallows GPUI's own path prompts elsewhere. A chosen save destination that is written in place (theme export, the debug log) is opened through `file_dialog::open_regular`, which refuses anything but a regular file from the opened handle and never waits on a FIFO; the path entry's own check is only early feedback (#1350). An attachment (image or file) is opened through it too, so a file swapped for a FIFO after the reader's own check is refused instead of leaving the read waiting for a writer (#1450). So is a theme file being imported and a wallpaper read into an exported theme (#1454).

## Event flow

Prefer message passing over shared mutable state.

```text
network tasks
    |
    v
IRC events
    |
    v
application state
    |
    v
GPUI rendering

GPUI actions
    |
    v
application commands
    |
    v
network tasks
```

`irc-core` exposes IRC events through `Event`, whose payload is grouped into
connection, channel, roster, message, history, metadata, WHOIS and diagnostic
enums. The protocol adapter translates those groups into application events.

Tokio is a likely runtime for networking, but the integration strategy should be validated against current GPUI behavior before being treated as final.

## Untrusted values and their sinks

Values from IRC servers and other users, fetched URLs and images, and files
read from disk (settings, imports, logs) are made safe **at the sink**: right
before they are written to the socket, put into a file path or file, drawn,
or handed to the OS. Earlier checks stay where they give a clearer error
(validating a channel name when it is typed, refusing an import), but a sink
never relies on them, or on a value having been checked when it was loaded.
Each sink has one gate that every path goes through, and applying a gate
twice gives the same result. A new sink, or a new path to an existing one,
goes through its gate; a change that cannot should say why.

| Sink | Gate | Status |
| --- | --- | --- |
| IRC socket: every line written | One check of the whole line in `LineCodec::encode`, just before the socket (no CR, LF or NUL before the final CRLF); the per-command validators (`checked_command`, `validate_message_text`, `valid_channel`, ...) give the errors | Done (#554) |
| Log file paths | `storage::chatlog::path_component` (Windows reserved names include `CONIN$`, `CONOUT$`, `COM¹`–`COM³`, `LPT¹`–`LPT³`) | Done (#553) |
| Log file contents | The line escaping in `storage::chatlog` (controls, bidirectional controls) | Done |
| Retained lines: messages, topics, server lines | `app::new_message` (and the topic and edit paths): bidirectional controls become U+200B, of the same length, so offsets for links and selection hold. It is the only way a retained line is built | Done |
| Names drawn in the app (nicknames, channel and server names, WHOIS fields) | `model::display::neutralize_bidi` at each draw site; server labels (display name or reported name) come already neutralized from `ChatWindow::network_label` (#1535) | Done, per site |
| Connection status rows (server-provided disconnection reasons) | `model::display::neutralize_bidi` on the formatted row text | Done (#689) |
| Settings window auto-join summary (channel names from an imported settings file) | `model::display::neutralize_bidi` on each name (#715) | Done |
| Accessible names of the auto-join list's checkboxes (typed or imported channel names) | `model::display::shown_line(name, Some(100))` where the name is built (#1237) | Done |
| Dialogs, desktop notifications, window title | `model::display::os_title` / `os_body` (bidirectional and other controls, IRC formatting, length): every `Window::prompt` and `set_window_title` goes through `ui::os_text`, notifications through `Notifier::show`; Linux notification markup is also escaped there. Clippy enforces the gates: `clippy.toml` disallows `Window::prompt`, `Window::set_window_title` and `Notification::show`, and only `os_text.rs` and `notifier.rs` allow them | Done (#558) |
| One line of untrusted text drawn in the app | `model::display::shown_line(text, limit)`: controls become spaces, bidirectional controls U+200B, optional cut ending in `…`. Used by the rows below and by `ctcp::plain` (after `strip_formatting`) for the server log | Done (#1038) |
| WebUI snapshot log lines | `panes::log::MessageLine` in bounded mode applies `strip_formatting` then `shown_line` (1,024 characters) as a visible row is drawn. Senders use `shown_line` (256 characters). The browser also limits the topic and channel/member labels at display time. | Done (#1571) |
| Settings import and result dialogs | Imported server values and result lines (including refusal errors) are sanitized and bounded when drawn (`settings_transfer`, through `shown_line`) | Done (#552, #691) |
| Avatar settings status and feedback lines (server `FAIL METADATA`, upload service errors) | `ircv3_settings::feedback_line` (`shown_line`) on the failure text in `outcome_text` and where `avatar_feedback` is drawn; `upload::http::display_message` is `shown_line` with a limit | Done (#714) |
| Theme names (`.cayentheme` files, the theme library index) drawn on the Appearance tab | `storage::theme_file::clean_theme_name` on import and in `library_list` (an empty name drops the entry); `model::display::neutralize_bidi` where the name is drawn (#962) | Done |
| Fetched URLs (previews, avatars) | `media::policy::check_request` on every request and redirect, and the resolver's public-address filter | Done |
| Images sent to a public image host (the user's own files: Exif location, capture time, device, file name) | `upload::http::multipart`: for `ProviderInfo::public_image_host`, `upload::prepare` (which strips whatever is asked) and the name `image.<ext>`; an image that cannot be stripped is not sent | Done (#1279) |
| Images sent to FILEHOST (the user's own files: the same metadata) | `upload::prepare`: the only maker of the `Prepared` that `ExternalUploader::upload` takes, with a required `ImageMetadata`; with `Remove` an image that cannot be stripped is not sent, `Keep` (the confirmation's switch, this upload alone) sends the original | Done (#1831) |
| Links opened | `app::links::find` (`http`/`https` only), opened by the OS without a shell | Done |
| Localized text with values | `localization::fill`: one pass, values never read as placeholders | Done |
| Translations of messages (model output, experimental) | `model::display::strip_formatting` then `shown_line(text, Some(1000))` where the row is drawn (`translation.rs`); the input is the message text with formatting removed, tokenized without special tokens (`translate::prompt`) | Done (#1162) |
| Translation typed into the "translate and send" dialog | Reduced to one plain line (`strip_formatting`) when put in the field; refused when it starts with `/`; sent through `send_text`, the draft's own gate (`translate_dialog.rs`, D099) | Done (#1167) |
| Translation in the translation window (several lines, experimental) | Each line of the model's answer through `display::shown_line` (`translate_pair.rs`); the original is the user's own text, tokenized without special tokens (`translate::prompt`); nothing reaches IRC from it | Done (#1171, D100) |
| Text from other programs over the translation socket / `cayenslate` standard input (experimental) | Over 2000 bytes, not UTF-8 or empty is refused before the model sees it (`translate::ipc`); only the owner can connect (0700 directory and 0600 socket, or a pipe limited to the user's SID); nothing else is sent to the model; the translation goes to the terminal through `display::terminal_text` (controls, formatting codes and bidi controls removed, not cut), to the window through `translate_pair::shown_lines`; stderr diagnostics use the same terminal gate and replace remaining line breaks with spaces so argument text cannot add lines | Done (#1179, #1663; D102) |
| External translation server (address from a product's and the service's settings file, its answers; D131: the daemon asks it) | The address through `translate::openai::check_server_url` in `OpenAiBackend` itself (`https`, `http` only to this computer, no user name, query or fragment): anything else sends nothing; the settings window and the chat window use the same check only to say why. The daemon sends only to an address that is both its own and the one the product's request allows, and the API key only to the address stored with it in the credential store (`storage::translation_key_for`). Answers are checked and bounded in `OpenAiBackend::translate` and drawn through the same gates as the local model's (D116, D117) | Done (#1390) |
| Clipboard | Copies use the retained text and `sender_prefix`; the connection diagnostics are server log lines and copy as such. Windows paste reads only `GlobalSize` bytes, requires an in-range UTF-16 NUL and an even, nonzero length, and caps text and metadata at 16 MiB | Done (#683) |

## Platform boundary

macOS and Windows are equal primary targets.

Platform-specific behavior should sit behind narrow interfaces. Do not introduce a macOS-only assumption into core or application state for convenience.

Linux and FreeBSD share GPUI's X11/Wayland platform and the XDG desktop. The `ui` crate's `build.rs` sets `cfg(unix_desktop)` on exactly those two systems (`CARGO_CFG_TARGET_OS` is `linux` or `freebsd`), and the code uses it for everything that belongs to that desktop: GPUI's `wayland`/`x11` features, the key bindings, the SIGTERM handling, login autostart, `.desktop`, the display server choice, the GTK Emacs key theme, the language lookup and settings reset. When GPUI gains another such OS, change `build.rs` and the `[target.'cfg(any(target_os = "linux", target_os = "freebsd"))']` table in `crates/ui/Cargo.toml`, which cannot use a custom cfg and repeats the list. What depends on a Linux-only mechanism keeps `target_os = "linux"`: the logind sleep notice and its `zbus` dependency (FreeBSD takes the "other OS" path of `wake.rs`). The core crates keep their `unix` / `not(macos)` conditions, which already cover FreeBSD. CI checks that FreeBSD builds, and an x86_64 package is published (`spec/development.md`), but only testers check it on a real FreeBSD. OpenBSD and NetBSD are out of scope (GPUI has no port).

## UI structure

The initial UI should be structurally close to a traditional desktop IRC client:

```text
+--------------------------------------+--------------------+
| channel log                          | member list        |
|                                      |                    |
|--------------------------------------|--------------------|
| draft input                          | channel tree       |
|--------------------------------------|                    |
| combined log                         |                    |
+--------------------------------------+--------------------+
```

The panes have fixed names, following LimeChat's terms (issue #899). Code (`ChatPanes`,
`PaneColors`), element ids and key contexts, saved settings keys, the settings
window and these specifications all use them:

| Name | Meaning | Code |
|---|---|---|
| channel tree | The list of servers and channels (queries included); where the selection is made | `ChannelTree`, `channel-tree-pane` |
| channel log | The conversation log of the selected channel; the server log of the selected server when a server is selected, in the same place | `LogPane`, `ChannelLog`, `channel-log` |
| server log | The communication and system log of the selected server (network) | the channel log pane while a server is selected |
| combined log | New lines of every conversation except the selected one, mixed in time order with the system lines of all networks (LimeChat's all-log; like it, it leaves out the active channel by default) | `CombinedLog`, `combined-log` |
| member list | The participants of the selected channel | `MemberList`, `member-list-pane` |

Saved keys that carried the former names (`main_log_*`, `sub_log_*`,
`member_font`, `channel_font`) are still read and are written with the new
names. Do not call these panes subwindow, main log, user list or log window.

The channel log, combined log, member list and channel tree are the four
information panes. The left logs stack around the draft input; the right side
stacks the member list over the channel tree. The combined log shows messages from conversations
other than the selected one, with a direct jump to the source conversation. Its
channel/server labels are single-line and ellipsize within their column. Channel
messages have an application arrival sequence and an ordering instant
(`Message::ordered_at`). The combined log, unlike each conversation's own log,
is in time order: rows are sorted by `(ordered_at, sequence)`, so history that
arrives late for one conversation stays above what others already said, and
lines of the same instant keep arrival order. The newest 1,000 rows are chosen
by the same order, over all other conversations and the system lines, so late
history never pushes out newer lines. `ordered_at` is the full date and time:
the source's `server-time` when there is one, but never later than the receipt
time (a fast or wrong clock must not pin a line at the end); a line without a
usable source time uses its receipt time. That covers untagged messages, our own
unconfirmed lines, activity and system lines (they carry no source time), and
also an untimed line inside requested history, which therefore appears where it
was received, not beside its neighbours in the reply. Nothing is renumbered:
the sequence stays the line's identity (jump, search, notified lines). A
conversation log that is not already in this order is sorted once per change of
that conversation (`CombinedOrders`), and the rows are a merge of the newest
ends. Channel activity (JOIN, PART, QUIT, NICK and MODE) shares
the channel arrival sequence, renders in English as a timestamped line without
a nickname regardless of the UI language, does not mark the channel
unread, and appears in its channel's log and, while that channel is not selected,
in the combined log. QUIT and NICK (ours included) are logged only in channels whose last
published roster contained the nickname. Activity text uses configurable green (`#007D00`) by
default. A channel message is laid out as `time | [avatar] | nick: text`: the time is
its own monospaced column and the nickname (nickname color, no fixed or
right-aligned column) flows into one `StyledText` with the text, so wrapped
lines return to the left of the text column and long nicknames wrap naturally.
URL, highlight and selection offsets, and copy, refer to the text only; a click
or drag starting on the nickname maps to the text start. The Appearance
setting `reiwa_mode` (Reiwa mode, off by default; the former key
`header_line_messages` is still read) instead draws the avatar two lines tall
at the left, with `nick time` on the first line and the text on the second; the
time is not a column there. The whole message is one row element, so the
alternating row background covers both lines. In a channel log, a plain
message right below a plain message of the same sender (the network's case
mapping; not across local midnight when both have a `timestamp`)
continues it (`reiwa_group::lead`): in the same minute it shows the text
alone, in another minute the time in the avatar's column, and the text starts
at the same x in every case (the column is as wide as a time, `TIME_WIDTH`,
with or without avatars).
A NOTICE continues a NOTICE of the same sender in the same way (same rules,
same NOTICE colour); a plain message and a NOTICE never join, in either
direction. Activity, action and failed lines end a group. This is derived from
the line above at draw time, never stored; `LogList::sync_shaped` gets the
lead of each row, so a kept row whose lead changed (older history inserted
above or in the middle, a trimmed head, an updated time) has its measured
height forgotten. The leads are cached and derived again only when the channel,
its `Conversation::revision` (grown by every change of its lines or name) or
the case mapping changes, not on a plain redraw. Activity lines
keep the compact single-line form in both layouts. The combined log always uses
the default flow, `time | channel [network] nick: text` with the full channel and
network names in the nickname color and no fixed channel column (the
former `sub_log_name_width` setting is gone and ignored when read); the
former `wrap_long_nicknames` setting is gone and ignored when read. The
channel log keeps separate scroll positions for each server or
channel (selecting an unread conversation can jump to the bottom, D064), and both left logs follow incoming messages while at the bottom. User scrolling pauses follow mode
until the bottom is reached again, including during initial IRC history bursts.
Both logs, the member list and the channel tree are virtualized (GPUI `list` /
`uniform_list`), so
each redraw lays out only rows near the viewport. GPUI re-renders the whole chat
window whenever the draft input changes, so rebuilding every retained line made
typing, IME composition and channel switching slow, most visibly on Linux. The
two logs, the member list and the channel tree are therefore separate views drawn
with `AnyView::cached`: a keystroke redraws only the window shell and the input,
while each pane reuses its previous layout and paint. Each of the four
controllers observes `AppState` directly (D138). The desktop notifies this
entity for display changes from IRC events, commands, server and layout
settings, connection attempts and timers. Subscription bookkeeping and
polling in `webui` stay silent. Scroll and hover state notify the pane directly.
`panes::input::InputPane` draws either the active `TextInput` with optional
upload controls or a read-only notice. The latter has no editor, file drop
handler or send action. On desktop the GPUI entity `DraftInput` in
`ui/src/draft_input.rs` owns the per-selection editors, their editing and
focus state, the bounded sent-message history, and paste events. It reads
the live selection for its `ViewId` when sending, recalling history or binding
an input handler. It does not mirror the selection at window paint time.
The window handles draft events after the editor update, without waiting
for a render. A multiline paste uses the originating editor's conversation.
Clipboard attachments are accepted only while that editor is still selected.
`ChatWindow` supplies the existing editor for the current `app::Selection` and owns send
settings, action routing and the IRC boundary. Ordinary messages still pass
through `app::Command::SendText` before the host carries out its effect. The
input entity emits a send request with its selection, text and notice flag; the
window drops it if that selection is no longer current, then routes it through
`app::Command::SendText`. Local and slash commands keep their existing handling
in the window. Target selection remains an `app::Command` handled by the parent
state. The input entity has no IRC or network dependency.
`DraftInput` creates and subscribes to all draft editors through the same
path at startup and when conversations are added. It also binds input from
the log, member list and channel tree to the draft shown when the handler
was registered (D040). The window chooses the panes and the selection.
On X11, GPUI captures a weak input target for an editor at key press (D114).
`PaneInput` checks that the same draft still belongs to the conversation.
A late commit stays with the original editor, but focus can follow it only
while the same conversation is selected and the source pane still has focus.
This check also covers a switch before the next paint.
`TextInput` can use the original selection for a delayed edit while its
content revision matches. Subsequent edits follow the live marked range or
caret. A field that lost focus accepts late commits and ignores late
preedit draws. XIM retains the target and protocol state without copying
the draft.
The two logs have independent state (#1507, `ui` `log_view.rs`).
Each cached `LogPane` observes its own desktop controller.
`ChannelLog` keeps the scroll positions, the text selection, the URL hover, the
jump emphasis and the row caches, `CombinedLog` its list and rows. A change of
that state (a selection drag, a hover, the emphasis fading, a finished preview,
a scroll) notifies only that view, so the other panes stay cached. The channel
log reads the selection and messages directly from the shared entity both
when synchronizing the list and when resolving a visible row. It synchronizes
before drawing, search jumps, revealing a message and scrolling to the end.
The list keys need no rescan while the selection, revision, status row and
Reiwa grouping rule match the previous sync and the list still exists.
The channel log compares `ChannelData` on state notifications. The desktop
binding compares only `ChannelOptions` on window notifications (auto phrase,
open menu and wallpaper). Its callback supplies `ChannelDraw` once per draw,
including the display settings, status label, localizer, search highlights
and avatar preferences. Neither the log nor its rows require a window
controller. The search bar
shares its compiled query and reveal target. Each virtual row computes only
its own matches. The channel log owns the bounded `ReceivedTranslations`
and reads results by conversation and sequence. The window coordinates
translation settings, requests and cancellation. The combined log borrows
conversation and system lines directly from the same state. It checks the
row key before displaying a line. Double clicks report the server or the
conversation and sequence to the window, which handles navigation.
The window resolves the channel log's appearance (the channel's own colors
over the theme, fonts, row options) and its wallpaper once per draw of the log
(`channel_log_style`); the rows, the background and the filler below a short
log share that one `LogStyle`, and no row reads them from the window.
The combined log receives the style and wallpaper shared with its frame.
The host supplies server labels at startup and on server settings changes.
It handles navigation from double clicks. The same `LogPane` can draw this
source without a window controller.
The channel log prepares inputs for one visible row at a time. A list callback
checks its selection, log revision and leading status row before borrowing a
message and its predecessor from `ChatState`. Server logs stay local and use
the last sequence as their revision. A stale callback draws no row. Its message
and server row renderers borrow the message without receiving the window.
Only the row being revealed reports a painted position to the search bar.
The channel log maps search ranges through URL shortening and character
reference decoding before adding the sender prefix for that measurement.

The channel log and member list build virtual rows without reading
`ChatWindow`. Both panes and the host use the same
`Entity<avatar_diagnostics::UserLog>` for tracking avatar requests and
`avatars::AvatarRows` for thumbnail lookup, default icons and texture
release. Each pane reports its redraw directly to that cache.
When a row makes the queue nonempty the pane emits `avatars::Queued` after
the read ends. The window starts loads under the shared media limit and
owns the original downloads, WHOIS diagnostics and retry timer.
The bounded queue may drop a request before it starts. When a load finishes
with the queue empty, the window redraws a pane whose last draw asked for an
image the cache no longer knows, so it asks again.
The channel log emits `ChannelLogEvent` when the user presses the translation
button, closes a translation or retries a preview. Events identify the drawn
message by its conversation and sequence. The window handles them after the
log update, so it can invalidate the affected row's measured height.
The log's jump-to-latest button emits one too, naming the log it was drawn
for; the window drops it if another log is selected by then or a dialog is
open. The scroll itself is `ChannelLog::scroll_to_latest` (D065).
A notification of the window alone redraws no log,
because much of what notifies it (menus, the member selection, GPUI's hover
over the window's own elements) shows in none. A log redraws when what it
compares with its last draw differs, and each value is of what that log shows
alone. The channel tree is its own `ChannelTree` entity (#1508): it owns the
virtual list, row projection, reveal position, drag feedback and group-name
input. It observes app state and the theme. The desktop binding in
`ChatWindow::new_channel_tree` observes the window and supplies server
labels, status tips, folding, joined spelling and fonts. A synchronous
callback carries each action with the current GPUI window so focus changes
stay in the input event. A deferred comparison coalesces notifications. The tree
uses the same projection for drawing and keyboard navigation, with selection,
unread and highlight marks taken from its own `ViewId`, including on folded
headings. Shared `panes::tree` still owns row order, keys, list synchronization
and drawing the common rows. Selection, folding, moving and
group changes go through the chat window's existing command or saved-layout
paths. The channel log tracks the selection, the selected
conversation's revision (or the newest line of the selected server's log), the
own nickname, connection status and name rule of its network in `ChannelData`.
`ChannelOptions` tracks automatic phrase breaks, the open log menu and
the wallpaper picture. The
combined log compares `CombinedSource` for its own `ViewId`. It excludes the
selected conversation, counts remaining nonempty conversations, and checks
their maximum revision and the length and latest sequence of the system log.
Removing an older log changes the count. Adding a line advances the shared
revision clock even when the line is historical. The first change invalidates
the combined rows. The pane merges the latest state once when preparing
the next draw, even if several batches arrived. Typing in the selected
channel requires no merge. Other row inputs ask for a redraw where they
change, with `ChatWindow::redraw_logs` (appearance) or
`redraw_channel_log` (search, translation, avatar pictures and avatar
metadata/reset events affecting displayed rows). Avatar metadata and resets
are matched against the nicknames of rows laid out in the last drawn frame;
completion and retry are matched against the avatar sources requested by
those rows. Thus off-screen history and roster entries do not wake a pane,
while a visible row without an avatar can still receive a new one. **A new input of
a log row needs one of the two**, or the row stays stale. A log is leased while
it builds rows, so nothing reached from there may read or update it through the
chat window.
The member list is its own `MemberList` entity (#1509, `ui` `member_list.rs`):
it owns the virtual list's scroll position, the chosen members and the member
context menu (the popup itself is drawn by the chat window, above the panes).
The list reads participants from the shared `AppState` entity. Like the
channel log it receives `AvatarDraw` for one draw and needs no window
borrow to build virtual rows. The list uses current avatars, the log looks
up avatars at the message sequence. On a state notification the list compares
`MemberData` for its `ViewId` with the last draw. It borrows the conversation
ID, member revision, private peer's display name, network, own nickname and
name rule, keeping an owned copy only when it draws. Selection and menu changes
notify the list directly. The toolbar observes both the list and the window
so WHOIS follows mouse selection even without a window notification.
A departure or session end clears the affected
selection synchronously, even if a nickname is reused before the next draw.
Avatar metadata and resets affecting visible rows still invalidate the list
directly. When an avatar load succeeds or fails, its source is
matched against sources requested by the last drawn member rows. A retry timer
notifies only panes with visible rows for due sources.
The channel log records the rows supplied by its virtual list, including every
row laid out when following the tail; it does not infer visibility from the
logical scroll anchor. The uniform member list's measurement pass is excluded
from its recorded avatar inputs.
Cache releases use the image ID recorded by each pane when it draws the image.
Only panes whose current cached draw references that ID are notified, and the
atlas entry is dropped from the chat window after those panes redraw, including
when the row has since scrolled off screen.
Applying server settings notifies the list when the selected network's avatar
setting or displayed saved avatar URL changes. The list handles left clicks
and emits a `MenuRequest` on right clicks. The host checks that the row still
shows the same nickname in the same conversation before opening the menu.
GPUI redraws every view, cached or not, after `window.refresh()`, which it
calls itself when the focus moves and when a mouse button goes down or up on a
clickable element. So a click still redraws the logs; this is not something a
view's subscription can change.
GPUI still reshapes rows it did not draw in the previous frame; on Linux the
vendored GPUI caches cosmic-text shaping per word (bounded) so a switch does not
pay full shaping cost for every newly visible line (issue #5). The
combined log shows the newest 1,000 lines across other channels. It is
rebuilt only when its source changes. Log lists
replace only the rows whose messages appeared or disappeared, so switching
channels keeps the measured heights of lines shown before and after. Channel
navigation commands are independent of GPUI. The UI binds macOS shortcuts from the
reference and platform-specific Windows/Linux alternatives; text editing remains
scoped to the focused draft; Up/Down there recall the last 20 sent drafts
(in memory only, shared by all conversations, but browsing ends when the
conversation changes). Commands that carry credentials (to the services
`irc-core::is_credential_service` names: NickServ, ChanServ, UserServ,
QuakeNet's Q, Undernet's X, GameSurge's AuthServ; `/oper`, `/pass`,
`/auth`, `/join` with a channel key, and `/raw` forms of those) and anything typed in a private
conversation with such a service are never kept. Ctrl+Tab / Ctrl+Shift+Tab visit unread channels only.
On macOS Cmd+[ / Cmd+] move to the previous / next channel and Cmd+Shift+[ /
Cmd+Shift+] to the previous / next server (decided in #72, which is the source
for shortcut design; Windows/Linux keys without arrows are still open there).
Cmd+{ / Cmd+} used to be the active-channel keys and are now the server keys;
active channels stay on Cmd+Up/Down and Cmd+Opt+Up/Down. The server keys are
bound as `cmd-{` / `cmd-}` because that is how GPUI's macOS backend reports
Cmd+Shift+[ / ] (the shifted character, with Shift cleared); the arrow-key
bindings remain for layouts where [ and ] need Option (German, for example).
The navigation shortcuts are named actions (`ui::shortcuts::ACTIONS`: id,
command, per-platform default keys). The `keybindings` setting (action id →
key, #114) replaces an action's keys; unknown actions and unusable keys (an
empty string, a chord, a bare letter, a modifier alone, and a combination that
types a character: Option+letter on macOS, Ctrl+Alt+letter on Windows, where it
is AltGr) are ignored, leaving the defaults. Clashes between what the user
changed and other actions or fixed shortcuts are logged at startup. A key is kept as GPUI reports it when pressed, which is not
always as it is typed (see `cmd-{` above). `shortcuts::conflicts` lists keys
that two actions, or an action and a fixed shortcut, would share, for the
editing UI (#118). `ui_common::key_recorder::record` (shared with Cayenslate, #1691) takes the next keystroke of the
application for itself (it reaches no shortcut and no text field) until its
subscription is dropped: a usable combination is returned as kept in settings,
Escape cancels (so Escape cannot be assigned), a bare character is refused, and
so is a combination that types a character (Option+letter on macOS,
Ctrl+Alt+letter on Windows, where it is AltGr);
keystrokes that are part of an IME composition pass through. `describe` turns a
kept key into a label in the order the shortcut tables use (Cmd, Ctrl, Opt,
Shift); a symbol is shown as the character that arrives (`Cmd+}` for `cmd-}`),
not mapped back to a key, which would be wrong on layouts that place symbols
differently (JIS).
The Keyboard tab of the settings window lists, below its channel-number and
draft-editing options, the actions with their current keys
(`ui::shortcut_settings`, #118; merged into the Keyboard tab by #591). Change records the next key pressed
(Escape cancels; a refused key keeps recording and says why; the recording ends
when the tab or the window is left, because it takes the keys of the whole
application; for an action with several keys it says the new key replaces them); Reset restores
one action, Reset all every action; a changed action is bold. Choosing an
action's only default again removes the override. A ⚠ tooltip warns of a key
shared with another action or a fixed shortcut, and of combinations better
avoided (`shortcuts::caution`: Ctrl+Opt on macOS may be taken by VoiceOver,
Ctrl+Alt on Windows/Linux by AltGr); nothing is blocked.
The performance measures above, the current resource bounds and the
measurement baseline are listed in `spec/performance.md`; keep them when
adding servers or media.

The window's position and size, whether it is maximized, and the pane sizes
are saved to `window.json` (D037) and restored at startup by
`ui::window_layout`, which fits the saved rectangle to the connected displays.

A newly opened settings window (#380) is placed by
`window_layout::secondary_bounds` on the chat window's display, on Windows and
macOS (`WindowOptions.display_id`): horizontally centered on the chat window,
48 px below its top (above it when that would leave the display), then moved
onto the whole display, not its work area. On Windows, `placement::place_native`
then moves the new window in physical pixels at the chat window's scale, since
GPUI converts with the scale of the display the HWND is first created on, and
fits its outer rectangle (frame and title bar, which only Windows knows) into
the work area of the monitor it is moved to (chosen from that rectangle, not from the HWND it was created on), shrinking it when larger (`fit_to_work_area`, #468). On Linux, GPUI cannot place windows,
so it keeps the usual centered place; work-area avoidance on macOS and Linux
is not done. An open settings window is
only raised. The quit question is drawn inside the chat window (`quit_dialog`).

Pane boundaries use `ui::splitter`: a thin handle that turns pointer drags
into a pane size within the owner's minimum and maximum, measured from where
the button went down (GPUI starts a drag only after a small movement). The
owner stores the size; the handle draws and measures nothing else. The chat
window uses it for the boundary between the left column and the right column
(members over channel tree; 160 px at least, and the left column keeps 160 px; the window itself shrinks to 320×240 and
panes clip below their comfortable sizes)
and for the one between the member list and the channel tree (80 px at least
each; an even split until first dragged). The boundary between the two logs
keeps its own handle, which also moves it with the pointer within limits and

`ui::scrollbar` draws a thin overlay scrollbar (GPUI has none) at the right
edge of a `relative` container. It reads and writes the scroll position of the
pane's own handle (`ListState`, or a `ScrollHandle` from `track_scroll`), shows
a thumb only while the content overflows, and supports dragging the thumb and
clicking the track to jump. The channel and combined logs, the member list, the
channel tree, the settings navigation and pane, and the WHOIS details and
channel menu use it. The font-choice drop-down in settings still has none.
The two logs sit inside a padded frame (`channel_look::FRAME_X`/`FRAME_Y`);
`log_scrollbar` moves their bar out over that padding, to the frame's outer
edge and full height. The strip is wider than the padding, so the rows' last
`channel_look::SCROLLBAR_OVERLAP` pixels are under it; anything drawn at a
row's right end leaves that much free.
resets on a double click. Sizes are saved and restored (D037).

`ui::color_picker::ColorPicker` is a saturation/brightness square, a hue bar
and a `#RRGGBB` field that follow each other (GPUI has no color picker). It
emits `ColorChanged` when the user picks or types a complete color;
`set_color` shows a color the owner changed without emitting. Greys keep the
hue the bar had. In the Appearance settings, the swatch beside each color
field opens one picker below its row (one at a time) together with the saved
palette: picking writes the field, typing in the field moves the picker, a
palette color is applied by a click and removed by a right-click, and "Save to
palette" adds the picked color (24 at most, no repeats). There the picker has
no `#RRGGBB` field of its own (the row has one) and closes when the settings
tab changes. A double click on a row's field selects its whole text
(`TextInput::select_all_on_double_click`, set only on these fields); other
inputs select the unit under the pointer (see Selection units). Each picker acts only
on its own drags: GPUI delivers a
drag's moves to every element that listens for that drag type, so the drag
carries the picker's entity id.

The visual treatment should follow `spec/project.md`: compact, direct, and Chocoa-like rather than resembling a modern consumer messenger.

## Current implementation

Workspace members use the `cayenchat-` package prefix (the Cayenslate crates
use `cayenslate`). Dependencies include `ui` / `headless -> runtime -> app ->
model`, `runtime -> irc-core` / `storage`, `ui -> panes -> ui-common -> model`,
`ui -> notify-rust`, `ui -> upload -> storage/model/media`,
`ui -> media -> model`, `storage -> keyring`, `upload -> ureq`,
`media -> ureq/url/image` and `irc-core -> irc-proto/Tokio/rustls`.
There are no dependency cycles. GPUI is used by `ui`, `ui-common`, `panes`,
`translate-ui`, `cayenslate-gui` and `webui`, never by the core crates
([License boundary](#license-boundary-d042)).

`irc-core::Connection` owns a dedicated current-thread Tokio runtime. It translates
the lines `irc-proto` parses into owned application events and accepts bounded outgoing
commands. TCP/TLS connection and registration do not block GPUI. Each connected
server has its own `Connection`, thread and runtime. The UI moves each
connection's `Events` stream into its own GPUI task that sleeps until the worker
sends something, applies up to 256 events per update to `app::AppState` for that
server's network, redraws, and yields between batches of a burst, so a busy
server cannot hold back another's lines beyond one batch. An earlier 50 ms poll handled at most 64
events per tick (about 640 incoming lines per second, since each line also
produces a wire diagnostic), delayed every line and woke 20 times a second while
idle.

The link to the server is `irc-core`'s own (#1465, `irc-core/src/transport.rs`;
the `irc` crate is no longer used). `Link` owns both halves of the socket: TCP,
TLS with rustls (the bundled and the system's roots; with verification off any
certificate, handshake signatures still checked), one `irc-proto` codec each
way, the `PONG` to the server's `PING`, a `PING` of its own every 180 s after
the MOTD that must be answered within 120 s, and the bounded outgoing queue
behind `Sender`. It moves only while the worker polls it for the next message.
To end a connection the worker queues `QUIT` and calls `Link::close`: write
what is queued, close the write side (with TLS `close_notify`, then FIN), read
and discard until the server closes, and only then drop the socket. The bytes
read there are not parsed, and reading goes on while writing, so a server
waiting for us to read cannot stall the write. The server closing is taken as
the end even before everything is written.

Registration and ISUPPORT are the worker's own state (#1464).
`irc-core/src/registration.rs` writes the opening
lines (CAP opening, `PASS`, `NICK`, `USER`), tracks the deadline and the refusal
and nickname retries, and joins the configured channels (with their keys) once,
at the first end of the MOTD. `irc-core/src/isupport.rs` holds what
`RPL_ISUPPORT` announced: `CASEMAPPING`, `CHANTYPES`, `PREFIX` and `CHANMODES`
(`-TOKEN` puts the default back). Both start from the defaults on each
connection. `CHANTYPES` is limited to `#&+!`, the types `irc-proto` reads as a
channel `MODE`; the default is `#&!`, and `Connection::is_channel` answers the UI
with the server's set, an empty one meaning no channel. That set decides what
received messages, member lists and channel state (the selected channel
included) are about. Words typed in slash commands and configured auto-join
names use the fixed `#&!` (`valid_channel`), so a `+` word is a part reason, a
topic or a mode string: select a `+` channel or use `/quote` to act on it. A
typed `/join +name` is sent as written, without a saved key. The keys given to
a connection may name any of the four types. Only the parameters of a 005
between our nickname and the trailing description are tokens, and their `\xHH`
escapes are read (ASCII only).

A typed raw line (`/mode`, `/names`, `/raw` and unknown commands) is split at
runs of ASCII spaces before `irc-proto` reads it, as the parser keeps the rest
of a line with many spaces as one parameter; a trailing `:` parameter is kept
as typed. The command name of such a line ends at the first ASCII space, as
for the parser, and must be letters only, so a full-width space or a tab after
it is refused with an error that does not quote the line (otherwise the
arguments would be part of the name and the transcript would not mask a
password). A `MODE` is written back from the parsed modes, so one whose mode
string holds a tab, a full-width space or another character that is not
printable ASCII is refused before sending.

The transcript hides a `JOIN` key even when the argument boundary was typed
wrong. A full-width space, a tab or an NBSP before the key makes it part of the
channel name, so a `JOIN` (sent or received) whose channel holds any whitespace
is shown as `JOIN [redacted]`, as is one with too many arguments to be parsed.
The line is still sent: such characters are allowed in a channel name. A server
that accepts it repeats the name in other lines, which are not masked.

`PREFIX` pairs role letters with `NAMES` symbols and gives their order; without
it `NAMES` symbols are read as `~&@%+` but only `o` and `v` are paired in a
`MODE`. A changed or withdrawn `PREFIX` publishes the member lists again and
re-judges our role for operator regain, so a promotion ends a pending rejoin.

The worker keeps who is in each joined channel itself (#1463): a
`MemberTable` (`irc-core/src/members.rs`) holds each channel's members with their
roles (`Ranks`, one bit per mode letter, so a NICK carries it over). Every line that changes a list reports the changes as `MemberChange`s
(`Joined`, `Left` for PART, KICK and QUIT, `Renamed`, `Role`) with its
`RosterEvent::ChannelActivity`; the whole list is published only at the end of a NAMES reply
(`RosterEvent::Names`, from `MemberTable::names_end`); the reply contains the members
that the application receives, not merely the table's completion flag. Our own
JOIN starts an empty table and our own PART or KICK
drops it with everything the stay had left in the presence index, so a rejoin
mixes in nothing old. The table holds at most 2,000 channels, 50,000 members
per channel and 100,000 in all, and charges 128 bytes plus the nickname twice
per member against 16 MiB per channel and 32 MiB in all (a NICK that
lengthens a name is charged too; leaving or a new NAMES list gives the bytes
back). A member past a limit is left out of the list, without ending the
connection; the channel's list is then marked truncated until its
next NAMES list, the regain logic does not take it for "alone" (a count of
one from a cut list must not trigger a PART and JOIN), and a NICK whose new
name no longer fits ends as a `MemberChange::Left` after the `Renamed`. A MODE changes a role only
when `CHANMODES` and `PREFIX` pair every argument (a line with a surplus
argument changes nothing); only the letters in `PREFIX` carry roles (at most
16). A member is reported as `model::Member`: the nickname, the symbol of the
highest role and whether that role is above voice (the member list's first
group), each apart, so no character of a nickname is ever read as a role.
The worker's `PresenceIndex` (`irc-core/src/presence.rs`, #71) answers which
joined memberships contain a user, fed from the table's changes and its
NAMES snapshots. It indexes users by nickname under the network's
`CaseMapping`, and keeps channel membership keyed by the own-JOIN spelling so
a late mapping change does not combine distinct joins. A `UserId` (a `u64` never reused in a
connection, never kept across connections) survives re-applied snapshots and NICK
(the NICK line moves the id); QUIT or leaving the last shared channel ends it, so a
returning nickname is a new presence. Only presence is held: accounts, metadata and
peer-avatar state stay in their own tables. Their shared-channel judgments (accounts'
ACCOUNT lookup, metadata's and peer avatars' lifecycle, peer avatars' speaker,
probe and reply checks) ask the index (`shares`, `in_channel`, `only_in`,
`channel_keys_of`) instead of scanning the published rosters, and so compare
channel names and nicknames the same way. Like the rosters, the index shows the
membership published before the line being handled.
Before a TLS connection, the core installs rustls's ring crypto provider as the
process default, so that it does not depend on which providers the dependency
graph enables.
The UI loads versioned preferences from the platform user configuration directory.
The reader accepts versions 11 through the current writer version on every OS;
versions 1–10 are rejected because they predate the supported pre-release
settings format and can contain plaintext passwords. Old or future versions
are rejected without rewriting the file and report the supported range and path.
Missing or invalid version fields instead suggest restoring a valid backup.
Settings opening stays blocked on a read error so defaults cannot overwrite
unreadable preferences. Before it later saves defaults, the UI tries to keep a
protected copy of a settings file that could not be loaded. Version 11 adds the credential
backend choice and image upload provider. Version 12 adds
notification preferences (enabled, mentions, keyword alerts, keywords and
private messages) and a highlight color to the light and dark pane colors;
older settings enable them all with no keywords. Version 13 moves the
nickname, username, channels, SASL account and startup connection into each
server profile (D017). Version 14 adds the image preview appearance setting,
off for new and migrated settings (D018). Version 15 adds per-server IRCv3
opt-ins (message tags and server timestamps), off for new and migrated
settings (D022); the later batch and metadata (avatar) opt-ins are new
fields of the same object without a version change, read as off when
absent, and so is the per-server `user_avatars` setting (D023; it was an
Appearance setting, copied into each server on load), as are the
peer avatar option and the per-server shared URL `peer_avatar_url` (D025),
and the Appearance `saved_colors` palette (up to 24 `#RRGGBB` colors; invalid
or repeated entries are dropped on load). `image_upload.max_long_edge`
(4096, 2048, 1280 or 800 px, `null` for the original size; default 2048) and
`image_upload.jpeg_quality` (50–100 in steps of 5, default 90) are new fields
without a version change: files without them read as the defaults, a size that
is not offered reads as 2048 and a quality moves to the nearest step (#1330;
uploads do not apply them yet, #1329). The light and dark halves of `Appearance` also hold standard
wallpapers for four areas and the origin of their values (a theme name and a
fingerprint); `storage::theme_file` reads and writes `.cayentheme` files and
keeps the library of imported themes (D089). Every wallpaper file the
application writes (applying a theme, a file chosen on the Appearance tab, a
cut-out range) goes through `theme_file`: named by its content, written whole
or not at all, user-only; a file of the right length is reused and any other
is replaced (#1828). The UI keeps the
effective colors in a GPUI global `Theme`: System follows the appearance GPUI
reports (macOS/Windows appearance, or the XDG desktop portal color scheme on
Linux) and switches live when it changes. Native title bars on macOS and Windows
follow the operating system, so they can differ from an explicitly chosen app
theme. On Linux the display choice is applied at startup before GPUI picks a
backend: X11 removes `WAYLAND_DISPLAY` when an X display exists, so GNOME draws a
themed title bar through XWayland at the cost of XIM input and blurrier
fractional scaling. `CAYENCHAT_DISPLAY=x11|wayland` overrides the setting. When the compositor offers no
`xdg-decoration` (GNOME), GPUI reports client-side decorations (a local GPUI
patch; upstream wrongly kept `Server`) and every window draws an Adwaita-like
frame: centered bold title, round window buttons, rounded top corners, a shadow
margin with resize handles and a dimmed backdrop state, in the active theme's
light or dark colors. The XDG desktop portal supplies GNOME's `button-layout`,
`action-double-click-titlebar` and interface font, and changes apply live.
Server-decorated windows (macOS, Windows, X11, KDE and other compositors with
`xdg-decoration`) are unchanged. The
member-list color no longer affects the input bar
or the window root. Missing startup-connection values default to disabled, and older
settings default to System language; existing saved choices remain intact. The UI resolves the system language with `sys-locale` (Japanese or
English fallback), loads `locales/ja.json` or `locales/en.json` beside the app or
from its resource directory, and falls back to bundled catalog content. Saving a
language choice updates both windows and native menu labels without reconnecting.
The four-pane chat window stays open while a separate settings
window offers Connection and Appearance tabs. With startup connection enabled,
the UI validates the saved selected profile and connects without opening settings;
invalid saved connection details open settings with feedback. Only explicitly
saved credentials are available at startup. The macOS
application menu (Settings…) and Command+, open that window (menus: D045);
Windows/Linux use Ctrl+, or an in-window menu bar that is shown all the time by
default (users found a hidden bar hard to discover, issue #60). The Startup &
Behavior tab has "Hide the menu bar until requested" (`menu_bar_auto_hide`, off by default,
added without a version change): then the bar is revealed by an explicit
Alt+menu access key, or by resting the pointer for 0.4 s in a 6 px strip at the
top of the content. Alt alone is not inferred as a menu request because it can
be an IME or OS key. A
hover-revealed bar slides in and hides again once the pointer moves more than
12 px below it or leaves the window, unless a menu is open. Hover reveal is not
a Windows/GNOME convention (it resembles macOS full-screen menus). A bar that is always shown
has no slide-in animation (a frozen animation was one suspected cause of a
half-drawn bar, issue #87); Alt only underlines access keys. F10 is the keyboard shortcut of the
View → Hide/Show Menu Bar item (same action, same saved setting, #578); it
does not reveal the bar temporarily. A click on the content reaches it (a
toolbar button works on the first click, #569) and leaves a merely shown bar
alone: closing it on the press would move the content before the release and
cancel the click (#578). Only when a menu is open does the click just dismiss
that menu and the bar.
While a menu is open, pointing at another heading switches to its menu, and only
the active heading is highlighted (no extra hover highlight). Clicking the open
menu's heading again closes it and the bar's selection (#645).
View → Hide/Show Menu Bar (Windows/Linux only; macOS's bar is the system's, #391)
flips the same `menu_bar_auto_hide` setting and saves it, independently of
the toolbar item; its label follows the setting, and an open settings window
follows the file. A hidden bar stays reachable by explicit Alt+menu access
keys and hover; F10 toggles the setting back to always shown, and its View menu
offers Show Menu Bar.
The settings window has no bar (issue #145; its menus were all disabled).
In it Escape (#339) closes one open layer per press (auto-join dialog, avatar
editor, color or font picker, server, language or encoding list) and then the window
itself, saved like the close button, handing the keyboard back to the chat
window. A shortcut recording keeps its Escape. GPUI never flags an Escape
keystroke as IME input, so the fields are asked for marked text
(`TextInput::is_composing`) and a composition keeps its Escape. With no server
the form has no field, so the page takes the initial focus to receive Escape.
The bar shares native menu definitions and actions, supports arrows/Enter/Escape,
and preserves input focus for editing commands. Alt chords do not toggle it;
Alt held with a menu's access key (File F, Connection C, Edit E, View V; set per
language in the locale, issue #365) shows the bar and opens that menu. Only the
held chord counts, not Alt released and then a letter: an IME toggle can look like
a lone Alt, and typed letters must not open menus. A key that a user shortcut
took never reaches it, and it is ignored while any input holds IME text. Japanese
shows "名前(K)" always, English underlines the letter while Alt or the bar is in
use. Items inside menus have no access keys yet (after #337); selecting
 an action or clicking outside dismisses it. Action availability is
queried only while a menu is open: GPUI has no rendered dispatch tree during
the first frame, so querying it while the bar renders (now always, unless
auto-hidden) would panic on startup. macOS retains native menus.
Passwords persist only when the user saves one (the "save password" box of a draft server, taking effect at its Save, the Save button of a registered server's password, or the box
in the password dialog) and only through the credential store (see Credentials
below); Delete removes it at once (D068). TLS certificate verification
defaults to on per server and can be disabled for a specific connection. The core
requires TLS before sending SASL credentials (any mechanism, D071), and before sending server
PASS unless the server's profile explicitly allows it without TLS (D024). The nickname (`NICK`), the `USER` username and the SASL account are separate
settings; `ConnectionConfig` carries the username explicitly and its `Debug`
output redacts both passwords. Each core connection supports auto-join, channel
messages, NAMES snapshots, `PRIVMSG`/`NOTICE`, and `/` commands; the UI runs one
per connected server.
Channel target validation is shared by the core and the UI's outgoing-message
routing and accepts `#`, `&` and IRCnet `!` channels. It refuses only what would
break the line (spaces, controls, commas): a prefix alone, such as `#`, is a
name some servers allow, so it can be joined, left and configured like any other
(#1302). Which names exist is the server's decision.
Safe-channel short names are sent unchanged in JOIN; the server's returned full
name (including its five-character identifier) is used for the conversation,
roster, messages and subsequent commands, and is preserved in WHOIS channel links.
CAP negotiation is shared by SASL and the opt-in IRCv3 extensions (see IRCv3
capabilities and message tags below); SASL runs the server's chosen mechanism (PLAIN, SCRAM-SHA-1/256/512 or ECDSA-NIST256P-CHALLENGE, D071, D072) once `sasl`
is acknowledged, and CAP END waits for its success. The UI retains each server's active connection
configuration and retries its unexpected disconnections after 3, 6, 12, 24, then 30
seconds (capped), independently of the other servers.
The core allows 15 seconds for TCP/TLS and 90 seconds for registration (001):
IRCnet holds registration about 30 seconds when a client's ident port 113
silently drops packets, which a 30-second limit turned into a reconnect loop.
A successful registration resets the delay; an explicit disconnect cancels pending
retries. Disconnect during DNS lookup or TCP/TLS setup ends the worker at once
(the command queue is read only after the transport opens); once connected it
sends QUIT and flushes it before closing. The core reports a terminal `Refused` event instead of `Disconnected`
for SASL failures (902 account locked or held, 904–907), a missing offer of the chosen SASL mechanism, a bad SCRAM or ECDSA challenge or a bad SCRAM signature, UTF8ONLY with a legacy encoding,
and 464/465 during registration; the UI does not retry those automatically,
because repeating rejected credentials risks account lockout or a server ban.
`Refused` carries a `ConnectionRefusal` (server password, SASL failure, SASL
key, or other with its text), set where the core detects it. The runtime and the
UI branch on the variant; its English `reason()` is only for logs and display.
The link stays usable after a 432/433. Before registration the core turns it
into `NicknameRejected`, pauses its registration timeout and keeps the link
open. First, though, the per-server
`ServerProfile::nick_collision` policy (#1072; `Underscore` by default: the
nickname plus one `_`, once; also `Underscores` and `Digits` for up to five
tries, `Alternates` for the space-separated `ServerProfile::alt_nicks` (up to
10) in order, one per try, or `Dialog` for none) may send another NICK on the same connection,
when the candidate fits the server's `NICKLEN`, if known. `NICKLEN` comes from 005,
after registration, so the core keeps it in a `NickLenCache` the UI carries
from a network's connection to the next (memory only); while it is unknown (the
first connection, another process) the candidate is tried anyway and a server that rejects it too opens the dialog. A nickname the user typed is never followed by
another automatic try. Otherwise the UI adds a row for that server to the
nickname dialog, prefilled with the rejected nick plus `_` (see Servers and
sessions); submitting sends NICK (or reconnects if the server
closed the link, which the core reports as `Refused` so it is not retried with
the same nick, with a copy of the configuration that only this attempt uses)
and does not change saved settings or the nickname later reconnects start
with: they try the configured nickname again, and a nickname still in use
opens the dialog again. Disconnect closes that server's connection. After registration a rejected
`/nick` only produces a server line instead of dropping the connection.
Reconnection preserves the in-memory conversation logs and drafts, and
with chathistory recovers what joined channels missed (see Channel
history). A reconnect keeps the server, port, TLS and SASL account and
mechanism of the last connection, so it only reads the profile's stored
secrets while the profile still says the same; if the settings changed since
(for example SASL moved to ECDSA), an automatic reconnect reads and sends
nothing (#679). The user's Reconnect of a server with no connection builds
the configuration again from the saved profile, without the channel keys and
passwords of the old one, and then reconnects as usual; a profile that does
not make a valid configuration opens its settings with the error. If the host,
port or TLS changed, the network's logs are emptied first
(`AppState::clear_network_logs`): their message IDs and times would otherwise
be asked of another server (see Channel history). Channels, private
conversations and drafts stay; nothing typed is sent by itself. The other
settings (nickname, username, encoding, PART message ...) are taken from the
saved profile at every reconnect
(`ChatWindow::reconnect_config`), unless they do not make a valid
configuration: then the last one is used. A credential dialog is also closed
when another attempt starts or the connection registers (#722), so it never
acts on a newer connection. A credential dialog builds its connection again
from the profile as saved when it is answered (#723, #848): any setting changed
while it was open, including the nickname and the server, applies, and the
typed passwords go to the server saved then. Passwords the dialog did not ask
for are carried on only while the server settings are those it opened with, and
channel keys are read from the store as for any connection. A complete
membership event reducer remains future work.
The core emits a member snapshot after NAMES completion and a small delta event
for each incoming JOIN, PART, KICK, QUIT, NICK and channel MODE change.
Application state sorts each snapshot with operators first and case-insensitive
nickname order within each group, and puts each delta at its place in that
order (`AppState::member_joined_for`, `member_left_for`, `member_renamed_for`,
`member_role_for`). The member list selects members like a file list: click chooses one,
Cmd/Ctrl-click adds or removes one, Shift-click chooses the range from the
member clicked last. The choice is kept by nickname for one channel (it
follows roster updates and starts empty in another channel), and a
right-click on a member outside the choice replaces it with that member. A right-click on one
of two or more chosen members opens a menu for the whole choice (its size, then
+o, -o, +v, -v), which `Connection::send_member_modes` sends in as many `MODE`
lines as the server's limit needs; on one member it is the usual menu. What it
acts on is who is still chosen when an item is clicked, not the nicknames it
was opened with (someone may have left meanwhile and a namesake taken the
nickname). The
member context menu routes Whois, invite and +o/-o through validated
IRC commands; private-message composition sends directly to the selected nick.
While that menu is open, member-row tooltips are hidden so a long nickname
cannot cover its first item.
A private-message or invite prompt opened on a member of a channel list stops
sending, with a note in the prompt, once that channel stops listing the
nickname (they left or renamed, including in a roster that is skipped without
being applied, we parted, or the connection ended or was replaced), and stays
stopped when the nickname is listed again: it may be someone else (#1849). The
prompt stays open, so typing does not move to the channel's input.
`Connection::send_member_modes` gives or takes op/voice for several members,
as `MODE <channel> +ooo a b c` lines of at most the server's announced
`MODES` (ISUPPORT, read by the worker; 3 when absent or withdrawn by
`-MODES`, never more than 12) and
a bounded length, validating everything and checking that the queue has room
for every line before queuing anything. NAMES entries without a nickname
(servers padding with spaces) are dropped from rosters (`Prefixes::parse_entry`).
The channel tree context menu sends `/join` or `/part` for the clicked channel;
only the action matching its current joined state is enabled while registered.
A channel row's menu also offers Remove (issue #1375; not on server rows or
private conversations, which have Close). It asks first
(`remove_channel_dialog`, focus on Cancel like the part question, the channel
and server names through `neutralize_bidi`). When the server profile's
auto-join list holds the channel, on or off, compared under the network's
case mapping, the question shows "Also remove from auto-join channels",
unticked, with a note that a channel left in the list is joined and back on
the next connection; otherwise neither is shown. Confirming sends PART with
the profile's part message when the channel is joined (none while
disconnected, nor again while an earlier PART is unanswered), then, when
ticked, takes the entry out of the list (not switched off) through the
channel settings save path (D076: from the file, `apply_settings_change`;
an open settings window is not written back), then `AppState::remove_channel`
drops the conversation, its name from the remembered channel order and its
group membership, and the layout file is saved; a selected channel leaves its
server selected, as Close of a private conversation does. A step that fails
keeps the question open with the reason and the channel in the tree. Log
files, stored history and per-channel settings (encodings, look) stay; a
later join puts the channel at the end of its server.
Server, channel and member context menus open at the pointer but are snapped back
inside the window, so a short pane never cuts off their lower items (issue #144).
They also block the mouse for what lies under them, so a menu item that has moved
over another row is clicked itself, not the row.
The server context menu also offers Join channel… (sends `/join <name>`) and
Change nickname… (`NICK`), each asking in the small prompt the member menu
uses and enabled only while registered; typed `/join` and `/nick` are unchanged.
It also offers Server settings…, always enabled: it opens (or raises and
switches) the settings window on the Connection tab showing the profile of the
clicked server, found from the menu's network, not the selection, which stays
as it was (issue #421).
The log of a channel or private conversation has its own context menu (issue
#358), opened by a right click on a message row or on blank log space; the
click never touches the text selection. Groups: Copy URL (only when the click
is on a link of the message text, not its nickname prefix; copies that full
URL, and the menu leaves the URL hover bubbles of the log out while it is
open, closing one already shown; issue #952); Copy (enabled with a non-empty
selection; reuses `copy_selected_log`) and Paste into message box (enabled
when the clipboard has text and the draft is not composing, rechecked on
use; focuses that conversation's draft and pastes
through the draft's Paste, so nothing is sent); Change channel modes… and
Change channel topic… (channels only, enabled while registered, each asking
in the member prompt, which sends `/mode <channel> <text>` or
`/topic <channel> :<text>` only on submit; the topic prompt starts from the
current topic; the typed text is never echoed, as a mode may carry a key,
and when a `MODE` (sent or received), a `324` reply or the mode activity
line sets or clears a key (in the first mode string or a later one, such as
`t+k`), every argument of it is shown as `[redacted]` in the server log, the
activity line and the wire transcript, as the parser may pair the key with
another mode such as `-l+k`; the line is judged word by word, as the parser
keeps the words of a line with many spaces together; the prompt covers the
background so clicks do not reach the message input);
Change my nickname… (the Nick prompt); and, on a message row whose sender is
a valid nickname other than ours, Open private conversation with <sender>
(the adapter resolves or creates the ID and selects it without sending). Activity rows and blank space offer no sender entry. Escape (handled
at the window, whichever pane has focus) or a click
outside closes it, and it is closed by any other menu, a prompt or a change of
selection.
The core merges WHOIS numerics (311–319, 330, 301 while pending, and other
WHOIS-only lines) per nickname and emits one `Whois` event at end-of-WHOIS (318).
Unfinished replies keep at most 256 KiB of channel-entry bytes and, separately,
256 KiB of those other lines (`extra`) across the connection; an entry or line
that exceeds the remaining budget is skipped, while 318 still completes and
emits the collected reply. The raw lines still reach the server log. Each 319
entry keeps the server's text
for display and carries the channel to join (`WhoisChannel`), read in the core by
the connection's `PREFIX` and `CHANTYPES`: only `PREFIX` symbols are removed, and
as `+` and `&` can be both a rank and a channel type, as many as still leave a
channel (`+review` stays itself where `+` is a channel type, `++review` is a
voiced `+review`). The UI opens a separate WHOIS window
only for nicknames this client requested, because a bouncer such as Tiarra relays
replies to every attached client; an open window for the same nick is updated and
raised instead. The window offers private message, a channel dropdown with join for the selected
channel,
update (re-sends WHOIS) and close/Escape. A 318 without 311 reports that the nick
is offline. The chat window pushes its joined-channel set into WHOIS windows;
they must not read the chat window while rendering, because opening a window
renders synchronously inside the chat window's update and re-entry aborts on
macOS.
The WHOIS icon slot shows the user's avatar image (for ourselves
`own_avatar_for`: the saved icon of the server's settings), nothing
while it loads, and otherwise the nickname's default icon (the log's
`AvatarRows::default_sized`). The chat window pushes both into the window; unmarked users and
ourselves are never queried for it.
A member's roles stay with the member across nick changes, because the core's
member table keeps them per member.

The upper channel log shapes each message body as selectable text, maps mouse
positions through GPUI's text layout, and opens recognized HTTP(S) URLs on a
double-click. With image previews on, a thumbnail of the message's first
direct image link appears below its text (see Inline image previews). The
lower combined log switches to a line's channel on double-click.

### Selection units

A double click in a text input, the channel log or a server log selects a
phrase or word, a triple click the line (`select_unit.rs`; pure functions, one
rule for all three, independent of the Auto Phrase setting). The character at
the pointer decides: Japanese text gives its BudouX phrase
(`cayenchat_model::phrase::boundaries`, inside the run of Japanese
characters), letters and digits give the UAX #29 word, white space gives its
run, and any other symbol gives the run of such symbols next to it; a line
break ends every unit. A drag that follows a double or triple click widens
the selection by whole units from the clicked one (the input keeps the unit in
`drag_unit`, the log in `ChannelLog::unit`, reset by every new
selection). In the log the unit is found in the drawn text and mapped back to
original bytes like a click. A double click on a link there still opens the
URL and selects nothing; the nickname prefix and the combined log keep their
gestures. Fields with `select_all_on_double_click` and a click during IME
composition keep their old behavior.

Version 4 introduced several server profiles; settings versions 1–10 are
rejected (D074). Since version 13 the list starts empty: the IRCnet hosts
are `storage::PRESETS`, offered only when adding a server, and every profile is
editable and removable in the order added.
Host/port/TLS/certificate verification/encoding are per
profile; version 13 moves the nickname, `USER` username, auto-join channels,
SASL account and startup connection into each profile too (see Servers and
sessions below). The Connection tab lists a profile's fields in this order
(#651): server and port, with TLS indented under the port and certificate
verification under TLS; authentication (server password, SASL, with each
password's saved-state widgets beside it); nickname and username; encoding;
then the rest (real name, quit/part messages, auto-join, ...). Settings
versions 11–12 migrate their shared identity into the selected profile.
`irc-core` passes the profile's encoding to the `irc-proto` line
codec so protocol parameters, including channel names, and message text use the
same wire charset. It strictly validates outgoing encoding and wire length before
queueing, avoiding silent replacement and preserving a draft on rejection. A
legacy-encoding connection disconnects if the server advertises `UTF8ONLY`.
A channel may use another encoding for the text of its messages (D050,
`/charset`): `ConnectionConfig::channel_encodings` and
`Connection::set_channel_encoding` feed a shared `ChannelCharsets`, which the
`irc-proto` codec asks per `PRIVMSG`/`NOTICE` target (`charsets` module; a
connection without overrides pays one atomic read per line). The server's
encoding still covers everything but that text. The UI keeps the overrides in
`ServerProfile::channel_charsets` and copies them into the profile's active
configuration so reconnects keep them.
The encoding the codec writes in is an `irc_proto::charsets::Charset`: an
`encoding_rs` encoding, resolved from a label in one place
(`Charset::for_label`; the former `7bit-jis` label resolves to ISO-2022-JP,
D085). For ISO-2022-JP, `encode_line` writes half-width katakana in the text
of a `PRIVMSG`/`NOTICE` as `ESC ( I` runs instead of folding them to
full-width (D083), so CayenChat's `ISO-2022-JP` is a variant, unlike WHATWG
and Perl's `iso-2022-jp`. The charset travels with the channel's entry and
with the pin of a queued line.
ISO-2022-JP stays in JIS Roman after `¥` or `‾` through the ASCII that
follows, so in a line other than a message with a text that holds one,
`encode_line` encodes each word (and each item of a `,` list) in front of the
trailing ` :` parameter on its own: a name in `TOPIC`, `MODE` and the like is
the same bytes as in its `JOIN` (#1257). A message with a text is split the
same way up to the end of its target, so each item of a `,` list of targets is
too (#1259).
With `ConnectionConfig::char_refs` (`ServerProfile::char_refs`, `Auto` by
default, D060, D073) the text of a message sent in ISO-2022-JP (`Auto`), or in
any encoding (`Iso2022Jp`, for a proxy that converts onwards), has the scalar
values ISO-2022-JP cannot hold replaced by decimal `&#N;` references in
`Connection::pinned`, before any check, so the 512-byte and relayed-length
checks see the longer text; nothing else on the line changes. A channel's own
mode (`ChannelCharset::char_refs`, held by `ChannelCharsets` next to its
encodings) takes precedence over the connection's.
A `PRIVMSG` or `NOTICE` must also fit in 512 bytes once the server has put
`:nick!user@host ` in front of it, or the recipients would get the end cut off
(issue #330): the check counts the converted command plus CRLF plus that prefix,
plus the `:` the server writes before a text of one word (which the client
leaves out), and a longer message is rejected before queueing like any
over-long line, so the draft stays. `irc-core::relay` tracks our `user` and
`host` from any live line with our own prefix (JOIN, echo), the 001 text,
`CHGHOST` and `396`; lines replayed from history (`chathistory`,
`znc.in/playback`) show an older mask and are ignored. The worker publishes the
prefix size (with the current nickname, all counted in the connection
encoding) to the connection handle when it changes. Until the host is known the
estimate is 10 bytes of username and 63 of host. Only the connection handle's
check counts the prefix; the worker's check before writing stays at the 512
bytes of the line itself. If the host grows between the two (a rare race), the
message goes out and the recipients may get its end cut off, as was always the
case before this check existed; it is not handed back to the input.
Splitting longer text into several lines and `draft/multiline` are not done.
Connection-stage diagnostics and directional, decoded IRC lines flow as owned
events from `irc-core` to the UI. The transcript includes message bodies and
masks known credential commands (always, whatever the switch): every
`PRIVMSG`/`NOTICE`/`SQUERY` to a credential service, the `NS`/`CS`/`NICKSERV`/
`CHANSERV`/`AUTHSERV` aliases, and `IDENTIFY`/`ID`/`LOGIN`/`REGAIN`, with no
list of service commands (ZNC's `*status` is not covered). A line the parser
did not recognise as one of these because a full-width space, tab or NBSP
joined its words, or a message to a service with too few or too many
parameters (the `:` left out), is read as any whitespace splits it and shows
only its command (#2054). A recognised service recipient that holds such a
separator is not shown either. This masks what is formatted from the line sent; a
server reply that quotes the joined word back is shown as received. An `OPER`
is shown as `OPER [redacted]`, without the name: a full-width space, tab or NBSP
typed between name and password puts both into one argument. The UI appends
each stage note and each IRC line to the server log of its network
(`AppState::append_diagnostic_message`, D080), in time order with the server's
notices, drawn muted (`DIAGNOSTIC_SENDER`); the log is selected, copied and
searched like any server log and keeps the server log's retention (2,000 lines
per server, memory only, never a log file). Library-generated PONG and
configured JOIN lines are reflected when their triggering server lines are
processed. This is a parsed IRC transcript, not a byte-for-byte socket capture.
The worker formats and sends IRC lines only while they are wanted: until
registration completes, and afterwards while the connection diagnostics switch
is on (`Connection::set_transcript`, set for every connection when it is
toggled and for each new one). While the switch is on the worker keeps a tag
section whole; before registration, with the switch off, a section over 512
bytes is shortened. Stage diagnostics are always sent and always kept (the
UI has no second gate), so a lost connection keeps its cause. A worker panic
produces a disconnected event; the UI also handles a closed
event channel with no terminal event. A terminal disconnection reason is
written to the log as a stage note.
The reason of a failed link (`Disconnected`, `Send failed`) is a short fixed
sentence chosen from the error's types and kinds (connection lost, no response,
certificate not verified, otherwise "A communication error occurred."), never the
text of a library error, which can name the library and carry its documentation
URLs. A failed name lookup is a plain `io::Error` and is not told apart. The full
error chain goes to the diagnostics only, for refused sends too (`Event::SendFailed`);
a full outgoing queue keeps its own reason. Upload transport errors follow the same rule.
The reasons are fixed English constants (`REASON_*`, `NETWORK_*`); the UI translates
them through `failure_reason::localized` (`reason_*`, `upload_net_*` in `locales/`) where it
shows them, and keeps the English text in the diagnostics.
The connection diagnostics switch is in the View menu (Alt+V or hovering
below the title bar reveals the menu bar on Linux/Windows; F10 only toggles whether it is hidden) and on Ctrl/Cmd+Shift+D. There are no permanent diagnostic
buttons. The switch is saved (`Settings::connection_diagnostics`, off by
default, D080) and read at start; the log content is not. Turning it on writes
all IRC traffic of established sessions from then on; it does not select the
server or add a view. To hand the result over, select and copy the server log.

### Servers and sessions

Every server profile in the settings is a network in the channel tree,
connected or not, in the order added. With no servers the selection is
`Selection::None`: the tree is empty, the channel log explains how to add one
and the first run shows the setup wizard (settings do not open at startup).
`runtime::Session` (`ServerSession` in `ui`) holds what the host keeps per
server: the
`Connection`, the configuration reused by reconnects, its
`app::lifecycle::Lifecycle` (retry state) and pending WHOIS nicknames. What
the server's events depend on, such as our current nickname, is in `app`'s
`events::NetworkSession` (see [app](#app)).
The connection diagnostics are lines of the server log in
`app::AppState` (D080). The chat window keys sessions by
`NetworkId`; a profile keeps its network for the whole run. Events carry no
network, so each event pump applies its batch to the network it was started
for. Context menus, prompts and WHOIS windows remember their network and act
on that server only. Rejected nicknames get one row per server in a single
dialog, in arrival order: each row names the server, pre-fills the rejected
nick plus `_`, and offers Retry or Disconnect; a repeated rejection updates
the server's row and registration closes it. A new row takes focus unless
another nickname field already has it, and Enter submits the focused row. Menu commands
(Disconnect, Reconnect) act on the selected server;
Disconnect is available (in the menu bar and the server context menu) only
while that server has a connection, including one still opening, or a
scheduled reconnect to cancel. Holding the toolbar's Disconnect button for
600 ms asks (native prompt) whether to disconnect every server, and does so
only when confirmed; the click after such a hold does nothing, and a
hold released off the button leaves nothing behind. The hold is possible
only while the button is enabled, so with the selected server idle it is
not offered even when another server is connected. The
settings window has no Connect or Disconnect button (D096). A double click on a server row acts on that row's server (the
single click still only selects): it connects a server not used in this
run, reconnects a dropped one, disconnects a registered one after a "Disconnect
from <server>?" question (#625; `disconnect_dialog`), and does nothing while
it is connecting or waiting to retry or while that question is open. The
question is bound to the clicked row's server, starts with focus on Cancel,
and has a "Don't ask again" checkbox; Cancel, Escape or closing disconnects
nothing and saves nothing. Only a confirmed disconnect with the box ticked
saves `confirm_server_dblclick_disconnect` as off (Application page: "Confirm
before disconnecting a server by double-clicking it", on by default and for
files without it), after which the double click disconnects at once. Menus,
the toolbar and commands never ask.
A double click on a channel row (#451) acts on that row's channel, not the
selected one, and only on a registered server: a channel not joined is joined
at once (with its saved key), a joined one opens the "Leave #channel?" question
(`part_dialog`), and a private conversation, an unregistered server, a JOIN
still unanswered, a PART still unanswered (up to 10 s) or the question already
open does nothing. A PART response clears its wait immediately, including our
own PART response, so the row can be double-clicked to rejoin at once. The
question names the server and channel, starts with
focus on Cancel, and has a reason field that starts empty and shows the
connection's part message (or "No reason") as its placeholder. Cancel, Escape
or closing sends nothing. Leaving calls `Connection::part_channel(channel,
reason)`, which shares the `/part` checks (control characters, encoding, line
length) and the part message default but takes the reason as a plain string, so
a leading `:` is kept; an error keeps the question open. An empty field uses
the part message, a typed reason is used for that PART only and is not saved.
The question also has a "Don't ask again" checkbox (#625), saved only when
leaving is confirmed with it ticked: `confirm_channel_dblclick_part` (Application
page, independent of the server one, on by default and for files without it)
turns off, and the double click then sends PART with the connection's part
message at once, with the same guards. `/part` and the menus never ask.
A new server, blank or from a preset, starts with an empty
nickname, `USER` username, auto-join channels and SASL account, SASL
and startup connection off, IRCv3 options off, and the
transport defaults (port 6667, no TLS, certificate verification on, UTF-8);
a preset fills only its host. Choosing another server in the Connection or
IRCv3 tab (`SettingsForm::switch_server`) first keeps the shown server's
edits in the form's values and its typed passwords in memory (`drafts`, by
server ID; nothing is written), then fills every server field from the chosen
profile alone, so a pending autosave can only see each server's own values.
Settings save automatically as they change (D021, #634). A new server is a
draft that only Save registers (no Connect until then); a registered server
has no Save button: its choices are saved with the autosave pause and its
text fields when they lose focus (`SettingsForm::commit_server_text`, valid
values only), and the autosave (`SaveMode::Committed`) never writes a draft
or text still being typed. They store no password: only the Save that
registers a draft writes its checked "save password" boxes, after the registration
(`write_marked_passwords`, D068). Save (`SaveMode::Explicit`)
or Connect deletes the secrets of removed servers. Saving adds,
renames or removes networks: a removed server is
disconnected and its conversations, drafts and scroll state are dropped.
Server removal and starting a fresh session both clear that network's
nickname, credential, member, part, channel removal, disconnect, paste
and translation prompts. More than one can be open. Other networks retain
their prompts. Channel key requests have separate retry handling.
Connecting a server replaces only that server's conversations with its
configured channels; the other servers keep their logs. All servers marked
Connect when the app starts connect at launch. Servers not used in this run
show no connection mark and offer Connect instead of Reconnect in their
context menu; connecting one uses its saved settings and stored passwords, or
opens the settings on that server when they are incomplete.
There is no application-wide bound on logs, conversations or transcripts yet;
see `performance.md`.

Each server profile has an optional QUIT message (`quit_message`, issue #148; added
without a version change). Disconnect and quitting the app send it as the `QUIT`
reason; blank means "Leaving CayenChat". It is validated with the connection
(no line breaks or NUL, within the encoding and the 512-byte line) and read when the
connection starts, so an edit applies from the next connection. Lost connections
send no QUIT. A second optional message, `sleep_quit_message` (issue #445, same
treatment, blank in older files), is the QUIT reason sent before sleep; blank
means the QUIT message above, which in turn defaults as above. It is validated
like the QUIT message.

Each server profile also has an optional PART message (`part_message`, issue #319;
added without a version change), independent of the QUIT message. Blank means no
reason. `Connection::send_command` gives it to any `PART` that names no reason, so
the channel menu and a bare `/part` or `/part #channel` agree; an explicit reason
always wins. It is validated with the connection (no line breaks or NUL, within the
encoding) and the final line length is checked when a `PART` is sent.

Quitting from the close button, the menu, `/quit` or an OS session end (Windows
sign-out, shutdown, restart or an installer's Restart Manager close; issue #284)
all reach `quit_connections`, which waits at most `QUIT_WAIT` (2 seconds, shared
by all servers). GPUI 0.3.12 answers `WM_QUERYENDSESSION` with TRUE and
runs the app quit handlers synchronously on `WM_ENDSESSION`.
If the network is already down the QUIT is not delivered.

On Linux and FreeBSD SIGTERM, SIGHUP and SIGINT take the same path (issue #285,
`crates/ui/src/signals.rs`). A `signal-hook` thread wakes the UI thread through a
channel (no polling), which calls `App::quit`, so the layout is saved and
`quit_connections` runs; with no connections it ends at once. Two safeguards keep the
process from lingering (systemd waits 90 s by default): a watchdog calls
`process::exit` 3 s after the first signal in case the UI thread is blocked, and a
second signal exits immediately. Those forced exits use 128 plus the signal number;
a normal quit exits with 0. If the signal thread cannot be started, no handler is
installed and the default action stays; if the watchdog cannot be started, the
process exits at once. A
desktop logout that drops the X or Wayland connection before signalling still ends
GPUI with an error and sends no QUIT.

#### Waking from sleep (issue #437)

A connection can be dead after the machine slept without the client OS ever
saying so (the server or a router dropped the TCP session), and the link's
own PING only runs every 180 s. `crates/ui/src/wake.rs` only notices the
wake-up and wakes the UI thread through a channel; it knows nothing about
connections. The OS is asked first: `NSWorkspaceDidWakeNotification` on
macOS, `PowerRegisterSuspendResumeNotification` (callback form, no window)
with `PBT_APMRESUMEAUTOMATIC` and `PBT_APMRESUMESUSPEND` on Windows, and
systemd-logind's `PrepareForSleep(false)` over the system bus (zbus) on
Linux, where no logind means no OS notice. A thread also compares the wall
clock with the time it slept, and a jump of 10 s or more over the interval
counts as a wake-up: every 60 s next to an OS notice, every 5 s without one.
Not on macOS (#808): the clock cannot tell a DarkWake from a full wake, so
only the OS notice counts there. Duplicate notices are harmless.

The UI waits 3 s (`WAKE_GRACE`, the network may still be coming back; notices
during the wait join the same check) and calls `Connection::check_alive()` on
every registered connection that the user did not end. The worker sends
`PING :cayenchat-wake-<nonce>-<n>` to the server (never a CTCP PING; `<nonce>`
is random per connection) and allows 15 s for the **`PONG` whose token matches**,
in either argument (`PONG <server> :<token>` or `PONG <token>`). Other lines,
including ones that sat in the receive buffer from before the sleep, are handled
as usual but do not end the check, so a dead link is not taken for a live one.
A bouncer that answers for the server counts, since the link to it works.
A server that answers is left alone, with no log
line in the chat. A silent one ends with `Event::Disconnected("No response
from the server after waking from sleep.")`, which takes the usual path:
`runtime::events::apply_session_end`, the activity line in every channel, and the retry
schedule. A check cannot start before registration or while another runs (the
deadline is not extended), and the timer exists only during a check. While a
check runs, messages and commands are held in the worker (at most the command
queue's size; more are refused with a server line) and written, in order,
once the server answers; if it does not, or the link fails, they are dropped
and one server line says how many were not sent. QUIT is not held. Events of
an earlier connection are ignored by the UI's generation check as before.

##### QUIT before sleep (issue #445)

`wake.rs` also announces the sleep: on macOS an `IORegisterForSystemPower`
registration whose run loop source sits on a thread of its own (the main thread
is never blocked and no run loop is nested; `kIOMessageSystemWillSleep` waits
for the UI, `kIOMessageCanSystemSleep` is allowed at once, and
`IOAllowPowerChange` is called exactly once per message; a failed registration
is logged and, off macOS, left to the clock check, which then keeps its 5 s
interval, as does a registration that did not answer in time; #780), `PBT_APMSUSPEND` in the same Windows callback, and logind's
`PrepareForSleep(true)` on Linux (not FreeBSD, which has no logind and takes the
clock check alone), where a `delay` inhibitor lock
(`Inhibit("sleep", "CayenChat", …)`) is held while running, released once the
UI is done and taken again on wake. The notice carries a `SleepNotice` guard
that the UI drops when finished; the OS-side handler waits for that for at most
1.5 s.

`ChatWindow::prepare_for_sleep` marks each session that is not a manual
disconnect `asleep` and, for all at once, calls `Connection::sleep(reason)`
(registered: worker writes `QUIT :<sleep message>` and waits at most 1 s
(`SLEEP_FLUSH_LIMIT`) for the server to close, then reports `Event::Closed`) or
the same signal for one still registering (closed at once, no QUIT). The UI waits at
most 1 s in total (`SLEEP_WAIT`) for the workers; the rest is left to them. An
`asleep` session's `Closed` does not count as a manual disconnect, and no
retry is scheduled for it (`Lifecycle::sleep`, `closed_by_us`,
`schedule_retry`). A reconnect waiting for its retry timer or for the stored
passwords to be read (`Lifecycle::connect_after_read`) is held the same way,
also when the read is the one a wake-up started, and what the read returns is
dropped (#1524; a read after a refused password is not held, since it only ever
asks or reports). On the wake-up `check_connections_after_wake`
reconnects the `asleep` sessions with `start_reconnect` (retry waits reset, so a
failure backs off 3→6→12→24→30 s, with auto-join and history resume as for any
reconnect) and checks the other live ones as before. Disconnect, Connect,
Reconnect and quitting clear `asleep`. Choosing `Wake::Reconnect` also consumes
`asleep` immediately: if the reconnect is refused before a connection starts
(for example, because the server settings changed), another sleep/wake cycle
does not report the same reconnect again.

`/quit [reason]` takes the same path as Disconnect (a typed reason wins). The worker
reports a connection the user ended as `Event::Closed`, which the UI never
reconnects. Closing the main window or quitting sends QUIT on every connection and
waits up to 2 s in total for the workers to end (`Connection::shutdown`,
`Connection::wait_closed`; issue #234). The shutdown request bypasses the command
queue, and the worker then drops events instead of waiting for the UI, so QUIT goes
out even when either queue is full. After QUIT the worker closes its write side and
reads and discards what the server sends until the server closes the connection
(`Link::close`), at most 1.5 s: dropping a socket with unread data sends RST, which
can discard a QUIT not yet delivered (the server then reports "EOF From client").

#### Regaining operator status when alone without it (issues #444, #478)

When the server has not noticed that a link died, the new connection can end
up under a temporary nickname, and once the old link times out we are alone in
our channels without the operator status we had. On networks where an empty
channel disappears and its next creator becomes operator (IRCnet), parting and
joining again gets it back (`crates/irc-core/src/regain.rs`, D055, D056).

- Scope: any joined channel, whatever happened to the connection before. #444
  limited it to channels the previous, unexpectedly ended connection had us
  operator in; that record lived only in memory and a long sleep removes the
  ghost before the reconnect, so it rarely applied (D056). Nothing is carried
  between connections any more (`Event::OpChannels`, `regain_ops_in` and the
  15 minute window are gone). A `/deop` that leaves us alone is covered too.
- Conditions, checked again when acting: registered, no alive check or
  nickname prompt running, our JOIN synced (end of NAMES seen), the roster
  holds only us and shows no rank above voice for us, and the channel modes are known
  (324 received; there is no time limit, the check goes on until they are).
  Every roster change (the member changes and `RosterEvent::Names`: JOIN,
  PART, KICK, QUIT, NICK, MODE, end of NAMES) re-evaluates; the state must hold for 5 s (`STABLE`). Only
  `#` and `&` channels qualify; `+` (no operators) and `!` (safe channels)
  never do. Names are used as the server gave them, so IRCnet server-mask
  channels keep working.
- Action: `PART`, then `JOIN` once our own PART (or KICK) is echoed (a bouncer
  may drop a JOIN of a channel it still counts us in, #892; no echo within
  30 s means no JOIN), **once per channel and connection**, so that a
  network where rejoining gives no operator status (services-managed
  channels, IRCnet's channel delay) is not rejoined over and over. Whatever
  the result (operator again, no operator, JOIN refused, nothing within 30 s)
  is final and shown in the server log as `Event::OpRegain`; there is no
  retry, and no reason is shown for a channel that was not tried. The channel
  gets one more attempt once the roster shows us as operator, or once the user
  parts it and joins again (a PART or KICK forgets the channel). One poll
  rejoins at most 4 channels; the others that are due wait 2 s and are checked
  again, so a ghost session with many channels (up to 512 are tracked) does
  not send a burst of PART and JOIN that trips the server's flood protection
  (#710). A new
  connection starts afresh. Our own PART and JOIN show as usual ("Left",
  "Joined").
- Because the channel is created anew, modes, topic and lists are reset. A
  topic longer than 400 bytes cannot be put back, so such a channel is not
  rejoined at all (`OpRegainStatus::TopicTooLong`, shown once). After the new
  JOIN shows us as operator, the worker sets the topic and the flags among
  `imnpst` that the channel had, and nothing else: keys, limits,
  ban/exception/invite lists and the reop list are lost and mentioned in the
  setting's description. The result is judged 5 s later (`RESTORE_WAIT`) from
  what the server showed: the tracked channel flags must contain the sent
  ones and our own topic must have come back. Both there is
  `OpRegainStatus::Regained`; otherwise `RestoreFailed` names what is
  missing. Nothing is sent again. IRCnet's own reop (`+R`, up to about 90
  minutes) is not interfered with; an attempt that finds the operator status
  back by itself (or someone else present) does nothing.
- Setting: `ServerProfile::regain_ops`, per server, on by default (files
  without it read as on), a checkbox with an explanation on the server's
  settings page. Saving the settings with it off applies to the next
  connection, automatic reconnects included (`apply_servers` updates
  `active_config.regain_ops` and the TLS certificate-verification and
  plaintext-password policies); a worker already running keeps the value it was
  started with, so a wait in progress is not cancelled by the change.

`app::AppState` owns networks, conversations, bounded message logs, member lists,
connection status, selection, unread IDs, and active IDs. Only configured channels,
our own JOINs and private messages (see Conversations) create conversations (at
most 1,000 per network, 100 of them private); messages for
any other channel go to the bounded server log, and member snapshots or activity
for unknown channels are ignored, so a hostile server cannot grow memory without
limit. The core likewise caps unfinished WHOIS replies (32 nicknames, 512
channels or extra lines each) and caches rosters only for joined channels. Typed `NetworkId` and
`ConversationId` distinguish identity from display names. It also retains an offline
mock for tests. `ui::ChatWindow` maps GPUI key actions to
navigation and send commands. GPUI entities retain separate server/channel draft
editing, selection, nickname completion and IME state. No `irc-proto` types enter
application state or rendering components.

## IRCv3 capabilities and message tags

```text
storage::ServerProfile::ircv3 (Ircv3Preferences, per server, default off)
        |   ui::connection_config / apply_servers (next connection only)
        v
irc-core ConnectionConfig::ircv3 (Ircv3Options)
        |
        v
irc-core::cap::CapNegotiation (one per connection attempt)
        |   CAP LS 302 -> REQ per capability -> ACK/NAK -> SASL -> CAP END
        |   NEW/DEL followed after registration
        v
irc-core::tags (read on the parsed irc message; nothing retained)
        |   server_time() only when server-time was acknowledged
        |   replay::ReplayTracker reads BATCH and the `batch` tag
        v
Event::{ChannelMessage, ChannelActivity, PrivateMessage}::server_time
Event::{ChannelMessage, PrivateMessage}::msgid
        |   ui (IRC adapter) -> app::MessageMeta
        v
app::AppState::append_*_at -> Message::{time, timestamp, native_id, provenance}
```

Negotiation starts only when SASL or an opt-in extension is configured. With
everything off and no SASL, registration still opens with the plain
`CAP END` (the same lines the `irc` library's `identify()` sent, now written by
`irc-core::registration`), so a server sees exactly what it saw before. Otherwise the core sends `CAP LS 302`, collects continuation
lines (`*`) and `name=value` offers (at most 256 names and 512-byte values
kept, always including the names this connection may request), and sends one
`CAP REQ` per wanted capability: a REQ is accepted or rejected as a whole, so
a declined optional extension cannot take SASL down with it. Only
implemented, opted-in extensions that the server offered are requested, plus
`sasl` when SASL is configured. A NAK of an optional extension is a
diagnostic, not an error. A multiline ACK is applied at its last line; only
requested capabilities (and `-name` for enabled ones) are kept while it
builds up, so its retention is bounded by the request count and an oversized
or unrequested ACK is ignored rather than failing negotiation. CAP END goes out once every request is
answered and SASL has finished; SASL failures
and a missing offer of the chosen mechanism remain terminal refusals; a `sasl=`
list over 512 bytes is not kept and counts as offering no mechanism, unlike a
bare `sasl`. A server without CAP
registers directly (001), which ends negotiation when SASL was not configured;
if SASL was configured, 001 before SASL completes is a terminal refusal and
does not mark the connection registered. Its refusal reason describes the
protocol ordering error; it is not classified as a password or key refusal.
After registration CAP NEW
requests newly offered wanted capabilities (never `sasl`) and CAP DEL
withdraws them; unrequested ACKs are ignored and `-name` entries disable.
The state lives in the connection's worker, so a reconnect always starts
from nothing. Registration timeouts, nickname rejection, TLS requirements and
credential redaction are unchanged, and no timer or thread was added.

Tags come from irc-proto 1.1.0's parsed `Message`, which splits and
unescapes them. `irc-core::tags` adds what the library leaves out: the last
occurrence of a key wins, an empty value equals a missing one, a value
containing U+FFFD (bytes the line codec could not decode) is dropped instead
of used, and a tag section over 8,191 bytes (measured by the vendored parser
on the received bytes, including `@` and the trailing space, so invalid
escapes and `key=` cannot hide length) is parsed as no tags at all while the
body is still processed. Neither limit truncates a line. The line codec
(vendored irc-proto, `MAX_LINE_BYTES`) rejects a line over 16 KiB including
its ending, whether or not its newline has arrived: the stream fails, the
connection ends with the reason, and the usual reconnect applies, so a
server cannot make the receive buffer grow without bound. Unknown tags are ignored. Only the values
this client uses are read; no tag map is retained. TAGMSG produces no event:
no chat row, unread mark, notification or preview request; it remains in
the diagnostic transcript, where a tag section over 512 bytes is shortened
unless the connection diagnostics switch is on. Server log lines are shown without their tags.

Legacy encodings: the line codec (vendored irc-proto, with `encoding_rs`;
malformed bytes become U+FFFD) decodes a whole line with the connection's
encoding before tags are parsed, while tag values are UTF-8. Outgoing lines
are checked with the same `encoding_rs` encoders before they are queued, so
a character the encoding cannot hold is refused instead of replaced. Replacing that
codec would mean a transport rewrite, so the policy is narrow: `message-tags`
(which lets other users' arbitrary client tags through, which could contain
bytes such as ISO-2022-JP escapes that change the decoder's state for the
body) is not requested on legacy-encoding connections, and the IRCv3 tab
says so; `server-time` stays available because its values are ASCII.

server-time: the `time` tag (`YYYY-MM-DDThh:mm:ss.sssZ`, UTC; any number of
fraction digits accepted, leap second clamped; times after 9999-12-30T22:00Z,
beyond `jiff::Timestamp`, are invalid) is parsed without new
dependencies into a `SystemTime`. `app` converts it to the local time of
day for display (`Message::time`, `TimeOfDay`, minutes as `u16`) and also
retains the full instant (`Message::timestamp`, milliseconds; see Timeline
items). No timestamp strings are stored. Absent or invalid values, and
connections that did not negotiate server-time, show the receipt time and
retain no timestamp.
The arrival sequence remains the ordering key of each conversation and server
log; they are never reordered by server time (only the combined log, which mixes
conversations, is in time order). Local echoes of our own messages keep local
time, and an old
timestamp neither suppresses notifications nor marks anything as history.
Diagnostic elapsed times are unchanged. Bouncer backlog delivered as
ordinary tagged lines, without a history batch, counts as live and can
notify, within the notification rate limit. The display is still HH:MM, so a
line from a previous day shows only its time of day; server log lines
(numerics, server notices) keep receipt time.

msgid: `tags::msgid` reads the `msgid` tag with the normalized reader
whenever a server sends it (servers send it only with message IDs
implemented, normally with `message-tags`) and puts it on
`ChannelMessage`/`PrivateMessage`. The application keeps it only if it is
1–128 bytes of visible ASCII (`model::NativeMessageId`); anything else counts
as absent rather than being truncated, which also keeps legacy-encoding
decoding from producing a different identifier for the same message. No
other tag is retained.

CHATHISTORY reply lines take their `time` tag only while `server-time` is
enabled, as live lines do (the flag is passed to `HistoryRequests::observe_with`
per line). Without it the line shows the receipt time and its `msgid` is kept,
so a resume reference never comes from an unnegotiated time.

batch (opt-in per server): when enabled and offered, `batch` is requested
with its own `CAP REQ`, on legacy encodings too because references and the
history types are ASCII; it does not turn on `server-time` or
`message-tags`. `draft/event-playback` and `draft/multiline` are never
requested. The batch option alone sends no CHATHISTORY command (the
separate history option below does): it only receives batches that servers
and bouncers send by themselves (soju's join backlog, ZNC playback). `replay::ReplayTracker`, the tracker
that already recognized history, follows them:

- It keeps only the references of open history batches: `chathistory`,
  `znc.in/playback`, and any batch opened inside one (ancestry is settled
  when a batch opens, from the `batch` tag on its `BATCH +` line). Other
  batches (netsplit, multiline, unknown vendor types) are not stored, so
  their messages and messages naming an unknown or ended reference stay
  live. Concurrent batches are independent, and untagged live lines between
  history lines stay live. Messages are classified one at a time as they
  arrive; nothing is buffered until a batch ends.
- A line in a history batch describes the past, so it does not drive the
  lifecycle of what we know about users now: account tracking, metadata
  avatars and lookups, and peer avatars skip it (our past PART or KICK, or
  someone's past NICK, QUIT or PART, must not forget or move the current
  account or picture). Live lines update them as before. The same holds
  for the roster the other trackers read (who is in which channel): a
  history line does not change it, and a replayed own JOIN does not start
  account lookups, so deadlines and later live departures see the same
  membership as the direct updates. A past rename of ours does not change
  our current nickname. A past NICK or QUIT still shows as channel activity
  (in the channels that list the user now), without changing the roster.
- References are compared exactly (they are case-sensitive). irc-proto
  1.1.0 upper-cases every batch type (`BatchSubCommand::CUSTOM`, and
  `NETSPLIT`/`NETJOIN` are matched case-insensitively), so the raw type is
  lost and history types are compared in upper case. Tag lookups use the
  normalized reader (last duplicate wins, empty is missing).
- Bounds: at most 64 open history batches (a missing `BATCH -` evicts the
  oldest when the table is full) and references of at most 64 bytes (longer
  ones are not followed). If the table overflows, unknown batch-tagged lines
  are treated as replayed until the tracker resets, so an evicted history
  reference cannot become live. Batches opened after the overflow that are
  not history (live multiline, netsplit, ...) are remembered in a second
  table of at most 64 references and stay live; when it is full the oldest
  falls back to replayed. Before overflow, a reused open reference
  replaces its entry, so a stale history batch cannot mute a later live one;
  an unknown `BATCH -` is ignored.
- The tracker lives in the connection's worker, so disconnects and
  reconnects start empty, and CAP DEL (or `ACK -batch`) clears it.
- With batch negotiated, `BATCH` framing lines produce no event (like
  TAGMSG) and stay in the diagnostic transcript.

With the option off, nothing about batch is negotiated and behavior is what
it was before the option existed: a server that sends batches unsolicited
still has its `chathistory`/`znc.in/playback` batches recognized by the
same tracker, with the same bounds, and its `BATCH` lines appear in the
server log as before. That compatibility handling is not a claim of batch
support.

metadata (experimental, D023): `draft/metadata-2` is wanted on every
connection (`Ircv3Options::metadata` is always set by the UI; there is no
option). The draft requires batch, so `batch` is requested too, even when
the server's batch option is off, but only from a server that offers
`draft/metadata-2`. Metadata is requested with its own `CAP REQ` only after `batch` is
acknowledged (a server declining batch therefore never gets a metadata
request) and never together with the legacy `metadata-notify`. If `batch`
goes away (DEL or `ACK -batch`) metadata is dropped at once and
`CAP REQ -draft/metadata-2` is sent. `irc-core::metadata` implements only
the subset avatars need:

- Once registered (001) or once the capability arrives later, it sends
  `METADATA * SUB avatar` and `METADATA * GET avatar` (our own current
  value) a single time and reports `Event::MetadataReady`; the configured
  JOINs follow at end-of-MOTD, so channel bursts include avatars.
- `METADATA <target> avatar <visibility> [<value>]`, `761 RPL_KEYVALUE` and
  `766 RPL_KEYNOTSET` for users produce `Event::UserAvatar`. Other keys,
  channel targets and `*` are ignored; no metadata map is stored. A
  numeric whose first parameter is `*` is a notification (Ergo announces
  changes that way); one addressed to us answers our request. Values for
  our own nickname (or `*` in an answer) also produce `Event::OwnAvatar`. A value
  that is empty, missing, longer than 2,048 bytes, or contains controls,
  whitespace or U+FFFD counts as no avatar. Metadata messages inside
  `metadata` batches are handled like any other; the batch type is not a
  history type, so `ReplayTracker` stores nothing for it.
- `774 RPL_METADATASYNCLATER` for a joined channel schedules one
  `METADATA <channel> SYNC` after the given delay (default 5 s, clamped to
  1–300 s), at most 16 channels pending and 3 requests per channel and
  connection. The select loop has a sleep branch only while one is pending;
  PART/KICK drops the channel's request.
- 770–772 and `FAIL METADATA` become diagnostics. Metadata lines of this
  subset produce no server-log line, chat row, unread mark, notification or
  preview; they stay in the transcript. With the capability off, a
  `METADATA` line from a server is shown in the server log as before.
- Our own avatar: `Connection::set_own_avatar(request, Some(url) | None)`
  queues `METADATA * SET avatar :<url>` or `METADATA * SET avatar`
  (removal of that key only). The worker refuses it unless registered with
  the capability (`OwnAvatarFailed { Unavailable }`) and keeps one request
  outstanding (`Busy`). The answer is `Event::OwnAvatar { url, request:
  Some(id) }` (the server's value, which may differ) or `OwnAvatarFailed`
  with the `FAIL METADATA` code and description (`KEY_NOT_SET` on a removal
  counts as removed), `RateLimited { retry_after }`, `NoReply` after 20 s
  or `CapabilityLost`. Replies are matched by position (one request at a
  time): a `761`/`766` for us addressed to us, or a `FAIL` naming us or the
  key. The value is checked again here (no controls or spaces, at most 400
  bytes, ASCII on legacy encodings).
- Showing our own avatar: rows by our current nickname (channel log and member
  list) use the saved icon of this server's settings (`ServerProfile::avatar_url`,
  #612), read at draw time; no lookup or CTCP request to ourselves is made,
  and saving or removing the icon shows on every row at once, offline too.
  What the server confirmed (`app::own_avatar`) is publication state only and
  is never the source of our display; an empty icon shows the placeholder. The
  unsaved draft is never shown. Because the image may change behind the same
  URL, the explicit register / update step forgets the cached image of that
  icon (`Avatars::refresh`) once the servers are saved, and it is fetched once
  more; it also does so when the same URL is registered again and nothing
  else changed, and a failed save keeps it pending. Other settings saves,
  redraws and other avatars keep their cache, so there is no refetch loop. A
  load forgotten while under way is cancelled, and its result is never applied
  to a later load of the same source (`PreviewCache` numbers its jobs). The
  settings state in a standing note that other users may see a change later,
  or not at all.
- Later joiners: a live JOIN (not in a history batch) of someone who
  shares no other channel with us (judged from the rosters published
  before it) and has no known avatar is looked up with `METADATA <nick>
  GET avatar` after 2 s unless the server announces it first. At most 64
  lookups are pending, 8 unanswered and two sent per second; an unanswered
  one is abandoned after 30 s and its late answer dropped; `RATE_LIMITED`
  retries once after the given delay and pauses all lookups; `INVALID_TARGET`
  or a permission failure ends it. PART, KICK or QUIT from the last shared
  channel cancels it (an answer in flight is dropped unless the user joined
  again first, since the server's answer then describes the new
  occupant); NICK moves it. The timer branch of the select loop exists
  only while a sync, a request or a lookup is pending.
- Avatars are remembered per connection for at most 2,048 users (later ones
  get none). NICK moves an avatar (`Event::AvatarMoved`); QUIT, and PART or
  KICK from the last channel shared with us (judged from the rosters
  published before the message), end it (`UserAvatar { url: None }`).
  Losing the capability sends `Event::AvatarsReset`. Everything lives in the
  connection's worker, so a reconnect starts empty.

Real name and `setname` (D032): `ConnectionConfig::realname` is the clean
user value; `wire_realname()` adds the avatar mark for `USER`, and the worker
adds the connection's mark to `SETNAME`. `Outgoing::SetName` is answered by
`Event::RealNameChanged` / `Event::RealNameFailed`; the worker keeps only a
counter (at most four) of unanswered requests. The UI applies a changed
setting from `apply_servers`, next to the CTCP AVATAR share URL.

CTCP AVATAR (experimental, D025): `Ircv3Options::peer_avatars` needs no
capability. `irc-core::peer_avatar::PeerAvatars` exists in the worker
only while it is on:

- Registration: `ConnectionConfig::shared_avatar` (the explicitly shared
  URL) together with the option makes the `USER` realname
  `\x034\x0fCayenChat` (KVIrc's avatar mark,
  `ConnectionConfig::advertises_avatar`); otherwise it stays `CayenChat`.
  On ISO-2022-JP, which cannot carry that mark, it is always the four raw
  bytes `02 16 16 02` followed by `CayenChat` instead (D057, no switch;
  `marks_avatar_invisibly`); `SETNAME` follows the same mark, fixed per
  connection.
  `Connection::share_avatar(Some | None)` changes only the URL answered,
  not the realname.
- A private `\x01AVATAR\x01` PRIVMSG from a user is answered with
  `NOTICE <nick> :\x01AVATAR <url>\x01` while a URL is shared (one per user
  per minute, five per ten seconds). Every CTCP AVATAR PRIVMSG or NOTICE is
  consumed before `translate_message`: no chat row, server line, unread
  mark, highlight, notification or preview.
- A CTCP AVATAR NOTICE (answer or announcement), live, from a user who
  shares a channel with us (to us) or is in the channel it is sent to,
  sets that user's peer avatar: an `http(s)` URL passing the metadata
  value rules, or none (empty, file name, other scheme). It is reported as
  `Event::PeerAvatar` (also when unchanged or none) and remembered under the
  sender's mask (D058, below). The second field is ignored; nothing about
  DCC exists.
- Discovery: realnames in 311 (read, still collected for WHOIS) and 352
  replies; a live `ChannelMessage` or `PrivateMessage` sender who shares a
  channel and has nothing known queues one `WHO <nick>`; a marked realname
  queues one `PRIVMSG <nick> :\x01AVATAR\x01` unless metadata gave an
  avatar. Queue ≤ 32, one probe per 2 s, ≤ 4 outstanding, 30 s timeout,
  `263` pauses 30 s; our 352/315/401 are consumed. Per-user state is
  cleared on QUIT or leaving the last shared channel and moved on NICK
  (a WHO in flight for the old name is absorbed unused); the picture itself
  is not (D058). Channel names in
  PART/KICK and the rosters are compared with the nickname case mapping
  (RFC 1459), in metadata and peer avatars alike. A speaker already known
  is not looked up again without scanning the rosters. A select branch
  exists only while a probe is queued or outstanding.
- IRCnet's ircd (2.11+) writes 352 as `:<hops> <sid> <realname>` (sid: a
  digit and three of `[0-9A-Z]`). Bouncers such as Tiarra do not pass
  042 (RPL_YOURID) on, so the ID is not tied to it: when the realname
  does not start with a mark as it is, a first word of that shape is
  skipped and the rest is checked again (a realname that happens to start
  with such a word followed by a mark costs one extra query, within the
  existing bounds). The 352 realname is only used to find the mark. Some
  bouncers (Tiarra, multi-server mode) write `nick@network` in 315 and
  401; the name is matched before the `@`.
- Masks (D058): `irc-core::avatar_mask` builds the key `nick!user@host` —
  case-mapped nickname, username without leading `~ ^ = + -`, host loosened
  (three or more labels → `*.` + last two; IPv4 → first two numbers;
  IPv6 → first four groups; names with `/`, shorter ones and those under a
  public-suffix-like `co.uk` / `github.io` unchanged), all
  case-insensitive — and `PeerAvatarCache`, at most 512 masks, the least
  recently used dropped first. The cache is created with the connection
  configuration and reused by the application for the network's later
  connections (`apply_connection`), so it outlives the worker; memory only,
  never saved. A JOIN, or a live message from a user nothing is known
  about, whose mask is in the cache yields `Event::PeerAvatar` and no WHO or
  query; NICK carries the picture to the new name and mask; an answer
  without a picture, or our WHO finding no mark, drops it.
- Events: the struct keeps each user's metadata and peer reference only to
  decide whom to ask (a metadata avatar means no query). Peer pictures are
  reported as `Event::PeerAvatar { nickname, url }` and nothing is reported
  when the user leaves or the connection ends; metadata's events pass
  through `merged` untouched (noted by `observe_metadata`). With the option
  off no peer events exist and metadata events are unchanged.

Other CTCP (D029): `irc-core::ctcp::CtcpReplies` runs in the worker after
`PeerAvatars` and before `translate_message`, and consumes every CTCP
PRIVMSG or NOTICE except ACTION (and AVATAR while peer avatars are on). A
live private request from a user is answered by `NOTICE <sender>` for PING,
VERSION (`CayenChat <CARGO_PKG_VERSION>`; while the host has set
`Connection::set_detailed_version`, followed by the build from
`irc-core::build_info`, D029), TIME (local, via jiff),
CLIENTINFO, USERINFO, FINGER, SOURCE and ERRMSG (an unknown plain tag gets
`ERRMSG <TAG> :Unknown query`); DCC is never interpreted, and nothing sent
to a channel is answered. `/ctcp` and `/ping` parse to `Outgoing::Ctcp`;
the worker passes it to `CtcpReplies::request`, which paces it, tags a
PING with a token and keeps at most eight pending pings with their
monotonic send time. A NOTICE echoing the token from the same nick becomes
the round trip line; `CtcpReplies::next_deadline`/`tick` report pings
without a reply after 30 seconds, and the pending list ends with the
worker. A request
to our own nick is answered inside `request` without the server, except a
timed PING, whose return is the round trip (D029). Each
admitted request or reply becomes one `Event::CtcpLine`
(`CTCP VERSION request from bob`), which the UI keeps in the server log and
in `AppState::system_messages`, from where the combined log shows it as
`[network] text` in the system message color (the `channel_event_color`
setting); replayed, own and misaddressed ones are
dropped silently. Two budgets (requests; replies) each admit five per ten
seconds and two per user, remember only admitted entries, and report a
refusal at most once per ten seconds.

On legacy encodings the whole line is decoded with the connection's
charset, while metadata values are UTF-8. Avatar URLs are the only values
used, so the fallback is narrow: only ASCII values are accepted there (any
non-ASCII byte decodes differently), and non-ASCII URLs are dropped rather
than guessed; publishing likewise accepts only ASCII URLs there. The IRCv3
tab says so.

Publishing from the UI: the IRCv3 tab shows, for the selected server, the
draft URL field (`ServerProfile::avatar_url`,
saved by autosave like any field and never sent by it), "Choose Image…"
when an image host is set up, "Send to IRC Server" (with the exposure warning as its tooltip) only when
connected and the draft differs from the server-confirmed URL, "Remove
from IRC Server" (right-aligned, warning color, confirmation dialog) only
when the server holds one, and only an in-progress or failed
outcome; no explanatory text, except one line that the IRC server does not
support avatars when the current connection asked for them
(`ServerSession::metadata_requested`) and registered without
`MetadataReady`. `ui::ircv3_settings` checks the
draft (`media::policy::publishable_avatar_url`, the length and encoding
rules) and asks `ChatWindow::request_own_avatar`, which starts a request in
the server's `ServerSession::own_avatar` (`app::own_avatar::OwnAvatar`) and
queues it. That state is protocol-free: `Confirmed` (unknown, not set, a
URL), at most one pending request with a session-wide identifier, and the
last `Outcome`. With an image host configured, `ui::ircv3_settings` also
accepts an image dropped on the section, pasted into the URL field (the
field propagates image-only pastes like chat drafts) or chosen in the
system file dialog, opens it in `ui::avatar_editor` (the one shared range
editor `ui::crop_editor::ImageCropEditor` with `CropConstraint::Square`,
which the wallpaper chooser uses as `CropConstraint::Free`; avatar
specifics are the result preview, the buttons and the upload; the square
selection over
a 320-logical-pixel view: corner handles resize the square (the opposite
corner stays), dragging inside moves it, the area outside is shaded, and
mouse moves are followed window-wide during a drag; after a drop leaving
the square under half of the image's shorter side the view becomes that
square centered in twice its size, clamped to the image (shown at once
from the whole image and sharpened when its own preview is made off the
UI thread), otherwise the whole image; "Whole Image" resets, and a 64 px
result preview follows; `media::avatar_edit` decodes, crops and encodes at most
256×256 off the UI thread. All its shrinking for an avatar weights colors by
alpha, so transparent pixels do not darken the edges next to them (8-bit
samples are weighted without rounding to 8 bits and without a widened copy of
the image, so a nearly transparent pixel keeps its color, #1309); the
wallpaper chooser opens with `open_for_wallpaper`, which averages the stored
colors, because a wallpaper is drawn without its alpha and a weighted result
would outline shapes on a transparent background), and runs the encoded
square through the chat
upload steps shared in
`ui::image_upload` (`configured_uploader`, `acceptable_attachment`,
`upload_in_background`) with its own `AttachmentFlow<String>` targeting
the server profile ID; the confirmed URL goes into that profile's draft
(`place_uploaded_avatar`) and is sent at once through
`ChatWindow::request_own_avatar` when that server can receive it (images are
accepted regardless). The own-avatar
state only changes on `MetadataReady`, `OwnAvatar`,
`OwnAvatarFailed`, `AvatarsReset` and the end of a connection (disconnect,
reconnect, removal), which fails a pending request and forgets what the
server held. The settings window reads it through its owner handle and is
redrawn only for batches containing those events.

The Connection tab's quick icon section (`ui::avatar_quick_setup`, D023,
#593) is a second view of the same draft and flow: it calls the same
chooser, editor and upload, and an upload started from its editor registers
instead of only filling the draft. That intent is fixed when the upload
button is pressed and kept with the upload job's id
(`avatar_upload_registers`), so a late completion of a cancelled upload or a
tab change never changes it. `register_in_profile` is the one place that sets `avatar_url`,
`user_avatars`, `ircv3.peer_avatars` and `peer_avatar_url`; the Metadata
publish goes through `ChatWindow::request_own_avatar`. The fold state, the
way back from the Image Upload tab and the "open image upload settings"
flag are window state, not settings. The section is a flat item with the
other settings' two columns (#609): the header row puts "Avatar settings" in
the label column and the fold mark and state in the right column; when
unfolded, everything else (summary, notices, the small "Avatar URL" label,
the input, buttons, status lines, crop editor) starts at the right column
(`LABEL_INDENT`) and wraps within it. Folded, only the header row shows. No
border, background or separator. At the top of the unfolded part
(#1139) a square icon box shows the registered image (read from the chat
window's avatar cache, so with the same loading and cache as the log) or,
when nothing is registered, while it loads or when it cannot be loaded,
the default avatar of the text now in the nick field, saved or not
(`icon_content`, `Avatars::default_sized`); it is also a drop target with a
highlight while files are dragged over it, and the drop takes the existing
`drop_avatar_image` path. A draw only reads the cache; the owner starts
pending loads (deferred) and redraws the settings window when one ends.
Nothing is saved or sent by showing it. While a settings window is open the
cache and fetcher are live even if every server has avatars off
(`Avatars::set_icon_wanted`, cleared when the window closes), and the icon
reads through `lookup_icon`; chat rows still ask only while some server
shows avatars (`enabled`), and no setting changes. The settings window keeps
exactly one registered image (`icon_image`); a replaced one goes to
`icon_retired` and is dropped from that window's own atlas on its next
render (the chat window's `release` does not reach it).

Peer sharing (D025) is shown under the same field while the server's peer
avatar option is on: the shared URL (`ServerProfile::peer_avatar_url`),
"Share with Peers" (tooltip: exposure warning) when the draft differs from
it, "Stop Sharing" when one is shared, and the reconnect line from
`ircv3_settings::peer_reconnect_needed`. Share copies the checked draft
(`share_draft_with_peers`; `peer_avatar_url_problem` adds the `{size}`
refusal); `toggle_feature` clears the shared URL when the option goes off, and
`stop_sharing_if_avatar_differs` clears it when the draft, an upload or a
snapshot gives an own avatar other than the shared one.
`ChatWindow::apply_servers` (autosave) writes `shared_peer_avatar(profile)`
into `active_config` and, when the current connection was made with the
option (`ServerSession::peer_avatars`, recorded by
`connection_starting`), sends a changed URL with
`Connection::share_avatar`. The draft never reaches it.

Preferences live in `Ircv3Preferences`, one field per feature with its own
serde default; the settings tab renders one `ircv3_settings::Ircv3Feature`
row per field. A feature can later become enabled by default (a settings
version migration) or move to another tab by moving its row, without
touching `irc-core`, which only receives `Ircv3Options` booleans.

## Timeline items

```text
IRC protocol state (irc-core: tags, replay::ReplayTracker, events)
        |   ui::ChatWindow::handle_event (the IRC adapter today)
        v
app::MessageMeta { server_time, native_id, provenance }
        |   app::AppState (conversations, timeline::DuplicateFilter)
        v
model::Message (retained timeline item)
        |
        v
ui logs (LogList, combined log, previews, avatars)
```

CayenChat's shared presentation layer is protocol-agnostic where practical,
but protocol state and protocol-native identifiers remain owned by their
respective backends. `model::Message` is what the logs render and knows no
protocol:

- `sequence` (`u64`) is the application's identity for a message and its
  order key: unique for the run, never reused (a sequence never names another
  line), assigned when the message is added. Conversation and server logs keep arrival order and are never
  re-sorted by timestamp; `LogList`, previews and avatar occupancy key on
  it (the combined log's `LogList` keys on `(ordered_at, sequence)`). Ordinary messages count up from 2^62; older history pages, which go
  before everything a conversation holds, count down from it (see Channel
  history), so every log stays ascending without renumbering.
- `time` (`TimeOfDay`) is presentation only: the source's time when there is
  one, otherwise the receipt time.
- `timestamp` (`Option<model::Timestamp>`, milliseconds since the Unix epoch)
  is the source's own time and nothing else, so it can serve as a history
  reference.
- `ordered_at` (`model::Timestamp`) is the combined log's ordering instant:
  `timestamp` when there is one, never later than the receipt time, otherwise
  the receipt time.
- `native_id` (`Option<model::NativeMessageId>`) is the source's identifier,
  opaque and meaningful only within the backend and conversation it came
  from (IRC: `msgid`). It is never the application identity: many messages
  have none (no IRCv3, local echoes, activity lines).
- `sender` is a display name. Nothing in the presentation layer treats it
  as a unique identity; per-user state (avatars, private conversations) is
  keyed by the adapter's folded key within one network.
- `provenance` (`model::Provenance`): `Live`, `Replayed` (history the server
  or bouncer sent by itself: bouncer log replay, history batches nobody
  asked for) or `Requested` (history this client asked for; see Recent
  channel history). Only live messages notify (`Message::is_history`);
  mentions and keywords are found and highlighted, and lines worth a visit
  are registered for the jump to notified lines, whatever the provenance.

`app::timeline::DuplicateFilter` (one per conversation, created only when a
conversation receives a message with a native identifier or timestamp)
remembers the latest 512 keys and drops a repeated delivery before it takes
a sequence, marks the conversation unread or notifies (the UI notifies only
when `append_channel_message_at` returns `true`). Keys are the native
identifier (any provenance) or, without one, a fingerprint of timestamp,
sender, activity flag, text length and the first 512 text bytes, used only
to drop history and only with a source timestamp, because fingerprints can
collide. Keys are 64-bit hashes with a per-filter random seed. The filter is
dropped with its conversation (reset, reconnect, removed server), so
nothing persists or grows with the session. Server-log lines (numerics,
server notices, private notices outside a conversation) retain the same
fields but are not filtered.

## Conversations

```text
irc-core events (ChannelMessage, PrivateMessage, OwnPrivateMessage,
                 OutgoingAccepted, UserNickChanged, UserQuit)
        |   ui::ChatWindow::handle_event (IRC adapter: targets, case mapping,
        |   NOTICE policy, activity wording)
        v
app::AppState conversations (model::Conversation { kind, name, messages })
        |   ConversationKind::Channel | Private { peer_key }
        v
Selection::Channel(ConversationId) -> the same channel log, draft, previews,
avatars, scroll state, unread/highlight and combined log
```

A conversation is a channel or a private conversation; the server log is
not a conversation (`Selection::Server`). The UI renders conversations by
`ConversationId` and never branches on IRC target syntax to draw them; the
kind only changes what the tree's context menu offers (Join/Part and
Remove, or Close), who the draft sends to (`send_message` for a channel,
`send_private_message` for a peer) and what the right-hand list shows: a
channel's members, but for a private conversation a participant list of two
rows, our nickname then the peer's (issue #288). The participants are derived
at draw time from our current nickname and the conversation name, so both follow
NICK, and the peer stays listed after a QUIT while the conversation exists; the
conversation has no roster in the data model. The menu of the peer's row offers
only WHOIS and private message (no invite or op, no group menu), and our own row
has no menu. Identity: `ConversationKind::Private { peer_key }`, where the
key is the adapter's folded peer name (IRC: RFC 1459 case-mapped nickname,
the same key avatars use) and is only compared within one network, so the
same nickname on two servers is two conversations. The adapter keeps
separate indexes for channels and peers. A send command returns the selected
ID. Only the adapter knows its current wire destination.

IRC routing (the adapter):

- A live or replayed PRIVMSG (including CTCP ACTION) from a user to our
  nickname opens or reuses the sender's conversation, is added there and
  not to the server log, marks it unread and, if live, highlighted, and
  notifies unless that conversation is selected in the focused window.
  Replayed ones (bouncer playback) go to the same conversation and never
  notify; their sender and target are unambiguous there.
- A private NOTICE joins an existing conversation with its sender;
  otherwise it stays in the server log as before, because notices are
  usually services and bots.
- Our own messages to a nickname (the draft of a private conversation,
  `/msg nick`, the member and WHOIS "private message" prompt) appear in
  its conversation when the connection accepts them (`OutgoingAccepted`),
  without an unread mark; everything sent to a credential service
  (`irc-core::is_credential_target`: any recipient of a `,` list is one) is
  shown as `[redacted]`, whatever the command, like the transcript. The
  words sent on the wire are not changed. A PRIVMSG/NOTICE from our own nickname to someone else (a
  bouncer relaying another client of ours, or its playback) is
  `OwnPrivateMessage`, redacted the same way, and goes to that conversation too;
  after our nickname changed, such old lines stay in the server log.
- `/me` and `/msg :text` in a private conversation target the peer.
- NICK of another user renames the conversation and adds an activity line.
  On a collision the renamed peer keeps its ID and takes the new route.
  The displaced ID retains its own history and has no send destination. A later user of
  the old nickname starts a new conversation. QUIT adds an activity line
  to the quitter's conversation, so a reused nickname's messages are
  visibly after a boundary. Only users sharing a channel are seen to
  change nick or quit. Accounts are not used.
- Private conversations are usable (active) while their network is
  registered; they are closed from the channel tree's context menu, and a
  fresh session of their network (connect, which resets conversations to
  the configured channels) or removing the server drops them, like channel
  logs. Events of an old connection generation are dropped by the event
  pump, so nothing is routed into the new session.
- At most 100 private conversations per network; further PRIVMSGs from new
  peers stay in the server log.

A future backend adds conversations of these kinds with its own keys (for
example a room or DM identifier) through the same `AppState` calls and
appends timeline items with `MessageMeta`; the IRC-specific parts above
stay in the IRC adapter.

## Channel history

Four behaviors look alike and are kept apart:

- **Server-pushed playback**: history a server or bouncer sends by itself
  (soju/ZNC join backlog, Tiarra's Log::Recent). Recognized by
  `replay::ReplayTracker`, shown as `Provenance::Replayed`, never asked
  for. Receiving `chathistory` batches (`batch` framing) is this, not
  history request support.
- **Recent history on join**: `CHATHISTORY LATEST` when we join a channel
  (below).
- **Older pages**: `CHATHISTORY BEFORE` when the user scrolls to the top of
  a channel's log (below).
- **Reconnect gap recovery**: on the first join after a reconnect,
  `CHATHISTORY LATEST` with the newest message received before the link
  dropped asks only for what was missed (below).

The last three share the per-server option, `irc-core::history`'s queue
and the duplicate filter, and produce `Provenance::Requested` lines, which
never notify or mark unread. The combined log shows them at their own time.

### Recent history on join

```text
storage Ircv3Preferences::chathistory (per server, default off)
        v
irc-core cap: batch -> ACK -> draft/chathistory (+ server-time, message-tags on UTF-8)
        v
irc-core history::HistoryRequests (worker; bounded queue, one request at a time)
        |   our JOIN -> CHATHISTORY LATEST <channel> * min(50, ISUPPORT CHATHISTORY)
        |   Event::HistoryRequested { channel }
        |   reply batch consumed -> Event::HistoryLine { channel, message } per line,
        |   then Event::ChannelHistory { channel, incomplete } at its end
        v
app::AppState::history_requested (record: a reply is expected)
app::AppState::push_history_line (hold the line)
app::AppState::finish_history_for (server-time order, dedupe, append at the end)
        v
channel log (same rows) and combined log (by time); no notification
```

Negotiation: with the per-server option on, `draft/chathistory` is
requested only from a server that offers it and only after `batch` is
acknowledged, because this client recognizes replies by their batch (the
specification also allows replies without batches; CayenChat does not use
them). The same option requests `server-time` and, on UTF-8 connections,
`message-tags`, which the specification lists for full support (timestamps
for display and deduplication, message IDs for deduplication); on legacy
encodings message-tags stays off as before and deduplication falls back to
timestamps. `draft/event-playback`, echo-message and labeled-response are
not requested; the specification does not require them. Losing `batch`
drops chathistory with `CAP REQ -draft/chathistory`, and a request being
answered then ends without lines. Negotiating chathistory asks servers and
bouncers not to play history back by themselves, so the option always
comes with requests: every channel we join (auto-join, `/join`, and
channels already joined when the capability arrives later with CAP NEW)
asks for its latest lines.

Requests: `CHATHISTORY LATEST <channel> * <n>`, `n` = 50 lowered by the
server's `CHATHISTORY` ISUPPORT value (0 or absent: 50). One request is
outstanding per connection; the next goes out when its reply ends, fails
(`FAIL CHATHISTORY …`, 421/461 naming CHATHISTORY) or times out after
30 s, so joining many channels queues rather than bursts (at most 64
waiting; more are skipped with a diagnostic). PART/KICK drops a queued
request. The only timer is the outstanding request's timeout.

Replies: a `chathistory` batch whose parameter matches the outstanding
channel (RFC 1459 case mapping) is ours. Every line in it and in batches
nested inside it (at most 16) is consumed there: it never reaches replay
classification, rosters, avatars, notifications or the server log. Only
PRIVMSG and NOTICE addressed to the channel are kept (at most 100; the
rest is counted in a diagnostic); other commands, which servers must not
send without event-playback, are dropped rather than applied. Lines are
reported as they arrive (`Event::HistoryLine`), not when the batch ends:
a slow bouncer shows what it has so far, and a batch that never closes
still shows its lines. What is known only at the end (the end of history,
lines possibly missing, a failure) is reported once, by
`Event::ChannelHistory` / `Event::OlderChannelHistory`. A batch that ends
by `FAIL`, a timeout or a disconnect keeps the lines already shown; a
failure puts one line in the server log (the timeout's says how many lines
stay). A reply after its timeout is swallowed (the last 8
abandoned channels are remembered; a reply that had already started is
swallowed up to its closing line) rather than shown as live or as
another request's reply. Other `chathistory` batches (bouncer playback)
keep the existing replay handling. If a reply exceeds the 16 nested-batch
tracking limit, batch-tagged lines are consumed until its root batch ends;
this bounded fail-closed path prevents deeper descendants from reaching the
live path. Ergo 2.19 reports events such as our
own JOIN as `HistServ` PRIVMSGs inside the reply when event-playback is not
negotiated; they are shown as ordinary history lines.

Merge (D086): the log flows in protocol processing order. `Event::HistoryRequested`
only records that a reply is expected for the conversation; each
`Event::HistoryLine` is held there. No sequences are reserved.

Principle (chathistory display): the log is in processing order. Live
lines (and the user's own messages) are never sorted: arrival is their
truth, an untrusted `server-time` tag must not shape the log, and the
sequence semantics that unread tracking and echo confirmation rely on do
not change. When the reply ends (`Event::ChannelHistory`, also after a
failure), `AppState` puts the held lines, and only those, in `server-time`
order with a stable sort and appends them to the end of the log with
ordinary sequences, each through the conversation's duplicate filter just
before it is appended; the log as a whole is never re-sorted. The result is
that a reconnect reads: disconnect, rejoin, recovered lines; and a first
join reads: `has joined`, then history. Lines of equal time keep their
arrival order; a line without a time counts as having the time of the line
before it (so it keeps its place relative to it), and one at the start of
the reply, with no time to inherit, stays before every timed line. The gap
note of an incomplete reply is appended first, as an ordinary activity line,
when the reply ends. The reply is bounded by irc-core (`MAX_HISTORY_LINES`,
100) and the conversation's retained-line limit; `app` adds no limit of
its own. This applies to every requested reply (LATEST, reconnect recovery,
direct messages found by TARGETS). Autonomous playback (`znc.in/playback`,
`replay.rs`) is not held or reordered. The raw wire order stays in the
connection diagnostics, so a server that sends out of order can still be
told apart. Lines the duplicate filter recognizes
(a live line the reply repeats, bouncer playback) are skipped. Nothing is
marked unread or highlighted and nothing notifies, but each line is
searched for mentions and keywords by the same code as a live line
(`runtime::mentions::find_mentions`): its ranges become `Message::highlights`, and
a line the notification rules call attention-worthy
(`TimelineLine::attention`) is queued for the jump to notified lines under
the sequence it was given, in order within its conversation. The combined log
shows requested history at its own time. A reply without a pending request
is ignored and changes nothing: the request is dropped (with its held
lines) when the network disconnects, is reset or removed, and the UI
already drops events of an old connection generation. Limitation: a live
line that arrived after the request and is repeated in the reply without
msgid or matching server-time appears twice.

### Older pages

```text
ui channel log scroll handler (LogList::on_scroll, deferred)
        |   first visible row within 5 message rows of the top
        |   ChannelLogEvent::OlderHistory(conversation)
        v
ChatWindow::load_older_history
        |   app::AppState::request_older_history(conversation)
        |     -> OlderHistoryRequest { request, native_id, timestamp, limit }
        v
irc-core Connection::request_older_history(channel, request, MessageReference, limit)
        |   worker: history::HistoryRequests::enqueue_older (queue front)
        |   CHATHISTORY BEFORE <channel> msgid=<id> | timestamp=<time> <n>
        |   reply batch -> Event::HistoryLine { request, message } per line,
        |   then Event::OlderChannelHistory { request, status } at its end
        v
app::AppState::push_older_history_line / finish_older_history / older_history_failed
        |   insert into a block below everything, skip overlap, bound, order at the end
        v
LogList::sync keeps the top row (sequence + pixel offset) in place
```

On desktop the channel log's GPUI scroll handler (a user's wheel or trackpad
scroll, never a redraw, a timer or merely opening the channel) reports the
first visible row. Once GPUI releases the list, the log checks the distance
from the top and requests an older page for that conversation. Desktop
ignores a request if the user has switched away. An embedded Rust UI
calls `Client::request_older_history(id)` for the conversation it displays.
Both use `runtime::host::older_history` to resolve the channel, enqueue a
request and report a failed enqueue to app state. The client returns
`Ok(true)` when queued, `Ok(false)` when unavailable and `Failure::Send`
if the queue rejected the request. Drain updates and read `chat().lines(id)`
for the result. The Ruby example still presents only the latest 100 lines.

`AppState::request_older_history`
decides whether a page may be asked for: the network can page
(`Event::HistoryAvailable(true)`: registered with `draft/chathistory`), the
conversation is a joined channel, its recent-history request is not still
open, no page is on its way (`older_history_in_flight`), paging has not
ended, and the log is below its 2,000-line bound. Scroll jitter only
repeats that check. Private conversations are not paged.

State (`app`, per `ConversationId`, created by the first page): the request
on its way (a run-wide counter, never reused) and whether paging ended.
Ended means the reply was empty or tagged `draft/chathistory-end`, a page
added nothing new (so the same request is not repeated), or a request
failed (FAIL, timeout, capability lost, queue full, no usable reference).
All of it is dropped when the network disconnects, the channel is left, or
the conversation is closed or replaced (reset, removed server); the next
session may page again.

Reference: among the oldest 256 lines, the one with the earliest source
time (lines such as the server's own notices may precede recent history,
so the first line is not necessarily the oldest), or else the first with a msgid. The
application hands over its `NativeMessageId` and `Timestamp`
(`OlderHistoryRequest`); `irc-core` picks the wire form: `msgid=` when the
server accepts msgid references and the identifier is 1–128 bytes of
visible ASCII, else `timestamp=YYYY-MM-DDThh:mm:ss.sssZ` when it accepts
timestamps. `MSGREFTYPES` (read from ISUPPORT, absent means both) limits
the choice; CayenChat prefers msgid whatever the server's order, because a
timestamp reference skips other messages of the same millisecond. With no
usable reference the request fails at once. On legacy encodings
message-tags is not requested, so only timestamp references normally
exist; both forms are ASCII, so no decoded text is ever sent back.

Limits: `min(50, ISUPPORT CHATHISTORY, room left under 2,000 lines)`;
servers returning more are cut at 100 kept lines as for LATEST. BEFORE
requests share the one-outstanding-request queue with LATEST and go ahead
of queued LATEST requests; one per channel. Every accepted request ends in
exactly one `OlderChannelHistory` (`More`, `Beginning`, `Failed`); PART,
KICK or losing the capability ends queued ones as failures.

Insertion (`insert_older_history`): the app records each in-flight request's
network and conversation when it starts. Its lines and end are routed by that
request record, so a later `CASEMAPPING` change cannot send them to a different
conversation with the same folded name. On PART/KICK, `AppState::parted_channel`
chooses the joined conversation once: an exact announced spelling wins; if
there is no exact spelling, a unique joined conversation matching the current
`NameRule` is used. An ambiguous match is left untouched. The same conversation
ID clears its joined state and older-history state, including the in-flight
request route. A response already in flight is ignored, so it cannot add lines
or request another page after leaving. A late page for a left channel, a closed
or replaced conversation, or an ended session is ignored (the UI also drops
events of an old connection generation). Lines
already near the top of the log (a repeated page,
recent history, playback) are skipped with a temporary duplicate filter
seeded from the oldest 256 lines, and lines received recently with the
conversation's own filter (checked, not recorded, so paging does not push
out the keys live traffic needs). The rest is inserted line by line as it
arrives into a block of 256 sequences taken below everything the log holds
when the page's first line arrives; at the end the block is ordered by
server time (see the principle above). If that moves any line (a server
sending out of order), the whole page takes a new block of 256 sequences
below the first one, so a sequence held from before names the same line or
none, never another one; notified lines follow, and a reading position,
selection or preview held on a line of that page is not carried over. In
order, the sequences stay. Nothing outside the page moves, is
renumbered or re-sorted, and live lines arriving meanwhile stay at the
bottom. When the log would hold 2,000 lines the page stops being added
(lines arriving later are dropped); paging resumes once live traffic trims
the log.

Viewport: `LogList::sync` records the message row at the top of a scrolled
list and its pixel offset within the row, and after splicing restores that
row by sequence (GPUI's `ListState::splice` already shifts its scroll top by
the rows inserted above, so this is a check rather than a correction).
Rows above need no measured height, so images, avatars and wrapped text
of any height above or below do not move the view; a list following the
bottom keeps following it. With a status row at the very
top (disconnected) the row inserted below it still appears below it.

### Reconnect gap recovery

```text
app::AppState::apply(Disconnected), session had history
        |   joined channel -> ResumePoint { newest native_id/timestamp }
        v
ui::ChatWindow::reconnect_config -> ConnectionConfig::resume_history
        |   (the saved active_config is not changed)
        v
irc-core history::HistoryRequests::with_resume
        |   our JOIN -> CHATHISTORY LATEST <channel> msgid=<id> | timestamp=<t-5 s> <n>
        |   Event::HistoryRequested { resumed: true }
        |   reply -> Event::HistoryLine per line, Event::ChannelHistory { incomplete }
        v
app::AppState::history_resumed (record: a reply is expected)
app::AppState::push_history_line / finish_history_for (dedupe; optional gap note first)
```

When a session that had history available (`Event::HistoryAvailable`)
ends, every channel joined at that moment gets a resume point: the newest
line among its last 256 by source time (with its msgid), or else the last
line with a msgid. The reference is the source's identifier or time, never
the displayed `HH:MM` or an arrival sequence. A channel without such a
line gets none and simply asks for its latest lines on rejoin, as before.
A point that was not answered is kept across further disconnects (the
earliest cut is what needs recovering, also when an attempt rejoined and
asked but dropped before the answer); a session that joined the channel
without history drops it, and so do PART/KICK, closing or replacing the
conversation (connecting from settings, a removed or edited server).
Automatic reconnects go where the last connection went, and the user's
Reconnect to an edited host, port or TLS setting empties the network's logs,
points and disconnect time first, so a point never moves to another server;
at most one exists per conversation.

The next connection receives the points in
`ConnectionConfig::resume_history` (built per attempt by
`ChatWindow::reconnect_config`). The worker keeps them (at most 1,024)
and uses each for the first JOIN of its channel only, after registration
and the JOIN itself, through the same queue as recent history (one
request outstanding, 64 queued; many channels are paced, not burst).
`LATEST <channel> <reference> <n>` returns the most recent `n` lines
after the reference: recovered lines join up with the live lines that
follow, and a long gap loses its oldest part rather than its newest. The
reference is `msgid=` when the server accepts msgid references, else
`timestamp=` five seconds before the line's time (clock skew between a
network's servers; the lines that repeats are already shown and dropped
as duplicates). With no usable reference type, capability or option the
join asks for `LATEST *` as before and the application gives the point
up. A failed resumed request (FAIL, timeout) falls back to one plain
`LATEST *`.

Merge: `Event::HistoryRequested { resumed: true }` records the expected
reply like any other. The recovered lines are appended when the reply ends,
in processing order: the disconnect line, the rejoin, then the recovered
lines (D086). The wire reference is the point's msgid or timestamp, as
before. Duplicates of lines already shown (live lines that arrived
after the rejoin, bouncer playback, older pages, the skew overlap) are
skipped, nothing notifies, highlights or marks unread, and the answer is
matched to the current connection's request, so a reply to an earlier
attempt is dropped (the UI also ignores old connection generations). A
reply with as many lines as asked for and no `draft/chathistory-end`
(`incomplete`) may have missed older lines of the gap; one activity line
(`Some messages sent while disconnected are not shown.`) is appended
first when the reply ends. Nothing is chased with further requests, and
older pages cannot fill a gap in the middle of the log.

Limitations: a second disconnect before a recovery was answered keeps
the first cut, so lines of both gaps are recovered at once, after the
later rejoin; a channel whose request was skipped because 64
were already queued keeps its point for a later reconnect; channels
joined with `/join` are not rejoined by reconnects (only configured ones
are), so they are not recovered until joined again; private
conversations are not recovered.

Direct-message discovery (D034): once per connection, when chathistory
becomes available, the worker queues `CHATHISTORY TARGETS <from> <to> 16`
ahead of the join requests (`from`: the previous disconnect, at most a week
back, default a day; `to`: now plus 5 minutes for clock skew). The reply
batch (`draft/chathistory-targets`) is consumed whole; nicknames (not
channels) are deduplicated by IRC casemapping, newest first, at most 16, and
each is queued as an ordinary `LATEST <nick> * 50` in the same bounded queue.
The application shows such a peer's conversation when its request is sent
and inserts the reply like channel history (provenance `Requested`: no
unread mark, highlight or notification). The reply of a request belongs to
the connection's worker, so a reconnect cannot receive an older
connection's targets.

Not implemented: persistence; recovery of a known private conversation
beyond one page (it repeats `LATEST *` and relies on the duplicate filter;
lines missed while lines arrived live are placed by arrival order);
channels the bouncer knows but we have not joined.

## Notifications

```text
irc-core MessageEvent::ChannelMessage / PrivateMessage
        |   ui::irc_events (the desktop's IRC adapter)
        v
runtime::events::translate_message_event
        |   received_kind (ACTION), then runtime::mentions::find_mentions
        |   -> app::events::Incoming { mentioned, keyword, highlight ranges }
        v
app::AppState::apply -> app::notifications::NotificationRules::attention
        |   (GPUI- and protocol-free: mention / keyword / private message;
        |    Effect::Received { notify } is unset when notifications are off,
        |    for replayed lines and for the line in front of the user)
        v
ui::ChatWindow::notify_message  (plain text, burst limit)
        |
        v
ui::notifier worker thread -> notify-rust
        +-- Linux/BSD: org.freedesktop.Notifications over zbus (body escaped)
        +-- macOS: NSUserNotificationCenter via mac-notification-sys
        +-- Windows: WinRT toast via tauri-winrt-notification
```

Events carry the wire text; `runtime::events` tells a PRIVMSG's CTCP ACTION
(`/me`) apart once when the event arrives (`received_kind`) and adds it as
`Kind::Action` with only the action's own text, so `Message::action` is set
and nothing searches for `\x01ACTION` again when drawing. Mentions, keywords,
links and the conversation log then see the action's text; the log draws
`* alice waves`
for such a line (`sender_prefix`), our own `/me` included. A NOTICE is never
an action.

`irc-core` reports a PRIVMSG or NOTICE from a user mask to our nickname as
`PrivateMessage`; server notices stay server lines, and CTCP other than
ACTION becomes a readable server line (D029). Private messages notify only as
PRIVMSG. Channel and private NOTICEs (often sent by services or bots) are
displayed and may be logged, but never run
mention/keyword matching, text highlights, channel-tree highlights, unread
marks, desktop notifications, sounds, taskbar flashes or attention-jump
bookmarks. The former opt-in channel NOTICE notification setting has been
removed; any old `channel_notices` value in settings is ignored. Mentions
and keywords remain separate choices for normal PRIVMSG and ACTION.
`runtime::mentions::find_mentions` sets `mentioned` when someone else names
our nickname as a whole word (the network's case mapping, formatting ignored),
which also covers `nick:` and `@nick`; keywords are case-insensitive
substrings, so the nickname is matched inside other words only if the user
adds it as a keyword. The rules receive only the `mentioned` and `keyword`
flags: a Matrix adapter would set `mentioned` from the
event's intentional mentions (`m.mentions`) and push rules instead of parsing
text, so no `@`-specific rule is needed in `app`. Our own messages never
notify (bouncer echoes), and neither does replayed history: `irc-core`
(`replay::ReplayTracker`) sets `replayed` on a PRIVMSG or NOTICE that has no
user mask (a line from the server or bouncer itself, such as Tiarra's
Log::Recent replaying channel logs as `:tiarra NOTICE #chan`), that belongs
to an IRCv3 `chathistory` or `znc.in/playback` batch (or a batch nested in
one; see batch under IRCv3 capabilities). A server-time tag alone never
marks history, however old (D022).
Replayed messages still appear in the log (`model::Provenance::Replayed`) and
mark their channel unread (NOTICEs never do), but are neither highlighted there nor in the
channel tree. Nothing notifies while the chat window is
focused and the message's conversation (its private conversation, or the
server view for a private notice kept in the server log) is selected. At most five notifications are shown per ten seconds so bouncer
history playback cannot flood the desktop; the log and unread marks are
unaffected. Showing can block (D-Bus, macOS delivery confirmation), so a
dedicated thread does it; UI tests record notifications instead.

For ordinary messages, the same matches are shown in the logs whether or
not notifications are on. NOTICEs do not generate these matches.
They are found once, when a live channel or private message from someone else
arrives (`runtime::mentions::find_mentions`): `irc-core::text::mention_ranges` and
`app::notifications::keyword_ranges` run on the text without formatting codes
(for a `/me`, on the action only), and `irc-core::text::plain_ranges` maps
the matches back to byte ranges of the received text. A nickname match that
overlaps a web link (`app::links::find`) is dropped, since it is part of the
address; keywords are not filtered this way. Both kinds are then filtered
by the excluded text (`Notifications::exclude_keywords`, comma-separated,
case-insensitive substrings, empty by default, added without a version
change): the occurrences of the excluded strings in the plain text are
found once (`notifications::keyword_ranges`), and every mention or keyword
occurrence overlapping one is dropped (`ranges_outside`,
`keyword_ranges_outside`). Keyword occurrences are judged one by one as they
are found and merged on the fly, so a neighbouring or overlapping valid match
survives an excluded one while no list of all occurrences is kept. outside it still count and the logs, channel-tree
highlight and notifications agree. Private messages notify regardless. The match is one forward sweep
over the two ascending lists, so it is linear in matches plus links (a 16 KiB
body full of links holding the nickname costs one extra link scan). The ranges are kept in
`model::Message::highlights` (moved past the `[NOTICE]` marker or a server-log
prefix by `MessageMeta::after_prefix`), and whether there are any decides
the channel-tree highlight and the mention and keyword notifications. A
nickname wrapped in color codes therefore counts and is drawn alike, and a
later nickname or keyword change leaves earlier lines as they were marked.
The channel and combined logs draw the ranges bold in the theme's highlight
color (light `#D46A8E`, dark `#EFA0BE` by default, matching the pastel pane
colors). A channel that receives a mention or keyword while it is not selected
is recorded in `AppState::highlighted`, and the channel tree draws its name in
the highlight color until it is selected.

## Credentials

```text
settings / IRC connect / image upload UI
        |
        v
ui::secrets (GPUI global holding the one CredentialStore)
        |
        v
storage::credentials::CredentialStore
        |
        +-- SystemBackend::shared() (one per process)
        |     macOS: VaultBackend, every secret in one Keychain item `secrets`
        |     else:  EntryBackend, one Credential Manager / Secret Service
        |            entry per secret
        |       -> EntryStore -> keyring crate (zbus for Secret Service)
        +-- LocalFileBackend: credentials.json, 0600, atomic replace
        +-- MemoryBackend: tests
```

Secrets are addressed by `SecretKey`, whose names come from stable internal
IDs: `connection/<profile-id>/server-password`,
`connection/<profile-id>/sasl-password`,
`connection/<profile-id>/sasl-key` (the SASL ECDSA private key, D072),
`connection/<profile-id>/filehost-basic` and
`connection/<profile-id>/filehost-bearer` (manual FILEHOST credentials),
`connection/<profile-id>/channel-key/<channel>` (D052) and
`uploader/<provider-id>/<account>/credential`. Profile IDs are the existing
`ircnet`, `ircnet-ipv6` and legacy `custom-N` IDs remain unchanged. New custom
profiles use `custom-<UUID v4>` so deleting and adding a profile before saving,
or a failed credential cleanup, cannot make a new server inherit old passwords.
Saving settings deletes the secrets of removed profiles. `Secret` redacts
its `Debug` output and zeroes its buffer on drop (best effort). Credential
errors are mapped to sanitized text; keyring payloads, which may contain secret
bytes, are dropped. The settings file records only the backend choice
(`credential_backend`) and, per profile, a note of which passwords are in the
store (`server_saved`, `sasl_saved`, and `sasl_key_saved` for the SASL key;
the old `remember_passwords` counts as both passwords). Settings shows the saved state from the note, so opening it, picking or
adding a server never reads the store (D068); a connection reads the store and
corrects the note in memory only (#1912). The manual FILEHOST Basic password and Bearer token have
the same kind of notes (`filehost.basic_saved`, `filehost.bearer_saved`) and
the same Save, Change and Delete buttons on the Connection tab, without the
"save password" box: they are not used to connect, so only a registered
server can save them. Removing a profile deletes them with its other
secrets, and a backend switch moves them (`connection_secret_keys`). The
profile's FILEHOST mode, manual URL, Basic user name and approval are in the
settings file (D119); the settings window takes the approval over from the
file, as it does the notes, since only an upload writes it.

The manual URL holds no credential (#2019). `model::uri::url_has_credentials`
(a user name, password or token-like query or fragment parameter, the rule of
`media::policy::publishable_url` too) is the one test, and
`model::uri::without_credentials` what may be kept instead: the settings
window refuses to take such a URL over (with the reason, without repeating
it), and `Settings::normalize` (load, save, export, import) keeps only
`https://removed@host/path` in its place. That is the same destination and is
still refused at upload, so nothing is sent elsewhere and the user re-enters
the credential under authentication. A text without a host that could hold one
becomes `https://removed@invalid.invalid/`, as does a URL within the length
limit whose reduced form is over it, so the manual destination never turns
empty. The settings warn about a reduced URL by its parsed user name
(`model::uri::had_credentials_removed`). An approval of an announced URL
with a credential is dropped.

**Threads (D087, #640).** The UI thread never calls the store. Every read,
write, deletion, probe and backend copy is a job for `ui::secrets::run`, which
queues it for the one `credential-store` thread and hands the result back as an
event: the caller does `cx.spawn(async { let r = run(..).await; this.update(..) })`
and goes on there. One thread means one queue and no lock contention: a slow
read (a Keychain prompt, a D-Bus answer) holds up only the jobs behind it,
never the UI, and two threads cannot take turns at the backend's lock to stop
it (#638). A job uses the store that is current at its place in the queue, and
jobs run in the order queued; the move to another backend is one job that
switches the store as it ends (`run_switching`), so what is queued during it
lands in the new store. A job that panics is caught per job: it is not run
again, its switch (if any) is not applied, its future resolves to `None`
(`secrets::stopped()`, never a success), and the jobs behind it go on. The
exception is a panic in the job that moves the secrets to another backend
(`run_switching`): how far it copied, saved the setting and deleted the
originals is unknown, so the store in use may not be the one the settings
file names. The worker is then failed until the app restarts: this job and
every later one resolves to `None` without running, so nothing is written to
the wrong store (an accepted limitation: credentials are unavailable for the
rest of the session, with the error shown, instead of silently diverging). A
failed thread spawn fails every job the same way; nothing falls back to the
UI thread. A reconnect whose read fails this way shows the error on its own
network only while its retry token is current. A result read for a profile
that has changed is read
again (D087). A flow that needs a result
before it can go on (connect, reconnect, the credential dialog's channel
keys, the upload service's token, Connect and the draft's Save in settings)
is split at the read: the part before it is synchronous, the rest runs in the
continuation, which re-checks that its connection, server or dialog is still
the one asked about (retry token, shown server, `reading_saved`, a dialog's
`submitting`). Startup reads all its servers in one job. Tests install an
in-memory store without a thread (the job runs at once, its result still
arrives through the future, so a test calls `run_until_parked`); a test of a
slow store installs `secrets::Worker::start()` with a gated backend. The
settings file stays small synchronous I/O on the UI thread. Deleting the
secrets of removed servers is queued after the settings are written; one that
fails is kept in the window (`forget_pending`) and tried again by the next
save, and its error is shown as the autosave error. An ordinary quit
(`quit_app`) does not end while a credential job is outstanding
(`secrets::pending`): a job counts from the moment it is queued until its
caller has taken the result in and run what follows (the note in the settings
file, the report), so a finished worker job whose note is not yet written still
holds the quit. The chat window then shows what it waits for
(`quit_dialog`) and quits by itself, through the usual checks, when the store is
idle (`secrets::idle`, woken by the release of the last job). After two seconds
it offers "Keep waiting" and "Quit anyway" (`secrets::abandon`); Cancel gives
the quit up. A failed save is not a success. `quit_app` leaves the decision to
the chat window (`quit_checked`), in this order: while the wait dialog is up
nothing is decided (a second quit request cannot end an unanswered failure);
a job still out is waited for; a note still unwritten is written again; if it
cannot be, or if a save or delete failed while waiting (`secrets::failed`,
counted by `CredentialStore::write_failures` or a lost job), the quit does not
go on and the dialog says so, offering "Quit anyway" or Cancel (which
acknowledges a store failure). A later quit retries the note. The dialog's
buttons act on the key press only, so the key release does not press the
button that takes its place.
A failed settings save with edits to lose still refuses the quit
(`settings_block_quit`; see "Settings window saves"). The system's shutdown and signals cannot ask and only
wait up to two seconds for the queue (`secrets::flush`); a forced quit, a kill
or a power loss may leave a save or delete undone.

The store is touched only when the settings file notes that a secret is saved,
or when the user acts on it, because reading any entry can ask for the login
password on macOS (#643). Saving settings, or connecting a server that has no
noted channel key, therefore never reads it. For channel keys the note is
`ServerProfile::keyed_channels`: connecting and the refresh after an auto-join
change read only the noted channels, the refresh runs only when a noted channel
was added to the list, and a read that finds no key leaves the note (D052,
#1905). A key saved while the first scan is pending is noted in
`early_keyed_channels`; finishing the scan moves those notes into
`keyed_channels` (#1864).

**Settings write lock (#1907).** Every write of the settings file holds
`settings.lock` beside it (`storage::lock_writes`, through
`settings_file::writing`), across programs as well as threads. A settings
window save holds it from the values it takes over from the file to the write
of the whole form, so another client's save lands before that read or after
that write, never between them. It is waited for at most two seconds, since
the window saves on the UI thread; a save that cannot take it fails like any
other write. It is held only across small file operations, never across a
store copy, a prompt or an await. Not covered: a hand edit or an older version
takes no lock.

Everything else that changes a part of the settings (the chat window, dialogs,
notes) goes through `settings_file::update`: it reads the file, applies the
edit and writes the result under one lock, and writes nothing when the edit
changed nothing. An edit states only what the user changed and never starts
from a window's own copy, so nothing another client saved is undone. A file
that cannot be read is an error and is never written over. A missing file is
one with default settings: an old copy does not bring back servers the user
moved away (#1922), and an edit of a server the file does not hold is refused
or dropped. Only an import (`settings_file::replace`) replaces an unreadable
file, after keeping a backup. The window's `saved` copy takes over only the
edit itself or goes through `apply_settings_change`; replacing it with the
file's contents would mark another client's change as applied when it is not.
So the saved notes are never written over another client's change (#1906):
a settings window note left unwritten (`note_in_file`) stays in the window
only, as after a failed save; the chat window's (`write_pending_notes`) stay
pending for the next save.

**Settings window saves.** The window holds a whole form, so before each save,
and when it is activated, it merges the file into the form
(`SettingsWindow::follow_file`, `storage::merge`). The merge compares three
copies: `saved` (what the file held when this window last read or wrote it),
the form and the file. What was changed in the form wins and everything else is
the file's, for every setting, so a new setting needs no code here. Rules that
are not value by value:

- A server is matched by ID and is gone when either side removed it. The order
  is the file's unless a server was moved in the form.
- A destination (`ServerProfile::take_destination`) is not mixed from two
  hosts: the side that changed the host gives all of it, the form when both
  did (D090).
- Notes of stored secrets and the FILEHOST approval are always the file's.

Another client's selection does not switch the server the window shows. The
window then keeps the file's selection when it saves
(`SettingsForm::selected_elsewhere`), until the user picks or adds a server.

Fields still showing the old value show the merged one; text being typed stays.
The form discards drafts for removed servers. It clears typed secrets whose
destination changed and shows a notice. Moving only the manual FILEHOST
endpoint leaves IRC passwords intact. A port or an account typed for the old
host is replaced when the host changes. `saved` then
is the file, and the chat window is given the difference. A file that cannot be
read fails the save and is not replaced.

**A file that goes missing (#1938).** Once the settings window has read or
written the file (`SettingsWindow::file_seen`), a missing file fails the save:
the form holds what was in it, and writing the form would bring that back. The
read that fills the form when the window opens counts, so it is not read a second
time to decide. A new server's Save stores the marked passwords only after the
server is written, so none is left for one that was never registered. A change of the
credential backend is refused the same way, since it too would write the form,
and before anything is copied when the file is already gone. The edits stay in
the window, and once the file is back the next save merges it as above. A file
that was never there is made by the first save.

**Leaving after a failed save.** Closing the window or quitting after a save
failed for any reason goes on when there is nothing to lose. With unsaved edits
or typed secrets it asks whether to discard them and close (the quit then goes
on) or keep editing (`save_or_discard`). While a store job or a host change is
pending it is refused without asking.

**Concurrent writers of the credential notes (CRED-3, CRED-4).** The backend
choice is changed only by `settings_file::set_credential_backend`, a short
read-modify-write that sets that one field and, on the store thread, flushes
the file and its replacing rename to disk (`storage::save_durable`: the
directory on Unix, `MoveFileExW` write-through on Windows; a failure keeps the
originals) before the old
store's secrets are deleted, so a power loss cannot leave the old choice with
the originals gone; `settings_file::save` (every
whole-file save and a settings import) keeps the file's choice, so a window holding an older
snapshot cannot write the old store back while or after the secrets move. The
file lock is never held across the copy. When recording the choice fails, the
copies are deleted only if the file is read back still naming the old store; if
it names the new store (the replace succeeded and a later step failed) or
cannot be read, copies and originals both stay (#1016). A channel key written to the store
and confirmed is noted in `keyed_channels` even when its connection has gone
(a reconnect); only the running connection's configuration is skipped then.
Results of one channel are ordered by the order the writes were queued, not by
the order the callbacks arrive, so an older success cannot undo a newer one; a
failed write changes no note. A note the file refuses stays pending
(`pending_notes`) for the next save. What is pending is only what this client
changed (`PendingNotes`: the channels marked or unmarked, the password notes
flipped, a finished first scan), made to the file as it is then, so it does not
drop a note another client wrote meanwhile (#1898); only deleting the old
host's passwords clears every note. Pending changes are written only onto a
profile that still names the host they were made for (`host_differs`, D090), so
one that another client moved keeps its own notes (#1886). A password note
corrected by a read is still pending until the next write, so clearing a stale
one can undo the same one saved again by another client in between; a read
never drops a channel note (#1905).

A job that lists keys from the notes (the move of the secrets, #1001) is queued
only when no credential job is outstanding (`secrets::idle`), so a channel key
saved before it is noted in the file first. A removal of servers also lists the
keys the file notes for the profiles being removed, and a channel key whose
save finishes after its profile was removed is deleted when the save is taken
in (`key_store_written`).

**What another program changed (#2017).** CayenChat, Cayenslate and the
translation service share the stores, so a remembered value or absence would
bring back a deleted secret or skip a delete. The local file and, outside
macOS, the system backend (`EntryBackend`) keep nothing and ask each time.
The macOS vault is kept in memory to spare password prompts and read again for
every write and whenever `credentials.stamp` beside the credential file has
changed; a writer replaces the stamp with a new random value before writing
the item, and both writing and reading the item hold the programs' lock, so
no reader keeps what a write under way is about to replace, also when the
writer dies. A stamp that cannot be read, or a lock that cannot be taken, is
an error, not "not saved". A change made by other means (Keychain Access, an
older version that writes no stamp) is seen after a restart. On macOS the
legacy Keychain asks
for the login password per item whenever the app's signature is not on the
item's access list, which for the ad hoc signed builds means after every
update, so `VaultBackend` keeps all secrets as one JSON map (same layout as the
local file) in the item `secrets`: one prompt per launch, and one after another
program writes it. Secrets that earlier versions stored as separate items move
into it the first time they are read (a missing item is looked up without a
prompt; the programs' lock is held from that read to the move, so a delete
cannot be undone), and setting or deleting a secret also removes its separate
item. Other platforms keep one entry per
secret, because Credential Manager limits entry size and Secret Service
unlocks a whole collection at once.

The vault is written with one `SecItemAdd`/`SecItemUpdate` call
(`security_framework::passwords::set_generic_password`), not through `keyring`,
whose `set_password` first looks the item up with its data and so asked once
more: saving a password into an existing vault asks for at most the read and
the write (#635).

A switch of backends hands the vault all its secrets at once
(`CredentialBackend::set_all` and `delete_all`; the other backends take them
one by one), so each step reads the vault at most once and writes it at most
once, however many secrets move (#2083; three saved one by one cost three of
each). Out of the vault: one read to show or copy the secrets (none when
already read), then one read and one write to remove the originals. Into it:
one read and one write to save. A batched save follows the same rule as a
single one: an empty value deletes the secret, and if its separate item cannot
be removed the save fails before the vault is written (the old value would come
back after a restart; a failed removal is tried again next time). A refused save
stored nothing,
so nothing is removed afterwards (what the vault already held stays, and the
store is not asked again); a refused removal reports every key still there.
These are accesses to the Keychain item, counted with a fake store, not
dialogs: whether macOS asks for each one depends on the item's
access list and on the user's answer ("Allow" or "Always Allow"). Old
separate items are still looked up and removed one by one.

The backend is chosen explicitly (settings version 11, default System). Opening
never falls back to another backend. The Credential Storage tab probes the
system store on a background task (D-Bus may be slow) and offers the local file
when it is unavailable; switching requires confirmation for the local file and
moves known secrets, channel keys included (D052): `copy_secrets` copies all,
the new choice is saved, and only then are the originals deleted, so a failed
copy or settings save leaves every secret in the store still in use (the
copies are removed again). A source whose first read says it is unavailable is
switched away from with nothing moved; one that answered and then fails stops
the switch. A copy that cannot be removed again is recorded (below). Once the
choice is saved the switch stands: if the old store refuses to delete some
originals (`Copied::remove_originals` returns their keys), nothing is rolled
back and the new copies stay, but the settings window shows a distinct warning
that credentials may remain in the previous location (plaintext for the local
file), without the secret or the error detail (CREDN-1).

**Switches and other programs (#2017).** A switch holds the stores' write lock
(`CredentialStore::lock_for_switch`) from its first read to the last deletion,
so no other program writes, deletes or switches between two of its steps; what
it asks for waits, also while the copy waits for a permission dialog. Under
the lock:

- If the settings file already names the target, another program switched
  first. Nothing is copied or deleted; this program only takes up the target.
- The switch stops while the target holds a recorded original (below) that the
  copy would not overwrite (`Leftovers::check_overwritten`): the secret is not
  among those moved (a key no longer in the settings), was deleted, or the
  source cannot be read. The record cannot tell the original from a value saved
  there since, so a person removes it rather than have it deleted or an old
  secret back in use. `copy_secrets` decides this from the same read of each
  source secret as the copy, so the source cannot go away between the two.
- A retry of the recorded deletions takes the same lock and treats the store
  the settings file names as the one in use.

Another running program keeps the store it opened until it restarts; what it
saves or deletes in the old store after the switch does not reach the new one.
Changes made without this lock (Keychain Access and the like) are not held
back.

**Originals left behind (#1208).** The warning above is not only a message:
before the choice is saved, the switch writes the keys it copied to
`credential-leftovers.json` beside the credential file
(`credentials::leftovers::Leftovers`, `0600`, replaced whole and flushed). The
record holds key names only (internal profile IDs, provider IDs, channel
names), never a value, hash or part of one, and is a file of its own so that a
whole-file settings save, an import or an export neither erases nor copies it.
Only the store thread writes it. If it cannot be read (an error, never "empty")
or written, the switch stops before anything is committed and removes its
copies. After the deletion, what was deleted is dropped from the record and the
store now in use is forgotten (what it holds is live); a crash in between
leaves a superset, which a retry trims. A switch back to a store with a
recorded original that it would not overwrite stops until that entry is gone
(below, "Switches and other programs"). When a copy fails midway and a copy
already made cannot be removed again, its key is recorded for the target store
(`CopyError::left`, #2040). A write that returns an error may still have stored
its value (the local file is renamed before its directory is flushed), so the
failed key is read back from the target (#2049): the value just written is
deleted (and recorded if that fails), a different value is left alone, and if
it cannot be read the key is recorded without deleting. The read and the
deletion share the write lock (`delete_if`), so a later writer is not deleted.
When the switch is abandoned after all copies were made (the record or the
settings file could not be written) and a copy cannot be removed
(`Copied::remove_copies`), its key is recorded for the target store in the
same way (#2059). In either case, if that record cannot be written, the
switch's error message also names the keys not recorded before and the unused
location (#2048); nothing else remembers them. An entry for the store still in
use is inert, so a crash before the choice was saved shows nothing. While the
record has an entry for a store that is not in use, the Credentials tab shows
a warning that names the location (the file's path for the local file,
plaintext, said in the text), the key names (each through `shown_line`, cut to 60 characters), and a "Retry deletion" button, after a restart
and every time the window opens. A retry (a store job, so it cannot race a
switch) deletes an original only when the store in use holds a secret of the
same key and value; one that was changed, removed or re-created since the
switch, or any read that fails, is kept and reported, with the text telling the
person to delete it by hand in the unused location and retry to clear the
warning (an entry already gone is dropped). Nothing is deleted by key name
alone. Switching back to the old store forgets its entry. An unreadable record
shows a warning instead of silence. Not covered: a switch whose old store could
not be read at all records nothing (it never knew the keys), and there is no
startup notice outside the settings window. Removing a profile deletes its channel keys too.
Startup
does not migrate plaintext passwords; settings versions that could contain
them are rejected by the reader (D014). The settings form never shows saved
passwords: an unsaved password of a draft server has a field and a "save
password" box (written by the server's own Save), one of a registered server a
field with Save, a saved one "Saved" with Change and Delete, and Change
shows an empty field with Save and Cancel. A value typed and not saved wins
for the connection started from that form and is dropped with the window.

A connection never keeps an unsaved password (D068). `ServerSession::active_config`,
which reconnects start from, is stored with `ConnectionConfig::forget_secrets`;
a reconnect, a launch connection and a connection refused with 464 or by SASL read the
store when the connection starts (not the password that was refused) and ask for what is
missing in `connect_auth`'s dialog, which then replaces the error notice. The dialog asks
only for the refused side (the SASL side with an editable account name, written to the
profile's `sasl_username`). The one exception to keeping no unsaved password: the
passwords a connection sent are held in `ServerSession::sent_secrets` until it registers or
ends, so a refusal can send the other one again (a saved mark does not mean the store holds
the value sent, #1868); every other end and Cancel drop them.
The IRC library keeps its copy of the server password in its own `Config` for
as long as the connection lives and cannot be wiped from outside; the worker keeps
no copy of its own beyond the `PASS` command it sends, and the SASL handshake
clears its password after use.

The UI's stderr logger keeps `ureq`, `rustls` and keyring crates at warning
level even under `RUST_LOG=trace`; `irc-core` and `irc-proto` log no lines.
The copied connection transcript masks credential commands
(including `REGISTER` and `VERIFY` of IRCv3 `draft/account-registration`, which
the input history does not keep either); it is independent of the Experimental
tab's debug file logging.
The vendored XIM x11rb client (the one the app uses) logs only the name of
each request it sends or receives, at every level: the requests carry the text
being composed and committed, and the forwarded key events (#1361). The unused
xlib client and the XIM server side (`server/connection.rs`) are unchanged and
still log whole requests; fix their logs before enabling either. `cosmic_text` logs the lines
it shapes at trace level, typed text on screen included, so the logger in
`crates/ui/src/diagnostics.rs` drops its trace records (`cosmic_text` and its
modules); its debug and warn records, which hold no text and help with font
fallback problems, stay (#1366). This is not a guarantee that `RUST_LOG=trace`
output is free of text: other crates' trace output was not reviewed.

`Settings::experimental` is an additive, serde-defaulted preference group
(default off, no settings version change). When `debug_logging` is enabled,
`ui::diagnostics` redirects stderr to the user's absolute `stderr_file` path
in append mode and sets the logger to debug, retaining the sensitive-target
filter. This includes Rust's `eprintln!` and default panic hook, not only
`log` records. Windows uses `SetStdHandle` and retains the file handle, even
when a GUI launch has no original stderr handle; Unix replaces descriptor 2
with `dup2`. No console is allocated. A stderr lock serializes switches with
Rust stderr writes. Disabling restores the original destination and the
`RUST_LOG` level (warn by default); changing paths opens the new file before
replacing the old destination. New Unix log files use mode 0600. There is no
background logging thread, timer or in-memory log queue; disk writes are
synchronous, and logs grow until disabled (no rotation).
Only a regular file is accepted, judged from the opened handle; Unix opens
with `O_NONBLOCK` so that a FIFO without a reader fails instead of blocking
startup (#1345), through `file_dialog::open_regular` (#1350).

Startup applies saved logging preferences before GPUI initialization. Failures
are shown as a startup notice without stopping the app. Settings changes apply
immediately through the existing save path;
while a new server form is incomplete, experimental preferences are persisted
independently so they do not require finishing the connection form. Opening a
file must succeed before saving the preference, and a settings-save failure
attempts to restore the previous output. The Experimental panel
shows the actual active destination separately from the selected file and
surfaces errors. A file-picker cancellation changes nothing. Tab headers wrap
so the additional tab remains reachable in the fixed-width settings panel.
Windows release binaries use the windows subsystem; debug builds retain the
console for development. Native libraries that cache their own stderr
handles are outside the Rust stderr redirection guarantee.

## Attachments and image sharing

```text
image paste (draft TextInput propagates image-only Paste)   file drop on draft row
                         \                                   /
                          v                                 v
                 ui::image_upload -> model::Attachment (sniffed, 32 MiB guard)
                          |
                          v
           app::attachments::AttachmentFlow  (GPUI-free state machine)
             offer -> Configure | Reconnect | Confirm | Busy
             confirm -> UploadJob (once) ; finish -> InsertLink | Failed | Ignored
                          |
                          v   (IRC only)
           upload::ExternalUploader (background executor, blocking HTTPS;
             ImgBB, or this connection's FILEHOST)
                          |
                          v
           link inserted at the originating draft's cursor; never sent
```

In a draft (and the avatar URL field) Paste picks the clipboard format in this
order: image data, with any text that comes with it ignored (a screenshot can
carry its file path); else the system's file list (`ClipboardEntry::ExternalPaths`,
for example Windows CF_HDROP or the X11 and Wayland `text/uri-list`)
holding exactly one local file named like an image
(a network path is never taken, whichever of `\` and `/` starts it), read off the UI thread by the file-drop path;
else the text. Text that merely looks like a path is never opened, a failed read
or an unset uploader shows the usual notice and never inserts the path, and
other inputs paste text as before. The vendored macOS and Wayland readers
return an image offered next to the text or file list as an extra entry
(`ClipboardItem::text()` still gives the text), so this order holds there too
(X11 and Windows already read the image first; see each `PATCHES.md`). Windows synthesizes CF_DIB from CF_DIBV5, so
the vendored reader needs no CF_DIBV5 branch. Paste and drop share the flow and the prompts
(confirmation naming the provider and the public-link consequences, setup
guidance, reconnect guidance after an authentication failure). The flow allows
one upload at a time; cancelling abandons the wait but cannot recall a request
already sent. The UI knows providers only by registry ID and display name.

A HEIC/HEIF attachment bound for a public image host is converted to JPEG by
`ui::heic` on the background executor, before the upload (D109): for a chat
image while the confirmation is open, for an avatar upload just before sending.
The result goes through the host's gate like any JPEG, which also holds it to the
size limit. Other destinations get the original. The converter is the system's
(macOS: ImageIO, in `ui/src/heic/macos.rs`; Windows: WIC, in
`ui/src/heic/windows.rs`; Linux and FreeBSD: libheif, loaded at run time, in
`ui/src/heic/libheif.rs`) and judges the declared size against the limits for
the user's own files (`media::Limits::own_file`) before decoding. `ui::heic::to_jpeg` runs it under the
decode gate of `media` (`spec/performance.md`, "Upload conversion memory and
time"). The libheif one also caps the size inside the library
and checks the decoded size, depth and stride before reading the pixels. Where
it cannot read the file, or the system has none (no libheif, or none with a HEVC
decoder), the original goes to the gate, which refuses it with the advice to
convert it to JPEG or PNG; on Windows the advice also names the Store
extensions WIC needs. An avatar upload starts only if its job is still the
current one when the conversion ends, so a cancel during it sends nothing.

The same preparation (`image_upload::prepare`) takes `media::resize::Options`, a
longest side and a JPEG quality (D111). Other formats, GIF excepted, are shrunk
by `media::resize::shrink`; HEIC/HEIF are shrunk by their converter in the one
conversion. A picture that cannot be shrunk as asked ends the upload with its
reason, and the host's gate follows as above.

The confirmation of a chat image (`ui::upload_dialog`, drawn in the chat window,
#1332) starts from the saved longest side and quality and lets them be changed
for this upload only; nothing is written to the settings. For the choices shown,
`image_upload::preview` runs the preparation, which ends in `upload::prepare`,
the part of the gate that decides the bytes, in the background. The dialog shows the
chosen image's dimensions and length, and those of the bytes made (unknown while
converting). `media::resize::dimensions` reads them from the header, not held to
the longest side a decode allows. For a PNG it reads IHDR alone, without a
decoder, so a PNG's eXIf orientation is not reflected in the sizes shown. Upload
is enabled only for a result within the host's limit and retains that `Prepared`
for sending. FILEHOST sends it as it is; a public image host's request body is
built through the gate again, where BMP and TIFF results are already PNGs, so
this does not decode them a second time. A picture
that cannot be made as chosen, or is over the
limit, shows the reason and waits for another choice or Cancel. One conversion
runs at a time; a choice made meanwhile is converted when it ends. Cancel or
Escape drops the dialog and its conversion's result and sends nothing. The
host's limit is therefore not judged on the original image: only the 32 MiB
attachment guard applies before the dialog. Notices check the upload dialog
directly rather than mirroring it in the native prompt flag. Commands that would
move focus or state into the chat behind the dialog (search, channel switching
and the rest of command dispatch) are ignored while it is open. Opening another
window and switching app-wide settings are not blocked, as they do not affect
what the dialog sends. Avatar uploads have their own confirmation (the editor)
and no resize choice.

Clipboard Paste reads are asynchronous. On Wayland, the vendored GPUI reads
the offered pipe with nonblocking reads and yields between readiness checks,
with a 32 MiB limit and a single five-second deadline for the full read. A new
Paste, resetting the input's contents, or the input/window going away drops
the read task; dropping its future closes the pipe without waiting for a
background worker to process a cancellation signal. Image paste is applied
only while its originating draft remains selected; settings profile fields
cancel their reads when repopulated. Expiry or an over-limit payload is
treated as an unavailable clipboard item. Other platforms use their existing
clipboard read behind the same asynchronous API.

Matrix support, if added, keeps the shared parts (`model::Attachment`, the
selection-to-attachment UI actions and the confirmation/progress presentation)
but replaces the transport step with the Matrix client's native media upload
producing an `m.image` event. It must not implement or call
`ExternalUploader`, and `upload` must not grow Matrix types. Displaying images
is the separate `media` layer below.

## Inline image previews

```text
channel message text (channel log row being drawn, previews on)
        |   Message::links (app::links::find when the message was added;
        |   the same recognition as link opening)
        v
media::policy::image_link -> media::MediaRef::Link   (direct image link only)
        |
        v
media::cache::PreviewCache  (one per app: dedupe, bounded queue/in-flight,
        |                    byte budget, failures, generation)
        |   next_job
        v
GPUI background executor: media::load_thumbnail
        |   Fetcher (HttpFetcher: checked redirects, public addresses only)
        |   decode: sniff, header dimensions, capped decode, resize (colors
        |   weighted by alpha, #1296), BGRA, alpha bleed (#1303); neither
        |   for wallpapers
        v
ui::previews: RenderImage in the cache; the row draws `img` below its text;
evicted images are removed from the GPU sprite atlas (Window::drop_image)
```

Discovery, loading and display are separate. `MediaRef` is the boundary: IRC
only produces public links, a Matrix client would add its own reference
(`mxc://` plus server thumbnails) and `Fetcher` with its own transport and
authentication, and reuse decoding, the cache and rendering. Nothing here
depends on an upload provider or account, and `ExternalUploader` is not used.

Rows request their preview while they are drawn, so only rows the virtualized
log lays out (the viewport plus its 400 px overdraw) cause requests; receiving
or retaining image links fetches nothing. The log and host share one
`PreviewRows` cache. The first request into an empty queue emits
`ChannelLogEvent::PreviewsQueued` after building the row, even if the link
has no placeholder yet. The host starts loads when slots are free and
continues draining the queue on preview and avatar completions.
Only message rows of the channel log
(channels and private conversations) preview; the combined log, the server
log (diagnostics) and activity lines stay text-only, and link opening and selection
work on the text as before. A pending preview reserves a box of the full
preview height so a finished load does not move the row. When the finished
height differs (a wide image, or a failure's one line, D110),
the rows that showed the placeholder have their measured height replaced in
their `LogList` (`LogList::invalidate`), except the row at the scroll top,
which is on screen and remeasured anyway; the list is not reset. A finished
load notifies the channel log, the only pane that shows previews.

Turning the setting off takes effect immediately: the cache stops answering,
cancels running loads (checked between reads and before decoding), forgets
every record, bumps a generation so late completions are dropped, and hands
decoded images back for release, and the HTTP agent with its idle connections
is dropped. No preview thread exists; loads run on GPUI's shared background
executor. The only timer is one 200 ms delay per started load, for its spinner
(D110), so none is created while previews are off. The limits, formats and
remote-loading rules are in D018 and `performance.md`.

## User avatars

```text
irc-core metadata (draft/metadata-2) + peer_avatar (CTCP AVATAR, opt-in)
        |  (metadata first)                                a future Matrix client
        |  Event::UserAvatar / AvatarMoved / AvatarsReset      |
        |  Event::PeerAvatar (CTCP AVATAR, D058)               |
        v                                                      v
app::avatars::AvatarDirectory  (per network: user key -> avatar reference,
        |                       occupancy delimited by message sequences;
        |                       CTCP AVATAR: name -> latest picture)
        |   for_message(network, key, sequence) / current(network, key)
        v
ui::avatars (only while "Show user avatars" is on, only for drawn rows)
        |   media::policy::avatar_url ({size} -> 32) -> MediaRef::Link
        v
media::cache::PreviewCache (separate small avatar instance)
        |   next_job, fetch slots shared with previews (3 in flight)
        v
media::load_thumbnail (HttpFetcher, Limits::avatar(32): centered square)
        v
RenderImage in a fixed 16×16 slot (channel-log message rows, member rows)
```

Presentation and protocol are separate. The Appearance setting "Show user
avatars" (off by default) decides whether avatars are displayed and
downloaded; whether IRC avatar references are received depends only on the
server (metadata) and the per-server peer avatar option (CTCP AVATAR). `app::avatars` stores avatar references
(for IRC, the metadata URL template) keyed by network and a
protocol-folded user key (IRC: RFC 1459 case-mapped nickname); it knows no
protocol and fetches nothing, and nothing is copied into retained messages
(`model::Message` is unchanged). A Matrix client would fill the same
directory from room member events and resolve its references through its
own authenticated `Fetcher`, without the IRCv3 option or any uploader.

Identity policy: an avatar belongs to one *occupancy* of a name, from the
next message sequence after it was first seen until the user quits, leaves
the last shared channel, changes name, is removed, disconnects, or the
capability is lost. Messages that arrived during the occupancy show it,
also after it ended (one retired occupancy per name is kept); a later user
of the same nickname starts a new occupancy, so historical lines of an
earlier occupant never show the new one's image, and lines received before
an avatar was known (including replayed history, and a later joiner's
lines before the lookup answer) show none. Registered and
Disconnected events end every occupancy of their network; resetting or
removing a server forgets its directory. The member list shows only
current occupancies. Bounds: 2,048 current and 512 retired entries per
network, the oldest-ended retired entries dropped first.

CTCP AVATAR is the exception (D058): it is a stop-gap for servers without
metadata and is not held to occupancies. Its picture belongs to the sender's
mask `nick!user@*.host.top` (per network, memory only, 512 masks, see
Peer avatars above) and, in the directory, to the name: message rows and the
member list show the name's latest picture (2,048 names per network, the
least recently set dropped first) on every line, earlier and
before-the-answer lines included, whatever the sequence. QUIT, leaving,
disconnects and the lost metadata capability do not remove it; a name
without a current holder shows the last picture learned for it. A metadata
avatar wins where its occupancy applies. The accepted cost: a different
person using the name shows the previous one's picture, also on the previous
one's old lines, until a lookup finds no avatar; IRCv3 metadata is the way
to avoid it. Removing or resetting a server forgets the directory, the
mask cache is dropped with the server's session.

Display: with the setting on (the only avatar switch, for every server),
channel-log channel message rows (not activity
lines, the server log or the combined log) and member rows get a
fixed 16×16 slot (below the 20 px line height, so rows keep their height)
between the time and the nickname, or before the member name. Rows ask for
their avatar while they are drawn, so only visible rows plus the log's
400 px overdraw cause requests; list row-height measurement does not register
an avatar input. A large roster fetches nothing until its rows are on screen,
and a URL shared by several users is fetched once. A loading avatar leaves
the slot blank; a missing or failed one shows the
nickname's default avatar (`ui::default_avatar`: the `defaultAvatar.js`
port, an SVG of 32 px rasterized by GPUI's `img`, kept per look in
`ui::avatars`, at most 512, cleared when the setting is turned off). With
the setting off there is no slot, no lookup, no fetch, no decode and no
default avatar; turning it off
cancels loads, drops late results (cache generation), releases the
records and drops the HTTP agent. Released images are removed from the GPU
atlas after the cached panes that currently show an image have redrawn, since
a cached pane replays its last paint. Each such pane is notified directly;
panes that no longer show the image do not redraw for its release. Atlas
registration is tracked separately from the image keys in the current cached
draw, so an image whose row has scrolled away is dropped without waking a
pane. Fetch completion and retry notifications match both the URL and pixel
size requested by a drawn row; losing the metadata capability also redraws a
drawn row whose image is still loading.

`media::policy::avatar_url` separates recognition from safety: an avatar
URL was supplied as an image, so no file extension is required (unlike
`image_link` for chat links, whose rules are unchanged), but the scheme,
credential, port and public-address checks, redirect checks, response type
(`image/*`, not SVG), sniffed content (PNG, JPEG, GIF, WebP, BMP, ICO; first frame
of animations), size limits and background decoding are the ones previews
use. Limits are in D023 and `performance.md`.

## Settings theme adapter

`ui::settings_theme` caches light/dark native OS theme variants and their
`native-theme-gpui` mappings (D019). Settings renderers use its palette and
button helpers, including model-row buttons rendered by the callback passed to
`translate-ui::settings`; the palette's `surface` is the native surface color flattened
over the window background, since dialogs and lists float on it and a preset's
may be translucent (Windows 11, #1241). Switches, checkboxes, sliders and rules are
`native-theme-gpui`'s widgets (`switch_field`, `checkbox`, `separator`,
`ui::slider`; D107). `TextInput::new_settings_field` opts settings fields
into the native font, fill, border/focus, placeholder and selection styling;
chat drafts and other prompts retain their original styling and editing code.
The app's saved theme mode remains authoritative. OS reads happen outside
rendering; non-macOS readers run in the background, with the existing palette
available during loading or after errors.

## Eased scroll between settings groups (#1154)

Clicking a group under the settings page that is already shown eases the list
to the group in 240 ms (ease-out) instead of jumping. A page switch, a search
change and the OS reduced-motion setting (`App::reduce_motion`) still jump. A
new click restarts the move; a wheel or scrollbar scroll ends it and the
sidebar follows the page again. The Kit does not offer this yet, so
`vendor/gpui-component` carries the patch (`vendor/gpui-component/PATCHES.md`);
switch back when a release has it. No setting, value, search or key behaviour
changes.

## Declared settings items (#262)

`ui::settings_items` declares a settings tab as a table of `Item`s: a switch,
a text field or a note, with its id, label key, platform visibility, an optional
"usable only while" condition, and, for the control, how the value is read from
and written to `Settings`. A text item's `store` parses the typed text and
returns the validation error, so the rule exists once. The shared code builds
the text fields (`SettingsForm::item_fields`), reads and validates them for the
autosave snapshot (`read_item_fields`, called by `snapshot`), includes them in
`text_fields` (autosave trigger, IME check), re-translates their placeholders
on a language change, restores their defaults and draws the rows
(`settings_items::kit_items`, into Kit rows). Autosave, secrets and server drafts are
unchanged (D021); secret values and screens with their own behaviour
(auto-join list, avatar editor, color picker, shortcut recorder) are not
declared and stay separate widgets. Rows use the existing settings palette and
`TextInput`. `settings_items::kit_items` is the thin adapter to
`gpui-component::setting`: it converts a table into Kit `SettingItem`s (a switch
becomes `settings_theme::switch_field`, a text item wraps its `TextInput` in
`SettingField::render`, a note becomes the description of the item above, an
unmet condition becomes `disabled`, a slider is drawn by a caller-supplied
control inside the Kit row, a `hint_key` becomes the description) and is covered
by conversion tests. The Appearance tab is drawn through it (see "Settings
window on the GPUI Kit"), and so are the Notifications tab (`NOTIFICATIONS_DESKTOP`,
`NOTIFICATIONS_KEYWORDS`, one group each) and the Application tab; the
tabs with their own behaviour build their rows by hand (see the list of
CayenChat parts under "Settings window on the GPUI Kit"). The
Application tab declares its switches, dropdowns and hints in four tables, one
group each (`APPLICATION_WINDOW`, `APPLICATION_BEHAVIOR`, `APPLICATION_TEXT`,
`APPLICATION_LOG`); `application_settings.rs` builds the rows no table can
declare: the language dropdown (a change retitles the window, so its setter
defers to the window), the login startup switch (it shows what the system
reports), the conversation log folder with its buttons and the settings file
buttons. The Reiwa mode switch is in `APPLICATION_TEXT`; the Connection tab
keeps its own checkbox for the same value. The Experimental tab
declares its automatic phrase switch and hint (`EXPERIMENTAL`); the debug log
rows are built by `experimental_page` (a switch that first asks for a file, a
file row with its chooser, and the status). Like the other
switches, the phrase switch is saved by the debounced autosave.

Choices (an enum setting) are declared with
`Item::choice` and `option!("label_key", field = Value)`, and `kit_items` maps
each to a Kit dropdown. The Keyboard tab declares the send and
notice key rows (`KEYBOARD_SEND`) and the channel number modifier and text key
theme rows (`KEYBOARD_MODIFIERS`) with the clash warning drawn after the
first (it depends on two settings); the shortcut recorder rows are Kit rows
(`keyboard_page`) whose control is the keys, a warning mark, Change and Reset. The Application tab's unread log position (a dropdown) and display
server rows are in `APPLICATION_BEHAVIOR` and `APPLICATION_WINDOW`. The Appearance tab
declares its theme mode row (`APPEARANCE_THEME`) and alternate rows switch
(`APPEARANCE_ROWS`). `Item::slider` declares a whole number on the shared
slider (`ui::slider`: pointer, drag and keys): its range, a suffix, a reset
button when wanted, and how the value is read and written. The five pane
opacities, the background blur strength and the two log line heights are
sliders, drawn by `slider_control` inside a Kit row; `ui::slider` keeps each
one's state with its element, keyed by id (D107). The color pairs, fonts and wallpaper are Kit rows holding
their own controls.

### Settings window on the GPUI Kit (#622)

The settings window is drawn by `gpui_component::setting::Settings`
(`ui::settings_kit`): the Kit's sidebar with its search field replaces the
former category list (#135), each tab is a `SettingPage`, each block under a
heading a `SettingGroup` and each row a `SettingItem` (name, one-line
description). `settings_theme::sync_kit` makes the Kit's theme follow the
settings palette (the native theme when it is loaded). The Kit's setters get
only `&mut App`, so a setter reaches the window through a `WeakEntity` and does
what the former control did: it changes the form, and the existing autosave
validates and stores it. Saving, validation and secrets are unchanged.

Switches, checkboxes, sliders and rules are `native-theme-gpui`'s widgets,
used as they are and drawn inside Kit rows with `SettingField::render` (D107).
Parts the Kit has, and which are used as they are: `dropdown` (a choice of a few values: the color scheme, the theme
being edited), `number_input` (font sizes). Kit-only look and behaviour is
accepted; none of these is imitated by a CayenChat widget. The font name is
the Kit's searchable `Select` (`font_select`), one dropdown per font: the
default font first ("System default", or the default monospace font for the
timestamps), then the system's fonts, listed when the first one is drawn. A
name held by the form that the system does not list is added to the list, so it
is shown and never cleared. The form's text field stays the value (saving, Reset
and the light/dark fonts read it): a pick is written to it, and the dropdown
follows the field.

The Kit draws its own icons (the minus and plus of the number input, the
magnifier of the search field, the carets and checks of selects) from
`gpui-kit-assets` (Apache-2.0, already a dependency of `gpui-component`, pinned
alike). The application's `AssetSource` (`toolbar::Icons`) returns CayenChat's
icons first and then the Kit's; a Kit part whose icon is missing draws an empty
box, so check the assets before blaming the part. The source is the
application's, so the widgets in dialogs (D107) get the icons too.

Parts the Kit lacks, drawn inside a Kit row with `SettingField::render`
(`field_item`: the Kit draws name and description, the control is ours) or
`SettingItem::render` (`element_item`): the color swatches with the
light/dark columns and the picker, the theme library buttons, the wallpaper miniature and its controls and
the rest of the list below. No tab is left outside the Kit: every tab is a
`SettingPage` (the old `render_items`, `panel` and `tab_heading` are gone).

A control holding a long sentence or a full path (the debug log file,
Cayenslate's `cayenslate` link) goes in `wide_field_item`, under the name and
description: beside them, `field_item` keeps it at its own width, which
squeezes the description and runs off the window (#1767).

CayenChat parts that stay inside Kit rows, and why (a part the Kit has is not
on this list; add to it only with a reason):

| Part | Where | Why the Kit's part is not used |
| --- | --- | --- |
| `TextInput` (`input.rs`) | declared text items (Notifications, Application), password / token / key rows, the avatar URL | secret fields are masked and go through `storage::credentials`; the URL field pastes images itself; validation is at the sink |
| Kit `Input` via `text_item` | Connection text fields | the input is drawn by `text_item`, not `SettingField::input` (see Connection below) |
| `ui::slider` around `native-theme-gpui`'s slider | opacities, blur strength, log line heights, channel settings | adds only the Page keys, keys for the fallback and focus by our handle (D107) |
| color swatch, light/dark columns, picker (`color_picker.rs`) | Appearance | no color field in the Kit |
| wallpaper miniature and controls | Appearance | no counterpart |
| theme library buttons (`settings_theme.rs`) | Appearance | actions, not values |
| shortcut recorder row (`key_recorder.rs`, `keyboard_page`) | Keyboard | records a key chord |
| credentials and account rows, auto-join summary, avatar editor | Credential Storage, Image Upload, Connection, IRCv3 | secrets and screens with their own behaviour (D021) |
| reset footer (`settings_reset.rs`) | every page | one Reset all per tab, placed at the left |

The Kit has its own `Input`, `Select` and `NumberInput`; the font name and the
font sizes use them. Where a Kit part has the same job as a former CayenChat
one, the former is deleted, not kept behind `render`.

Checked on Linux/Xvfb, English (dark) and Japanese (light) at 900 px and
520 px (760 px for Connection, the narrowest the window opens), tab by tab as
each moved: Appearance (all groups, number input, font dropdown, sidebar
search), Notifications, Startup & Behavior, Experimental, Keyboard, Credential
Storage, Image Upload, Connection and IRCv3. Not checked outside a person's
hands: macOS blur slider, the native file choosers (debug log, conversation
log folder, avatar image), moving secrets out of the system store, sending an
avatar to a server and dropping an image.

The Appearance tab is rebuilt: groups Theme, Pane colors, Text and link
colors, Hover popup, Transparency and blur, Fonts and spacing, Standard
wallpapers and Display, every row with a one-sentence description (Japanese and
English). Every other tab moved to groups one tab at a time (Notifications: Desktop notifications and Keywords, a description on every row, the platform hint under the first heading; so is Startup & Behavior: General, Window, Behavior, Text and links, Conversation logs and Settings file, a description on every row; so is Experimental: Display and Debug log, checked at 900 px in English (dark) on Linux/Xvfb, where the phrase switch persisted over a restart; the native file chooser was not exercised; so is Keyboard: Sending, Modifier keys (not on macOS: no choice there) and Shortcuts, each shortcut a Kit row with its own description, checked at 900 px in English (dark) on Linux/Xvfb, where Change recorded a key and Reset appeared; so is Credential Storage: one Storage location group, a Kit dropdown (System secure storage / Local configuration file) whose choice runs the same probe, confirmation and move as before, with the state of each place under it, checked at 900 px in English (dark) on Linux/Xvfb, where choosing System failed with the unavailable message and left the dropdown on Local; so is Image Upload: one Image hosting group with a Kit dropdown for the provider, an Account row (state, Connect/Reconnect/Disconnect) and, while a token is being entered, its field and buttons, checked at 900 px in English (dark) and Japanese (light) on Linux/Xvfb, where connecting an account showed Connected; so is Connection: groups Server, Authentication, Nickname and identity, Messages, Character encoding, Connecting and Avatars and display (`settings_window/connection.rs`), the server, SASL mechanism, encoding, character-reference and nick-collision choices are Kit dropdowns and TLS, certificate checking, SASL, plaintext PASS, connect on startup, regain ops, user avatars and Reiwa mode are Kit switches that call the same toggles as before, the text fields are the Kit's `Input` (the form's field keeps the text; the shown server's text is committed and saved when the input loses focus, as before; the input is drawn by `text_item`, not by `SettingField::input`, which keeps the first draw's getter and setter, so that a reload of the settings file, which makes a new form, would leave the shown input writing to a dropped field, and which resets the input to the form's text on every draw, ending an IME composition because marked text raises no change event; a composing input is left alone, and an Escape that ends a composition in any input does not close the window: `Window::focused_input_is_composing`, a capture of the Kit's `Escape` action, since the Kit ends the composition before the key reaches the window), the server dropdown is a `scrollable_dropdown` (a long list scrolls to the last server and Add server), and the text inputs, the nick-collision dropdown and the password and key rows keep the Kit's default side-by-side row (name and description left, control right); a text input is `TEXT_FIELD_WIDTH` (200 px) beside its name and `w_full()` when `options.layout()` is vertical, and the Kit decides when a narrow width switches to the vertical layout; `field_item` wraps every control in `flex_none()` and the fixed width keeps a long description from squeezing it (#1128), so nothing is cut at the right edge at 760 px, while the password and key controls, the auto-join summary, the avatar section and the Cancel and Save buttons of a new server sit in Kit rows; the long explanations stay as notes under their rows. Tab from the last painted field of the Kit's page would wrap to the sidebar because the next group is not painted, so `traverse` undoes such a Tab, scrolls the page by part of a view and Tabs again (`TabWrap`), until the focus lands in the page or the page cannot scroll. Checked on Linux/Xvfb with a window manager (focus events need an active window): 900 px Japanese (light) and English (dark), 760 px English (dark), a 40-server list scrolled to its end, a display name saved on Tab, and Tab through the groups to the end). So is IRCv3 (`ircv3_settings::ircv3_page`): groups Server (a Kit `scrollable_dropdown` of the servers, whose pick calls `select_server`), Features (one Kit switch per `Ircv3Feature`, which calls `toggle_feature`; the legacy-encoding warning and the next-connection note sit under them) and Avatar (the URL field, an Image row with Choose Image… and the upload state, an IRC server row with Send / Remove, a Peers row with Share / Stop Sharing, then notes for the outcome, feedback and the editor), every row with a one-sentence description in both languages (a test checks it). The URL field stays a `TextInput` in a Kit row because the pasting of an image into it is its own (`paste_avatar_image`); dropping an image works on the URL field and on the Image row, not on the whole section as before. The panel, the custom server list (`ircv3_server_list_open`) and the `panel` / `tab_heading` helpers are gone, and with them `panel_page` and `render_tab_panel`: every tab is a Kit page. The page's group names stay short because the Kit lists them in the sidebar, where a longer one is cut. Checked at 900 px in English (dark) and Japanese (light) on Linux/Xvfb: the dropdown, a switch, typing a URL (the Peers row appears) and Share with Peers (the shared URL is shown, Stop Sharing replaces the button). Sending to a server, an upload and dropping a file were not exercised there. The Kit's page is
the tab being shown: a page found drawn calls `follow_kit_page`, and
`show_tab` gives the Kit a new state (`kit_generation`) that opens on it.
Pages are built by `settings_kit::page`, which puts a line above every group
after the first in the Kit theme's `border` color (a top border on the
`SettingGroup`, nothing of our own); the reset footer's button sits at the
left, apart from the right-aligned controls of the rows.

The settings window's status message (`status_message`: the latest action's
feedback, or why edits are not being saved) is one line under the Kit's page,
outside what scrolls, so it is seen on every tab wherever the page is scrolled
(#1904). Pages do not draw it themselves. A very long one scrolls inside the
line's limited height.

Where the settings list the panes one by one (pane colors, opacities, fonts,
wallpapers) the order is channel log, combined log, member list, channel tree,
the panes by how much people look at them; an alternate row color follows its
log.

Tab follows the focus in the Kit's pages, in both products' settings windows,
through `ui-common::page_focus` (#2101): the Kit gives no scroll handle, so it
sends the page the wheel event it listens to, by the least amount that shows
the field. A `TextInput` reports its bounds to `ui-common::focus_reveal`; the
Kit's inputs report none, so theirs come from the patched gpui's
`Window::focused_bounds` (`vendor/gpui-pre/PATCHES.md`). A field the list has
not painted is approached a view at a time, and the page's own title is assumed
to cover the top 72 px. The auto-join dialog scrolls its list through its own
handle. Where the page is painted comes from the patched Kit's
`Settings::on_page_prepaint` (`vendor/gpui-component/PATCHES.md`): a field left
of it is in the sidebar, which may be resized, and Tab onto one never scrolls
the page. The font size rows are the Kit's `number_input`:
an empty box is left alone by the Kit (nothing is saved until a number is
typed), so the description does not promise a default for it.

Known limits: the Kit draws only the groups in view,
so tests that look for a lower control enlarge the window. Up/Down on the old
category list is the Kit sidebar's behaviour now. Experimental is no longer set
apart at the bottom of the list.

Layout checks (Xvfb): the Appearance tab in Japanese (light), English (dark) and
a 520 px wide window, top to bottom. At that width the Kit puts each control
under its name.

The Application tab was checked the same way at `405c957` (Linux/Xvfb, real
app, isolated HOME): Japanese (light) and English (dark) at 900 px, and English
(dark) at 520 px, every group from General to Settings file. All rows show a
description and the Kit controls; switching the language from the dropdown
renames the whole window and its title; the two log switches and the unread log
position (arrow keys and Enter) persist after reopening; the login-startup
switch creates and removes its entry in the isolated HOME. Screenshots are on
the `ghwatch/issue-622-shots` branch under `round5/`. Not checked: Windows,
macOS, a real login and the native file dialogs (backends unchanged).

### Settings search (#623)

The search is the Kit's: the field above the sidebar filters rows by their
shown name, description and `SettingItem::keywords` (a group or a page is shown
when one of its rows is), shows the Kit's "no matching settings" state, and
clears with its clear button. Nothing of ours is drawn over it, and a filter
never changes a value (a row stays the same row, its setter is not called).

The Kit does not look at page or group names, so `settings_kit::page` adds
them to the keywords of every row under them (#1513): a page's name shows the
whole page, a group's name the whole group, and both also match by their
English wording in Japanese mode. This is why `settings_kit::group` returns our
own `Group`: the Kit's `SettingGroup` gives no access to its rows. Every page
is built by `page`. The shortcut list and the translation window's shortcut row
are also found by the words of `shortcut_search_keywords` (key bindings,
hotkeys). Rows a build or an OS does not have are not built, so no search shows
them.

In Japanese a row is also found by its English wording ("アバター" and
"avatar" give the same rows). `settings_kit::EnglishSearch::english` adds the
English counterparts of the supplied text to the row's keywords. For custom
`element_item` rows, it also keeps the supplied displayed text as keywords;
`localization::english_of` finds them from the bundled `ja.json` and `en.json`
(Japanese text to English text of the same key). Settings search shares one
bundled Japanese localizer across row and page/group keyword generation, so the
catalogs and reverse lookup are built once. No second list of names exists.
Texts that are not a bundled Japanese catalog text have no counterpart: a
formatted text (the font size row, which holds a font name) and a catalog edited
on disk. English mode adds no English counterpart keywords. `element_item` rows
(with no name of their own) are searchable by the explicit keywords their host
supplies; otherwise they are found by their page's and group's names.

Accepted limits of using the Kit as it is: the placeholder ("Search..."), the
empty-result text and the keyboard handling are the Kit's English texts and
behavior (the Kit has no Japanese catalog), and choosing a result does not
scroll to the row or expand anything; the Kit shows the matching rows in place.

## Conversation logs (D044)

`storage::chatlog` knows nothing of IRC: it takes `Record`s (network, scope,
conversation path name, kind, nick, text without formatting) and appends them
to the day's file on a thread of its own. `app`'s `AppState::apply` decides what
is logged and returns it as effects, carrying a resolved `ConversationId` for
channel records. The UI's IRC adapter uses that ID to get the joined channel
name it already resolved, including the last joined name after a PART; the
writer does not look up the server's event spelling again. Channel path names
lowercase ASCII uppercase letters only, preserving symbols, while private
names keep their CASEMAPPING fold. `AppState::apply` logs only live lines
(channel and private messages, channel activity, topic changes, a peer's quit or nick change, our
own quit, and our own sends after `OutgoingAccepted`, held until
`OutgoingConfirmed` when the connection echoes); a received line that only the
server log keeps is not logged. `ui::conversation_log` turns them into records
and writes them. `ChatWindow` owns the
`ConversationLogs` (settings applied from `apply_to_chat_window`), is woken by
the logger's `Notify` callback (a channel read by a task of the window) to
announce a failure or a lock, and retires the logger without waiting when a
log is turned off; only quitting waits, for at most 2 seconds.
Our own quit is logged as a `quit` line by our nickname in every joined channel,
with the reason of the disconnect (ping timeout, user disconnect…), or the QUIT
text sent when the application quits; it is written before the channels are
reset (#389).
`Event::Topic` carries who changed the topic and the server time for it.
Three guards keep what a server or peer sends from shaping the files:
bidirectional controls (U+202A–U+202E, U+2066–U+2069, the range of
`model::display::is_bidi_control`, kept equal by a test since `storage` does
not depend on `model`) become U+FFFD in nicknames and text like other control
characters, and are `%XX`-escaped in conversation names by `path_component`;
servers whose display name (else host) is the same when lowercased are all
given the profile ID suffix, as case-insensitive file systems would otherwise
merge their folders; and a server time more than 24 hours from the moment the
line is received (`runtime::logs`, also for the echo of our own message) is
replaced by the received time, so a wrong or hostile clock cannot make any
number of day files.

## Log search (#404)

Incremental search over the logs the application holds in memory; saved
history files, other clients and the server are not searched (the field's
placeholder says "logs held in memory"). `app::search` is the engine and knows
nothing of GPUI: a `Query` (case-folded term; a plain case-insensitive
substring match, no patterns; the text is read once front to back, Knuth-Morris-Pratt,
so repeated characters in a long line cost no more than any other text), a
`Scan` over a list of sources (one conversation or server log, or every one of
them) that the caller advances with `step(budget)` in slices bounded by a cost
(a message costs 1 plus its length in 64-byte units, so long lines use up the
slice sooner), and `Hit`s that name a
log and a `Message::sequence`, never a row index. A scan resumes each log by
sequence, so lines that arrive, are trimmed or inserted above between slices are
neither skipped nor read twice, and a log that vanished is skipped. Hits are
capped at `MAX_HITS` (10,000) and ascend by sequence, which is log order. Past
the cap the scan still reads every log and drops the oldest matches (by
sequence) at the end of each step, so the newest 10,000 stay; the count then
shows `+`. Matching is against `Message::text` as received; the
display conversions (shortened links, decoded numeric character references)
are not searched, but match ranges are mapped to the drawn text with
`Compact::shown_range`, so the highlight lands on the right characters.
Sender names are not searched.

The connection diagnostics (D080) are lines of the server log and are searched
with it, like its other lines, whatever the switch; there is no scope of their
own. They share the message sequence counter, so `search::revision` and the
selection need nothing extra.

`ui::log_search` owns the bar (`ChatWindow::search`, created on first open): a
single row across the full content width above both columns (under the menu bar and toolbar), so the log is pushed down, not
covered, and keeps its scroll position (the log list is bottom-anchored). It
slides in over 120 ms. Ctrl+F (Cmd+F on macOS) or the toolbar's magnifier call
the same `open_search`; with the bar open the shortcuts focus the field, while the magnifier closes the bar (`toggle_search`, #487). On Linux with
the Emacs key theme Ctrl+F stays "cursor right" in text inputs: a binding
without a context outranks the input's, so under that theme the bar opens with
F3 instead (`themed_bindings`). The field is
a `TextInput`; the bar takes over Enter (next), Shift+Enter (previous), Up/Down,
Ctrl+Enter and Tab so none reaches the draft, and Esc closes the bar and
returns focus to the draft. The found line stays where it is on close.

The field's change notifications start a new scan unless the input method is
still composing (`TextInput::is_composing`), so a term is searched once it is
committed (`TextInput::unmark_text` and losing focus while composing notify
too). A scan starts after a 120 ms pause, reads a budget of 20,000 cost units
per slice on the executor, and a new term replaces the old task, so an old scan
can never overwrite a newer one. A finished scan is published at once: the
count, the first hit and the jump do not wait for the logs to be quiet. Then
`search::revision` (for the "this channel" scope the first and last sequence and
length of that log only, plus the selection; for "all" the newest sequence and
total retained lines) is compared with the one the scan began under, and if it
changed a second scan (`pending`) is started after 500 ms; when it is done it
replaces the shown one, so counts follow new lines at a few reads a second at
most and a busy channel cannot keep the result at "…". Hits whose line has been
trimmed meanwhile are skipped by Next and Previous. The first hit is the nearest one at or after
the previous position (else the newest); Next and Previous wrap around.
Moving to a hit in another conversation or a server log selects it with
`dispatch_keeping_focus` and scrolls the line to the top of the log with
`LogList::scroll_to_sequence` (no rows are kept above it: a tall row above
could push the match out of view). The jump then stays pending (`Reveal`)
until the match is seen inside the log: the hit's row adds a zero-size canvas
that, when painted, asks the row's own `TextLayout::position_for_index` for
the first match (in the displayed text, after short-URL and character
reference conversion) and stores its window y in a probe; `render_chat` calls
`search_reveal_step`, which reads the probe of the last frame and, while the
match lies outside the log, scrolls by the difference (target: a third of the
log below the top) and requests another frame. It ends when the match is
inside the log or after 8 frames (a row never painted, or gone). The position
comes from the real wrapped layout, so character widths do not matter, and
only the one selected row is measured. Hits whose line is gone are skipped. The scope is "this channel" (the log of the
selected channel, private conversation or, on a server tab, "this log") or
"all" (every channel, private conversation and server log in memory). While the
bar is open the term is highlighted in whatever channel log is shown: yellow
background, orange on the current line, under the selection and over mention,
link and decoded-reference styling. The sub log (combined view) is not
highlighted. Closing the bar drops the scan, the task and the highlights, so a
closed search costs nothing per message or frame.

## Server-confirmed sending (D036)

`irc-core::echo::Echoes` (worker) tracks each sent message until its echo,
ACK, error or expiry; `Event::OutgoingAccepted { local_id }`,
`OutgoingConfirmed`, `OutgoingFailed` connect it to the application, where
`AppState::apply` keeps the pending sends and confirms or fails the
optimistic line. The worker schedules expiry only while
messages are pending, so an unanswered send is reported after 60 seconds even
if no further server line arrives.

## User accounts (D035)

`irc-core::accounts::Accounts` sees each incoming line before translation
(JOIN, ACCOUNT, PART, KICK, QUIT, NICK, its WHOX reply), the member lists
published at the end of NAMES (`RosterEvent::Names`) and our own JOINs, and emits `Event::UserAccount` /
`UserAccountForgotten`. `AppState::apply` keeps them in the network's
`events::NetworkSession::user_accounts`; the desktop's `complete_whois` uses
it. Active only with the "User accounts" preference.

## account-tag (D033)

`tags::account` reads the `account` tag; `irc-core` events carry it,
`runtime::events::message_meta` turns it into `model::ServicesAccount`, and
`new_message` retains it in `Message::account`. There is no per-user account
table in this step.

## Known structural debt (after 1.0)

Found in the 1.0 review (2026-10-09). None of these is a user-visible defect,
and none is planned before 1.0. The ones that cost performance per message,
per draw or per roster change are handled before 1.0 and are not listed here.
Each item is its own task; the order is the suggested one.

1. **Split the `irc-core` worker loop.** The loop state is the `Worker`
   struct, and each `select!` branch of `run_cancellable` is one `Worker`
   method (`on_command`, `on_incoming`, `on_*_deadline`), so rustfmt covers
   them. Registration and ISUPPORT have their own modules (#1464), but the
   methods still handle CAP, history requests and shutdown together. Split them
   by concern.
2. **Keep presentation out of message text.** `Message::text` carries the
   `[NOTICE]` marker, server-log lines are formatted as `<sender> text` or
   `#channel <sender> text`, and IRC formatting codes are stored raw. Range
   data (highlights, URLs) therefore has to be shifted past prefixes, and
   formatting would have to be parsed on every draw.

   Instead, keep the body without formatting codes, with the formatting spans
   and the marker or sender as separate fields, and compose them when
   drawing. Do this together with showing mIRC colors (L4 in
   `security-review-2026-09-26.md`).
3. **One owner for per-connection protocol state.** Our nickname is held by
   the worker (`current_nick`) and by `app`'s
   `NetworkSession::own_nickname`. The worker
   owns the ISUPPORT values and passes them to the modules per call;
   `CaseMapping` is reported by an event as its `NameRule` (the five modules that key state by it
   keep a copy only to re-key) and `CHANTYPES` is shared with the `Connection`
   handle.
4. **Vendored crates.** `vendor/gpui-pre*`, `vendor/irc-proto` and
   `vendor/zed-xim` cost a merge on every upstream update. Check the
   switch-back conditions in `vendor/README.md` when updating dependencies.
