# Performance

CayenChat must stay lightweight, frugal with memory and fast. It is a compact,
traditional IRC client that users leave running all day; typing, IME
composition and channel switching must stay responsive however long it runs
and however much traffic arrives. This document records how performance is
measured, the current baseline, the existing measures that must be kept, and
what to compare when multi-server connections and image display are added.

Targets marked **proposal** are not agreed yet. Do not treat them as
requirements until the project owner accepts them.

## Constraints for upcoming work

These follow from the requirement and bound the next features (multi-server,
image previews, a shared display layer, IRCv3, icons and experimental
extensions):

- More connections must not add periodic polling; stay event driven.
- Keep log virtualization and the cached panes.
- Logs, diagnostics, queues and image caches are bounded per server *and*
  across the application.
- Image fetching and decoding never block the UI thread. Image caches are
  budgeted in decoded bytes and account for GPU-side textures.
- Icon display and preview display are separate ordinary settings. When off,
  the log returns to traditional IRC density and no image is fetched or
  decoded.
- IRC URL expansion covers images only; no general web page previews.
- Matrix, if added, should be able to show media events and server-provided
  previews through the same display and cache layer. Do not abstract all of
  Matrix now.
- Draft IRCv3 extensions are separate experimental options, off by default,
  independent of the display settings.

## Existing performance measures (keep these)

Do not build a second mechanism for any of these; extend them instead.

| Measure | Where | Why |
| --- | --- | --- |
| One dedicated `cayenchat-irc` thread with a current-thread Tokio runtime per connection | `irc-core::Connection::connect` | Socket, TLS and parsing never run on the UI thread (D006). |
| Bounded queues: 512 events worker→UI, 128 commands UI→worker | `irc-core` `EVENT_CAPACITY`, `COMMAND_CAPACITY` | A slow UI back-pressures the worker, which stops reading the socket, instead of buffering without limit. |
| Event pump awaits events; no timer polling. One pump task per connection, up to 256 events per update, yielding between batches | `ui` `start_worker`, `runtime::connection::Pump`, `EVENT_BATCH_LIMIT` | An idle connection wakes nothing; input, redraws and other servers interleave with bursts. The earlier 50 ms poll capped throughput and woke 20 times a second. |
| Wake-up watching costs two idle threads and at most 1 wakeup/s (the sleep notice, #445, adds no thread or timer: it uses the same OS listener, and on Linux one idle inhibitor lock) | `ui` `wake.rs`: a clock-check thread sleeping 60 s (5 s when the OS gives no wake notice, e.g. Linux without logind; none on macOS, #808) that reads `SystemTime` and does nothing else, plus the OS notice listener (blocked, no polling) | The only periodic work added for sleep recovery; no per-message or per-frame cost. Not part of the baseline run: re-measure idle wakeups with the baseline procedure if the intervals shrink. |
| No periodic timers while idle | registration progress/timeout timers stop at 001; the watchdog ends once connected; menu-bar hover polling runs only while the bar is hover-revealed | Idle CPU and wakeups stay near zero. The link still sends its own PING every 180 s per connection. |
| All credential-store access (Keychain, Credential Manager, Secret Service, local file) runs on one `credential-store` thread, one job at a time; the UI thread only queues a job and receives the result as an event | `ui::secrets::run`, `Worker` (D087) | A permission dialog or a slow D-Bus answer cannot stop the window, and two threads cannot stop it by taking turns at the backend's lock (#638). The queue is unbounded but holds one job per user action or connection attempt; nothing polls. `a_slow_store_does_not_stop_the_window` gates a read and checks that the window keeps working. |
| Per-channel log cap: 2,000 lines, trimmed to 1,000 when exceeded; server log the same | `app` `push_bounded` | Memory per log is bounded; trimming in chunks amortizes the shift. |
| Shared event subscriptions: at most 8; at most 4,096 queued changes and an estimated 4 MiB of queued changes plus followed values per subscriber; the receiver holds no changes back (they queue after the sync end); sync snapshots up to 8 MiB, 2,000 conversations, 16 detailed conversations and 500 lines per detail | `app::stream::Hub`, `AppState::subscribe`, `AppState::follow`, `stream::ChatStateSync`, `app::ChatState` | A slow subscriber loses its queue at once and its next poll says the subscription ended (no record of it is kept); it cannot back up event application or another subscriber. Member and line values are copied only when a subscriber follows that conversation. |
| Diagnostics transcript: lines of the server log, whose limit it shares (`MAX_RETAINED`, 2,000 per server) | `AppState::append_diagnostic_message`, `push_bounded` | While the connection diagnostics are on every IRC line is recorded, so it must be bounded; the oldest 1,000 are dropped in one step past the limit. Wire lines may push out older server notices (D080). |
| IRC lines reach the transcript only during registration or while the debug transcript is on | `irc-core` `Transcript`, `Connection::set_transcript` | An established session does no per-line formatting, allocation or extra event for the transcript, which halves the worker→UI events of incoming traffic. |
| combined log: newest 1,000 lines, by time then sequence, held by other channels (any provenance or activity), rebuilt only when their revisions, the system lines or the selection change, by merging the conversations' newest ends; a log that is not in time order is indexed once per change of that conversation | `ui` `COMBINED_LOG_LIMIT`, `sync_log_lists`, `newest_lines`, `CombinedOrders` | Keystrokes do not rebuild it, and beyond the logs that changed the rebuild does not grow with every retained line when there are many conversations. |
| At most 1,000 conversations per network; messages for unknown channels go to the bounded server log | `app` `MAX_CONVERSATIONS_PER_NETWORK` | A hostile server or bouncer cannot grow memory without limit. |
| WHOIS collection capped (32 pending nicknames, 512 items each, 256 KiB total channel-entry bytes and 256 KiB total extra-line bytes); rosters cached only for joined channels | `irc-core` `MAX_PENDING_WHOIS`, `MAX_WHOIS_ITEMS`, `MAX_WHOIS_CHANNEL_BYTES`, `MAX_WHOIS_EXTRA_BYTES` | Same. |
| Virtualized panes: both logs, member list and channel tree use GPUI `list`/`uniform_list` with 400 px overdraw | `ui-common::log_list` | Only rows near the viewport are laid out. |
| `LogList::sync` splices only rows whose sequences appeared or disappeared | `ui-common::log_list` | Measured row heights and scroll position survive appends, trims and channel switches. |
| The four cached panes observe app state. The channel log checks only three presentation options on window notifications. | `ui` `log_view`, `member_list`, `tree_view` | A keystroke redraws only the window shell and the draft (`typing_reuses_panes_and_new_messages_redraw_them`). The logs own their selection, hover, emphasis and scroll state. A change redraws that log alone. The member list compares its view's roster inputs once per state notification, so line-only changes leave it cached. |
| Message times stored as minutes (`TimeOfDay`); a retained `Message` is 64 bytes plus its sender and text | `model` | Smaller logs, one fewer allocation per line. |
| Member changes are sent as deltas (the whole list only at the end of NAMES); a QUIT or NICK touches only the channels that listed the user; a delta is placed by binary search in the sorted list; roster sort keys computed once per member; IRC channel lookup uses the exact JOIN spelling or a folded-name index (an ambiguous fold resolves to nothing) | `irc-core` `MemberTable` and `PresenceIndex`, `sorted_members` | Large channels and late CASEMAPPING changes. |
| Linux: bounded per-word shaping cache (swept every 128 lines, entries unused for four sweeps dropped). **Not applied since GPUI 0.3.12 (D094):** the cache key lacks the text direction | `vendor/gpui` (0.2.2 reference), see `PATCHES.md` | A channel switch does not reshape every newly visible line from scratch (issue #5). |
| Image previews are requested only by channel-log rows being drawn; one application-wide `PreviewCache` bounds loads, queue, records and decoded bytes; loads run on GPUI's background executor | `media::cache`, `ui::previews` | Links are found once when a message's text is set (`app::links`); requesting, fetching and decoding image previews costs nothing until a row is on screen; nothing exists while previews are off (no timer, thread or HTTP agent). |
| A preview reserves its full height only once the fetcher has confirmed an image (final 200 with an image type other than SVG); until then the row is a plain text link, with one status line once the load is slow (200 ms) or has failed (D110); rows whose height changes get only their own measured height replaced | `ui::previews`, `LogList::invalidate` | Images arriving do not move the scroll anchor, reset the list or relayout the history. |
| Preview spinners are drawn by a view of their own over the channel log; rows only mark their slots | `ui::previews::SpinnerOverlay` | A turning spinner redraws no cached pane; without a visible one no frames are requested. The window itself is drawn each frame while one turns, for at most the load's time limit plus decoding. |
| Avatars are requested only by drawn channel-log message rows and member rows, from their own small cache; the slot has a fixed size below the line height; image fetches in flight are shared with previews | `ui::avatars`, `media::cache` | A roster or history full of avatars costs nothing until rows are shown; an arriving avatar never changes a row's height; both features on do not add up their fetch concurrency. Nothing exists while avatars are off. |
| Avatar references live once per network in `app::avatars`, keyed by user, not in messages | `app::avatars` | `model::Message` stays 64 bytes plus sender and text. |

## Resource bounds today

| Resource | Bound | Scope | Notes |
| --- | --- | --- | --- |
| Channel log | 2,000 messages, trimmed to 1,000 | per conversation | No application-wide bound: 1,000 conversations × 2,000 lines is allowed. Older history pages fill it up to 2,000 and never trim it. |
| Server log | 2,000 messages, trimmed to 1,000 | per network | |
| Conversations | 1,000 | per network | |
| Diagnostics transcript | in the server log's 2,000 lines | per server | IRC lines are formatted and sent to the UI only during registration and while the connection diagnostics switch is on (saved in the settings, off by default); with it on, the cost of formatting and sending every line is accepted, and a tag section is kept whole. A registered connection with the switch off formats nothing. No application-wide bound beyond the servers' own. |
| combined log | 1,000 rows (indices only), plus 4 bytes per retained line of the conversations not in time order | window | Rebuilt by a heap merge of the conversations' newest ends that stops at 1,000 rows. |
| Received IRC line | 16 KiB including the line ending | per connection | Enforced by the vendored irc-proto codec while reading; a longer line ends the connection. Also bounds the text of every message. |
| Worker→UI events | 512 | per connection | Back-pressure, not a drop. |
| UI→worker commands | 128 | per connection | `try_send`; a full queue rejects the command. |
| XIM (D114) | 8 input contexts, 256 waiting key events | per XIM connection | Each IC bounds incremental preedit at 16,384 characters. Waiting keys carry a weak editor callback and selection offsets. The oldest inactive IC is destroyed first. Excess keys are dropped. |
| Outgoing queue of the link | 1024 messages and 1 MiB | per connection | `irc-core` `transport::Sender`; every send, automatic PONGs included, passes it. A full queue fails with `OutgoingQueueFull` and the message is not queued. `QUIT` alone is always admitted (#678). |
| Pasted lines (irc-core) | 100 lines per `send_lines` (one command); 4 sent at once, then one per 2 s; at most 228 waiting | per connection | The worker holds the rest and a timer runs only while some wait (like the CTCP AVATAR queries). A message typed meanwhile waits behind them to keep the order. Waiting lines are dropped when the link ends and not sent on the next connection. The rate follows irssi's default and keeps Excess Flood servers (IRCnet ircd, ratbox, hybrid) from cutting the link and fakelag servers (Ergo, solanum) from delaying PING replies (#629). |
| WHOIS collection | 32 nicknames × 512 items; 256 KiB of channel-entry bytes and 256 KiB of extra lines in total | per connection | Channel entries and extra lines (320, 671 and the like) that do not fit are skipped; later fitting entries on the same 319 line are retained; end-of-WHOIS (318) still completes the collected reply. |
| Rosters | 50,000 members and 16 MiB per channel, 100,000 members, 32 MiB and 2,000 channels per connection | per connection | Enforced by `irc-core`'s `MemberTable` (#1463), which counts members and bytes (128 plus the nickname twice per member, as the `irc` crate's ledger did, #677) per channel and in total as it adds them, NICK growth included. A list cut short is marked truncated and never taken for "alone" by the op regain. Going over leaves the member out of the list instead of ending the connection. A member's roles are a bit set of mode letters in a `u64`. A NAMES reply for a channel we did not join is ignored (#597). Kept in full three times: `irc-core`'s `MemberTable`, its `PresenceIndex` (see "Presence index"), and `app`'s sorted `members`. |
| Per-selection UI state | none | per visited server/channel | `main_lists` (one `LogList` with measured heights) and one `TextInput` entity per conversation; cleared only when a connection is applied from settings (automatic reconnects keep them). |
| Attachment | 32 MiB | one upload at a time | Upload only. |
| FILEHOST file snapshot | 1 GiB on temporary storage, 4 KiB classification read | one file selection at a time | Selection only, off the UI thread; non-images are copied once and later streamed from the private snapshot. Images stay on the 32 MiB in-memory path. |
| Shrinking an upload (D111) | one at a time, under the preview decode gate; ≤ 16384 px a side, ≤ 67 MP, decoded raster ≤ 256 MiB, which is also the decoder's allocation limit except for TIFF, given three times that (`Limits::own_file`) | process | Only for a picture over the asked longest side. See "Upload resize" below. |
| Wayland clipboard read | 32 MiB and 5 s total; yields at most every 10 ms while waiting | one Paste | The synchronous read (Wayland's selection fallback and drag-and-drop file list) takes 32 MiB, 4 s without data and 5 s in total per pipe (#1142). Text, each supported image format and the file list (`text/uri-list`) share one deadline and byte limit; nonblocking reads yield the background worker between readiness checks, and dropping/replacing the UI task drops the reader future and closes its pipe. |
| Preview loads in flight | 2 | application | Fetch plus decode; jobs started before previews were switched off still count until they return. |
| Queued preview requests | 16, newest served first, oldest dropped | application | Requests come only from drawn rows; a dropped request is made again when its row is drawn. |
| Preview records | 256 (ready, failed, queued and loading) | application | Least recently used ready or failed records go first; up to 4 waiting rows each. |
| Ready thumbnails | 32 MiB charged, least recently used evicted | application | Each thumbnail is charged twice its BGRA bytes (the `RenderImage` copy and its GPU atlas tile); at the largest size (400×200) that is 640,000 bytes, so about 52 thumbnails. Evicted ones are removed from the atlas. |
| Preview response | 8 MiB, 3 redirects, 5 s connect, 15 s total | per load | At most 16 MiB of response buffers at once (two loads). |
| Preview decoding (PNG, JPEG, GIF, WebP, AVIF, BMP, ICO) | one at a time; ≤ 8192 px a side, ≤ 16.7 MP, decoder allocation ≤ 48 MiB | process | The decode gate covers decoder construction and header parsing as well as pixel decoding; one limited decoder supplies both dimensions and pixels. PNG iCCP/text metadata is discarded before decoding; its full input length is conservatively charged before making the filtered copy, and twice any eXIf length is charged because `png` keeps it twice under a limit fixed at construction, and the raster declared by IHDR is also taken off that limit (PNG only; a PNG not starting with a valid IHDR is rejected before stripping, and 512 KiB is kept aside for `png` buffers outside its limit, measured 283–299 KiB plain/Adam7 near the limit). The source raster and copy are charged before decoder intermediate buffers, including partial GIF frames, use the remaining budget. BMP and ICO (D018): BMP ignores `max_alloc` but allocates only the charged raster; ICO is reduced to its one chosen entry first (directory read once), a PNG entry going through the PNG handling above and a DIB entry being repacked with its copy charged. AVIF (D018, `avif.rs`, `rav1d` has no allocation limit): the sequence headers (primary and alpha item, each required to hold one header and one frame) are parsed first and the frame is refused unless an estimate (padded planes at their sample size and layout, the alpha item likewise with the primary planes held, 1 byte a pixel of working memory, two copies of the file) fits the budget, so 4096 × 4096 4:2:0 8-bit fits (measured peak 32 MiB, planes 24 MiB, working memory 0.6–0.7 B/px at 2048², 3000² and 4096²) and 4:4:4 10-bit (107 MiB) is refused up front; the picture is averaged straight down to the thumbnail with no full RGBA copy, film grain is off, one thread. Decoding 4096 × 4096 takes about 0.35 s (release, no assembly; plasma test image). TIFF is not previewed (nested JPEG strips escape the budget). Peaks are measured in `decode_allocations.rs`. An image with alpha is shrunk with its colors multiplied by alpha, in place, so no buffer is added (#1296); `thumbnail` of an RGBA PNG (release, median of 15, background load present) took 4.2 → 6.1–6.8 ms at 1024² and 74 → 94–113 ms at 4096 × 3000, off the UI thread. The full image is freed once the thumbnail exists. |
| Conversion of a chosen file for upload (HEIC/HEIF, BMP, TIFF; D109) | one at a time, under the preview decode gate; ≤ 16384 px a side, ≤ 67 MP, decoded raster ≤ 256 MiB (`Limits::own_file`); input file ≤ 32 MiB | process | Bounds for a local file the user chose, apart from the preview's, so that 24 MP (iPhone 15 and later) to 50 MP photos can be sent (#1325). Peaks exceed the raster: measured near these limits up to 229 MiB for BMP, 493 MiB for HEIC and 621 MiB for TIFF (#1399), so the limits were kept (#1401). See "Upload conversion memory and time" below. |
| Preview retries | transient failures (network, 408/429/5xx) once more after 5 min; others never | per record | While the record is retained; redraws never retry. |
| Avatar image retries (ui) | transient failures (same classification) every 5 min with no attempt limit; others never | per record | The failed avatar shows the default icon. A retry starts only when a visible row asks after the 5 minutes; one timer (none while nothing waits) notifies only panes with visible rows for due URL-and-pixel-size keys so they retry without input, and rows off screen cause no request. Ready images are never refreshed. A changed URL is a new record. |
| Avatar metadata (irc-core) | 2,048 users with an avatar; values ≤ 2,048 bytes; 16 deferred channel syncs, 3 per channel | per connection | Only the `avatar` key is kept; later users get none. Reset on reconnect or lost capability. |
| Avatar lookups for later joiners (irc-core) | 64 pending, 8 unanswered, 2 sent per second after a 2 s pause, 2 attempts, 30 s timeout | per connection | Only live JOINs of users sharing no other channel; never NAMES, redraws or history. Further joiners are skipped until the table drains. |
| Own avatar requests (irc-core, app) | 1 outstanding, 20 s timeout, URL ≤ 400 bytes | per connection | Only on Send to / Remove from IRC Server, or after an avatar image upload. |
| Users told of a changed shared avatar (irc-core) | 256 askers, one private NOTICE per 2 s | per connection | Only users who queried us and share a channel with us; never channels. Empty on reconnect. |
| Avatar directory (app) | 2,048 current + 512 retired entries | per network | Worst case about 6 MiB per network at the maximum URL length; typical URLs are ~100 bytes. Removed with the server. |
| Default avatars (ui) | 512 looks per pixel size (32 for the log and members, ⌈48 × scale⌉ for WHOIS) | application | Kept per look and size while avatars are shown (about 4 KiB of pixels each at 32, GPUI's image cache and atlas); cleared when the setting is turned off. |
| Avatar originals (ui) | 256 URLs, 8 MiB together; only data ≤ 256 KiB and ≤ 512 px a side | application | Fetched bytes, undecoded, in memory only, least recently used first out; every displayed size is decoded from them, so a second size never fetches again. Larger images are not kept and are fetched and decoded again per size. Cleared when the setting is turned off. |
| Avatar loads | 2 in flight; with previews at most 3 media fetches in flight together | application | Decoding stays one at a time in the process (shared with previews). |
| Queued avatar requests | 32, newest first | application | Only from drawn rows. |
| Avatar records | 256 (ready, failed, queued, loading), keyed by URL and pixel size | application | Least recently used ready or failed first. |
| Ready avatars | 2 MiB charged (32×32 BGRA × 2 for CPU copy and GPU tile = 8 KiB each at 2×; 16×16 at 1× and 48×48 at 3× are 2 and 18 KiB; a 96×96 WHOIS image is 72 KiB) | application | Separate from the 32 MiB preview budget. Open WHOIS windows add their larger images to the same budget, so many of them evict the least recently used log images, which are made again from the kept originals. Released images keep their source key and leave the GPU atlas after the panes currently showing them redraw. |
| Avatar response and decode | 2 MiB, 3 redirects, 5 s connect, 10 s total; ≤ 4096 px a side, ≤ 4.2 MP, decoder ≤ 24 MiB | per load | The process decode gate and allocation limit apply from decoder construction and header parsing. PNG iCCP/text metadata is discarded; its full input length is conservatively charged before making the filtered copy, and twice any eXIf length is charged because `png` keeps it twice under a limit fixed at construction, and the raster declared by IHDR is also taken off that limit (PNG only; a PNG not starting with a valid IHDR is rejected before stripping, and 512 KiB is kept aside for `png` buffers outside its limit, measured 283–299 KiB plain/Adam7 near the limit). The source raster and copy are charged before decoder intermediate buffers use the remainder. One decoder supplies both dimensions and pixels. Centered square cropped and scaled (area average, as for previews) to the size asked for, never enlarged. A `{size}` URL is always fetched at 128 px. |
| Channel log looks (D084) | 256 channels, paths ≤ 1,024 bytes | settings | Looked up per drawn channel row by a linear scan of this list (empty for most users). |
| Channel wallpaper (D084) | one image ≤ 640 px a side (about 1.6 MB BGRA), file ≤ 16 MiB | window | The selected channel's, loaded, blurred and toned (brightness, saturation; D092, about 4 ms) once per file, blur and tone setting on a background thread, never per frame. Pictures of other channels' looks that were shown once stay loaded (one ~1.6 MB image each, shared by key between the areas, D093) and are released when no look or standard names them any more. Decoding shares the process decode gate. The range editor of the channel settings window (D088) holds one decoded image ≤ 2048 px a side (about 16 MB) only while it is open, decoded and cut on background threads. |
| Standard wallpapers (D089) | four images (channel log, combined log, member list, channel tree), each ≤ 640 px a side (about 1.6 MB BGRA), file ≤ 16 MiB | window | One slot per area, loaded and filtered once per file, blur and tone setting on a background thread, never per frame; released when the area has none. The channel log's standard is the same slot as a channel's own. The Appearance tab's miniature (window, one side) holds its own four slots of the same kind, so at most four more such images while the settings window is open. Each open channel settings window holds one more slot of that kind for its channel log miniature (#989). Decoding shares the process decode gate. A row resolves the channel log's look (`channel_look::resolve`), which clones the picture's path (one short string per row, as a channel's own wallpaper did before); no image data is copied. |
| Theme files (D089) | file ≤ 48 MiB, expanded JSON ≤ 64 MiB, image ≤ 8 MiB each (four), 64 imported themes | per import, apply, export | Read, expanded, decoded and written on a background thread; the expansion is bounded by `take`, so a compression bomb stops at the limit. Applying a theme writes at most four content-named files under `wallpapers/`. |

## Measuring

Everything runs against local fixtures. Never point the tools at a public
server or use real credentials.

### Tools

- `scripts/perf/irc_load_server.py` — a minimal plaintext IRC server on
  127.0.0.1 (standard library only). It registers the client, answers JOINs
  with a NAMES roster, and on its control port runs `history N` (N lines per
  channel at full speed) and `flood RATE SECONDS` (round-robin PRIVMSG; rate
  0 means as fast as the client reads). Each phase ends with a PING marker;
  the time to its PONG is the *drain lag*. During floods it also records a
  PING round trip every second. The client's IRC worker only reads the socket
  while the 512-event queue has room, so these reflect how far event handling
  fell behind. **They are not the time until a line appears on screen.**
- `scripts/perf/sample_process.py` — samples one process every second: RSS and
  CPU time (`ps` on macOS, `/proc` on Linux), and on macOS thread count, idle
  wakeups and `phys_footprint` (`top`'s MEM). CPU is reported as percent of
  one core over the window (above 100 % means more than one busy thread).
- `scripts/perf/window_visibility.swift` (macOS) — reports whether part of the
  app's window is on screen. GPUI stops its display link, and therefore
  drawing, for a fully occluded window, so a hidden window makes a load look
  cheaper than it is.
- `scripts/perf/run_baseline.py` — builds nothing; it launches
  `target/release/cayenchat` with an isolated `HOME` and `XDG_CONFIG_HOME`
  (a temporary settings file, local-file credential backend, no passwords),
  starts the fixture on free ports and runs the scenarios below. Results go
  to JSON; `--summarize FILE` prints medians and ranges.
- `crates/ui/src/perf_baseline.rs` — an ignored GPUI test that times typing,
  channel switching and event batches in the headless test platform.

### Procedure

```sh
cargo build --release --locked -p cayenchat-ui
python3 scripts/perf/run_baseline.py --runs 3 --out target/perf/baseline.json
cargo test --release --locked -p cayenchat-ui perf_baseline -- --ignored --nocapture
```

Repeat the UI test three times. During `run_baseline.py` a CayenChat window
opens on the current Space: keep it at least partly visible, leave the machine
alone, and quit other heavy work. Results where `window visible` is below 1.0
(any sample with the window hidden) are not comparable for the load
scenarios. `--load-only` runs just S2–S4b (about three minutes per run) for a
session in which someone keeps the window visible. Record the machine, OS,
compiler, commit and whether the build was clean (`run_baseline.py` stores
these; `git_dirty` also counts uncommitted script changes).

## Channel log inputs (#1854, 2026-12-23)

Compared 388086cd with the log changes on that base. Linux x86_64, rustc
1.99.1, shared host, CPU 6. Ran the release tests `perf_baseline` and
`perf_baseline_avatars` in 20 alternating pairs each, reversing the order
of modes after 10 pairs. Times are medians of run medians (p95) in µs.
Changes use the median of within-pair ratios. The last column counts
pairs with a higher median after the change.

| Avatars | Operation | Before | After | Change | First / second 10 | Slower / 20 |
|---|---|---:|---:|---:|---:|---:|
| Off | typing | 298 (359) | 278 (369) | -0.4% | -0.1% / -0.9% | 9 |
| Off | channel_switch | 2359 (3283) | 2326 (3161) | -2.5% | -2.8% / 0.8% | 9 |
| Off | scroll_20_rows | 1733 (2243) | 1668 (2319) | -3.2% | -7.7% / 1.2% | 7 |
| Off | event_batch_256 | 2280 (3178) | 2136 (2759) | -13.2% | -5.9% / -19.9% | 7 |
| Off | roster_burst_32 | 1967 (2422) | 2100 (2405) | -2.0% | -4.6% / -0.9% | 8 |
| On | typing | 307 (369) | 369 (498) | 18.6% | 16.3% / 27.9% | 15 |
| On | channel_switch | 2682 (3536) | 3215 (4437) | 21.5% | 8.1% / 25.9% | 15 |
| On | scroll_20_rows | 2349 (2955) | 2094 (2981) | -3.5% | -3.6% / 6.3% | 9 |
| On | event_batch_256 | 2443 (3271) | 2408 (3114) | 1.6% | -1.2% / 7.8% | 11 |
| On | roster_burst_32 | 2318 (2644) | 1991 (2627) | -1.0% | -1.0% / -6.0% | 9 |

With avatars, both typing and switching were slower in 15/20 pairs.
Ten more pairs without CPU pinning gave +4.7% and +8.1% respectively
(6/10 slower for each). To compare under concurrent load, started both
binaries together on CPU 6 for another 12 avatar pairs with separate
home directories, alternating which started first. Median paired changes
were −1.5% for typing, −0.1% for switching and −0.2% for 256 events.
Sharing a CPU also changes scheduling and inflates tail latencies.
The sequential slowdown remains unexplained. Recheck on an idle machine
before attributing a timing change to this patch. In all 124 runs the
cached panes preserved their render counts during repeated typing.

### Avatar recheck on the same host (2026-12-23)

Reused the two release binaries above on CPU 6. After a warm-up pair,
ran 20 sequential pairs, alternating which binary ran first. To check
for CPU contention, also compared pairs where CPU 6 was less than 10%
busy in the preceding second and process CPU time was at least 98% of
elapsed time for **both** runs. Fourteen pairs qualified. Added six
qualifying pairs to reach ten in each order. The two sets overlap.
The host was shared throughout.

Changes are medians of the within-pair differences and percentage
changes in run medians. The middle half uses the medians of the lower
and upper ten percentage changes.

| Pairs | Operation | Difference | Change | Middle half | Slower / 20 |
|---|---|---:|---:|---:|---:|
| First 20 | typing | +7 µs | +2.8% | −11.2% to +16.4% | 11 |
| First 20 | channel_switch | +279 µs | +13.8% | −4.4% to +26.3% | 13 |
| Lower contention | typing | −9 µs | −3.0% | −16.2% to +9.5% | 8 |
| Lower contention | channel_switch | +265 µs | +11.6% | −8.4% to +19.3% | 12 |

The earlier typing slowdown did not repeat consistently. All 26 complete
pairs passed the cached-pane assertions. Switching still tended to take
longer, with substantial variation in both directions. Profile switching
on a dedicated host before drawing a conclusion about the log change.

## Ordered IRC delivery (#1854, 2026-12-22)

Linux x86_64, rustc 1.99.1, shared host. Compared c233c376 (the UI
before e5e3332b, whose last patch only changed Ruby) and the working
tree based on e5e3332b. Ran the exact headless release test
`perf_baseline::perf_baseline` in 18 alternating pairs (6 then 12).
Medians of run medians in µs, with medians of run p95 in parentheses.

| Operation | Before | After | Median paired change in median |
|---|---:|---:|---:|
| 256 events | 1583 (1838) | 1566 (1806) | −1.7% |
| 2000 members | 659 (735) | 664 (741) | +0.8% |
| 32 rosters | 1455 (1599) | 1438 (1604) | −0.3% |
| Typing after events | 219 (260) | 219 (261) | +0.3% |
| Channel switch | 1658 (1894) | 1664 (2113) | +0.7% |
| Resize | 1985 (2196) | 2032 (2224) | +2.4% |

The mixed batch was slower in 7 of 18 pairs. Channel switch p95
was higher in 11 of 18 pairs (median paired change +7.7%). The switch
does not deliver a new IRC batch. This test cannot establish the cause
of that variation or measure visible-window latency.

## Draft input entity extraction (#1510, 2026-12-14)

Three headless release runs of the exact `perf_baseline` UI test on the parent
(`a45d603a`, before the extraction) and the working tree, Linux x86_64,
`rustc 1.99.1`, shared vCPUs. Each cell is the median of three run medians in
µs (300 typing samples per run):

| Build | Typing | Typing after |
| --- | ---: | ---: |
| Parent | 241 | 266 |
| Draft input entity | 249 | 256 |

Typing is 3.5% higher and typing after is 3.8% lower; p95 medians are 288 / 296
and 354 / 307 µs respectively. These differences are within the observed
run-to-run spread. The edit path adds no pane redraw: the existing
`typing_reuses_panes_and_new_messages_redraw_them` test still passes.

## Channel log synchronization (#1843, 2026-12-22)

Compared 36cd64b9 and ec94c2c7 in 12 alternating release pairs per mode
on the same shared CPU as the tree below. Median paired change in run medians:

| Avatars | typing | channel_switch | select_same | event_batch_256 | roster_2000 | roster_burst_32 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| off | −6.0% | −8.6% | −1.6% | −3.6% | −10.3% | −3.6% |
| on  | −3.4% | −3.0% | −1.9% | −0.2% | −0.3% | −0.6% |

Typing and switching were each faster in eight pairs in each mode. The host
no longer walks the log's sequence numbers on every keystroke. The first
six pairs overlapped other local work. Timing alone cannot isolate this
change from shared CPU load.

## Channel tree observation (#1843, 2026-12-22)

With the desktop binding separated (#1854, 2026-12-23),
`the_desktop_tree_selects_and_redraws_without_a_chat_window` constructs
the desktop source and shared pane alone. One simulated channel click
changes the selection and adds exactly one projection. The folded-tree,
theme and cached typing checks below still pass.

The folded-tree test counts one projection per tree across a selection
change and a simultaneous host fold, including the ensuing draw. It also
checks a selection change in just one view without a window notification.
Compared 7594ccf1 with 6bdb29be on the same host as the combined log below.
Median paired change in run medians over 12 pairs per mode, CPU 6:

| Avatars | typing | channel_switch | select_same | event_batch_256 | roster_2000 | roster_burst_32 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| off | +3.7% | −1.7% | +5.1% | +1.4% | +3.7% | +4.3% |
| on  | −1.8% | +1.9% | +3.6% | +1.1% | −4.8% | −1.4% |

The first six pairs overlapped a local build or tests. The next six
ran without either in this experiment, still on shared vCPUs. For typing
the latter gave +1.8% and −4.1% respectively. The wall-clock numbers
do not establish a consistent speedup.

## Combined log observation (#1843, 2026-12-22)

Headless release test on the same Linux host as the member list below.
Compared f16549f3 and 759cf8d5 with the same fixture (including the user's
own URL when avatars are on). Each pair ran on CPU 6 in alternating order.
All 16 pairs per mode are included. Each cell shows the median across pairs
of the percentage change in run medians. Positive values mean slower.

| Avatars | typing | channel_switch | select_same | event_batch_256 | roster_2000 | roster_burst_32 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| off | +1.5% | −6.6% | +2.3% | −1.0% | −2.6% | −3.5% |
| on  | +1.4% | −6.1% | −3.1% | +7.6% | +4.9% | +1.5% |

Shared vCPU load varied substantially. With avatars the mixed batch was
slower in 11 of 16 pairs, with run medians spanning 1697–3849 µs before
and 1716–7570 µs after. Recheck on an idle machine before attributing a
change to the observer. Typing was slower in eight pairs in each mode.
In eight additional pairs with avatars after the local builds finished,
the mixed batch was slower in four pairs and the median paired change was
−1.6%. The earlier slowdown did not reproduce consistently.
The pane tests check redraws and contents independently of timing.

## Member list observation (#1843, 2026-12-22)

Eight alternating pairs of headless release runs of `perf_baseline::perf_baseline`
on Linux x86_64, Ryzen 7 PRO 8840U, rustc 1.99.1. Both builds had test counters.
Values are medians of run medians in µs, with medians of p95 in parentheses.

| Build | typing | event_batch_256 | roster_2000 | roster_burst_32 |
| --- | ---: | ---: | ---: | ---: |
| 445f8f1b | 216 (274) | 1711 (1965) | 664 (754) | 1423 (1597) |
| Working tree | 216 (252) | 1581 (1861) | 660 (750) | 1448 (1649) |

The mixed event batch took 7.6% less time. The roster burst took 1.8% more
(p95 up 3.3%). Run medians for the latter spanned 1406–2008 and 1423–1984 µs
on the shared machine. Six more pairs pinned to one CPU with alternating
execution order gave 1418 → 1424 µs for the burst (p95 1608 → 1540 µs)
and 1705 → 1558 µs for the mixed batch. The small burst difference is
inconclusive. For 32 successive NAMES rosters the test verifies a single
comparison and a single redraw.
A separate GPUI test sends 256 ordinary messages through `handle_events`.
Member input comparisons fell from 257 to one. Neither build redrew the
member list, and both drew the window once.

### Grouped IRC events (#264, 2026-12-15)

Three headless release runs of `perf_baseline::perf_baseline` on Linux x86_64
with `rustc 1.99.1` measured the 256-event batch at 1,788, 1,917 and 1,905 µs
(median 1,905 µs). The existing baseline records 2,001–2,094 µs for the same
batch. This shows no event-batch regression; the runs were not paired against
a fresh build of the parent commit.

### Conversation log channel identity (#1653, 2026-12-18)

Three release runs of the same headless `perf_baseline` test on Linux x86_64,
`rustc 1.99.1`, measured the 256-event batch at 1,707.6, 1,806.4 and 1,749.6 µs
(median 1,749.6 µs), within the previously recorded 1,788–1,917 µs range. This
fixture leaves conversation logging off, so the new ID-to-joined-name lookup
is skipped by the existing logging gate; it checks that carrying the resolved
ID adds no cost to the default receive path. The opt-in log path is covered by
the file-output regression tests, not by this timing.

### Shared session runtime (#1720)

Release builds of master (`e7fbf9bb`) and of the change, run alternately three
times each on the same loaded machine (`perf_baseline::perf_baseline`),
measured `event_batch_256` medians of 1,859.5, 1,756.8 and 1,764.8 µs before
and 1,744.9, 1,782.5 and 1,773.8 µs after: no difference beyond the spread of
the runs. The benchmark calls
`ChatWindow::handle_events` directly and does not exercise
`runtime::connection::receive_batch`; these values describe UI event
application, not the extracted receive operation. The batch limit and event
order are unchanged.

### Scenarios and load

Defaults: 10 channels (`#perf00`–`#perf09`), 50 NAMES entries each, 10 s
settling, 30 s sampling windows. Message bodies rotate among short ASCII,
long ASCII, Japanese, mixed text with a URL and a ~250-byte Japanese line.

| ID | State | Load |
| --- | --- | --- |
| S1 | Started, not connected; the settings window is open at startup | none |
| S2 | Registered, 10 channels joined | none |
| S3 | 2,000 lines per channel retained (the cap) | `history 2000`, then idle |
| S4a | Busy channels | 200 lines/s across all channels for 30 s |
| S4b | Overload | as fast as the client reads, 30 s |
| S5 | After logs and diagnostics were saturated | idle |
| S6 | After a second 30 s overload | idle (plateau check) |
| S7 | Member list changes (only with `--churn-rate`, use a large `--members`) | JOIN and PART lines of extra users at that rate for 30 s, round-robin across channels |

Every JOIN or PART is one delta event (`Event::MemberJoined`, `MemberLeft`;
the whole list is only sent at the end of NAMES), so S7 with `--members 2000`
measures the cost of a member list change in a large channel. Before #1463 each
change republished the whole roster (`Event::Names`). The default baseline does
not run it.

Input and channel switching are timed by the UI test, not the runner: 10
channels with 50 members, 2,000 incoming lines per channel (each with its wire
diagnostic, so logs and the transcript are saturated), then 300 single
characters typed, 200 channel selections through `ChatWindow::dispatch`
(the path shortcuts use), 100 batches of 256 events (128 lines), and 300
more characters. Last, `roster_2000` times 100 `Event::Names` of 2,000 or
2,001 members for the selected channel (its member list is drawn), and
`roster_burst_32` times 20 batches of 32 such lists for the same channel (a
burst of joins).

## Baseline (2026-09-27)

### Conditions

- Apple M2 Pro (12 cores), 32 GB, macOS 26.6.2; a 2560-point-wide main
  display and a 1920-point-wide second display; refresh rates were not
  recorded.
- rustc 1.95.0 (Homebrew), `cargo build --release --locked -p cayenchat-ui`
  at `0f4cb68` (unmodified application source; binary 12.7 MB). The default
  960×632 chat window, light theme, English UI.
- Plaintext fixture on 127.0.0.1, default scenario parameters above, three
  runs. Other applications were running and the machine was in use, so the
  window was not always visible (see below).

### Resources (quantitative, three runs)

Medians with the range across runs. CPU is percent of one core over a 30 s
window; memory is the last sample of the window. Idle scenarios do not draw,
so window visibility does not affect them.

| Scenario | CPU % | Idle wakeups/s | Threads (max) | phys_footprint MiB | RSS MiB |
| --- | --- | --- | --- | --- | --- |
| S1 unconnected (chat + settings windows) | 0.03 (0.00–0.03) | 0.00 | 5–8 | 86 (83–86) | 96 (82–108) |
| S2 connected, 10 channels | 0.13 (0.10–0.27) | 0.07 (0.07–0.10) | 6–8 | 58 (58–58) | 80 (79–92) |
| S3 20,000 lines retained | 0.24 (0.00–0.28) | 0.00 (0.00–0.14) | 7 | 69 (63–69) | 85 (80–93) |
| S5 after saturation | 0.30 (0.27–1.29) | 0.07 (0.00–0.17) | 8–10 | 75 (70–76) | 89 (89–105) |
| S6 after a second overload | 0.23 (0.00–1.70) | 0.10 (0.00–0.17) | 7–10 | 76 (71–76) | 95 (89–96) |

- Idle stays near zero CPU with at most about one wakeup per ten seconds;
  there is no periodic polling. The thread count varies between 5 and 10
  because AppKit, Metal and GPUI start and retire worker threads; the app
  itself adds one (`cayenchat-irc`) per connection.
- The settings window costs about 28 MiB of footprint (S1 versus S2), mostly
  its drawable surface. GPU-side memory therefore matters as much as heap.
- 20,000 retained lines plus a full transcript add 5–11 MiB (roughly
  250–550 bytes per retained line including layout state). After the logs and
  transcript are saturated, footprint stays at 70–82 MiB; a second overload
  changed it by −4 to +6 MiB (S5 → S6), so no sustained growth was seen
  within these short runs.

### Load (quantitative, split by window visibility)

GPUI on macOS stops drawing a fully hidden window. Each observation is
listed with whether the window was visible for the whole window
(`visible 1.0`) or hidden for most of it.

| Scenario | Window | CPU % | Lines/s read | PING RTT median / max | Drain lag |
| --- | --- | --- | --- | --- | --- |
| S4a 200 lines/s | visible (1 run) | 15.7 | 200 | 0.2 / 0.5 ms | 0.0 s |
| S4a 200 lines/s | mostly hidden (2 runs) | 1.5, 2.6 | 200 | 0.4–4.2 / 1.9–545 ms | ≤ 0.05 s |
| S4b maximum | visible (2 runs) | 59, 68 | 77,000, 115,000 | 67–184 / 1,660–1,850 ms | 0.9–1.3 s |
| S4b maximum | hidden (1 run) | 138 | 211,000 | 39 / 773 ms | 0.01 s |

- A steady 200 lines/s costs about 16 % of a core when drawn and 2–3 % when
  not: almost all of it is redrawing. Each incoming batch notifies the chat
  window, and all four cached panes re-render on the next frame.
- At the maximum rate the client stayed connected and back-pressure kept
  memory flat; worker-side lag reached about 1.8 s. The rate itself is not a
  stable metric on this machine: an earlier run without visibility
  recording varied 3–10× and was discarded, and a later short check
  (`--load-only`, 50 lines per channel, window visible) read 283,000 lines/s
  at 140 % CPU. Retained volume is not the explanation: the headless test
  gives nearly the same per-batch cost with 100 or 2,000 lines per channel
  (switch 1.93 versus 1.98 ms, batch 2.06 versus 2.00 ms). Likely factors are
  how much of the window is visible, which display it is on (refresh rate)
  and other load. Compare S4a CPU and the headless timings instead, and use
  S4b only as a stability check (stays connected, memory flat, lag bounded).
- A `sample` profile of a visible maximum flood (4 s, same binary) showed
  the main thread about 77 % busy: `Window::draw` about 21 % of samples
  (text layout about 4 %), `ChatWindow::handle_events` about 12 %. The
  `cayenchat-irc` thread was about 50 % busy, mostly in the `irc` codec,
  prefix parsing and UTF-8 decoding.

### Typing, switching and event batches (headless UI test, three runs)

10 channels × 2,000 retained lines (20,000), 1,000 diagnostics, 50 members
per channel. Microseconds; the three runs agreed within a few percent.

| Operation | Median | p95 | Max |
| --- | --- | --- | --- |
| Typing one character | 421–424 | 439–520 | 458–546 |
| Channel switch | 1,983–2,005 | 2,409–2,573 | 2,801–3,483 |
| 256-event batch (128 lines) | 2,001–2,094 | 2,083–2,685 | 2,768–3,215 |
| Typing after the batches | 431–432 | 454–537 | 554–644 |

Typing did not re-render any pane (`pane_renders` unchanged). These numbers
are app-side CPU per interaction on the test platform, which has a no-op text
system and no GPU: they exclude shaping, rasterization, presentation and
display latency.

### Limits of this baseline

Not measured or not confirmed:

- Keystroke-to-pixel and IME composition latency, and channel switching in
  the real window. No subjective GUI check was performed for this baseline.
- The load scenarios with the window visible in every run; only one or two
  visible observations exist, and the display refresh rate was not recorded.
- GPU memory separately from `phys_footprint`.
- Windows and Linux; TLS connections; sessions longer than about five
  minutes; channels with thousands of members and heavy JOIN/PART churn;
  private-message traffic (routed to the server log at the time; private
  conversations came later and are bounded at 100 per network).
- The 200 lines/s and maximum rates are synthetic. The fixture sends no
  JOIN/PART/QUIT churn during floods.

## Comparing multi-server support (next PR)

Run the same procedure on the parent commit and the branch on the same
machine, and add these:

- S2 with 1, 2 and 4 servers (same fixture on different ports, 10 channels
  each): threads, idle CPU and idle wakeups per added connection. Each
  connection currently adds one thread and a current-thread Tokio runtime; the
  link's 180 s PING is the only idle timer. Idle wakeups must not grow
  with any polling.
- S3 with 4 servers × 10 channels × 2,000 lines: footprint growth per
  retained line, to check that per-line cost does not change.
- S4a on one server while others are idle, and on all servers at once:
  CPU, drain lag and PING round trip. Also check that one flooded server does
  not delay another's lines more than the shared UI thread requires.
- UI test extended to 4 servers × 10 channels: typing must still leave the
  panes cached (`pane_renders` unchanged) and switching across servers should
  cost about the same as within one.
- combined log rebuild with 40 conversations (done in the multi-server
  change; see below).
- Diagnostics: per-server transcripts must stay bounded and the app-wide total
  must be bounded too.

## Multi-server comparison (2026-09-27)

Same machine as the baseline, measured in one session against the parent
commit (`d0e2dd1`, PR #11) built in a separate worktree. The machine was busier
than during the baseline, so compare within this section only. Measurement
was kept short on purpose; the four-server process run was not completed.

Headless UI test, three runs each (medians, µs; 10 channels × 2,000 lines per
server):

| Build | Typing | Channel switch | 256-event batch |
| --- | --- | --- | --- |
| Parent, 1 server | 421–424 | 2,096–2,192 | 2,059–2,118 |
| Multi-server, 1 server | 426–434 | 1,842–1,873 | 1,875–1,947 |
| Multi-server, 4 servers (80,000 lines) | 447–454 | 1,715–1,875 | 2,026–2,344 |
| Multi-server before the combined-log merge, 4 servers | 458–469 | 2,971–3,034 | 3,198–3,455 |

Typing still re-renders no pane. The combined log's collect-and-sort
made switching and batches grow with conversations (+33 % and +43 % at four
servers); merging tails newest-first removed that and also made one server
faster than the parent.

Process run, one server, three runs each (`run_baseline.py`; `top` now only at
window edges):

| Scenario | Parent footprint / CPU | Multi-server footprint / CPU |
| --- | --- | --- |
| S2 connected, idle | 58 MiB / 0.99 % | 58 MiB / 0.51 % |
| S3 20,000 lines, idle | 69 MiB / 0.44 % | 70 MiB / 0.38 % |
| S4a 200 lines/s | 75 MiB / 20.3 % | 75 MiB / 19.2 % |
| S6 after saturation | 70 MiB / 0.44 % | 73 MiB / 0.10 % |

Idle wakeups stayed at about one per second or less in both. Window
visibility again varied between runs (see the visible-runs column of
`--summarize`), so load CPU is indicative only.

Two servers (one short smoke run, 4 s windows, window visible): both
connected once and stayed connected; threads rose by two (one worker per
connection); footprint 65 MiB connected, 69 MiB with 500 lines per channel.
While the first server was flooded at the maximum rate (its PING round trip
about 1.2 s), the idle second server's PING round trip stayed at 0.2 ms
median, 1.6 ms max: one busy server does not delay another's lines.

Not measured: four servers in the process run, idle wakeups per added
connection over a full window, and the real window under multi-server load.

## Image previews (2026-09-27)

Inline previews (D018) are off by default. The limits in "Resource bounds
today" were chosen as follows:

- Two loads in flight and one decode at a time keep the worst transient
  memory near 2 × 8 MiB of responses plus one 48 MiB decode, while a screen
  of new images still fills within a few seconds.
- 8 MiB responses and 16.7 MP / 48 MiB decodes cover ImgBB screenshots and
  12 MP phone photos (4032×3024 JPEG decodes to about 35 MiB); larger
  images stay text links.
- A 200×100 logical preview box keeps rows compact; thumbnails are 400×200
  px at most so they stay sharp on 2× displays (320,000 BGRA bytes).
- The 32 MiB budget charges each thumbnail twice (CPU copy and GPU atlas
  tile), so about 52 large thumbnails: several screens of image-heavy log.
  Scrolling back past evicted images loads them again; there is no disk
  cache.
- 16 queued requests and 256 records bound bookkeeping for floods of links;
  retrying a transient failure once after 5 minutes avoids retry storms from
  redraws.

The vendored GPUI now frees the atlas space of a dropped image
(`vendor/gpui/PATCHES.md`); before, evicted thumbnails left dead space in
the 1024×1024 (4 MiB) atlas textures, which a single remaining tile or emoji
kept alive.

### Headless UI test (three runs, medians in µs)

Same machine and procedure as the baseline, measured alternately against the
parent `c214429` in one session. `scroll_20_rows` is new (the parent has no
such measurement). Previews on: every 20th line of each channel carries one
of 120 image links, served in memory as an 800×400 PNG; loads complete
between samples, so the timings are the UI-side cost.

| Build | Typing | Channel switch | 256-event batch | Scroll 20 rows |
| --- | --- | --- | --- | --- |
| Parent, 1 server | 422–452 | 1,810–2,114 | 1,959–2,126 | — |
| Previews off, 1 server | 424–469 | 1,837–2,141 | 1,975–2,046 | 1,514–1,585 |
| Previews on, 1 server | 375–385 | 1,729–1,752 | 1,828–2,167 | 1,420–1,435 |
| Parent, 4 servers | 451–453 | 1,840–1,960 | 2,079–2,209 | — |
| Previews off, 4 servers | 447–453 | 1,632–1,865 | 2,057–2,081 | 1,580–1,638 |

- Off matches the parent within run-to-run noise, and typing still
  re-renders no pane (asserted by the test, also with previews on).
- On is not slower: preview rows are taller, so fewer rows are laid out per
  screen. One on-run had a 18 ms maximum in the batch timing (p95 4.6 ms);
  the other two stayed below 2.8 ms.
- Previews-on bookkeeping at the end of the run, identical in all three runs:
  177 loads for about 1,000 retained image lines (only rows that were shown,
  including scrolling the whole 2,000-line log up and down and 200 channel
  switches), 128 requests dropped from the full queue while history arrived
  (the window drew each batch before any load ran), 125 evictions,
  52 records and 33,280,000 charged bytes at the end, below the 32 MiB
  (33,554,432) budget, nothing in flight or queued.

### Process (`run_baseline.py`, three runs each)

Binaries: parent `c214429`, this branch `318d8dd` (release, 13.1 → 16.4 MB:
the PNG/JPEG/GIF/WebP decoders and resizing are now linked), and the same
branch with `preview-fixture` for previews on (links every 20th line, 120
generated PNGs from 800×600 to 4032×3024 read from disk). Footprint is
`phys_footprint` in MiB, median [range].

| Scenario | Parent | Previews off | Previews on |
| --- | --- | --- | --- |
| S1 unconnected | 78 [78–100] | 79 [78–80] | 75 [75–76] |
| S2 connected, idle | 59 [58–59] | 59 [59–61] | 59 [58–63] |
| S3 20,000 lines, idle | 70 [69–70] | 70 [64–71] | 69 [51–73] |
| S5 after saturation | 72 [71–72] | 77 [73–78] | 110 [70–120] |
| S6 after a second overload | 72 [71–72] | 76 [73–77] | 111 [70–124] |

Idle CPU stayed at 0.2–0.9 % of a core and idle wakeups at about one per
second or less in all three; previews off added no thread (5–9 threads, as
before). The window was visible for only one or two parent runs and for
none of the branch runs (the machine was in use), so load-scenario CPU
(S4a/S4b) is not comparable and is not reported here; GPUI draws nothing
while the window is hidden, which also means fewer rows asked for images.

With previews on, footprint after the floods was 33–38 MiB above previews
off. That is within what the design allows but is process memory, not the
cache: the cache charges at most 32 MiB (16 MiB of thumbnails plus the same
again as the GPU atlas estimate), and `vmmap` on a GUI check showed about
40 MiB of `MALLOC_LARGE (empty)`: freed decode buffers that macOS's
allocator keeps for reuse. Footprint does not fall right after images are
freed, and it did not grow between S5 and S6.

A GUI check with the `preview-fixture` build and a visible window showed
thumbnails at the expected sizes, the outlined box while a 12 MP image
loaded, unchanged link text, text-only combined log, and the log following
new lines during a flood of image links.

Not measured: turning previews off in the running process (no UI automation
was available; the GPUI tests cover release of records, images and atlas
tiles), GPU memory separately from footprint, real network latency and TLS,
Windows and Linux.

## IRCv3 negotiation and server-time (2026-09-27)

A short check, not a baseline run. Same Apple Silicon Mac, release builds,
one run each of the ordinary headless workload
(`perf_baseline::perf_baseline --exact`: 10 channels × 2,000 lines, 1,000
diagnostics), parent `a27bd69` (master with PR #18) against the IRCv3 branch
after merging it. Medians in µs:

| Build | Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- | --- |
| Parent | 427 | 1,854 | 1,524 | 1,990 | 436 |
| IRCv3 branch | 432 | 1,869 | 1,540 | 1,994 | 433 |

The differences are within run-to-run noise, so no further runs were made.
Typing still re-renders no pane (the test's `pane_renders` assertion). A
retained `model::Message` stays 64 bytes plus sender and text: the IRCv3
change adds no field (server-time reuses `TimeOfDay`), and PR #18's
`replayed` flag fits in existing padding. Negotiation runs inside each
connection's existing worker loop; no thread, timer or polling was added,
and with every option off the wire traffic is unchanged. The process-level
load scenarios were not rerun.

The later batch opt-in was not measured: it changes no UI code, no event
and no `model::Message` field (the existing `replayed` flag carries the
result). Per incoming line it adds at most a scan of the open history
references, and only for lines with a `batch` tag; the tracker holds at
most 64 references of at most 64 bytes per connection, stores nothing for
other batch types and never buffers messages. It runs in the existing
worker loop with no thread, timer or polling.

## User avatars (2026-09-27)

A short check, not a baseline run, in the Linux cloud container used for
this change (x86_64, 4 vCPUs shared, rustc 1.94.1; not comparable with the
macOS numbers above). Headless UI test in release mode, one run each,
medians in µs, 10 channels × 2,000 lines:

| Build | Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- | --- |
| Parent `598d9dc` | 674 | 3,970 | 3,095 | 3,911 | 710 |
| Avatars branch, avatars off | 674 | 3,947 | 3,089 | 4,111 | 707 |
| Avatars branch, avatars on (`perf_baseline_avatars`) | 689 | 4,510 | 3,369 | 4,358 | 701 |

- Off matches the parent within run-to-run noise (an earlier off run of
  the same binary measured 710 / 4,108 / 3,190 / 4,022 / 684), so no
  further runs were made. Typing re-renders no pane with avatars on or off
  (asserted by the test).
- On, every one of the 50 members has an avatar, so each message and
  member row draws a slot and an image: channel switch and batch cost about
  10 % more than off, within the provisional targets' 20 %.
- Avatar bookkeeping at the end of the on run: 50 fetches for 50 distinct
  URLs (deduplicated across 10 channels, 200 switches and scrolling the
  whole log), 50 ready, 0 failed or evicted, 50 records, 409,600 charged
  bytes (50 × 32 × 32 × 4 × 2) of the 2 MiB budget, nothing in flight,
  nothing waiting for release.
- `model::Message` stays 64 bytes (`size_of`, printed by the test); avatar
  references live once per network in `app::avatars`.
- Metadata handling runs in each connection's existing worker loop. The
  only new timer is the deferred-sync sleep, armed only while a
  `RPL_METADATASYNCLATER` retry is pending (at most 16 channels, 3 tries
  each).

A GUI check with a `preview-fixture` release build under Xvfb (Mesa
llvmpipe) against a local IRC fixture (120 members, 40 with avatars, a
300 ms fixture delay per image) showed the avatar column and member icons
at 16×16 without any change of row spacing, blank slots for users without
avatars, the log staying put while scrolled up during a burst and
following again at the bottom, and the column disappearing at once when
the setting was turned off. The process-level scenarios (`run_baseline.py`)
were not run.

## Avatar sizes and kept originals (2026-10-16)

Release build, headless `perf_baseline_avatars`, one run each in the same
Linux container, medians in µs, parent `e57658a` against this change:

| Build | Typing | Channel switch | Scroll 20 rows | 256-event batch | Roster 2,000 |
| --- | --- | --- | --- | --- | --- |
| Parent | 323 | 1,945 | 1,541 | 1,925 | 1,997 |
| This change | 329 | 1,983 | 1,561 | 1,936 | 1,695 |

Within noise. `lookup` still parses the URL once per call and now adds a
size to the cache key (a `u32`); nothing else is done per row. Bookkeeping
is unchanged: 50 fetches, 50 ready, 409,600 charged bytes. The URL is now
fetched at 128 px instead of 32 for `{size}` templates, so a download may be
larger (still ≤ 2 MiB); the kept original (≤ 256 KiB) removes the refetch for
each further size.

## Own avatar and later-joiner lookups (2026-09-28)

Focused request-count checks, not the baseline matrix (no measured UI hot
path changed: `ChatWindow::handle_events` only gains one scan of each
batch for own-avatar events, and the settings window is redrawn only for
batches that contain them). `model::Message` is unchanged: no avatar URL
or image byte is stored in messages, and our own avatar state is one small
struct per server session.

- Unit tests (`irc-core::metadata`): 200 JOINs in one burst keep 64
  lookups and one diagnostic; over 4 s at most 8 requests are in flight
  and at most one leaves per 500 ms; an unanswered lookup frees its slot
  after 30 s and is not retried; everything drains with at most 64
  requests in total.
- Against Ergo v2.19.1 on loopback (macOS, debug build,
  `metadata_interop::join_bursts_and_repeated_updates_stay_bounded`): 24
  users joining at once caused exactly 24 `GET` requests, the last
  answered 13.6 s after the burst (2 s pause + 23 × 0.5 s); 8 consecutive
  avatar changes by one member and a NAMES refresh caused no request.
  Consequence: in a large join burst the last joiners' avatars can take
  tens of seconds to appear (64 × 0.5 s ≈ 32 s), and joiners beyond 64
  pending get none until they change their avatar or rejoin.

## Message identity (2026-09-28)

A retained `model::Message` grew from 64 to 96 bytes (asserted by
`model::tests::retained_message_size_stays_bounded`): the source timestamp
(`Option<Timestamp>`, 16) and native identifier (`Option<Box<str>>`, 16; its
text, at most 128 bytes, is on the heap only when a server sent a msgid).
At 20,000 retained lines that is about 640 KiB more, a few percent of the
measured 250–550 bytes per line. The duplicate filter holds at most 512
64-bit keys per conversation (about 10 KiB with the hash set) and exists
only for conversations that received a msgid or server-time; with IRCv3 off
nothing is allocated. Hashing is bounded to 512 text bytes per line. No
timer, thread or render path changed, so the UI baseline was not rerun.

## Recent channel history (2026-09-28)

No measured hot path changed; bounds by construction. Per connection: at
most 64 channels queued, one request outstanding (so at most one reply
buffered: 100 lines), 8 abandoned channel names and 16 nested batch
references; the only timer is the outstanding request's 30 s timeout, armed
only while a request is outstanding. Per conversation: one pending
reservation (a `u64`), at most 256 inserted lines per reply, and the
existing 2,000-line bound applied after insertion. A reply is moved into
the log with one `Vec::splice`; nothing is cloned. With the option off no
state is allocated and the wire is unchanged.

## Older channel history pages (2026-09-28)

No measured hot path changed; bounds by construction, checked by tests
(`older_pages_stay_within_the_log_bound`,
`prepended_rows_of_any_height_do_not_move_the_viewport`). A page is asked
for only from a user's scroll event near the top of the channel log; no timer
or polling exists, and an idle or merely open channel sends nothing. Per
conversation: one request on its way and a two-field state (created by the
first page, dropped with the session, the channel or the conversation). A
page adds at most 50 lines (100 kept if a server sends more) and never
takes the log past 2,000 lines, so repeated paging stops at the bound
instead of trimming what the user is reading. Insertion is one
`Vec::splice` at the front (moving at most 2,000 `Message` values, no
clones) and `LogList::sync` splices the new rows in one run; rows above
the viewport are not measured until drawn. Overlap checking builds a
temporary filter of at most 356 keys that is dropped afterwards, and the
conversation's 512-key filter is only read. Worker side: BEFORE shares the
64-entry queue and single outstanding request of recent history, and the
30 s timeout timer exists only while a request is outstanding.

## Reconnect gap recovery (2026-09-28)

No measured hot path changed; bounds by construction. At a disconnect the
application scans at most the last 256 lines of each joined channel once
and keeps one resume point per channel (a sequence, an optional msgid of
at most 128 bytes and a timestamp), reserving 256 sequences; points are
dropped once answered or given up, and with the conversation. The
reconnect configuration carries at most one entry per channel; the worker
keeps at most 1,024 and forgets each at its first join. Recovery requests
use the recent-history queue (one outstanding, 64 queued), so many
channels are paced one reply at a time rather than sent at once; each
adds at most 100 lines (one note line more) through the existing
insertion and the 2,000-line bound, and a long gap never triggers further
requests. No timer beyond the existing 30 s per-request timeout; nothing
remains after recovery.

## Presence index (2026-10-04, issue #71)

The worker's `PresenceIndex` (`irc-core/src/presence.rs`) is a second,
two-way copy of who is in which joined channel, next to `RosterTracker::last`.
It lives only in the worker, so the headless UI test (which bypasses the
worker) cannot see it; no UI, event or `model` type changed, so the process
scenarios and the UI test were not rerun for comparison. A single UI test run
(parallel with other tests, so noisy) stayed in the usual range. Instead the
ignored `presence::cost::presence_cost` test measures the index against
scanning the published rosters, on the Linux x86_64 container (12 cores,
rustc 1.99.0, release, three runs; times agreed within noise):

```sh
cargo test --release -p cayenchat-irc-core --lib presence_cost -- --ignored --nocapture
```

Heap bytes come from a counting allocator in that test. "Roster" is the
`HashMap<String, Vec<String>>` the tracker already keeps. Lookup is "is this
nickname in channel X" asked for every channel, as `had_member` does per QUIT
or NICK.

| Channels × members, distinct users | Roster | Index | Build (first NAMES / re-apply) | Lookup, all channels: scan → index | NICK / QUIT in the index |
| --- | --- | --- | --- | --- | --- |
| 10 × 50, 500 | 16 KiB | 162 KiB | 0.2–0.5 ms / 0.05–0.11 ms | 2–5 µs → 0.8–2 µs | 0.16 / 0.18 µs |
| 10 × 50, 100 | 16 KiB | 36 KiB | 0.05 ms / 0.05 ms | 1.9 µs → 0.8 µs | 0.12 / 0.18 µs |
| 20 × 5,000, 100,000 | 3.8 MiB | 13.7 MiB | 34 ms / 18–20 ms | 150 µs → 2 µs | 0.3 / 0.3 µs |
| 20 × 5,000, 20,000 | 3.5 MiB | 7.6 MiB | 16–18 ms / 14–15 ms | 210–230 µs → 3–4 µs | 0.4–0.6 / 0.5–0.7 µs |

- Cost: about 100–130 bytes per membership in the worst case, so the index
  adds roughly 2–3× the existing roster in large channels (a fourth copy,
  see "Resource bounds today"), and each NAMES snapshot costs a rebuild of
  that channel's entry (about 7 µs per member here). A channel switch or
  keystroke does not touch it. Channel keys are shared (`Arc<str>`) between
  the user and channel sides; the first version cloned a `String` per
  membership and used 17 MiB / 10 MiB in the large cases.
- Benefit: the QUIT/NICK affected-channel lookup no longer scans every
  roster (150–230 µs per event in a 100,000-membership connection, which
  matters in a netsplit), and NICK/QUIT in the index are sub-microsecond.
- Shared-channel judgments: accounts, metadata and peer avatars now ask the
  index instead of scanning the rosters. This costs one more `String` per
  user (the nickname as spelled, for `only_in`), which is the difference
  from the 11.7 / 6.7 MiB first measured for the two large rows. A
  `shares` check is the same kind of lookup as in the table (a hash lookup
  and a walk of the user's few channels, instead of a walk of every
  roster), and `PeerAvatars::speaker` calls it for each live message from
  an unknown user. The worker's end-to-end timing was not measured.
- Not measured: process footprint (`run_baseline.py`), real servers.
  Removing the duplicate roster copies is the follow-up listed under
  "Resource limit candidates"; the index is not bounded separately because
  it holds exactly the channels the library tracks as joined.

## Received line limit (2026-10-08, PR #238)

The vendored `irc-proto` codec now fails a line over 16 KiB (see "Resource
bounds today"); the only cost on the read path is one length comparison per
`decode` call. Compared against `38cc09e` (parent, master) and `83b2860`
(branch) in the Linux x86_64 container (12 vCPUs, rustc 1.99.0, Xvfb, not a
visible desktop window, so `window visible` is 0/1 and the CPU numbers are
only comparable between these builds). Both binaries are
`cargo build --release --locked -p cayenchat-ui`; the parent was built in a
separate worktree and target directory. Parent and branch alternate, three
runs each.

```sh
xvfb-run -a -s '-screen 0 1280x900x24' python3 scripts/perf/run_baseline.py --runs 1 --binary BIN --out OUT
cargo test --release --locked -p cayenchat-ui perf_baseline::perf_baseline -- --ignored --exact --nocapture
```

Process (`run_baseline.py`, one run per invocation; parent / branch, runs 1–3):

| Scenario | RSS MiB | CPU % |
| --- | --- | --- |
| S2 connected, idle | 113.8, 113.9, 113.9 / 114.0, 113.5, 113.6 | 0.00–0.03 both |
| S3 after 2,000 lines per channel | 118.4, 118.7, 118.5 / 118.6, 118.1, 118.1 | 0.00–0.03 both |
| S4a 200 lines/s | 118.4, 118.7, 118.5 / 118.6, 118.1, 118.1 | 3.82–4.38 / 3.65–4.41 |
| S4b overload | 119.5, 119.4, 119.7 / 119.7, 119.5, 119.4 | 190, 78, 190 / 84, 190, 190 |
| S5 after saturation | 119.5, 119.6, 119.7 / 119.7, 119.5, 119.4 | 0.00–0.03 both |
| S6 second overload, idle | 119.8, 120.3, 119.9 / 119.7, 119.8, 119.6 | 0.00–0.03 both |

- Memory and idle CPU agree within a few tenths of a MiB; S5 to S6 stays on a
  plateau in every run. Peak RSS is not recorded by the runner.
- S4b throughput: in four of the six runs (two parent, two branch) the
  fixture saw two connections and a 15 s median PING round trip with about
  4.9 million lines read at 162,000–164,500 lines/s; in the other two (one
  each) the fixture saw one connection and read 1.5–1.8 million lines at
  51,000–60,000 lines/s. This split appears in both builds, so it comes from
  the fixture or Xvfb run and not from the change; within each group the
  parent and branch rates are the same (for example 162,697 / 163,900 lines/s
  in the two-connection group).

Headless UI test (medians in µs; parent / branch, runs 1–3):

| Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- |
| 248 / 247, 285 / 246, 244 / 294 | 1,653 / 1,685, 1,992 / 1,651, 1,658 / 1,649 | 1,414 / 1,223, 1,250 / 1,239, 1,240 / 1,257 | 2,244 / 2,101, 1,643 / 1,661, 1,676 / 1,691 | 260 / 329, 256 / 260, 259 / 258 |

- Equal within run-to-run noise (single outliers on either side, such as the
  parent's 285 µs typing in run 2 and the branch's 294 µs in run 3). The test
  bypasses the IRC worker, so it shows that nothing changed above the codec;
  the process runs above are what exercise the receive path.
- Not measured: a single line near the limit under load, and a real server.
  `irc-core`'s worker test checks that an endless line without a newline
  ends the connection with the reason.

## encoding_rs codec (2026-10-08, PR #252)

The vendored `irc-proto` codec decodes and encodes each line with
`encoding_rs` instead of the `encoding` crate. Compared against `c98d39d`
(master) and `afe7613` (branch) under the same conditions and commands as the
received line limit above. Builds alternate with #250 (`d6ecb1e`), three runs
each, and each run starts only after no other measurement or rustc process has
been seen for about a minute.

Process (RSS MiB at the end of each scenario / CPU %; master / branch, runs 1–3):

| Scenario | RSS MiB | CPU % |
| --- | --- | --- |
| S2 connected, idle | 108.9, 109.0, 108.6 / 109.0, 113.6, 109.0 | 0.00–0.03 both |
| S3 after 2,000 lines per channel | 122.7, 113.7, 113.3 / 113.8, 138.4, 114.0 | 0.00–0.03 both |
| S4a 200 lines/s | 138.3, 113.7, 113.3 / 113.8, 138.4, 114.0 | 3.96–4.17 / 2.90–3.96 |
| S4b overload | 138.6, 114.1, 113.6 / 114.1, 138.7, 115.0 | 196, 196, 196 / 194, 194, 188 |
| S6 second overload, idle | 138.7, 114.3, 113.8 / 114.2, 138.8, 139.4 | 0.00–0.03 both |

- RSS settles at either about 114 MiB or about 139 MiB in both builds (and in
  #250), so the step comes from the allocator or Xvfb run, not the codec.
- Binary size: 55,435,288 / 54,900,616 bytes (−535 KB without the `encoding`
  crate's tables).

Headless UI test (medians in µs; master / branch, runs 1–3):

| Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- |
| 232 / 233, 227 / 269, 234 / 239 | 1,548 / 1,591, 1,560 / 1,890, 1,583 / 1,611 | 1,218 / 1,219, 1,137 / 1,400, 1,215 / 1,226 | 1,574 / 1,606, 1,585 / 2,175, 1,656 / 1,601 | 262 / 291, 253 / 340, 254 / 253 |

- Branch run 2 is slower on every step, including typing, which the test runs
  without the codec; runs 1 and 3 match master within noise. The test bypasses
  the IRC worker, so the process runs are what exercise the codec.

## Bidirectional control neutralization (2026-10-08, PR #250)

`model::display::neutralize_bidi` scans each new message's text (and topics,
server log lines, notifications and WHOIS rows) when it is stored, and names
(senders, channels, members, dialog titles) when they are drawn. It allocates
only when a control is present. The measurements below were taken at `d6ecb1e`,
which scanned the sender at storage time and not at draw time; a later
independent UI run at the current head showed no large change. Compared against `c98d39d` (master) and `d6ecb1e`
(branch) under the same conditions and commands as the received line limit
above. Builds alternate with #252 (`afe7613`), three runs each, and each run
starts only after no other measurement or rustc process has been seen for about
a minute.

Process (RSS MiB at the end of each scenario / CPU %; master / branch, runs 1–3):

| Scenario | RSS MiB | CPU % |
| --- | --- | --- |
| S2 connected, idle | 108.9, 109.0, 108.6 / 109.4, 108.9, 108.6 | 0.00–0.03 both |
| S3 after 2,000 lines per channel | 122.7, 113.7, 113.3 / 138.4, 113.7, 113.4 | 0.00–0.03 both |
| S4a 200 lines/s | 138.3, 113.7, 113.3 / 138.5, 113.7, 113.4 | 3.96–4.17 / 2.89–4.13 |
| S4b overload | 138.6, 114.1, 113.6 / 138.8, 114.2, 113.7 | 196, 196, 196 / 196, 195, 194 |
| S6 second overload, idle | 138.7, 114.3, 113.8 / 138.9, 114.3, 113.8 | 0.00–0.03 both |

- RSS settles at either about 114 MiB or about 139 MiB in both builds (and in
  #252), so the step comes from the allocator or Xvfb run, not the change.
- Binary size: 55,435,288 / 55,442,672 bytes.

Headless UI test (medians in µs; master / branch, runs 1–3):

| Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- |
| 232 / 242, 227 / 232, 234 / 1,074 | 1,548 / 1,585, 1,560 / 1,529, 1,583 / 4,678 | 1,218 / 1,200, 1,137 / 1,165, 1,215 / 3,690 | 1,574 / 1,627, 1,585 / 1,528, 1,656 / 4,866 | 262 / 254, 253 / 243, 254 / 676 |

- Branch run 3 is about three times slower on every step, typing included,
  which the change does not touch: outside load. Runs 1 and 2 match master
  within noise, including the 256-event batch that goes through `new_message`.

## Member list changes in large channels (2026-10-09)

Every JOIN, PART, QUIT, KICK, NICK or MODE republishes the whole roster of
the channel. On the worker side this costs `list_users` (the library copies
every user), a string per member, the presence index and the accounts. In
the window, the roster is sorted and the old one dropped. Measured with the
new S7 scenario and `roster_2000` and `roster_burst_32` steps (see
"Scenarios and load"). The conditions are the same as for the received line
limit above.

Process, before this change (master `45d6f07` plus the measurement):

```sh
run_baseline.py --runs 1 --load-only --channels 3 --members 2000 --history 200 --churn-rate 100
```

S7 took 26.2, 26.7 and 35.0 % CPU at 100 roster changes per second, with no
drain lag (PING round trip 0.5 ms). That is about 2.7 ms per change: about
1.4 ms in the window (`roster_2000`), the rest in the worker. A realistic
large channel changes far less often (a few times a minute to a few times a
second), so the steady cost is small. A burst, such as everyone rejoining
after a netsplit, is not.

Changes, measured in three alternating runs each:

- **Copies removed.** These changes removed copies without changing behaviour:
  - the presence index keeps a member's nickname unless it changed, and no
    longer copies the member set;
  - `Accounts::names` no longer copies every known user's key;
  - the worker keeps only members with a role (`RosterTracker::ranked`, used
    to carry a role over a NICK) instead of a second copy of every roster;
  - an empty member selection skips the presence check.

  S7 stayed at 26.5, 38.0 and 37.1 % CPU, the same within the run-to-run
  spread. The changes are kept because they remove work and memory (one
  roster copy per channel) at no cost in complexity.
- **Sort without allocated keys: tried and reverted.** Sorting with a
  comparator that folded case as it went, instead of keys allocated per
  member, made `roster_2000` slower (1.52–1.82 ms against 1.41–1.43 ms).
- **Last roster of a batch.** The window applies only the last roster of a
  channel in an event batch (`superseded_rosters`); earlier ones in the same
  batch only end the choice of members who left.
  `roster_burst_32` went from 11.2, 9.5 and 9.1 ms to 2.5, 3.4 and 2.6 ms
  (master `9fe0f66` against `d660222`, headless UI test). `roster_2000` (one
  roster per batch) and the other steps stayed within noise.

Then the worker still built a whole roster per change; membership changes
are sent as deltas since #1463 (see "Member deltas instead of rosters").

## Member deltas instead of rosters (2026-12-12, #1463)

The worker keeps the member lists itself (`MemberTable`) and sends JOIN, PART,
KICK, QUIT, NICK and MODE as one small event each; the whole list goes out
only at the end of NAMES. The `irc` client no longer builds channel lists (its
`channel-lists` feature is off), so there is one copy less in the worker.
Measured against `4739be9d` (parent) in the Linux x86_64 container under Xvfb
(not a visible desktop window, so CPU is only comparable between these builds),
both `cargo build --release --locked -p cayenchat-ui`, three alternating runs
each:

```sh
run_baseline.py --runs 1 --load-only --channels 3 --members 2000 --history 200 --churn-rate 100
```

| CPU % | S2 idle | S4a flood | S7 member churn |
|---|---|---|---|
| parent | 0.69, 0.62, 0.55 | 108.7, 109.2, 109.6 | 123.6, 124.2, 123.0 |
| branch | 0.55, 0.65, 0.69 | 107.0, 106.1, 109.0 | 106.5, 104.1, 107.2 |

S2 and S4a are the same within the spread; S7 fell by about 17 points (about
14 %), which is the cost of republishing 2,000-member rosters 100 times a
second. In this container the S4a/S7 level is much higher than the 2026-10-09
figures above (a different machine and run order after the flood scenarios),
so only the difference is meaningful. RSS stayed at 189–191 MiB.

## Mentions and keywords once per message (2026-10-09, PR #255)

`ChatWindow::find_mentions` now runs on the UI thread once per live message
from someone else (formatting-free text, two `plain_ranges` passes) and
stores the ranges in `Message::highlights`; the log no longer searches text
while drawing. `Message` grows from 104 to 112 bytes (`message_size` in the
UI test output), about 160 KiB at 20,000 retained lines. Compared against
`45d6f07` (parent, master) and `690dd69` (branch, clean) in the Linux x86_64
container (12 vCPUs, rustc 1.99.0, Xvfb, not a visible desktop window, so the
CPU numbers are only comparable between these builds). Both binaries are
`cargo build --release --locked -p cayenchat-ui`; the parent was built in a
separate worktree and target directory. Parent and branch alternate, three
runs each (process runs first, then the UI test), with the same commands as
the received line limit above.

Process (`run_baseline.py`, one run per invocation; parent / branch, runs 1–3):

| Scenario | RSS MiB | CPU % |
| --- | --- | --- |
| S2 connected, idle | 115.7, 115.8, 115.9 / 116.1, 116.2, 115.4 | 0.00 both |
| S3 after 2,000 lines per channel | 120.4, 120.4, 120.7 / 120.4, 120.5, 119.8 | 0.00–0.03 both |
| S4a 200 lines/s | 120.4, 120.4, 120.7 / 120.5, 120.5, 119.8 | 4.00, 4.34, 3.96 / 4.03, 4.27, 4.03 |
| S4b overload | 120.8, 120.8, 121.0 / 121.9, 121.6, 121.0 | 189.6, 189.2, 189.8 / 184.0, 183.8, 184.3 |
| S6 second overload, idle | 120.8, 121.0, 121.2 / 122.1, 121.8, 121.2 | 0.00–0.03 both |

- S4a (200 lines/s) PING round trip max: 1.3, 1.4, 1.2 ms / 1.1, 1.0, 0.8 ms.
  CPU and latency at a realistic rate are the same.
- S4b throughput (lines/s the client read in 30 s): 171,549, 174,956, 180,083
  / 165,881, 169,114, 172,928, so the branch reads about 3 % fewer lines
  (medians 174,956 and 169,114) while using about 3 % less CPU. In every run
  of both builds the fixture saw two connections and a 15 s median PING round
  trip, so the runs are comparable with each other. Per-line work added on the
  UI thread (the search; the flood's text rarely contains the nickname) is
  the likely cause, but it was not profiled. The 3 % applies only to a client
  that is already behind by seconds.
- RSS differs by at most 1.3 MiB, within the spread between runs of one build
  in earlier sections; the branch is slightly above the parent after S4b/S6
  in all three runs, consistent with the 8 extra bytes per retained message
  plus allocator noise, but the size of the effect is not separable here.
- Binary size: 54,915,752 (parent) / 54,940,376 (branch) bytes.

Headless UI test (medians in µs; parent / branch, runs 1–3):

| Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- |
| 241 / 240, 240 / 242, 239 / 283 | 1,567 / 1,574, 1,604 / 1,535, 1,587 / 1,683 | 1,177 / 1,192, 1,186 / 1,229, 1,206 / 1,240 | 1,564 / 1,589, 1,590 / 1,621, 1,562 / 1,604 | 251 / 252, 252 / 249, 248 / 265 |

- Branch run 3 is slower on typing and channel switching, which the change
  does not touch; its other runs match the parent. The 256-event batch is
  1–2 % slower on the branch in each run, which is the UI-thread search added
  to `new_message`'s path. Scrolling is 1–3 % slower, not faster, although the
  log no longer searches while drawing: the test's lines contain no
  highlights, so the draw path only loses a cheap scan, while `Message` is
  larger. The differences are at the edge of the run-to-run noise.
- Limits: one container, Xvfb, not a visible window. The test bypasses the IRC
  worker (so the removal of the nickname check there is not seen) and its
  lines carry no mentions or formatting codes, so the cost of lines that do
  have highlights (the `Highlights` allocation) is not measured. Real servers
  were not used.

## Links once per message (2026-10-09, PR #257)

The links of a message (`app::links::find`: scan, `url::Url::parse` per
candidate, one `String` each) are found once when its text is set, in
`new_message` and `confirm_message`, and stored in `Message::links`. The logs,
previews and short-URL chips no longer search text while drawing. This moves
the work from every draw of a row to the arrival of a message, including
messages of hidden channels and history. `Message` grows from 112 to 120
bytes (`message_size`); a message with links also owns a boxed slice and one
`String` per link (at most about the text length in total). Compared against
`b6afc99` (parent, #255) and `c107b54` (branch) in the Linux x86_64 container
(12 vCPUs, rustc 1.99.0, Xvfb, not a visible desktop window, so the CPU
numbers are only comparable between these builds). Both are
`cargo build --release --locked -p cayenchat-ui`, the parent built from
`git archive` in a separate directory. Parent and branch alternate, three
runs each, same commands as the received line limit above (the UI test
also as `perf_baseline_short_urls`, whose lines carry short URLs).

Process (`run_baseline.py`, one run per invocation; parent / branch, runs 1–3):

| Scenario | RSS MiB | CPU % |
| --- | --- | --- |
| S2 connected, idle | 116.3, 115.8, 116.0 / 115.9, 116.1, 116.1 | 0.00–0.03 both |
| S3 after 2,000 lines per channel | 121.2, 120.6, 120.6 / 121.2, 121.4, 121.0 | 0.00–0.03 both |
| S4a 200 lines/s | 121.2, 120.6, 120.6 / 121.2, 121.4, 121.1 | 3.96, 4.14, 3.93 / 4.13, 4.17, 4.20 |
| S4b overload | 121.4, 120.8, 120.9 / 123.4, 124.5, 124.2 | 181.7, 183.6, 183.3 / 184.9, 184.2, 184.7 |
| S6 second overload, idle | 121.5, 120.9, 121.0 / 125.2, 125.9, 125.5 | 0.00–0.03 both |

- S4a: the branch uses about 4 % more CPU (median 4.13 versus 3.96) at the
  same PING round trip (max 1.2–1.5 ms both). That is 0.2 percentage points
  of one core.
- S4b throughput: 150,947, 153,167, 151,785 / 152,098, 153,127, 151,560
  lines/s, the same within noise; CPU about 1 % higher on the branch.
- RSS after the overloads is 3–4.5 MiB higher on the branch (S6: 120.9–121.5
  versus 125.2–125.9), in all three runs, while S2 and S3 match. This is the
  retained links: one in five fixture bodies contains a URL, so a quarter of
  the 20,000 retained lines own a slice and a `String` (plus the 8 bytes per
  message). It was not profiled. Real traffic has fewer links per line, but
  the cost is proportional to retained linked lines and bounded by the
  existing log caps.
- Binary size: 55,002,184 / 55,010,448 bytes.

Headless UI test, `perf_baseline` (medians in µs; parent / branch, runs 1–3):

| Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- |
| 236 / 246, 254 / 258, 248 / 245 | 1,575 / 1,576, 1,579 / 1,589, 2,173 / 1,593 | 1,162 / 1,188, 1,585 / 1,206, 1,373 / 1,211 | 1,577 / 1,630, 2,136 / 1,635, 1,565 / 1,639 | 255 / 251, 293 / 259, 250 / 256 |

`perf_baseline_short_urls`:

| Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- |
| 263 / 268, 277 / 268, 261 / 263 | 1,725 / 1,709, 1,723 / 1,749, 1,755 / 1,786 | 1,401 / 1,369, 1,389 / 1,404, 1,381 / 1,389 | 2,080 / 1,906, 1,863 / 1,966, 1,864 / 1,979 | 414 / 283, 292 / 280, 279 / 287 |

- Drawing did not get cheaper in this test, even with short URLs: scrolling
  is the same within noise (the parent's 1,585 and 1,373 in `perf_baseline`
  are outliers; its other run matches the branch). The test platform has a
  no-op text system and draws only the visible rows, so searching a short
  line costs little next to the rest of the frame; the saving is a few
  microseconds per row and is not visible here. A real window shapes text and
  redraws on every incoming line, which is where the saved scans accumulate,
  but that was not measured.
- The 256-event batch is the price on the receive side: in
  `perf_baseline_short_urls` the branch is about 6 % slower in two of three runs
  (1,966 and 1,979 versus 1,863 and 1,864 µs; the first run is the other way
  round because the parent's 2,080 is an outlier) and 3–5 % slower in two of three runs in
  `perf_baseline` (1,630–1,639 versus 1,565–1,577 µs, apart from the parent's
  2,136 outlier). That is about 0.3–0.5 µs per line for lines with a URL.
- Trade: a few percent of receive-side CPU and a few MiB of RSS in a full,
  link-heavy log buy a draw path that no longer parses URLs for every visible
  row on every redraw. The gain is expected, not demonstrated, by these
  measurements; accepted for 1.0 because per-frame work grows with redraws
  (scrolling, typing, traffic) and the receive-side work does not.
- Limits: one container, Xvfb, not a visible window; the test bypasses the IRC
  worker; no real window shaping; real servers were not used.

## Own nickname inside links (2026-10-12, issue #314)

`find_mentions` drops nickname matches that overlap a link, so a line that
matches the own nickname also parses its links, then compares the two sorted
range lists in one forward sweep. Lines without a nickname match do no extra
work. `perf_baseline_nick_links` adds the missing load: the own nickname
`perfclient` in every line shape (a mention plus a link containing it; a link
only; 750 links containing it, about 15 KiB; an ordinary line), 128 lines per
event batch.

Optimized `perf_baseline_nick_links`, `event_batch_256` median, three runs
each, on origin/master 2ba2c6e with the same test file versus this branch:

| | median (µs) |
| --- | --- |
| master | 10,729 / 10,758 / 10,695 |
| branch | 12,792 / 12,805 / 13,872 |

About 2 ms more per 128-line batch (roughly 16 µs a line on average), almost
all in the 15 KiB, 750-link lines (a quarter of the lines); the ordinary
`perf_baseline` bodies do not contain the nickname and are unaffected.
Accepted: bounded by the 16 KiB line limit and linear in the line length.
Limits: headless test platform, one container, no IRC worker.

## Chat logs as their own entities (2026-12-13, issue #1507)

The channel log and the combined log became views that own their state. No
per-message work changed. Parent (8fa1c195) / branch, release builds,
alternating, one Linux machine (Ryzen 7 PRO 8840U, kernel 6.12, rustc 1.99.1)
with other work on it (load average 1–8). The first comparison's branch binary
was built from 5fd9724c; the second, below, from 47e7ca9b. The JSON of
`run_baseline.py` records the commit of the tree the script ran in, not the
one `--binary` was built from, and on Linux the script does not observe
whether the window was visible.

Process (`run_baseline.py` under Xvfb, one run per invocation, runs 1–3):

| Scenario | RSS MiB | CPU % |
| --- | --- | --- |
| S2 connected, idle | 183.1, 182.4, 183.4 / 182.3, 182.4, 179.5 | 0.59–0.83 / 0.65–0.69 |
| S3 after 2,000 lines per channel | 194.5, 193.6, 194.7 / 193.3, 193.8, 190.8 | 0.62–0.69 / 0.62–0.76 |
| S4a 200 lines/s | 195.0, 194.2, 195.1 / 193.7, 194.2, 191.2 | 109.5–110.5 / 106.7–108.4 |
| S4b overload | 195.0, 194.2, 195.4 / 193.9, 194.3, 191.3 | 259.8–260.8 / 258.3–262.9 |
| S6 idle after the second flood | 195.2, 194.4, 195.5 / 194.2, 194.5, 191.6 | 0.59–0.76 / 0.52–0.83 |

Headless UI test (medians in µs, runs 1–3; the parent's run 3 of
`perf_baseline` was slow in every step while the machine was busy):

| Step | `perf_baseline` | `perf_baseline_previews` |
| --- | --- | --- |
| typing | 222, 240, 305 / 240, 240, 241 | 237, 238, 251 / 245, 238, 236 |
| channel_switch | 1,550, 1,974, 2,245 / 1,653, 1,662, 1,670 | 1,683, 1,665, 1,692 / 1,670, 1,690, 1,707 |
| switch_unread | 1,660, 1,722, 1,720 / 1,670, 1,672, 1,661 | 1,688, 1,666, 1,744 / 1,699, 1,787, 1,725 |
| scroll_20_rows | 1,282, 1,423, 1,754 / 1,280, 1,285, 1,334 | 1,333, 1,295, 1,317 / 1,299, 1,310, 1,353 |
| event_batch_256 | 1,764, 1,761, 2,446 / 1,774, 1,796, 1,788 | 1,846, 1,825, 2,071 / 1,856, 1,821, 1,832 |
| resize | 2,125, 2,083, 2,910 / 2,100, 2,055, 2,071 | 2,115, 2,031, 2,332 / 2,038, 2,770, 2,162 |

No difference beyond the run-to-run spread. The steps drive none of the cases
that got cheaper (a selection drag, a URL hover, the jump emphasis and a
finished preview now redraw the channel log alone), so no gain is claimed
from these numbers.

### Redrawing the logs only when what they show changes

A notification of the chat window now redraws a log only when what it shows
changed (`architecture.md`). Same machine and parent binaries, load average
1–3, parent / branch, runs 1–3.

| Scenario | RSS MiB | CPU % |
| --- | --- | --- |
| S2 connected, idle | 180.6, 180.3, 181.0 / 181.4, 182.5, 180.9 | 0.59–0.62 / 0.52–0.69 |
| S3 after 2,000 lines per channel | 192.3, 191.5, 190.7 / 193.1, 194.0, 192.8 | 0.48–0.62 / 0.59–0.72 |
| S4a 200 lines/s | 192.4, 191.9, 190.9 / 193.2, 194.5, 192.9 | 108.9–111.3 / 107.4–109.2 |
| S4b overload | 192.5, 192.2, 191.1 / 193.4, 194.5, 193.1 | 259.8–261.2 / 252.9–259.0 |
| S6 idle after the second flood | 192.8, 192.4, 191.2 / 193.6, 194.8, 193.3 | 0.59–0.62 / 0.59–0.65 |

| Step | `perf_baseline` | `perf_baseline_previews` |
| --- | --- | --- |
| typing | 221, 245, 256 / 263, 242, 241 | 253, 240, 232 / 237, 273, 241 |
| channel_switch | 1,514, 1,655, 1,722 / 1,632, 1,671, 1,673 | 1,668, 1,659, 1,672 / 1,735, 1,663, 1,671 |
| switch_unread | 1,656, 1,664, 1,649 / 1,695, 1,679, 1,669 | 1,659, 1,709, 1,683 / 1,659, 1,662, 1,658 |
| scroll_20_rows | 1,297, 1,273, 1,295 / 1,278, 1,294, 1,277 | 1,307, 1,310, 1,311 / 1,279, 1,278, 1,286 |
| event_batch_256 | 1,797, 1,768, 1,761 / 1,822, 1,773, 1,776 | 1,791, 1,803, 1,795 / 1,905, 1,825, 1,813 |
| resize | 2,008, 2,035, 2,039 / 2,008, 2,176, 2,042 | 2,174, 2,137, 2,020 / 2,366, 2,092, 2,011 |

Step times and CPU stay within the run-to-run spread (`event_batch_256` with
previews is 1–6 % higher in these three runs). RSS is 0–2.6 MiB higher for
the branch here, where the first comparison had it 0–4 MiB lower; the parent
binary alone moved by 2–4 MiB between the two sessions, so this is not read
as a change.

### Comparing each log with only what it shows

Each log is now compared with the revision of the lines it shows instead of
counters shared by every conversation (`architecture.md`). Same machine and
parent binaries (8fa1c195), branch built from 7ea542ef, load average 1–4,
parent / branch, runs 1–3.

| Scenario | RSS MiB | CPU % |
| --- | --- | --- |
| S2 connected, idle | 181.2, 182.4, 180.3 / 183.5, 182.2, 179.6 | 0.48–0.62 / 0.59–0.65 |
| S3 after 2,000 lines per channel | 192.7, 193.5, 191.5 / 195.0, 193.5, 191.2 | 0.55–0.62 / 0.55–0.62 |
| S4a 200 lines/s | 192.8, 194.0, 191.9 / 195.5, 193.9, 191.7 | 105.8–109.8 / 107.7–111.2 |
| S4b overload | 193.0, 194.1, 192.1 / 195.6, 194.1, 191.7 | 257.9–262.6 / 258.7–260.4 |
| S6 idle after the second flood | 193.4, 194.3, 192.2 / 195.7, 194.2, 191.9 | 0.59–0.62 / 0.62–0.76 |

| Step | `perf_baseline` | `perf_baseline_previews` |
| --- | --- | --- |
| typing | 271, 226, 228 / 224, 227, 224 | 255, 248, 250 / 510, 256, 299 |
| channel_switch | 1,671, 1,547, 1,597 / 1,652, 1,556, 1,552 | 1,866, 1,761, 1,747 / 2,598, 1,757, 1,748 |
| switch_unread | 1,716, 1,672, 1,703 / 1,744, 1,691, 1,712 | 1,897, 1,809, 1,794 / 1,861, 1,789, 1,776 |
| scroll_20_rows | 1,282, 1,278, 1,312 / 1,313, 1,333, 1,280 | 1,499, 1,460, 1,400 / 1,390, 1,397, 1,394 |
| event_batch_256 | 1,790, 1,783, 1,785 / 1,782, 2,259, 1,783 | 1,962, 2,968, 1,944 / 2,066, 1,940, 1,919 |
| resize | 2,063, 2,084, 2,134 / 2,069, 2,114, 2,092 | 2,320, 2,937, 2,307 / 2,327, 2,233, 2,225 |

No difference beyond the run-to-run spread; single slow runs occur on both
sides (the branch's first run with previews in typing and channel_switch, the
parent's second in event_batch_256 and resize).

## Resource limit candidates (proposal)

These are not agreed. Each needs a decision before it is implemented. The
image fetch and decoded-cache rows were decided for inline previews (D018 and
the image preview section above); icons are still open.

| Candidate | Proposal | Basis |
| --- | --- | --- |
| Application-wide retained-message budget | Keep 2,000 per conversation, and add a total across all networks (for example 100,000 lines, about 25–55 MiB at the measured 250–550 bytes per line), evicting from conversations viewed least recently | Today only per-conversation and per-network bounds exist: 1,000 conversations × 2,000 lines is allowed per network, and multi-server multiplies it. |
| Conversations | Keep 1,000 per network; add an application-wide ceiling | Same; each conversation also owns a `TextInput` entity and a `LogList`. |
| Diagnostics | Server log limit (2,000 lines per server, D080) | IRC lines are formatted only while the transcript is wanted (registration, or the connection diagnostics switch on), so the remaining cost is the retained lines. |
| Event handling fairness | Keep 512 events per connection; drain connections round-robin so one flooded server cannot delay another | Measured: a single overloaded connection builds about 1–2 s of worker-side lag. |
| Redraw rate under traffic | Coalesce redraws caused by incoming lines (for example at most 30 per second while not interacting) | 200 lines/s costs 16 % of a core when drawn versus 2–3 % when hidden. Needs a decision because it trades latency for CPU. |
| Rosters | Keep one copy per channel, or bound the extra copies | Rosters are stored three times today; large channels multiply this with every added server. |
| Image fetch | HTTP(S) only; at most a few concurrent fetches app-wide (for example 4) and per server (for example 2); a bounded queue that drops requests for rows scrolled out of view; body size and redirect limits | Fetching must never grow without bound during floods of links. |
| Decoded image cache | Budget in decoded bytes (width × height × 4), not in entries (for example 64 MiB), with a per-image pixel limit (for example 4096 × 4096); GPU texture bytes counted against the same or a separate budget | Compressed size says little about memory; the settings window alone costs about 28 MiB of footprint, so GPU-side memory is significant. |
| Icons | A separate, small decoded-byte budget | Icons are many and small; they must not evict previews or the reverse. User avatars now have one (2 MiB, D023); channel/network icons are still open. |

When a feature is off (icons, previews, experimental IRCv3 extensions) its
caches, queues and threads must not exist, and the S1–S6 numbers must match
the baseline.

## Provisional targets (proposal)

Derived from the baseline above; not agreed. Re-evaluate once visible load
runs and a second platform are measured.

- Idle (S2, S3, S5): CPU median at most 0.5 % of a core and at most one idle
  wakeup per second, independent of the number of connections.
- Memory: footprint after S6 within 10 % of S5 (the baseline ranged from
  −5 % to +8 %, no sustained growth after saturation);
  per-retained-line cost not above about 600 bytes.
- Headless UI test at 10 channels: typing median at most 0.5 ms with no pane
  re-render; channel switch and 256-event batch medians at most 2.5 ms. A
  change that raises a median by more than 20 % needs an explanation.
- Steady 200 lines/s with the window visible: at most 20 % of a core, PING
  round trip p95 below 5 ms.

## Improvement candidates (not part of the baseline work)

Observed while measuring; each is a separate task if pursued:

- Coalesce redraws triggered by incoming traffic (see the redraw candidate
  above).
- Format wire diagnostics lazily.
- Make the combined log rebuild incremental (the heap merge already
  bounds it by the rows shown; an incremental update would avoid it too).
- Drop per-conversation UI state (`main_lists`, draft inputs without text)
  for conversations that were parted and are no longer shown.

## Shortened URL bubble (2026-10-07)

A short check, not a baseline run, in the Linux container used for this
change (x86_64, shared vCPUs, rustc 1.99.0). Headless UI test in release
mode, 10 channels × 2,000 lines, three alternating runs each, medians in µs
(parent `64f165a` / branch):

| Run | Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- | --- |
| 1 | 235 / 244 | 1,485 / 1,601 | 1,169 / 1,203 | 1,589 / 1,630 | 240 / 254 |
| 2 | 245 / 242 | 1,618 / 1,619 | 1,193 / 1,216 | 1,597 / 1,598 | 258 / 251 |
| 3 | 246 / 243 | 1,586 / 1,608 | 1,209 / 1,207 | 1,595 / 1,719 | 255 / 254 |

- The two builds agree within run-to-run noise. The bubble's logic runs
  only while a bubble is shown or being scheduled (one mouse-move check per
  frame in the tooltip layer); nothing is added to the per-message or
  per-frame paths otherwise. The test does not turn shortened URLs on or
  hover a URL; that path is covered by `scripts/e2e/url_bubble_gui.py`
  (behaviour) and `scripts/perf/url_bubble_perf.py` (see below).

With shortened URLs on (`perf_baseline_short_urls`: every second line has two
long URLs, `compact_urls` enabled; same machine and build, parent `64f165a`
with the same test file / branch, three alternating runs, medians in µs):

| Run | Typing | Channel switch | Scroll 20 rows | 256-event batch |
| --- | --- | --- | --- | --- |
| 1 | 262 / 267 | 1,771 / 1,807 | 1,400 / 1,421 | 1,906 / 3,016 |
| 2 | 264 / 262 | 1,783 / 1,753 | 1,396 / 1,384 | 1,840 / 1,853 |
| 3 | 264 / 270 | 1,750 / 1,761 | 1,375 / 1,400 | 1,868 / 1,862 |

- Equal within noise; the one 3,016 µs batch is a single outlier (the same
  run's other medians match, and runs 2 and 3 give 1,853 / 1,862). The
  headless test cannot hover, so showing, replacing and hiding a bubble is
  measured under Xvfb below (`scripts/perf/url_bubble_perf.py`); that path
  runs only while a bubble is shown or scheduled.

#### Bubble path under Xvfb (CPU and memory, issue #232)

`scripts/perf/url_bubble_perf.py` drives the hover path of a release binary
under Xvfb with shortened URLs on (same loopback server and layout as
`scripts/e2e/url_bubble_gui.py`) and samples the app process with
`sample_process.py`: 15 s idle, three rounds of 10 pointer cycles (1.5 s on
each stop; off the log, first URL, second URL, off the log), 15 s idle.
CPU is the app process only. Builds: parent `64f165ac41532793fd8f0b10fdb41d9deeed4f4b`
(separate worktree and target directory) and this branch's code at
`becc1b326ec2bb66c13266b4db24d61d550793d7` (plus the script), both
`cargo build --release --locked -p cayenchat-ui`, rustc 1.99.0, x86_64 Linux,
12 vCPUs, Mesa software rendering. Parent and branch alternate. The parent
does not replace a bubble when the pointer moves to another URL, so the
second stop only does work on the branch. `--first-only` leaves the second
stop out (off, first URL, off), which both builds treat alike.

CPU % of one core per round (three rounds each, three alternating runs; two
runs for `--first-only`):

| Scenario | Parent | Branch |
| --- | --- | --- |
| Idle before / after | 0.86–0.93 | 0.86–0.93 |
| Pointer resting on a shown bubble (20 s) | 0.89 | 0.89 |
| 4-stop cycle (first, second) | 4.34–4.79 | 6.46–6.80 |
| `--first-only` cycle | 4.41–4.90 | 5.76–6.28 |

RSS at the end of each round: constant across the three rounds in every run
(parent 141.9–143.6 MB, branch 142.3–144.1 MB; the run-to-run spread is as
large as the difference), and idle CPU after the cycles equals idle CPU
before. Thread count stayed at 47.

- Nothing grows with repetition, and nothing runs while a bubble merely
  stays up. Memory is unchanged.
- The branch costs more CPU per bubble that comes and goes. A one-off check
  (five times: pointer onto the URL, 8 s wait, off the log, 4 s wait) gave
  the same CPU for showing (about 180 ms on both, including idle) and about
  65 ms more for hiding on the branch (about 80 ms vs 150 ms, including idle).
  The bubble is now hoverable, so it stays for the hide delay and the
  pointer check runs on its frames. The cost is per hover, not per message
  or per frame, and the 1–2 point difference above comes from the test
  moving the pointer every 1.5 s. The extra 0.5–0.7 point in the 4-stop cycle
  is the second bubble that the branch now draws.
- Those one-off figures came from throwaway scripts that are not committed;
  the committed script gives the cycle figures.

## Channel case mapping and index (2026-10-08, PR #247)

Channel names are compared with the network's advertised `CASEMAPPING`, and
`AppState::channel_id` is one hash lookup instead of a scan of every
conversation (one folded `String` per lookup); the worker copies the joined
list only when a check is made. Compared against `5587533` (parent, master)
and `fcd0eac` (branch) in the Linux x86_64 container (12 vCPUs, rustc 1.99.0,
Xvfb, no visible window, so `window visible` is 0/1 and CPU numbers are only
comparable between these builds). Release builds in separate worktrees,
parent and branch alternating, three runs each, nothing else running
(`pgrep` checked before).

```sh
xvfb-run -a -s '-screen 0 1280x900x24' python3 scripts/perf/run_baseline.py --runs 1 --binary BIN --out OUT
cargo test --release --locked -p cayenchat-ui perf_baseline::perf_baseline -- --ignored --exact --nocapture
```

Process (parent / branch, runs 1–3):

| Scenario | RSS MiB | CPU % |
| --- | --- | --- |
| S2 connected, idle | 108.2, 108.4, 108.4 / 108.3, 108.1, 108.1 | 0.00–0.03 both |
| S3 after 2,000 lines per channel | 113.1, 113.2, 113.1 / 113.0, 113.0, 112.7 | 0.00–0.03 both |
| S4a 200 lines/s | 113.1, 113.2, 113.2 / 113.0, 113.1, 112.7 | 4.03, 4.03, 3.96 / 3.93, 3.89, 4.20 |
| S4b overload | 113.4, 113.4, 113.5 / 113.4, 113.4, 113.0 | 195, 196, 197 / 191, 190, 190 |
| S5 after saturation | 113.4, 113.4, 113.5 / 113.4, 113.4, 113.0 | 0.00–0.03 both |
| S6 second overload, idle | 113.6, 113.6, 113.6 / 113.5, 113.7, 113.3 | 0.00–0.03 both |

- Memory and idle CPU agree within a few tenths of a MiB; S5 to S6 stays on a
  plateau. S4a CPU is the same within noise.
- S4b throughput (all six runs saw two connections): parent 160,267 /
  159,599 / 162,625 lines/s, branch 156,848 / 157,839 / 158,262 lines/s, i.e.
  about 2–3 % fewer lines read per second on the branch, with CPU also about
  3 % lower. The fixture, not the client, paces this overload, so it is not
  evidence of a slower receive path; but the spread between the groups does
  not overlap, so a small cost on the saturated path cannot be ruled out. The
  fixture's lines go to joined channels, so the folded key allocation per
  lookup is exercised here.

Headless UI test (medians in µs; parent / branch, runs 1–3):

| Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- |
| 241 / 244, 238 / 224, 232 / 240 | 1,612 / 1,592, 1,571 / 1,468, 1,505 / 1,588 | 1,192 / 1,209, 1,153 / 1,142, 1,179 / 1,195 | 1,589 / 1,606, 1,600 / 1,566, 1,510 / 1,586 | 251 / 254, 257 / 314, 254 / 252 |

- Equal within run-to-run noise (the branch's 314 µs typing-after in run 2 is
  a single outlier). The 256-event batch goes through `channel_id`.
- Not measured: a real server, and a network with many hundreds of channels
  (where the index replaces a linear scan).

## PING timeout under overload (2026-10-09, issue #272)

The disconnect seen in S4b was the `irc` crate's PING timeout. The crate sends
its own PING 180 s after connecting and fails the stream with `PingTimeout`
when no PONG came within `ping_timeout` (default 20 s). It checks that
deadline before it looks at buffered data. In a full `run_baseline.py` run the
180 s point falls into S6, the second maximum flood; the fixture logged the
disconnect at 200.4 s (180 s + 20 s). `--load-only` ends S4b before 180 s and
saw one connection. The fixture's own PINGs are answered by the client and are
not involved.

Where the delay comes from is only partly established. A review run with the
fixture instrumented (1 s heartbeat, time of each received PING) showed the
fixture's own event loop stalling for about 30 s during maximum load and not
reading the client's PING until the end of the second flood (207.4 s), so the
fixture could not produce the PONG before then. That alone explains the
fixture's 15 s median PING round trip. Whether the client's worker, which
reads the socket only while the event queue has room, adds a delay of its own
was not separated out; it is possible under a flood or a bouncer's history
replay, and unverified.

`irc-core::PING_TIMEOUT_SECS` now sets `ping_timeout` to 120 s, which absorbs
the stalls measured here (about 30 s). It is a margin, not a bound for every
overload: a longer UI stall or a slower peer could still exceed it. A dead
connection is still detected, 120 s after the PING (confirmed with a server
that never answers).

Verification (Linux, Xvfb, release build): before, the one full run made after
reproducing showed `connections 2` with the disconnect at 200.4 s; after, three
full runs showed `connections 1` each (S4b CPU 183–184 %, RSS 120 MiB). S4b
throughput and CPU were not otherwise compared, since the change touches no
per-line path.

## Conversation logs (2026-10-13, issue #313, D044)

Per-message paths gained a test of two flags (`ConversationLogs::wants`) per
logged event, and, only with a log on, one `Record` built on the UI thread and
queued with `try_send` to a writer thread (bounded to 4,096 records, flushed
every second). Logs are off by default; the measurement below is for that
default. Same Linux container (x86_64, rustc 1.99.0), release build, headless
`perf_baseline::perf_baseline`, four runs each, medians in µs. Command:
`cargo test --release --locked -p cayenchat-ui perf_baseline::perf_baseline
-- --ignored --exact --nocapture`.

| Build | Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- | --- |
| Base `3db8f85` | 238 / 247 / 248 / 246 | 1,580 / 1,570 / 1,570 / 1,566 | 1,134 / 1,171 / 1,187 / 1,244 | 1,554 / 1,646 / 1,650 / 1,608 | 255 / 258 / 256 / 258 |
| This branch | 245 / 250 / 247 / 244 | 1,587 / 1,571 / 1,563 / 1,605 | 1,253 / 1,181 / 1,196 / 1,189 | 1,661 / 1,643 / 1,676 / 1,679 | 262 / 260 / 297 / 272 |

The event batch median is about 3 % higher on this branch (1,665 against
1,630 µs for 256 events); the ranges overlap and the other rows show no
difference, so the cost with logs off is at most a few percent of a batch and
may be noise. The logger itself is not exercised by this test; the writer's
queue, flush and failure paths are covered by unit tests in
`storage::chatlog` and `main_tests::conversation_log_tests`.

## Kick and refused-join lines (2026-10-13)

A retained `model::Message` gained a `bool` (`alert`), and a kick or refused
join adds one bounded channel-log line. No timer, thread or render path was
added. Same Linux container (x86_64, rustc 1.99.0), release build, headless
`perf_baseline::perf_baseline` (10 channels × 2,000 lines), three runs each
after a warm-up run, medians in µs. Command: `cargo test --release --locked
-p cayenchat-ui perf_baseline::perf_baseline -- --ignored --exact --nocapture`.

| Build | Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- | --- |
| Master `971d99c` | 256 / 248 / 280 | 1,570 / 1,590 / 1,840 | 1,201 / 1,256 / 1,376 | 1,667 / 1,724 / 1,937 | 262 / 321 / 265 |
| This branch `114d972` | 245 / 248 / 246 | 1,568 / 1,576 / 1,559 | 1,155 / 1,177 / 1,158 | 1,702 / 1,592 / 1,611 | 279 / 265 / 255 |

No difference beyond run-to-run noise. A refused join opens a conversation
only for a channel this client just asked to join (at most 32 remembered per
network, within the conversation limit), never for a bare server notice.

## Action lines (2026-10-14)

A retained `model::Message` gained a `bool` (`action`). A `/me` is told apart
once when the event arrives; drawing, copying and the duplicate fingerprint
only read the flag, and no timer, thread or render path was added. Same
Linux container, release build, headless `perf_baseline::perf_baseline`
(10 channels × 2,000 lines), five runs each of the first server, medians in
µs, run with `--test-threads=1`.

| Build | Typing | Channel switch | Scroll 20 rows | 256-event batch |
| --- | --- | --- | --- | --- |
| Parent `717cf0b` | 200–270 | 1,564–1,949 | 1,181–1,624 | 1,547–1,905 |
| This branch | 201–270 | 1,518–1,940 | 1,125–1,623 | 1,587–1,905 |

No difference beyond run-to-run noise (the occasional ~13 ms batch run
appears on both builds).

## Notified-line queue (2026-10-14)

`AppState` keeps at most 200 `(conversation, sequence)` pairs of lines the
user was notified about, for `Command::NextNotifiedMessage`. Per message the
cost is the notification decision that already existed plus, for a notified
line only, one conversation lookup and one `VecDeque` push (the lookup is
the same one `note_attention` does for the newest line). A trimmed log scans
the queue (at most 200 entries) once per trim, and removing a network or a
private conversation filters it. No timer, thread or per-frame work was
added; the highlight is one task started by a jump: it sleeps 1 s, then repaints
every 16 ms for the 0.8 s fade and stops (#665). Each repaint invalidates
only the cached channel log pane (not the window, so not the all-log, members or
channel tree), and only while that conversation is selected; the fade itself
adds no per-row cost beyond one colour mix for the emphasized line. The
baseline does not exercise a jump, so no before/after table applies; the
repaint scope is the measure.
Same Linux container, release build, headless
`perf_baseline::perf_baseline` (10 channels × 2,000 lines), three runs each
alternated, medians in µs; parent `f722f6f` built from `git archive` in a
separate target directory.

| Build | Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after |
| --- | --- | --- | --- | --- | --- |
| Parent | 251 / 255 / 249 | 1,531 / 1,606 / 1,603 | 1,137 / 1,206 / 1,211 | 1,626 / 1,651 / 1,619 | 271 / 262 / 262 |
| This branch | 259 / 252 / 251 | 1,572 / 1,600 / 1,696 | 1,178 / 1,210 / 1,189 | 1,644 / 1,605 / 1,606 | 261 / 264 / 263 |

No difference beyond run-to-run noise.

The headless test's lines do not trigger notifications, so the queue was
also measured at process level. `run_baseline.py --load-only --runs 1
--notify-every 5` (the fixture prefixes every 5th line with the client's nick,
so a fifth of the lines are mentions; the queue fills to its 200-entry cap
during the history phase and stays full, dropping its oldest entry on each
further push) was run
twice per build, alternating parent and branch, against release builds of
`f722f6f` and this branch in the same container under Xvfb. Per run (parent
1 / parent 2 / branch 1 / branch 2):

| Scenario | CPU % | RSS MiB |
| --- | --- | --- |
| S2 connected, idle | 0.03 / 0.00 / 0.00 / 0.07 | 117.0 / 116.4 / 116.7 / 116.6 |
| S3 20,000 lines (4,000 notified) | 0.00 / 0.00 / 0.03 / 0.00 | 123.0 / 123.0 / 123.1 / 122.8 |
| S4a 200 lines/s | 4.27 / 4.24 / 4.31 / 4.27 | 123.0 / 123.0 / 123.1 / 122.8 |
| S4b as fast as read | 186.4 / 187.1 / 185.7 / 186.0 | 124.0 / 123.6 / 123.8 / 124.2 |

The connection stayed up in every run (one connection, no reconnect). Lines
consumed during S4b: 4.53 M / 4.57 M / 4.51 M / 4.54 M (151.1 / 152.5 / 150.2 /
151.5 k lines/s); the 0.5 % lower average on the branch is inside the spread
between the two parent runs. PING round trip during S4b was 15 s median in
all four runs, the same fixture artifact as in the baseline above (the
client reads only while its event queue has room), and 0.6–0.7 ms median at
200 lines/s. No sustained growth: RSS moved by under 1.5 MiB between
scenarios in every run.

What this measures: the registration path (notification decision, conversation
lookup, push) and the 200-entry cap. It does not measure the removal of queue
entries when a log is trimmed: the fixture spreads the lines round-robin over
all channels and every 5th line is notified, so when a channel trims its
oldest lines the queue entries still held are on the newer side, and the
trim-time scan found nothing to remove. That scan is bounded by the cap
(at most 200 entries once per trim) and is covered by the unit tests, not by
a performance measurement. Removal on network or private-conversation close is
likewise not measured.

Limits: one run per build and order (two per build), Linux/Xvfb only; no
`phys_footprint`, wakeup or window-visibility data (`visible` is 0/1 on this
platform, as the check is macOS only). The headless UI numbers measure the UI
side (state, list and pane work) but not formatting, rasterizing or
presenting, so the drawing cost of a visible window is not verified. The
unmodified fixture (no `--notify-every`) was not rerun; its lines never reach
the queue. `--notify-every` prefixes the fixed nick `perfclient`, which is
what `run_baseline.py` sets; a client with another nick would not be
mentioned.

## Log search (2026-10-15, issue #404)

The search bar adds no work while it is closed: no scan, task or highlight
exists, and the per-row hook (`ChatWindow::search_ranges`) returns an empty
list without matching anything. While it is open and has a term, each drawn
channel-log row matches the term once (only the rows near the viewport are
drawn), `render_chat` compares a revision (a sum over the conversations'
lengths, or one log's ends for the "this channel" scope), and a scan reads the
logs in slices of 20,000 cost units (a message costs 1 plus its bytes / 64) on
the executor after a 120 ms pause; a re-read after the logs changed waits
500 ms. Matching is linear in the text (Knuth-Morris-Pratt, with the byte
origin of the last term-length lowercase characters kept in a ring so a match's
start is known without walking back; a term opening inside the lowercase form
of `İ` against 8,000 of them is covered by a test). Styling the matches of a
row steps through them once (`styled_log_text`), so a line of thousands of
matches costs no more than its length. Review round 1 measured the earlier restart-at-every-position
matcher at 1.27 s for one slice (100 lines of 16,000 `a` against 128 `a` + `b`)
and 5.11 s against 512 `a` + `b`.

Measured with the ignored `search_cost` test in `cayenchat-app` (50
conversations of the 2,000 retained lines each, 100,000 lines of about 60
characters, release build, Linux): a full scan of the "all" scope with no
match took 37 ms in six slices, the longest 7.4 ms; a term matching everything
now reads every log and keeps the newest 10,000 hits (the oldest are dropped
at the end of each slice): 34 ms in eleven slices, the longest 8.6 ms (it
stopped at the cap after 2 ms before, and so missed the newer lines of the
logs read last). With 100 further lines of 16,000 `a`
and the 512-`a`-plus-`b` term the scan took 60 ms in total in 11 slices, the
longest 9.3 ms (it was 5.11 s in one slice before the matcher was made linear). The debug build takes about 250 ms in
total and 55 ms for the longest slice. Memory is at most 10,000 hits of 16
bytes each; no log is copied. The headless baseline of this document
(`perf_baseline`, `run_baseline.py`) was not rerun: the receive path and the
channel-switch path are unchanged, and a search that is closed does nothing in
them.

## Auto Phrase (2026-10-22, issue #537, D062)

Experimental, off by default. Off: `PhraseJoins::joins` returns before any
work (it only clears its cache), so the log path is the old one. On: each
drawn row analyses its natural-language stretches (not the sender prefix,
links, link chips or nick highlights) with BudouX once and keeps the offsets
in a 512-row cache keyed by shift, protected ranges and text; the offsets
also key GPUI's wrapped-line cache. Text without kana is not analysed.

Measured with the ignored `perf_baseline` tests (`perf_baseline` against
`perf_baseline_auto_phrase`, which turns the option on; its lines include
Japanese and mixed text; new `resize` step narrows and widens the window 40
times), release build, Linux Xvfb, three runs each, medians in µs:

| step | off | on |
|---|---|---|
| typing | 345 / 306 / 304 | 310 / 304 / 305 |
| channel_switch | 1823 / 1747 / 1757 | 1736 / 1769 / 1728 |
| scroll_20_rows | 1336 / 1319 / 1315 | 1311 / 1328 / 1317 |
| event_batch_256 | 1697 / 1700 / 1716 | 1684 / 1715 / 1705 |
| resize | 2083 / 2102 / 2041 | 2033 / 2090 / 2012 |

No difference beyond run-to-run noise. Limits: the headless test's text
system is the test platform's, so this shows the cost of the analysis and
the cache, not real glyph shaping; it was not compared with a separate
master build (the option-off path only adds an early return) and no
Windows/macOS run was made.

## Log position for unread channels (2026-10-22, issue #545, D064)

`dispatch_keeping_focus` collects the unread conversation ids before a
command only while the setting is "Scroll to the latest line" (a scan of
`conversations()` with a `HashSet` lookup each; no allocation otherwise), and a
selection of one of them scrolls its log to the end once (`sync_log_lists`,
`LogList::scroll_to_end`). Nothing runs per received message, per frame or on a
timer. "Keep the previous position" (the default) skips the scan.

Measured with the ignored `perf_baseline` tests. New steps: `select_same`
(`SelectChannel` of the channel already selected, so the scan runs and nothing
moves) and `switch_unread` (`NextUnreadChannel` onto a channel that received
lines while it was not selected, as Ctrl+Tab does; the lines arrive outside the
timed section). New tests `perf_baseline_unread_latest` and
`perf_baseline_4_servers_unread_latest` turn the setting on (10 and 40
conversations of 2,000 lines). Release build, Linux (headless test platform),
`cargo test --release --locked -p cayenchat-ui <test> -- --ignored --nocapture
--test-threads=1 --exact perf_baseline::<test>`, three runs each, medians in µs.
"master" is `6e91bba` plus this commit's `perf_baseline.rs` (setting line
removed), built in a separate worktree.

| servers | step | master | Previous (default) | Latest |
|---|---|---|---|---|
| 1 | channel_switch | 1746 / 1793 / 1753 | 1728 / 1758 / 1732 | 1735 / 1981 / 1768 |
| 1 | select_same | 1362 / 1369 / 1368 | 1360 / 1358 / 1349 | 1348 / 1335 / 1362 |
| 1 | switch_unread | 1776 / 1787 / 1760 | 1767 / 1762 / 1754 | 1757 / 1755 / 1773 |
| 4 | channel_switch | 1597 / 1915 / 1954 | 1634 / 1563 / 1650 | 1545 / 1630 / 1753 |
| 4 | select_same | 1455 / 1503 / 1471 | 1426 / 1448 / 1457 | 1461 / 1453 / 1486 |
| 4 | switch_unread | 1778 / 1745 / 1751 | 1729 / 1672 / 1698 | 1678 / 1714 / 1906 |

No difference beyond run-to-run noise (the scan over 40 conversations is
well below it), so the capture was not narrowed. Limits: the test platform's
text system is a no-op, so real glyph shaping of the newly shown last page is
not included; at most 1,000 conversations per network are scanned, which was
not measured; no Windows/macOS run.

## Reiwa mode compact rows (#603)

`perf_baseline_reiwa` is `perf_baseline` with Reiwa mode on. Headless UI test,
release build, medians in µs, three runs each (main with only the test added
/ the branch; same machine, run one after the other):

| Typing | Channel switch | Select same | Scroll 20 rows | 256-event batch | Resize |
| --- | --- | --- | --- | --- | --- |
| 285 / 284, 335 / 286, 284 / 287 | 1,716 / 1,861, 1,716 / 1,848, 1,720 / 1,850 | 1,311 / 1,284, 1,286 / 1,296, 1,798 / 1,322 | 1,301 / 1,309, 1,296 / 1,307, 1,324 / 1,299 | 1,737 / 1,743, 1,716 / 1,762, 1,702 / 1,772 | 2,256 / 2,227, 2,931 / 2,176, 2,193 / 2,202 |

- Typing, redrawing the same channel, scrolling and the event batch match
  main within noise: the lead cache is keyed by the log revision, so those
  paths copy the cached `Vec<u8>` only.
- Channel switch is about 130 µs (8 %) slower: the first draw of a channel
  derives the leads of its 2,000 retained lines once.
- The log revision also rises on mutable access to any conversation (members,
  topic), so an event for another conversation can recompute the selected
  channel's leads once (about the same 130 µs, not measured separately). It
  is not narrowed further; the batch above shows no visible cost.
- Limits: no-op text system, no Windows/macOS run.

## Preview room reserved after confirmation (#890)

`perf_baseline_previews` (release, headless, one server), medians in µs,
alternating master / the branch, two runs each, in the Linux cloud container.
The fixture fetcher confirms before returning the body, so the run goes
through the production order (text row, confirmation, placeholder, image).

| Typing | Channel switch | Scroll 20 rows | 256-event batch |
| --- | --- | --- | --- |
| 353 / 315, 310 / 320 | 1,827 / 2,132, 2,177 / 2,161 | 1,628 / 1,421, 1,338 / 1,438 | 2,097 / 2,067, 1,710 / 1,962 |

- All four match master within the run-to-run noise (about 15 %).
- Loads rise from 96 to 106 and evictions from 44 to 54 for the same
  scripted scrolling (cause not investigated; probably rows drawn shorter as
  text first let more rows pass the viewport while loads are queued). Records
  stay at 52, ready bytes and queue
  bounds are unchanged.
- Limits: no Windows/macOS run; the no-op text system.

## Wallpaper brightness and saturation (2026-11-10, #1047, D092)

A short check, not a baseline run, in the Linux cloud container (x86_64,
shared vCPUs; not comparable with the macOS numbers above). Release builds.

**Load cost.** `media::wallpaper` `apply_timing`, an ignored test, on a
640 × 640 picture (the largest kept), median of 9 runs, one session:

```sh
cargo test --release --locked -p cayenchat-media apply_timing -- --ignored --nocapture
```

| `apply` | Median |
| --- | --- |
| Neutral tone, no blur (the pass is skipped) | 0.05 ms |
| Tone only (−40, 80) | 4.9 ms |
| Strongest blur only | 14.1 ms |
| Strongest blur and tone | 18.4 ms |

The tone is applied once per load on the background thread, never per frame;
a neutral tone (brightness 0, saturation 100) costs nothing extra.

**Typing, switching, scrolling and event batches.** `perf_baseline` (headless
UI test, 10 channels × 2,000 lines, no wallpaper), three runs each of the
parent `7cfaedc` and the branch, medians in µs, run alternately in one session:

```sh
cargo test --release --locked -p cayenchat-ui perf_baseline::perf_baseline -- --ignored --nocapture --test-threads=1 --exact
```

| Build | Typing | Channel switch | Scroll 20 rows | 256-event batch |
| --- | --- | --- | --- | --- |
| Parent, runs 1 / 2 / 3 | 317 / 322 / 329 | 1,859 / 1,902 / 1,854 | 1,454 / 1,460 / 1,460 | 1,888 / 1,888 / 1,926 |
| Branch, runs 1 / 2 / 3 | 354 / 372 / 323 | 1,884 / 1,891 / 1,908 | 1,501 / 1,451 / 1,472 | 1,899 / 2,046 / 1,883 |

Switching, scrolling and batches match within run-to-run noise (the branch's
typing medians are up to about 15 % over the parent's in two of three runs;
the third is level, and typing draws no wallpaper).

Limits: the test has no wallpaper, and the headless platform has no GPU, so
the drawing of a pane with a wallpaper whose tone is unchanged was not timed.
The code that draws it is unchanged by this change: the tone is applied to
the held pixels at load, and a draw only reads the same image. No macOS or
Windows run; no GUI frame-rate measurement.

## GPUI 0.3 migration, PR 1 (2026-11-19, #1081)

Release build, headless `perf_baseline_short_urls` (`cargo test --release
--locked -p cayenchat-ui perf_baseline_short_urls -- --ignored --nocapture
--test-threads=1`), same Linux container, 20,000 retained messages. Parent
`293aa8e` (GPUI 0.2.2, built in a separate worktree) and the migration branch
(`gpui-pre` 0.3.12) alternate, three runs each. Median of the three runs'
medians in µs, with the range of those medians. The ignored `perf_baseline`
tests complete again: all 10 pass.

| Build | Typing | Channel switch | Scroll 20 rows | 256-event batch | Typing after | Roster 2,000 | Resize |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Parent | 354 (347–354) | 2,250 (2,126–2,278) | 1,662 (1,633–1,669) | 2,291 (2,262–2,313) | 365 (362–385) | 1,853 (1,806–1,997) | 2,709 (2,523–2,823) |
| This branch | 197 (195–200) | 1,763 (1,733–1,801) | 1,410 (1,388–1,424) | 2,165 (2,130–2,180) | 201 (200–235) | 1,553 (1,531–1,556) | 2,160 (2,141–2,472) |

The branch is at or below the parent in every step; no per-message or
per-frame path was changed beyond the API port. One difference is known: the
first character typed into an empty draft redraws the four panes once (GPUI
0.3; cause not investigated), and every later character reuses them. The
tests count the redraws after the first character, so a regression that
redraws on each keystroke is still caught. The process-level scenarios
(`run_baseline.py`) ran once in debug as a smoke test, not as a comparison.

## GPUI 0.3 migration, before merging into master (2026-11-22, #1081)

All patches are re-applied on `gpui-kit-migration`. Release build, headless
`perf_baseline` (`cargo test --release --locked -p cayenchat-ui perf_baseline
-- --ignored --nocapture --test-threads=1`), same Linux container, three
runs each of master (`origin/master`, GPUI 0.2.2, a separate worktree) and
the migration branch merged with that master. Median of all single-server
samples (µs; 24 per cell: 8 tests' lines over three runs):

| Build | Typing | Typing after | Channel switch | Select same | Switch unread | Scroll 20 rows | 256-event batch | Roster 2,000 | Roster burst 32 | Resize |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| master | 328 | 342 | 1,890 | 1,460 | 1,898 | 1,459 | 1,887 | 1,672 | 2,791 | 2,301 |
| This branch | 195 | 211 | 1,818 | 1,346 | 1,783 | 1,412 | 1,997 | 1,641 | 2,860 | 2,353 |

Typing, channel switching and scrolling (the log paths) are lower than
master. The 256-event batch (+6 %), roster burst (+2 %) and resize (+2 %)
are slightly higher. The batch cell pools the event-batch lines of several
scenarios, whose medians differ (about 1.6–2.4 ms for most, 18.5 ms in master
and 21.1 ms in the branch for one heavier scenario), so the pooled median is
not a spread of repeated runs of one scenario and the +6 % is not shown to be
noise; it is a small difference of the same size as the per-run variation seen
in single scenarios, and was not investigated further. The four-server cells
are not part of the table above; they were equal or lower.

The `shape-run-cache` patch is not re-applied (it reversed `<`/`>` after
right-to-left text). Its effect is **not evaluated** here: `perf_baseline`
uses `NoopTextSystem` and does no real text shaping, so the channel-switch
cells say nothing about the cost of shaping every row again on the first draw
after a switch. That is measured next, with the real text system.

Limits: headless only (no GPU, no real window, no real text shaping); no macOS
or Windows run; the process-level scenarios (`run_baseline.py`) were not
repeated for this comparison. The master side is `origin/master` at
`1532e9c`.

### Real text shaping: master against this branch (2026-11-22, #1081)

`scripts/perf/shape_bench` (a separate package, not a workspace member) drives
the real Linux text system (cosmic-text, Noto Sans CJK JP, 14 px, system
fonts) in a release build, in the same container, three runs of each build.
It shapes 60 distinct log lines per "channel" (a mix of Japanese, short
ASCII, long ASCII wrapped text, URL with Japanese and a ~100-character
Japanese paragraph) the way a channel switch does. GPUI's own line cache
keeps only the previous frame, so a switch shapes its lines again. Builds:

- **master**: `vendor/gpui` 0.2.2 as on `origin/master` (cosmic-text 0.14 with
  `shape-run-cache`, swept every 128 lines), with `CosmicTextSystem`,
  `PlatformTextSystem` and `FontRun` made public in a scratch copy under
  `target/tmp` so the program can reach them (`--features legacy`, path
  dependency; nothing else changed).
- **branch**: `gpui-pre-wgpu` 0.3.12, cosmic-text 0.19, no cache (this branch).
- **branch + cache**: the same with `--features cache` (reference only).

Medians, ms per 60 lines unless noted. "First" is each channel's first visit
(19 channels); "19 channels" revisits all 19 in turn (about 1140 lines, more
than master's cache window of roughly 500–640 lines); "3 channels" alternates
three (about 180 lines, inside that window); "scroll" is the mean time for one
new, never shaped line (1000 lines).

| Build | First | 19 channels | 3 channels | Scroll, µs per new line |
| --- | --- | --- | --- | --- |
| master | 1.51–1.55 | 1.48–1.52 | 0.85–0.87 | 25.3–25.9 |
| branch | 1.60–1.62 | 1.59–1.61 | 1.58–1.60 | 27.2–27.4 |
| branch + cache | 1.06–1.07 | 0.80–0.81 | 0.79–0.80 | 19.3–19.7 |

Reading: a first visit and new lines while scrolling shape 5–8 % slower than
on master (+0.1 ms per 60 lines; about 2 µs per new line, i.e. about 0.1 ms
for a screenful scrolled at once). Switching back and forth among a few
channels loses master's per-word cache: 1.6 ms instead of 0.86 ms per 60
lines, about +0.7 ms (roughly +2.5 ms for a 200-line pane). When more
channels are visited than the cache window holds, the two are equal. Both
are a fraction of one 16 ms frame, so the patch is not re-applied (D094) and
a direction-keyed cache is not worth a vendored cosmic-text. The 10 ms →
2 ms figure in `vendor/gpui/PATCHES.md` is not reproduced (it was taken in a
different environment).

Limits: this is `layout_line` only. It does not include GPUI's line layout
cache, wrapping, painting, GPU glyph upload or a real window, and only Linux
was run (no macOS or Windows). Scrolling is measured as the cost of shaping
new lines, not as a frame time of a scrolling window.

## AVIF decode time and the decode gate (2026-11-27, #1146)

Question: `rav1d` cannot be cancelled inside a frame and the process-wide `DECODE` gate is held for the whole decode, so does a large AVIF make other previews, avatars and wallpapers wait for too long in a release build? Measured without changing any code (no gate split, no limit change).

Conditions: Linux x86_64, AMD Ryzen 7 PRO 8840U (12 threads), `cargo test --release` (the `release` profile, not `dist`; `rav1d` without `asm`, one thread, as shipped), warm file cache, otherwise idle machine. A temporary ignored integration test (not committed) called `decode::thumbnail` with `Limits::default()` ten times per file and recorded wall time. Inputs were made with ImageMagick 1.23.6 (`-depth 8 -define heic:chroma=420`): ImageMagick `plasma:fractal` (smooth), the same with Gaussian noise and blur at 4032 × 3024 (photo-like), and uniform random noise (worst case for AV1 entropy decoding). Only files that pass the budget can be decoded at all; the 48 MiB estimate counts two copies of the file, so a 4096 × 4096 4:2:0 file is accepted only up to about 4 MB, and noise at 4096² is refused at any quality that fits the 8 MiB download cap.

| Input (8-bit 4:2:0 AVIF unless noted) | File | Decode, min / median / max of 10 |
| --- | --- | --- |
| 2000 × 1500 photo-like | 0.46 MB | 0.112 / 0.125 / 0.151 s |
| 4032 × 3024 photo-like, q60 | 0.33 MB | 0.293 / 0.294 / 0.320 s |
| 4032 × 3024 photo-like, q90 | 1.8 MB | 0.370 / 0.390 / 0.429 s |
| 4096 × 4096 plasma, q60 | 0.39 MB | 0.439 / 0.442 / 0.458 s |
| 3584 × 3584 random noise, 5.5 MB (largest accepted) | 5.5 MB | 0.639 / 0.660 / 0.767 s |
| control: 4032 × 3024 JPEG q85 | 1.4 MB | 0.059 / 0.060 / 0.066 s |
| control: 4096 × 4096 JPEG q85 (plasma) | 2.1 MB | 0.081 / 0.086 / 0.101 s |
| control: 3584 × 3584 JPEG q85 (noise) | 9.1 MB | 0.117 / 0.121 / 0.127 s |
| control: 2000 × 1500 PNG | 4.3 MB | 0.020 / 0.020 / 0.021 s |

Gate wait and cancellation: a 640 × 480 PNG requested 5 ms after a large AVIF began waited as long as the AVIF still needed (0.30 s behind the 4096² plasma, 0.53–0.65 s behind the 3584² noise file). A cancel request is only seen before decoding starts and in the reduction loop afterwards, so after a request the gate was released 0.08–0.29 s later (plasma) and 0.34–0.52 s later (noise), i.e. the cost of finishing the `rav1d` frame; a cancel that arrives early saves only the reduction part (0.29 s instead of 0.44 s total). All decoding runs on background threads (`load_thumbnail*`, `load_avatar_thumbnail`), so the UI thread is not blocked; the cost is a delay of other previews.

Assessment: the worst accepted AVIF holds the gate for under 0.8 s in release (typical large photos 0.3–0.4 s), 4–7 times a JPEG of the same size but well below the tens of seconds seen in unoptimized builds (which `[profile.dev.package.rav1d] opt-level = 3` already addresses). Previews are loaded when scrolled into view and are off by default, so a queue of such images adds up to about 0.5 s each, not an unresponsive UI. No change is made: splitting the gate or cancelling inside `rav1d` is not justified. Should it ever be needed, `rav1d` offers no cancel hook (the vendored copy would need a check in its frame loop), and the smallest fix would be that check rather than a separate gate. Not measured: other CPUs (macOS arm64, Windows), `dist` (fat LTO) builds, and a real UI frame time while a decode runs.

## Experimental translation: the hover button on message rows (2026-11-29, #1162)

A short check, not a baseline run. Linux x86_64 (AMD Ryzen 7 PRO 8840U, 12
threads), release build, headless `perf_baseline` (10 channels × 2,000
lines), medians in µs, three runs alternated in one session, one number per
run. `master` is `669437bb`; `off` is this branch with the switch off (its
default); `on` is `perf_baseline_translation` (switch on and the model file
present, so every message row has the hover group and the hidden button; the
engine is not loaded and nothing is translated).

| Step | master | off | on |
| --- | --- | --- | --- |
| Typing | 178 / 187 / 189 | 191 / 190 / 189 | 222 / 198 / 187 |
| Channel switch | 1,481 / 1,546 / 1,578 | 1,995 / 1,548 / 1,721 | 1,947 / 1,697 / 1,705 |
| Scroll 20 rows | 1,181 / 1,185 / 1,186 | 1,188 / 1,227 / 1,189 | 1,861 / 1,336 / 1,343 |
| 256-event batch | 1,642 / 1,640 / 1,833 | 1,635 / 1,697 / 1,651 | 2,450 / 1,788 / 1,917 |
| Resize | 1,954 / 1,925 / 1,991 | 1,980 / 1,971 / 1,926 | 2,231 / 2,087 / 2,346 |
| Typing after | 187 / 190 / 192 | 195 / 198 / 223 | 231 / 193 / 194 |

Off equals master within the run-to-run noise (the first off channel switch,
1,995, was a noisy run; the other two match). On costs more per interaction
that draws rows: scrolling 20 rows about +13 % (+0.15 ms; one run +57 %),
resizing about +10 %, an event batch about +9 %, typing and channel switches
within noise. The cost is the extra element per visible row (the button, laid
out in a zero-height gutter), not anything per mouse move: hovering changes
no state and the show/hide is GPUI's `group_hover`. It applies only while the
switch is on and the model is installed. Not measured: a real window (frame
time, text shaping), macOS and Windows, and the translation running (the
worker is a background thread; loading the 0.8B model takes about 1.4 s and
about 0.9 GiB, see D098 and the PR for #1162).

## Stored hover state after a wheel scroll (2026-12-05, #1265)

Painting an element with a hover or group hover style now compares its stored
hover state with the hit test (`vendor/gpui-pre/PATCHES.md`). When a scroll or
a relayout has moved elements under a resting pointer, one more frame is drawn
for layout to follow; otherwise nothing is requested, so this adds no frames
at rest. The cost of a wheel notch that changes what is under the pointer is
therefore up to one extra redraw of that view, as crossing a row with the
mouse already is.

Headless baseline (`perf_baseline::perf_baseline`), Linux 6.12 x86_64,
release, three runs each in one session, in µs (medians). "Without" is
`885db0e5` without the comparison; "with" is this change merged with `master`
(`2dea3992`, #1261). The headless platform delivers no requested frames, so
this shows the comparison's cost only.

| Step | without | with |
| --- | --- | --- |
| Typing | 237 / 234 / 241 | 232 / 256 / 232 |
| Channel switch | 1,627 / 1,595 / 1,602 | 1,604 / 1,599 / 1,617 |
| Scroll 20 rows | 1,244 / 1,244 / 1,251 | 1,227 / 1,227 / 1,265 |
| 256-event batch | 1,717 / 1,716 / 1,749 | 1,718 / 1,683 / 1,730 |
| Resize | 2,063 / 2,087 / 2,019 | 2,032 / 2,043 / 2,023 |

No difference beyond run-to-run noise (one slower typing run). Not measured: a
real window while scrolling.

## Upload conversion memory and time (2026-12-07, #1312; limits #1325)

The conversions before an upload (HEIC/HEIF in `ui::heic`, BMP and TIFF in
`media::decode::to_png`; D109) run under the process-wide decode gate
(`media::decode::gate`), so they neither run together nor beside a preview,
avatar or wallpaper decode.

Limits. Converting a file of the user's own has its own bounds
(`media::Limits::own_file`), apart from the preview's (D018): the preview's are
for pictures behind URLs that other people send, while this reads a local file
the user chose. The standard photos of the iPhone 15 and later are 24 MP
(5712 × 4284), over the preview's 16.7 MP and 48 MiB (#1325).

- One conversion at a time, under the gate above.
- The declared size is at most 8192 × 8192 pixels in total (48 MP iPhone and
  50 MP Android photos fit) and 16384 px a side, judged before decoding.
- The decoded raster is at most 256 MiB (`max_decode_bytes`), which holds that
  many pixels at four bytes each: three bytes a pixel for libheif's RGB and for
  WIC, four for libheif's RGBA (pictures with alpha) and, as an assumption, for
  ImageIO. libheif's plane is encoded in place; there is no second full-size
  copy.
- The peak is above the raster: the system decoder's own buffers, and for BMP
  and TIFF the PNG being written, a turned copy for a TIFF's orientation and
  `tiff`'s buffers (its budget is three times the raster's). See "Peaks near
  the limits" below (#1399).

The measurements below are of #1312, with libheif up to the 16.7 MP then
allowed.

Measured with libheif 1.23.6 (libde265) on Linux x86_64, `cargo test --release`,
a temporary test (not committed): rise of the peak RSS (`VmHWM`) over one
conversion, after a small one to load the library. Inputs made with ImageMagick:
`plasma:fractal` and uniform noise (a large JPEG output), each one HEVC image,
not a grid of tiles as an iPhone writes.

| Input | RGBA plane plus RGB copy (before) | Plane encoded in place | Time (after) | JPEG |
|---|---:|---:|---:|---:|
| 4032 × 3024 plasma | 104 MiB | 58 MiB | 0.54 s | 2.7 MB |
| 4032 × 3024 noise | 106 MiB | 60 MiB | 0.72 s | 9.7 MB |
| 4096 × 4096 plasma | 143 MiB | 79 MiB | 0.69 s | 3.4 MB |
| 4096 × 4096 noise | 146 MiB | 82 MiB | 1.00 s | 13.4 MB |
| 4096 × 3072 with alpha | 87 MiB | 83 MiB | 0.65 s | 1.8 MB |

Peak by size and depth (same method, in place):

| Input | 8-bit plasma / noise | 12-bit plasma |
|---|---:|---:|
| 3072 × 2304 (7.1 MP) | 34 / 35 MiB | 52 MiB |
| 3456 × 2592 (9.0 MP) | 42 / 44 MiB | 66 MiB |
| 3648 × 2736 (10.0 MP) | 47 / 49 MiB | 73 MiB |
| 4096 × 4096 (16.8 MP) | 79 / 82 MiB | 123 MiB |

The depth is not told apart before decoding. A review of #1312 also measured
about 55 MiB for a 4032 × 3024 picture made of 48 tiles.

Time. The size limits and the gate bound the work to one picture of at most
67 MP at a time (about 1 s at 16.7 MP above, up to about 5 s at 67 MP below),
during which other decodes wait. There is no
watchdog: the system's decoding calls cannot be interrupted, so a timer could
only stop waiting, and releasing the gate then would let a second decode run
beside the stuck one. A decoder that never returned would therefore hold back
previews, avatars and wallpapers until a restart; accepted for the user's own
file. Cancelling an upload does not stop its conversion, and a later one waits
for it. Not measured: ImageIO, WIC, grid images.

### Peaks near the limits (2026-12-11, #1399)

Measured at the limits of `Limits::own_file` as they stood (≤ 67 MP, raster
≤ 256 MiB, TIFF's decoder given 768 MiB, input file ≤ 32 MiB); the limits were
not changed.

Method: Linux x86_64, AMD Ryzen 7 PRO 8840U, 16 GB, `cargo test --release`, a
temporary ignored test (not committed), one conversion per process run with the
file already read into memory. "Heap" is the rise of the live Rust heap (a
counting global allocator, as in `decode_allocations.rs`); "RSS" the rise of
the peak RSS (`VmHWM`, reset through `/proc/self/clear_refs` just before the
conversion), which also counts libheif's own `malloc`. BMP and TIFF go through
`media::decode::to_png` (original size) and `media::resize::shrink` with a
longest side of 2048; HEIC through `ui::heic::to_jpeg` at both sizes, after one
small conversion that loads libheif. Inputs made with ImageMagick 7.1.1-43.
Heap figures repeat exactly; RSS and time within about 2 % over two runs.

BMP. Within 32 MiB a full-size picture is only possible palette-coded: 1-bit or
RLE8 at 67 MP, which `image` gives as an 8-bit RGB raster (192 MiB).
Uncompressed 24- and 32-bit files reach only 11.2 and 8.4 MP.

| Input (file size) | `to_png` heap / RSS, time | `shrink` 2048 heap / RSS, time |
|---|---:|---:|
| 8192 × 8192 1-bit (8.0 MiB) | 205 / 200 MiB, 0.50 s | 204 / 205 MiB, 0.52 s |
| 16384 × 4096 1-bit (8.0 MiB) | 199 / 196 MiB, 0.33 s | 195 / 196 MiB, 0.66 s |
| 8192 × 8192 RLE8 gradient (10.6 MiB) | 229 / 217 MiB, 0.29 s | 204 / 205 MiB, 0.46 s |
| 3872 × 2888 24-bit (32.0 MiB) | 90 / 64 MiB, 0.16 s | 41 / 41 MiB, 0.23 s |
| 2896 × 2896 32-bit with alpha (32.0 MiB) | 86 / 61 MiB, 0.12 s | 48 / 48 MiB, 0.20 s |

TIFF. Deflate with a horizontal predictor unless stated; "gradient" is a smooth
bilinear gradient (a few MiB), "mixed" the same with the top 54 % replaced by
plasma so the file nears 32 MiB. `tiff`'s own buffer holds a second raster of
the file's own layout, so the peak is about twice the raster; strips, a single
strip, tiles, separate planes, the content and the Orientation tag (a quarter
turn) made no difference at 8 bits. Of the 768 MiB budget, which leaves `tiff`
512 MiB beside a 256 MiB raster, `tiff` used about one raster (256 MiB); the
rest of the budget was not reached.

| Input (raster) | `to_png` heap / RSS, time | `shrink` 2048 heap / RSS, time |
|---|---:|---:|
| 8192 × 8192 RGBA 8-bit gradient (256 MiB) | 512 / 513 MiB, 0.60 s | 512 / 513 MiB, 0.78 s |
| the same, one strip / 256² tiles / planar | 512 / 513 MiB, 0.56–0.62 s | 512 / 513 MiB, 0.66–1.55 s |
| the same, turned a quarter | 512 / 513 MiB, 1.84 s | 512 / 513 MiB, 0.83 s |
| 8192 × 8192 RGBA 8-bit mixed (28.6 MiB file) | 512 / 513 MiB, 2.08 s | 512 / 513 MiB, 2.03 s |
| the same, one strip / tiles / turned | 512 / 513 MiB, 2.07–4.08 s | 512 / 513 MiB, 1.86–2.28 s |
| 8192 × 8192 RGB 8-bit gradient / mixed (192 MiB) | 384 / 385 MiB, 1.17 / 1.51 s | 384 / 385 MiB, 1.41 / 1.56 s |
| 8192 × 8192 RGB JPEG-compressed (192 MiB) | 385 / 386 MiB, 0.76 s | 385 / 386 MiB, 1.27 s |
| 8192 × 8192 CMYK 8-bit (192 MiB as RGB) | 448 / 449 MiB, 0.84 s | 448 / 449 MiB, 0.96 s |
| 8192 × 8192 gray 16-bit (128 MiB) | 273 / 267 MiB, 0.46 s | 256 / 257 MiB, 0.34 s |
| 5792 × 5792 RGBA 16-bit (256 MiB) | 621 / 569 MiB, 1.20 s | 512 / 513 MiB, 0.76 s |
| the same, turned a quarter | 575 / 550 MiB, 1.13 s | 512 / 513 MiB, 0.76 s |
| 7720 × 5792 RGB 16-bit (256 MiB) | 621 / 569 MiB, 1.00 s | 512 / 513 MiB, 0.75 s |
| 4096 × 4096 RGBA 32-bit float (256 MiB) | 512 / 513 MiB, 0.70 s, then refused | 512 / 513 MiB, 0.83 s, then refused |

The highest, 621 MiB, is a 16-bit raster written to a 16-bit PNG. A float
TIFF is decoded in full before it is refused as unsupported; a palette TIFF is
refused before decoding.

HEIC with libheif 1.23.6 (libde265), each one HEVC image (not a grid of
tiles), RSS only; 8-bit unless stated. The RSS is for the JPEG at the
original size; with a longest side of 2048 it is the same within 1 MiB except
for noise (383 MiB), whose large JPEG (85 MiB) is then not written.

| Input (file size) | RSS, time | Longest side 2048, time |
|---|---:|---:|
| 5712 × 4284 plasma (1.9 MiB) | 114 MiB, 0.99 s | 0.74 s |
| 8064 × 6048 plasma (3.7 MiB) | 228 MiB, 1.90 s | 1.25 s |
| 8192 × 8192 plasma (5.2 MiB) | 317 MiB, 2.70 s | 1.70 s |
| 8192 × 8192 noise, quality 30 (23.9 MiB) | 404 MiB, 5.04 s | 3.32 s |
| 8192 × 8192 plasma with alpha (5.3 MiB) | 449 MiB, 3.06 s | 2.20 s |
| 8192 × 8192 plasma 12-bit (5.6 MiB) | 493 MiB, 5.02 s | 4.00 s |

### Limits kept (2026-12-11, #1401)

Every peak above stays near or below 2.5 rasters, so `Limits::own_file`
(16384 px a side, 67 MP, a 256 MiB raster) and its TIFF and HEIC handling are
kept as they were:

- TIFF's budget stays three rasters (768 MiB). `tiff` used about one raster
  beside the decoded one, but `image`'s `TiffDecoder::set_limits` takes the
  raster off `max_alloc` once more before handing the rest to `tiff`, so with
  two rasters nothing is left and an 8192 × 8192 RGBA 8-bit TIFF, exactly at
  the limit, is refused. The 621 MiB of 16-bit TIFF is the 16-bit PNG being
  written, which grows with how badly the picture compresses; it is outside the
  decoder's budget, so a smaller budget would not lower it.
- libheif's own limit stays the root of the pixel limit (8192):
  `heif_context_set_maximum_image_size_limit` is an area (its square) in
  libheif 1.23.6, so 16384 would let libheif decode up to 268 MP before our
  check of the decoded size. 16384 × 4096 is within it and decodes.

`decode_allocations.rs` converts blank TIFFs at the limits: 8192 × 8192 RGBA
8-bit in PackBits strips and as one uncompressed strip, and 5792 × 5792 RGBA
16-bit, each within three rasters of heap; 8193 × 8192 RGBA 8-bit (over the
pixels) and 5793 × 5793 RGBA 16-bit (over the raster) are refused from the
header with under 1 MiB allocated. `ui::heic` tests the size check before
decoding, including 16384 × 4096 (accepted) and 16384 × 4097 (refused).

## Upload resize (2026-12-08, #1331)

`media::resize::shrink` runs on the background executor under the decode gate,
once for each choice the upload confirmation converts (#1332; one at a time per
confirmation, so choices made meanwhile cost one more conversion, not one
each); nothing is on a message, event or frame path. The confirmation keeps the
result (at most one attachment beside the original) and sends it as it is. It
decodes with `Limits::own_file`, scales with a box filter straight into the
smaller picture, turns that and encodes it. A picture within the longest side
has only its header read.

Baseline: `cargo build --release`, Linux x86_64, a temporary program (not
committed), one run: wall time and rise of the peak RSS over the input held in
memory. Inputs are ImageMagick 7.1.1 `plasma:fractal` pictures; JPEG quality 90.

| Input | Longest side 2048 | Longest side 4096 |
|---|---:|---:|
| JPEG 4032 × 3024 | 0.23 s, 45 MiB | not shrunk |
| JPEG 5712 × 4284 | 0.34 s, 80 MiB | 0.75 s, 107 MiB |
| JPEG 8064 × 6048 | 0.52 s, 152 MiB | 0.88 s, 176 MiB |
| PNG 4032 × 3024 | 0.22 s, 51 MiB | not shrunk |
| PNG 5712 × 4284 | 0.35 s, 102 MiB | 0.59 s, 106 MiB |
| WebP 5712 × 4284 | 0.66 s, 108 MiB | 0.90 s, 118 MiB |

HEIC with libheif 1.23.6, a 4032 × 3024 picture: 0.60 s and 57 MiB at the
original size, 0.53 s and 57 MiB at 2048; only the small picture is held beside
the decoded plane. Not measured: ImageIO, WIC.

The WebP is written lossless, so a lossy source can grow: the 4.0 MB input above
became 5.0 MB at 2048 and 18.2 MB at 4096. The host's size limit applies to
what is sent.

## Registration and ISUPPORT in irc-core (2026-12-12, #1464)

The member list now reads each member's rank from the server's `PREFIX`, so
the S7 load was compared with the parent (master `d02d6f9c`), release builds,
alternating runs on one Linux machine (12 threads) under Xvfb:

```sh
run_baseline.py --runs 1 --load-only --channels 3 --members 2000 --history 200 --churn-rate 100
```

| CPU % | S2 idle | S4a flood | S7 member churn |
|---|---|---|---|
| parent | 0.83, 0.69, 0.72 | 105.6, 108.5, 107.6 | 104.3, 103.1, 104.2 |
| branch | 0.65, 0.62, 0.48 | 107.5, 108.5, 107.6 | 107.8, 100.9, 105.2 |

All are the same within the run-to-run spread. RSS stayed at 182–194 MiB and
the PING round trip during S7 at 0.4–0.6 ms on both.

After the review rework the member list holds `model::Member` values instead of
strings. The same command, against the head before it (`b2a1ab85`):

| CPU % | S2 idle | S4a flood | S7 member churn |
|---|---|---|---|
| before | 0.65, 0.65, 0.76 | 104.6, 108.4, 110.2 | 104.5, 104.8, 107.2 |
| after | 0.79, 0.69, 0.62 | 101.8, 109.9, 109.8 | 105.8, 103.9, 102.0 |

All are within the run-to-run spread; RSS stayed at 182–194 MiB.

## The link in irc-core (2026-12-13, #1465)

The `irc` crate's `Client` is replaced by `irc-core`'s own link (D123), which
every received and sent line passes, so S2–S4b and S7 were compared with the
parent (master `0f056280`), release builds, alternating runs on one Linux
machine (12 threads) under Xvfb:

```sh
run_baseline.py --runs 1 --load-only --channels 3 --members 2000 --history 200 --churn-rate 100
```

| | S2 idle CPU % | S4a flood CPU % | S4b max CPU % | S4b lines/s | S7 churn CPU % |
|---|---|---|---|---|---|
| parent | 0.72, 0.72, 0.62 | 109.6, 112.4, 107.7 | 257.8, 261.3, 257.4 | 132k, 132k, 130k | 106.4, 104.5, 105.0 |
| branch | 0.69, 0.72, 0.76 | 109.4, 110.4, 108.9 | 261.1, 260.2, 259.0 | 129k, 132k, 135k | 107.3, 105.4, 102.8 |

All are within the run-to-run spread; RSS stayed at 179–190 MiB and the PING
round trip during S4a and S7 at 0.5–0.6 ms on both.

## Name rule in `model` (2026-12-13, #1503)

Names are folded through `model::names::NameRule` (ASCII letters plus a list
of punctuation pairs the backend supplies) instead of a `match` on IRC's case
mapping. Folding is on the receive path (`AppState::channel_id`, nickname
comparisons), so it was measured both ways.

- Folding alone, a temporary release-mode test (not committed), names of 8 to
  15 characters: about 50 ns a name with the `match`, about 60 ns with the
  rule. A received line folds a few names.
- S2–S4b under Xvfb on Linux x86_64, release builds, `run_baseline.py --runs 1`
  alternating, parent (master `9fd39d5d`) and branch, three runs each:

| | S2 idle CPU % | S4a CPU % | S4b max CPU % | RSS MiB (S4b) |
|---|---|---|---|---|
| parent | 0.48, 0.55, 0.59 | 139.9, 106.1, 108.9 | 160, 260, 261 | 192 |
| branch | 0.59, 0.69, 0.83 | 108.5, 109.0, 107.1 | 260, 261, 260 | 191–194 |

The parent's first run is an outlier (S4a and S4b unlike its other two). The
rest are within the run-to-run spread; lines read per second in S4b were
128k–135k on both.

## Events applied through `AppState::apply` (2026-12-13, #1504)

Each IRC event is now translated to an `app` event and applied by
`AppState::apply`, which returns a `Vec<Effect>` (empty for most events, so
no allocation; a logged or notified message allocates one and moves its
strings into it). Headless `perf_baseline` and `perf_baseline_4_servers`,
release, alternating the parent (`b2504cbb`) and the branch three times on a
loaded machine (AMD Ryzen 7 PRO 8840U, rustc 1.99.1); medians of the three
medians, µs, parent → branch:

| Step | 1 server | 4 servers |
|---|---|---|
| `event_batch_256` | 1,791 → 1,793 | 2,273 → 2,234 |
| `roster_2000` | 1,507 → 1,489 | 1,788 → 1,787 |
| `roster_burst_32` | 2,611 → 2,621 | 3,343 → 3,336 |
| `channel_switch` | 1,670 → 1,660 | 1,619 → 1,613 |
| `typing_after` | 249 → 253 | 285 → 309 |

The other steps moved by under 5 %. `typing_after` with four servers, a path
this change does not touch, ran 289, 285, 285 on the parent and 309, 286, 322
on the branch: run-to-run spread. The process scenarios (`run_baseline.py`)
were not run.

## Pane-specific redraw routing (#1564)

Release `perf_baseline::perf_baseline`, exact ignored test, three runs before
and after (`cargo test --release --locked -p cayenchat-ui
perf_baseline::perf_baseline -- --ignored --nocapture --test-threads=1
--exact`). Linux x86_64, `rustc 1.99.1`, same shared-container machine;
10 channels, 50 members per channel, 20,000 retained messages, previews and
avatars off. Each cell lists run 1 / 2 / 3 and their median, in µs. The before
build is `4cd7a99f`; the after build is `eb78dd90`.

| Step | Before (runs → median) | After (runs → median) |
|---|---:|---:|
| `typing` | 234.9 / 243.9 / 292.9 → 243.9 | 264.6 / 245.3 / 244.6 → 245.3 |
| `channel_switch` | 1,619.6 / 1,692.4 / 1,690.4 → 1,690.4 | 1,682.3 / 1,675.1 / 1,678.1 → 1,678.1 |
| `select_same` | 1,469.9 / 1,344.8 / 1,290.4 → 1,344.8 | 1,297.5 / 1,287.5 / 1,282.1 → 1,287.5 |
| `switch_unread` | 1,768.5 / 1,673.9 / 1,677.9 → 1,677.9 | 1,668.8 / 1,672.3 / 1,656.4 → 1,668.8 |
| `scroll_20_rows` | 1,289.9 / 1,294.4 / 1,305.0 → 1,294.4 | 1,283.5 / 1,283.6 / 1,280.7 → 1,283.5 |
| `event_batch_256` | 1,668.2 / 1,688.9 / 1,669.5 → 1,669.5 | 1,666.4 / 1,675.9 / 1,663.2 → 1,666.4 |
| `typing_after` | 252.0 / 254.6 / 250.4 → 252.0 | 306.4 / 252.2 / 247.1 → 252.2 |
| `roster_2000` | 680.8 / 680.1 / 677.3 → 680.1 | 788.9 / 677.0 / 669.7 → 677.0 |
| `roster_burst_32` | 1,703.8 / 1,761.2 / 1,684.5 → 1,703.8 | 1,702.4 / 1,465.2 / 1,463.2 → 1,465.2 |
| `resize` | 2,114.5 / 2,129.7 / 2,099.6 → 2,114.5 | 2,406.7 / 2,110.8 / 2,089.3 → 2,110.8 |

S4a used `xvfb-run -a -s '-screen 0 1280x900x24' python3
scripts/perf/run_baseline.py --runs 3 --load-only`, with the same fixture
defaults on both builds: 200 messages/s across 10 channels, 30-second steady
flood, 30-second CPU sample and 10-second settle. Both builds rendered in an
isolated Xvfb display. CPU is percent of one core; the JSON records the exact
source commit, parameters and per-run data:

| Build | Commit | S4a CPU % per run → median (range) |
|---|---|---|
| Before | `4cd7a99f` | 110.73 / 107.38 / 112.40 → 110.73 (107.38–112.40) |
| After | `eb78dd90` | 108.80 / 105.84 / 111.05 → 108.80 (105.84–111.05) |

Drain lag was 0.001 s or less in each S4a run; PING round-trip median was
0.4–0.6 ms before and 0.5 ms after. Linux's sampler has no desktop visibility
probe (`window visible: None`), so this compares rendered windows in Xvfb, not
a physical desktop. The single-threaded headless measurements and process
measurements are within their run-to-run spread; S4a's medians are likewise
within its range.

The member-list router compares the selected conversation's roster revision,
a member-list avatar revision and the private peer's display name. Avatar
metadata advances that revision only when the selected roster uses the
nickname; completed or failed fetches notify the list only for a source it
uses. Evicted images are matched by image ID to each pane's current cached
draw, and the chat window drops its own atlas entry after those panes redraw.
Tests also cover an avatar in another channel, a renamed DM peer and a selected
roster update through IRC events.

## Incoming-message redraw batching decision (#1565)

The S4a comparison above does not justify adding a redraw rate limit. The
pane-specific routing change reduced the median CPU from 110.73% to 108.80%
under a 200-message/s, 30-second flood; the run ranges overlap (107.38–112.40%
before and 105.84–111.05% after), and drain lag stayed at or below 1 ms. This
shows no measurable redraw pressure that needs a 30 fps cap. Therefore incoming
message redraws remain event driven and no batching limit is adopted. Input,
scrolling and channel switches continue to redraw immediately.

The existing GPUI pane tests confirm that typing reuses cached panes, a new
message redraws its displayed pane, and unrelated changes leave other panes
cached. The baseline comparison also reports responsive channel switching,
typing, scrolling and unread selection; their before/after medians remain
within run-to-run spread. These checks show displayed content stays current
without a redraw timer or delayed user interaction.
## Translation daemon against loading in each client (2026-12-14, #1528)

Before D125 every program that translated loaded the model itself; now one
`cayenslated` holds it. `crates/cayenslated/tests/measure.rs` compares the two
with the same build of the engine: each client is a process of its own with a
`Translator`, loading the model itself or asking the daemon. So it measures
the engine and its clients, not the GUI, which is the same either way. It
needs a downloaded model and is run by hand (Linux):

```sh
CAYENCHAT_MEASURE=1 CAYENCHAT_TRANSLATE_DIR=<model directory> \
  cargo test -p cayenslated --features llama --release --test measure \
  -- --ignored --nocapture
# CAYENCHAT_TRANSLATE_MODEL=2b for another size; CAYENCHAT_MEASURE_IDLE=1
# also measures after the idle time (over five minutes for each case).
```

Conditions: AMD Ryzen 7 PRO 8840U (12 cores), 15 GiB, Debian 13 x86_64,
rustc 1.99.1, `release` profile with llama.cpp linked statically, CPU only,
English into Japanese, the model file already in the page cache. Memory is the
sum over the clients and the daemon, from `/proc/<pid>/smaps_rollup`, once
each client has translated six short lines. PSS divides a page shared by
several processes among them. Times are from the request to the answer in a
running client, three runs; "first" is that client's first request (for the
daemon's first client it includes starting the daemon), "warm" the median of
its next five.

Memory with the model loaded, MiB:

| Model | Clients | In each client: PSS / private / RSS | With the daemon: PSS / private / RSS |
|---|---|---|---|
| 0.8B | 1 | 920 / 918 / 924 | 923 / 921 / 930 |
| 0.8B | 2 | 1,292 / 743 / 1,847 | 924 / 922 / 936 |
| 2B | 1 | 2,863 / 2,861 / 2,866 | 2,866 / 2,864 / 2,872 |
| 2B | 2 | 4,000 / 2,275 / 5,733 | 2,867 / 2,865 / 2,879 |

A second client that loads the model itself adds about 370 MiB (0.8B) or
1.1 GiB (2B) of PSS, not a whole copy: the processes share the mapped model
file, but each has its own buffers. With the daemon it adds about 1 MiB. The
daemon costs one client about 3 MiB.

Times, seconds (range over the three runs):

| Model | Client | In each client: first / warm | With the daemon: first / warm |
|---|---|---|---|
| 0.8B | first | 1.27–1.34 / 0.17–0.18 | 1.27–1.52 / 0.17–0.19 |
| 0.8B | second | 1.26–1.33 / 0.17–0.18 | 0.16–0.17 / 0.17 |
| 2B | first | 3.22–3.40 / 0.68–0.75 | 3.30–3.39 / 0.68–0.77 |
| 2B | second | 3.24–3.32 / 0.68–0.77 | 0.69–0.77 / 0.69–0.80 |

Starting the daemon and the socket are within the run-to-run spread; the
second client finds the model loaded.

After the idle time (five minutes: each client releases its model, and the
daemon exits), MiB, one run:

| Model | Clients | In each client: PSS / private / RSS | With the daemon (now gone): PSS / private / RSS |
|---|---|---|---|
| 0.8B | 1 | 101 / 100 / 105 | 3 / 1 / 7 |
| 0.8B | 2 | 199 / 195 / 211 | 5 / 2 / 13 |
| 2B | 1 | 99 / 98 / 103 | 3 / 1 / 7 |
| 2B | 2 | 196 / 191 / 207 | 4 / 2 / 13 |

A process that loaded the model keeps about 100 MiB after releasing it; with
the daemon that memory goes back to the system when it exits.

Not measured: macOS, Windows and FreeBSD, any GPU, the `dist` build with the
dynamic backends, a cold page cache, and the 8B and 31B models.

## Joined roster resolution after a late CASEMAPPING change (#1641)

`irc-core` resolves a channel spelling to its JOIN-owned membership: an exact
spelling takes the direct path, while alternate spellings and unjoined names use
a folded-key index.

The ignored `presence::cost::channel_resolution_cost` probe resolved 2,000
joined channels 100,000 times per case in three release runs. Medians were
5.38 ms for exact JOIN spelling, 6.23 ms for an ASCII-case variant and 15.45
ms for an unjoined name. In the same runs, a single folded `HashMap` lookup
(the former per-connection lookup shape) took 13.00 ms, 16.82 ms and 8.08 ms,
respectively. These are isolated lookup timings rather than message handling;
the absent-name path now has two constant-time index probes. The earlier review
measured whole Presence queries at roughly 1.5 s per 10,000 alternate or absent
lookups when those fell back to scanning all 2,000 channels. This index removes
that channel-count-dependent scan.

## IRC adapter conversation lookup (#1625)

The IRC adapter indexes folded names by network, retaining all candidate IDs.
Ordinary events inspect only the matching bucket when choosing a destination.
A rule change rebuilds that network's buckets from the original spellings.

One headless Linux run of `perf_baseline_short_urls` per revision in the
unoptimized test profile, on the same host with one network and ten channels.
Times are median / p95 in milliseconds. The comparison uses the same base
before the unrelated translation helper merge.

| Operation | b7b57b73 | With adapter IDs |
| --- | ---: | ---: |
| 256 events, 100 samples | 30.75 / 32.24 | 27.93 / 33.83 |
| 32 roster changes, 20 samples | 9.52 / 10.24 | 7.35 / 7.95 |
| Typing, 300 samples | 3.70 / 4.77 | 3.93 / 4.66 |

The event median fell and its p95 rose. This single debug run is a smoke
check only. Release performance and large channel lists remain unmeasured.

## Shared event subscription fan-out (#1628)

Release-mode app probe, Linux x86_64 (6.12, rustc 1.99.1), three runs per
case and three invocations; reported values are the median of the invocation
medians. Each run appended 10,000 retained activity lines to one conversation.
The no-subscriber case is the idle-stream baseline; the other cases
drained and applied each change to one or two `Replica`s before processing the
next line. After the re-sync and scope fixes in PR #1698, the median across
the three invocation medians was 1,462 µs with no subscribers, 4,731 µs with
one, and 7,004 µs with two. That is 3.2× and 4.8× the no-subscriber time,
respectively, or 2.11 million and 1.43 million lines per second including receiver
application. The absolute fan-out cost was 3.27 ms and 5.54 ms per 10,000
lines. This isolates the app event and replica paths;
it does not measure IRC transport, serialization or rendering.

## Combined log in time order (2026-12-20, #1732)

Release `perf_baseline::perf_baseline`, Linux x86_64, parent `b773fd08` and
branch alternating, three runs each. `event_batch_256` medians (parent /
branch): 1,807 / 1,764, 1,712 / 1,743 and 2,252 / 1,768 µs (the third parent
run was slow in every scenario). `channel_switch`: 1,857 / 1,737,
1,787 / 1,695 and 1,661 / 1,798 µs. No difference beyond the noise;
`Message` stays 120 bytes. The logs in that test are already in time order, so
it does not measure the sort of a log that is not (at most 2,000 lines, once
per change of that conversation while it is not selected).

## WebUI combined log (2026-12-22, PR #1837)

The browser now rebuilds its combined log (at most 1,000 rows) on every
received update, including member-only ones, and the desktop formats combined
rows through `panes::log::MessageLine::combined`. Release test builds of
master (`183ab755`) and of the branch, run alternately nine times each on a
shared 12-core Linux x86_64 machine at load 8–10, so single runs vary about
threefold. The numbers below are the median of the nine run medians in µs.

| Step | Master | Branch |
| --- | ---: | ---: |
| Desktop `perf_baseline` channel switch | 3,248 | 2,908 |
| Desktop `perf_baseline` scroll 20 rows | 2,202 | 2,127 |
| Desktop `perf_baseline` 256-event batch | 2,784 | 2,805 |
| Browser: apply and draw one message | 993 | 1,011 |
| Browser: apply and draw one roster change | 976 | 987 |

No difference beyond the spread of the runs, so the receive path is not
optimized further. The browser rows come from a temporary test (not kept) in
GPUI's native test window: 16 conversations of 500 lines, then 200 messages
and 200 member lists of another conversation through the live stream. They do
not measure wasm or a real browser. `run_baseline.py` was not run.
