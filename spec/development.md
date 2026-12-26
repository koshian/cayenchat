# Development

## General workflow

Before making changes, read the relevant files under `spec/` rather than loading every project document automatically.

Keep changes small and reversible. Avoid unrelated refactors.

## Design principles

**Keep it simple (KISS).** Choose the simplest design that meets the issue.
Do not add options, abstractions, caches or state machines for cases the
issue does not need. When review keeps finding holes in a mechanism added to
answer earlier review, first ask whether removing it or narrowing the
feature is better than patching it again (#324, #331, #541: each was solved
by a simpler approach, not by more exceptions). A guess that can never be
exact (which command a numeric reply answers, where a URL ends in prose) is
kept narrow, or the feature is changed so it is not needed.

**Key a check by what it guards.** A check that turns away stale results
or other state (a generation, a revision, a size limit) is keyed by the
thing it protects: this connection, this channel, this batch. A shared
counter or window is coarser and catches unrelated work: a revision shared
by every channel made a key write on one channel drop another channel's
result (#740), and an overflow flag set for the whole connection marked
live batches as replayed (#811, from the fix for #705). Copies of state are
the same problem: each copy of the settings needs a mechanism to keep it in
sync, so first ask whether the copy can go instead.

**Don't repeat yourself (DRY).** Each rule lives in one place: a check, a
conversion, a limit, a list of names or a piece of wording. Reuse the
existing helper instead of writing a second one, and when two places must
agree, make one call the other or share a function (a test that keeps two
copies equal is the fallback when a crate boundary forbids sharing, as with
`storage` and `model::display`). This is about one rule, not code that only
looks alike: do not merge two things that happen to be similar now but
change for different reasons.

The two meet at sinks (`spec/architecture.md`, "Untrusted values and their
sinks"). When the same kind of value leaves through several exits, first ask
whether those exits can become one: one function that writes every IRC line,
one path for every dialog. Fewer exits are simpler than many exits sharing a
helper. Exits that stay separate each have their own gate; do not force one
shared helper onto exits that need different rules (log rows keep byte
offsets, a dialog strips formatting) just to avoid repeating a line.

## Development environment

Before starting implementation, inspect the available development environment and determine whether the current machine has the tools required to build and run the project.

Project-local dependencies managed by Cargo may be fetched normally.

Do not silently install system-wide development tools or modify the user's machine configuration. This includes tools installed through package managers, platform SDKs, compiler toolchains, system libraries, or similar environment-level dependencies.

If something required is missing:

1. explain in Japanese what is missing and why it is required;
2. give the user the appropriate installation command or procedure;
3. distinguish required dependencies from optional/recommended ones;
4. continue with work that is not blocked by the missing dependency;
5. clearly state when build or runtime verification is blocked.

Do not use `sudo`, Homebrew, winget, Chocolatey, rustup toolchain changes, or similar system-level installation commands without explicit user approval.

Do not claim that macOS or Windows support has been verified unless the application was actually built or tested on that platform.

## Validation

For Rust code changes, run the applicable checks:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --all-features
cargo test --workspace
```

For UI work, also build and run the desktop application on the currently available platform when practical.
On Linux without a desktop session, look at it under Xvfb ("Visual checks under Xvfb").

Changes that affect event handling, retained state, rendering or resource
limits (for example multi-server connections or image display) must be
compared against the baseline with the procedure in `spec/performance.md`
(`scripts/perf/` and the ignored `perf_baseline` UI test).

Do not claim cross-platform verification unless both platforms were actually tested.

### Test coverage and test inventory

Step-by-step instructions for people are in `HOW_TO_TEST.md`
(`HOW_TO_TEST.ja.md`). `scripts/coverage.sh` measures coverage of
`cargo test --workspace` with
[cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) and lists every
test:

```sh
cargo install cargo-llvm-cov --locked   # once, into ~/.cargo/bin
scripts/coverage.sh
```

It writes `target/llvm-cov/html/index.html` (line, region and function
coverage per file, with annotated sources) and `target/coverage/tests.html`
(every test with its file, line and result, grouped by file next to that
file's coverage, counted per crate and per IRCv3 area, with a filter box;
`scripts/test-inventory.py` builds it from the sources, the run log and the
JSON summary). The IRCv3 area of a test is assigned from its file and name
(`AREA_BY_FILE`, `AREA_BY_NAME`), only as a navigation aid.

The LLVM tools must match rustc's LLVM major version. With rustup, use
`rustup component add llvm-tools`; without it (Homebrew's Rust on macOS,
whose standard library already includes the profiler runtime), the script
uses Homebrew's `llvm` (`brew install llvm`, keg-only, nothing linked) and
checks the version. Ignored tests (the interoperability checks, which need
a local server) are not run unless `-- --include-ignored` is passed.

Coverage counts the `#[cfg(test)]` modules inside source files as lines, so
percentages of files with inline tests read somewhat high, and GPUI
rendering code is mostly exercised by headless UI tests only. Coverage says
which code ran, not whether a specification is checked; conformance still
needs tests named after the requirement they check.

GitHub Actions CI builds and tests the whole workspace on Linux x86_64, Windows
x86_64, Windows ARM64 and macOS ARM64. The Windows jobs also run the ignored
system credential store probe against Credential Manager. The separate
"Windows x86_64 release" job runs beside them, whenever the Windows x86_64 job
runs: it builds release, checks the PE subsystem and the exe version, builds
the signed test MSIX from that same exe and uploads it as the `msix-test`
artifact. Both must pass. `build-and-test` and that job restore the Cargo
build cache (`Swatinem/rust-cache`, pinned by commit); only pushes to master
save it, so a pull request cannot write a cache that master reuses. When the
Windows ARM64 test step fails, the job runs the UI tests again one at a time
with `--nocapture`, so the log names the test that was running when the
process died (the UI test binary has crashed there with
`STATUS_ACCESS_VIOLATION`, #659). The cause was `windows-core` caching a WinRT
activation factory made on a thread that initialized COM and then ended, which
dangled when the thread's apartment went away. On Windows the app therefore
holds the process-wide COM MTA with `CoIncrementMTAUsage`
(`crates/ui/src/process_mta.rs`: at startup, before the settings theme read,
before the autostart WinRT call), and WinRT calls must not initialize and
uninitialize COM per thread. The all-features Clippy step sets
`-C target-cpu=native` on the Windows ARM64 runner: the pinned llama.cpp
requires `GGML_NATIVE=ON` with MSVC ARM, and its build script enables that when
Rust's target CPU is `native`. This applies only to that CI step. CI does
not exercise GUI interaction, IME, drag and drop or clipboard images.

The "FreeBSD x86_64 (build only)" job runs `cargo check --workspace
--all-targets --all-features --locked` in a FreeBSD VM (`vmactions/freebsd-vm`)
whenever the Linux job runs, since FreeBSD builds the same platform code. A
cross `cargo check` does not work (the C dependencies such as ring need a
FreeBSD toolchain). `--all-features` includes the translation engine (D098,
#1377), and the job also builds `cayenchat-translate`'s tests with the `llama`
feature, so llama.cpp is compiled and linked against FreeBSD's libc++. It runs
no tests and builds no package (`package.yml` does, see "FreeBSD package"
below). The app's GUI is not started in CI, and nobody has confirmed it or the
translation on a real FreeBSD, so do not claim more than that it builds.

The "Dependency advisories" job runs `cargo deny check advisories` against
the RustSec database on every pull request and push, whatever changed, since
new advisories appear without any change here. `deny.toml` fails on every
vulnerability and on unmaintained crates that a workspace crate uses
directly; unmaintained crates further down (mostly through GPUI) are not
failures. Accepted advisories are listed there with a reason. The same job
checks every dependency's license against the allow list in `deny.toml`:
permissive licenses and MPL-2.0, no GPL-only or LGPL-only crate, so the
MPL-2.0 core stays usable by front ends under any license (D042). The
workspace's own crates are private and skipped. It also runs `bans` and
`sources`: every dependency must come from crates.io or a path (the vendored
crates), so a git dependency or another registry fails. Several versions of
one crate (94 crates at the time of #726, mostly GPUI generations) only warn;
that is an inventory, not a gate, since forbidding them would force GPUI-wide
updates. Locally:
`cargo install --locked cargo-deny --root target/tmp/tools` and
`target/tmp/tools/bin/cargo-deny --locked check advisories licenses bans sources`.

RustSec does not list every advisory: GitHub-only ones (GHSA, such as
grid's GHSA-38c5-483c-4qqp) are absent, and unmaintained or unsound
transitive crates pass on purpose. The weekly "OSV advisories" workflow
(`.github/workflows/osv.yml`, also runnable by hand) scans `Cargo.lock` and
`scripts/gpui-component-test.Cargo.lock` (the scratch tests of
`vendor/gpui-component`, `scripts/test-gpui-component.sh`, #1245) and
`scripts/zed-xim-test.Cargo.lock` (the scratch tests of `vendor/zed-xim`,
`scripts/test-zed-xim.sh`, run in CI on Linux, #1372)
against OSV, which includes GHSA (it also scanned a separate GPUI 0.2.2
workspace lock file until `vendor/gpui` was removed, #1144). It is not a pull request check, so a
finding in a transitive GPUI dependency does not block unrelated changes. When
it fails, decide whether the crate is reachable from our code: update it, or
record the finding and why it is accepted in the issue. Nothing detects an
advisory in the vendored crates (`gpui-pre*`, `irc`, `irc-proto`, `zed-xim`,
`rav1d`), which are path dependencies outside any database; when the
OSV job runs, also check their upstreams' releases and security advisories and
compare with `vendor/README.md`. The packaging
workflow installs a pinned cargo-deb version, since it writes the published
`.deb`.

The report names the lock file of each finding. First tell the two apart: a
crate version listed for `Cargo.lock` is a dependency of the application
(handle it as above, even if the scratch lock has it too); one listed only for
`scripts/gpui-component-test.Cargo.lock` is not distributed and is exposed only
while a developer runs the scratch tests by hand. For the latter, update the
lock through its usual path,
`UPDATE_LOCK=1 UPDATE_ARGS="-p crate@old --precise x.y.z" scripts/test-gpui-component.sh`
(naming the version, since the lock may hold several; a bare re-resolve can pick
releases that need a newer rustc), and commit the new lock. One listed only
for `scripts/zed-xim-test.Cargo.lock` is a test-only crate of the zed-xim
tests (such as `x11-dl`), run on the CI runner; its crates shared with the
workspace always have `Cargo.lock`'s versions, so update the workspace first
when needed, then run `UPDATE_LOCK=1 scripts/test-zed-xim.sh`, which
re-resolves the test-only crates to their newest compatible release, and
commit the new lock. If no update can remove it, record the finding and why it is accepted in the issue.

OSV triage of 2026-11-18 (#1062; run on the lock files of #1059, 36 packages,
39 reports: 22 in `Cargo.lock` and 17 in `vendor/gpui/Cargo.lock`, the GPUI
one with a few patch versions newer). Only the root lock reports `quinn-proto`
(both reports), `quinn-udp`, `rustix` and `unsafe-libyaml`; every other report
below appears in both. Nothing was found exploitable from the app in this
dependency configuration and at these versions, so the accepted reports are
not fixed now (the fixable ones are updated in #1064). The acceptance holds
only for this configuration. Re-evaluate it when a dependency path, enabled
feature or version changes (HTTP/3 turned on, a CSS-grid layout, an xattr
call, a new `git2` use) or when an advisory's text changes, and triage new
reports as usual:

- Fix exists but the code is not built: `quinn-proto` (RUSTSEC-2026-0523,
  0524) and `quinn-udp` (0538) are only an optional HTTP/3 dependency of
  `zed-reqwest` that no enabled feature turns on (`cargo tree` does not list
  them); they sit in the lock file only. `git2` (0183, 0184) comes through
  `gpui_util` for its test support alone and the app never calls `Remote::list`
  or `blame_buffer`. Both versions are in both locks; updating needs `git2`
  0.21 from `gpui_util`.
- Fix exists, reachable only through a dependency we cannot change:
  `grid` 0.18 (GHSA-38c5-483c-4qqp, integer overflow in `Grid::expand_rows`)
  is pinned by `taffy` 0.9, which GPUI pins. CayenChat's UI uses no CSS-grid
  layout and its sizes are small and fixed, so the overflow cannot be
  triggered; it needs a GPUI/taffy update. `rustix` 1.1.5 (0486, xattr
  functions with a zero-length buffer) is used by `tempfile`, `polling`,
  `async-io`, `zbus` and the Wayland/X11 crates, none of which call the xattr
  functions; the update to 1.1.6 (like `quinn-proto` and `quinn-udp`) is in
  #1064.
- Unmaintained, no fix: `async-std`, `pin-utils`, `instant`, `paste`,
  `proc-macro-error2`, `rustls-pemfile`, `rustybuzz` (two versions),
  `ttf-parser` (three versions), `unsafe-libyaml`, `zbus_names`, `zvariant`,
  `zvariant_derive`. They are not vulnerabilities, only notices, and they
  arrive through GPUI, `gpui-component` (`rust-i18n` brings
  `unsafe-libyaml`, and `gpui-kit-assets`' HTTP client brings
  `rustls-pemfile`) and `ashpd`/`oo7`. Nothing
  here can replace them; they are accepted until GPUI or the upstream crate
  moves. `rustybuzz` and `ttf-parser` parse font files, which are the user's
  installed fonts and embedded fonts, not network data.

On pull requests, CI runs only the Linux jobs the changed paths can affect
(`scripts/ci-jobs.sh`): documentation (`*.md`, `spec/`, `.claude/`,
`licenses/`) runs nothing, `scripts/check-windows-subsystem.ps1` runs nothing
(its Windows release check is in the final checks), and the E2E scripts run
only the GUI end-to-end test. Any other path, including every vendored crate
under `vendor/` (`gpui-pre-windows`'s `clipboard_data.rs` is compiled into the
`ui` tests on every platform), runs every Linux job (Linux x86_64, the GUI
end-to-end test and wasm32), so a new file that matters to several platforms is
covered until the script names it. Windows, macOS and FreeBSD run once, as the
final checks: when ghwatch approves a pull request and its Linux checks pass,
it starts CI on the head branch by `workflow_dispatch`, which runs every job,
and merges only when those pass too (`github.final_checks_workflow` in
ghwatch's configuration). This keeps the scarce hosted macOS runners for one
run per pull request instead of one per push while it is reworked. A new push
to a pull request cancels the run of the head it replaced. Pushes to master
always run every job. The paths come from `git diff` of the checked-out pull request
merge commit against its first parent (renames count as both paths), so they
always match the commit the other jobs build; `scripts/test-ci-jobs.sh` checks
the selection and runs in the same job. Platform-specific code under `crates/` is not detected by path
and runs everywhere.

The separate `wasm32 model and app` job runs whenever the Linux build job
runs, including changes to the shared panes and WebUI. It checks `model` and
`app` separately, then the `cayenchat-webui` library with its GPUI web backend
for `wasm32-unknown-unknown`. Running the UI in a browser requires a separate
test. `scripts/test-ci-jobs.sh` checks the job selection.

UI tests enable GPUI's `test-support` through a dev dependency. The menu regression
test renders the Linux/Windows in-window menu on every test host, including macOS,
and exercises the first frame and Alt reveal/hide without a display server or
saved user settings. This catches dispatch-tree initialization failures; it does
not replace validation on an actual Linux/Windows desktop.

## Documentation

Update only the relevant specification files when behavior or architecture changes:

- `project.md` for product direction/scope
- `architecture.md` for boundaries and data/event flow
- `decisions.md` for lasting technical choices
- `feature-parity.md` for implementation status
- `development.md` for build/test workflow
- `performance.md` for the performance baseline, measurement procedure and
  resource limits

## Source language

Use English for source identifiers and normally for comments and technical documentation.

User-facing discussion and progress reports should be in Japanese as required by `AGENTS.md`.

## Build and run

```sh
cargo run --locked -p cayenchat-ui
cargo fmt --check
cargo clippy --workspace --all-targets --all-features --locked
cargo test --workspace --locked
cargo build --locked -p cayenchat-ui
```

Commit Cargo.lock when committing the application. No rust-toolchain override is used:
The desktop UI requires Rust 1.95 (`crates/ui/Cargo.toml`) for the pinned
`native-theme-gpui` 0.7.1 connector (#1081). Other workspace crates retain Rust 1.88
(`rust-version` in the workspace manifest): GPUI
uses `let` chains, stabilized in 1.88, without declaring its own minimum, and
several locked dependencies (zbus 1.87, image/icu/encoding_rs 1.88) declare it
too. `crates/storage` (conversation logs) and `crates/translate` (model
downloads, #1534) declare 1.89 for `File::try_lock`. Debian's stock rustc 1.85 therefore cannot build; use backports or rustup.
Tested compilers are 1.95.0 (macOS) and 1.98.1 (Linux container). Rustfmt and Clippy
must be available for the corresponding checks. Rustup itself is optional when a
working toolchain is already provided by another installation.

### macOS

Use full Xcode with macOS SDK and command-line tools selected via `xcode-select`.
GPUI uses Metal and needs a compatible GPU. `font-kit` is explicitly enabled for
actual glyph rendering: disabling it selects a no-op text backend on macOS.

The workspace uses GPUI's `runtime_shaders` feature, so the separate offline Metal
Toolchain is **optional for this configuration**. If changing to precompiled shaders,
it becomes required. With Xcode 26, install it manually only after approval:

```sh
xcodebuild -downloadComponent MetalToolchain
```

This command modifies the system development environment; the project never runs it
automatically. If Xcode itself is absent, install it via the App Store, launch it and
install the macOS components, then select its developer directory. See the
[GPUI prerequisites](https://docs.rs/crate/gpui-pre/0.3.12) and
[upstream macOS guidance](https://zed.dev/docs/development/macos).

An optional local bundle makes the application discoverable to macOS UI tools:

```sh
sh scripts/bundle-macos.sh
open target/CayenChat.app
```

For testing a branch without touching real settings or saved passwords:

```sh
sh scripts/bundle-macos.sh --test-build
open "target/CayenChat Test.app"
```

This builds an optimized `CayenChat Test.app` with the `test-build` feature
(`cargo build --release -p cayenchat-ui --features test-build` elsewhere).
Every launch creates a new, empty settings directory under the system
temporary directory (printed to stderr, `$TMPDIR/cayenchat-test-*`) for
`settings.json` and the local credential file, files system-store secrets
under the service `CayenChat Test Build`, and shows `[test build]` in the
window title. Settings made in one launch are gone at the next.

Image previews fetch from the network in normal builds. To check them
without contacting any host, build with the `preview-fixture` feature and
point it at a directory of images; links to
`https://images.cayenchat.test/<file>` are then read from that directory and
every other link fails without a request (D018):

```sh
cargo build --release --locked -p cayenchat-ui --features preview-fixture
CAYENCHAT_PREVIEW_FIXTURE_DIR=target/perf/preview-images target/release/cayenchat
```

`scripts/perf/run_baseline.py --previews` generates such images and sends
matching links from the load fixture. Never ship a `preview-fixture` build.

The helper only builds and copies into ignored `target/`. It neither installs nor
signs/notarizes a distributable app. The normal `cargo run` entry point is portable.
The bundle includes `crates/ui/resources/macos/CayenChat.icns`; Windows embeds
`crates/ui/resources/windows/cayenchat.ico`. Both are rendered from the canonical
`assets/icons/cayenchat.svg` and checked in so normal builds need no image tools.
Cayenslate's are under `crates/cayenslate-gui/resources/`, rendered the same way
from `assets/icons/cayenslate.svg`: the `.icns` and `.ico`, and a 128 px PNG for
the X11 window icon.
The version lives only in the workspace manifest (`[workspace.package] version`);
to bump it, change that line and run `cargo update -w` for `Cargo.lock`. The macOS bundle helper reads it with `cargo metadata`, and
`crates/ui/build.rs` generates the Windows VERSIONINFO resource (FileVersion and
ProductVersion) from it; the Windows x86_64 release CI job checks that the built exe
reports the manifest version.
When changing the artwork, run `python3 scripts/generate-icons.py` with Pillow
and `rsvg-convert` (librsvg) installed, then rebuild the apps. It regenerates
both products' icons.
The macOS beta workflow signs the completed bundle ad hoc and verifies its
resource seal before archiving. This is sufficient to validate bundle integrity
but does not provide Developer ID signing or notarization for Gatekeeper.
In the workflow's bundle, `CFBundleShortVersionString` is the Cargo version up
to the first `-` or `+` (`1.0.0` for `1.0.0-rc.1`) and `CFBundleVersion` is
`git rev-list --count HEAD` (the job checks out full history). Release tags are
on master and the final release has a version-bump commit, so
`rc.1 < rc.2 < 1.0.0` and one tag always gives one value. The step runs
`plutil -lint` and fails unless both keys are dot-separated numbers. Tags,
Cargo, artifact names and pre-release detection keep the full SemVer string.
GitHub workflows default to a read-only token and check out without persisted
credentials; only the beta `publish` job gets `contents: write` to move the tag and
upload the release. Actions are pinned to commit SHAs (with the version in a
comment) and Dependabot proposes pin updates weekly.

To let a reporter try a change before it is merged, run the manual
`Test Build` workflow (`.github/workflows/test-build.yml`) from the Actions
tab or with
`gh workflow run test-build.yml -f ref=<branch or SHA> -f platform=windows-x86_64`
(`all`, `windows-x86_64`, `windows-arm64`, `linux-x86_64`, `macos-arm64` or
`freebsd-x86_64`).
It packages that ref like the beta does and keeps each package as a workflow
artifact for 7 days, named `cayenchat-test-<short SHA>-<platform>` (`.zip`,
`.deb` on Linux, or `-freebsd14-…` and `-freebsd15-….pkg` on FreeBSD) and
downloaded as that file; the macOS bundle is
`CayenChat Test.app`. The `.deb` is the package `cayenchat-test`, with
`Conflicts: cayenchat-ui` (the regular package's name, from the crate); the
regular package declares
`Conflicts: cayenchat-test`. The workflow adds the `test` variant to
`crates/ui/Cargo.toml` itself, so refs branched before it existed can be
packaged. Both packages install the same paths (`/usr/bin/cayenchat`, the
desktop file and `/usr/share/cayenchat/locales`), so they cannot coexist:
`sudo apt install ./<file>.deb` asks to remove the other one instead of
silently overwriting it (`dpkg -i` just fails). `isolated=true` builds with
the `test-build` feature, so the reporter's own settings and passwords are
not used (suffix `-isolated`). The headless archive has no isolated variant
and is left out of such a run.
`heic_test=true` also gives, for each selected Windows platform,
`cayenchat-test-<short SHA>-<platform>-heic-test.zip`: the UI test program of
that ref, since the CI runners cannot read a real HEIC (D109). On a Windows
with HEIF Image Extensions and HEVC Video Extensions, unzip it and run
`run-heic-test.cmd`; it runs the `heic::` tests, the ignored ones included, and
`test result: ok` means they passed. Without the extensions the ignored test
fails with `WIC reads HEIC here`.
Every package (Test Build, Beta Release and Release) is built
with the translation engine (#1169, #1177, D098), so the experimental local
translation can be turned on in those platforms, with or without
`isolated`. It stays off until the user turns it on, and the model is not in
the package. The engine is in the daemon `cayenslated` (D125), packaged beside
the app: `/usr/bin/` in the `.deb`, `/usr/local/bin/` on FreeBSD, next to
`cayenchat.exe` in the Windows zips and `Contents/MacOS/` in the macOS bundle,
where it is signed before the bundle. Each job builds both crates with
`cayenslated/llama` in one `cargo build`, takes the backend modules from that
build, and fails if `THIRD_PARTY_LICENSES.html` does not list llama.cpp. A ref
from before the daemon has no `crates/cayenslated`; the job then builds the app
alone with `cayenchat-ui/translation`, as it used to. A change to `package.yml`
is tried with `gh workflow run test-build.yml --ref <branch> -f ref=<SHA>`:
without `--ref` the workflow of `master` runs. llama.cpp is built with the CMake and C++ compiler already on the
runners (for FreeBSD, the base system's compiler and `cmake` in its VM). On
Windows ARM64 the pinned llama.cpp needs `GGML_NATIVE` with MSVC,
and its build script turns that on only for `target-cpu=native`, which would
tune the binary to the runner's CPU. The package build therefore passes
`RUSTFLAGS=-C target-cpu=native -C target-cpu=generic` (the build script sees
the first, rustc uses the last, so the Rust code is generic) and
`CMAKE_PROJECT_INCLUDE` pointing at a CMake file the job writes itself (not
read from the ref, so an older ref can still be built), which answers
ggml's CPU probes in advance (no dotprod, i8mm, SVE or SME), so the binary
runs on any ARMv8 CPU, a little slower where those exist. A job step checks only the one
`CMakeCache.txt` of llama.cpp: dotprod, i8mm, SVE and SME are OFF, FMA is ON,
and no other `GGML_MACHINE_SUPPORTS_*` variable exists besides the matching
`no*` ones. It fails otherwise, and when there is not exactly one cache, so a
renamed or new ggml CPU probe cannot silently bring back a runner-CPU build.
The compile flags are not checked automatically. **When bumping the llama.cpp
rev, read the Windows ARM64 Test Build log by eye**: the ggml-cpu compile must
undefine the four `__ARM_FEATURE_*` (`-U__ARM_FEATURE_DOTPROD` and so on; with
the Visual Studio generator they show as `UndefinePreprocessorDefinitions` of
the project) and define `__ARM_FEATURE_FMA=1`. On x86_64 (Linux and
Windows) ggml enables AVX, AVX2, BMI2, FMA and F16C by default even without
`GGML_NATIVE`, so the jobs set `GGML_SSE42`, `GGML_AVX`, `GGML_AVX2`,
`GGML_BMI2`, `GGML_FMA` and `GGML_F16C` to `OFF`: the translation then runs on
any x86-64 CPU, as the rest of the binary does, but more slowly. `ci.yml` keeps
`target-cpu=native` for the runner's own tests. The FreeBSD job sets the same
`GGML_*` variables and passes them into its VM.
It only has a read-only token and publishes nothing, so the beta is
unaffected. Link the run and the commit SHA in the PR or issue; downloading
an artifact needs a signed-in GitHub account. It,
`beta-release.yml` and `release.yml` call the reusable `package.yml`, which
holds the build and packaging steps, among them the headless archive
(`scripts/headless/package.sh`, with `linux-x86_64`) (`test: true` selects the Test Build names,
the `cayenchat-test` package and `CayenChat Test.app`; `prefix` names the
regular packages), so a packaging change is made once. The
beta's artifacts stay archived and named after the platform for `publish`; the
Linux `.deb` is renamed to `cayenchat-linux-x86_64.deb` like the others, since
cargo-deb's name has a `~` in a pre-release and `publish` would delete the
asset GitHub stores under a different name.
`publish` uploads `dist/*` over the rolling `beta` release and then deletes
assets that are not in `dist/` (for example a previous version's `.deb`), so the
release only holds the latest build and is never empty if an upload fails.

The FreeBSD packages (platform `freebsd-x86_64`, #1410, #1435) are one build
for FreeBSD 14, made in a FreeBSD 14.4 VM the way the CI check is
(`vmactions/freebsd-vm`, rustup's toolchain), and made into a `pkg` package for
each supported release series: `cayenchat-<version>-freebsd14-x86_64.pkg` and
`…-freebsd15-x86_64.pkg` (or the Test Build names). `pkg` refuses a package of
another major release, and its ABI is never overridden, so the FreeBSD 15
package is made on FreeBSD 15.1 from the files of the 14 one, with 15.1's
dependency versions; nothing is compiled there. There is no `.tar.xz` any more.
The checks below cover installing, loading and argument parsing only, and no
real FreeBSD machine has confirmed either release, so do not claim more.
WinGet: `scripts/winget/` generates the `Koshian.CayenChat` manifests (portable
ZIP per architecture, `cayenchat` alias, `Microsoft.VCRedist.2015+.<arch>`
dependency) for a final release; a maintainer submits them to winget-pkgs by hand
(no automatic pull request, no credentials). The beta and test builds are never
listed. The Windows packages are not self-contained: they need the VC++ runtime
(README). Check local manifests on Windows before submitting. Confirm publication
with `winget show --id Koshian.CayenChat --exact --source winget` before announcing
availability. See `scripts/winget/README.md` for test coverage and open checks.
FreeBSD 14.4 is currently the oldest supported 14.x release. Keep using the
oldest supported 14.x release as it changes, and move the build baseline to 15
only after FreeBSD 14 support ends (2028-11-30).

The build uses `cargo build --profile "$BUILD_PROFILE" --locked` with the
`FEATURES` of the other packages; the translation engine is linked statically
into `cayenslated` (no backend modules), runs on the CPU and needs no library
package of its own (libc++ is in the base system). Cargo's target directory is
kept outside the synced sources. In the VM the job checks that both binaries
are FreeBSD x86-64 ELF, prints `ldd`, and fails unless the packages of the
libraries they need directly (`readelf` NEEDED, resolved by `ldd`, owner from `pkg which`; base
system libraries left out) are exactly `LINKED_PKGS` in the job. The package
depends on those and on `vulkan-loader` (loaded at run time by wgpu). GPU
drivers, `libheif` and the file chooser portal are optional: the package's
install message names them, and the job checks that `libheif`,
`xdg-desktop-portal` and `xdg-desktop-portal-gtk` exist under those names.

`scripts/freebsd/make-pkg.sh` writes the manifest and runs `pkg create`;
`scripts/freebsd/pkg-version.sh` gives the version. Both are checked out from
the workflow's commit, not the ref, so that older refs can be packaged. The
package installs below `/usr/local`: `bin/cayenchat`, `bin/cayenslated`,
`share/cayenchat/locales/`, the `.deb`'s desktop file and SVG
icon (no `bin/cayenslate`, which is Cayenslate's, #2070), and the license files in `share/doc/<package>/`. It has no scripts, so
removing or upgrading it never touches the settings or logs in users' homes.

Versions follow `pkg version` ordering. A release is the Cargo version, with
`1.0.0-rc.1` written `1.0.0.rc1`. A beta or Test Build adds
`.beta<YYYYMMDDHHMM>` (UTC): it sorts after the previous release and earlier
builds, and before the release of its own version, so installing a newer file
upgrades. Test Builds are the package `cayenchat-test`, which installs the
same files as `cayenchat`, so the two cannot be installed together (the same
rule as the `.deb`); `isolated` changes only the binary and the file name.

The job `freebsd-package-check` then takes the uploaded FreeBSD 14 package to
clean VMs, 14.4 and 15.1, on runners of their own (the pinned VM action gives
two VMs on one runner the same SSH alias, so the second would reach the
first). Each checks the VM's version, runs `pkg install` on the file for its
series (making the 15 one first), and checks the package's ABI, its files and
dependencies, that the binary's SHA-256 is the one the build job packaged,
`ldd`, `cayenchat translate --help` and `pkg delete`. A
failure there fails the workflow, so the beta and releases do not publish.
CI's `freebsd-check` uses the same 14.4 build baseline.

A ref without commit `9fd68616` (#1458, the llama.cpp pin for #1377) does not
build for FreeBSD, since its llama.cpp rejects the target. The `freebsd-ref`
job checks for that commit: a Test Build of all platforms skips FreeBSD for
such a ref, with a notice, and keeps the other packages; asking for FreeBSD
alone, or a beta or release build, fails. `THIRD_PARTY_LICENSES.html` is
generated on the Linux runner (cargo-about reads only the metadata) with
`--target x86_64-unknown-freebsd`, which replaces `about.toml`'s targets. The
VM has 12 GB of memory for fat LTO, and the job a 90-minute timeout (the Linux
dist build takes about 18 minutes; adjust it from the FreeBSD job's own runs).
The beta and releases publish both packages with the other platforms' ones.

The beta is not built on every merge. `beta-release.yml` runs at 05:00 and
17:00 JST (cron `0 20,8 * * *`, which GitHub may delay) and on
`workflow_dispatch`; scheduled and manual runs behave the same. The `prepare`
job takes the newest commit of `master` (never another ref) after the `beta`
tag whose `CI` push run succeeded (`scripts/release/choose-beta.sh`), so a merge
whose CI is still running or failed does not hold back the ones before it. It
looks at the newest 300 CI push runs on `master`; an older commit is not found.
If there is none it publishes nothing: the run succeeds when the tag is already at
`master` or CI is still running, and fails otherwise, so that a held-back beta
shows. A manual run for an already published SHA is a no-op (re-publishing the
same SHA is not supported). When GitHub has no runner for a job (macOS, mostly)
and cancels it, `beta-retry.yml` runs the missing jobs again ten minutes later,
up to three times (`scripts/release/retry-beta.sh`), unless the run was run
again or a newer run of the same beta started meanwhile; real failures are not
retried. A running run is never cancelled (`cancel-in-progress: false`); a
run still waiting is replaced by a newer one, which is fine because only the
latest `master` matters. The SHA is fixed in `prepare` for the packages and the
release. `publish` only updates the existing `beta` release and fails if it is
missing (create it once by hand), so it never creates the tag early. The `beta`
tag moves last, so a failed run leaves it on the previous beta and the next run
tries again.

#### Versioned releases

`release.yml` publishes an immutable release for every pushed `v*` tag; the
rolling `beta` is separate and unchanged. Only versioned releases build with
the `dist` Cargo profile (`package.yml` input `profile`): fat LTO, one codegen
unit and stripped symbols, about half the size of `release` (28.6 MB against
55.3 MB on Linux x86_64) at the cost of a much slower build. The beta and Test
Builds keep `release`. A rehearsal builds with `dist` too, so it checks that
profile on every platform. To release:

1. Check that CI passed on the master commit that bumped the version, and that
   its beta artifacts are good. Optionally rehearse with
   `gh workflow run release.yml -f ref=<branch or SHA>`: it runs the version
   check and builds all packages as artifacts but publishes nothing.
2. Create and push an annotated tag whose name is `v` plus the Cargo version:
   `git tag -a v0.9.0 -m "CayenChat 0.9.0"` then `git push origin v0.9.0`.
3. The workflow fails before building if the tag does not match the Cargo
   version, is not annotated, points at a commit not on `master`, or already
   has a release. It builds the exact tagged commit and, in the only job with
   `contents: write`, checks the artifact names (the Linux file is renamed from
   cargo-deb's `cayenchat-ui_1.0.0~rc.1-1_amd64.deb`, because GitHub rewrites
   `~` in asset names; the package keeps its Debian name and version), re-checks the tag right
   before publishing and creates the release with `--verify-tag`, the seven
   packages (`cayenchat-<version>-windows-x86_64.zip`, `-windows-arm64.zip`,
   `-macos-arm64.zip`, `-linux-x86_64.deb`, `-freebsd14-x86_64.pkg` and
   `-freebsd15-x86_64.pkg`, and `-headless-linux-x86_64.tar.gz`, the
   headless daemon and its WebUI files) and
   `SHA256SUMS`. Tags containing
   `-` (such as `v1.0.0-rc.1`) are pre-releases and not "latest". Notes are
   generated by GitHub from the previous `v*` tag; the body can be edited
   afterwards. `.github/release.yml` sorts pull requests by label into
   Security (`security`), New Features (`feature`), Improvements
   (`improvement`, `enhancement`, `accessibility`), Bug Fixes (`bug`),
   Documentation (`documentation`), Dependency Updates (`dependencies`,
   `github_actions`) and Other Changes (everything else). A pull request goes
   into the first matching category, so one labelled `security` and `bug` is
   listed under Security. The PR title is the line users read, so it says what
   changed for them.

The artifact and tag checks live in `scripts/release/`; CI runs
`scripts/test-release.sh`, which exercises them (including a moved, deleted or
lightweight tag and a release candidate) against a stubbed `gh`.

The workflow never moves, deletes or recreates a tag and never overwrites a
release. Version tags must never be retargeted; consider a repository ruleset
that blocks updating and deleting `v*` tags, and GitHub's immutable releases
setting.

#### Packaging and releasing Cayenslate

Cayenslate (D139, D130) is packaged by `cayenslate-package.yml`, with its own
release (`cayenslate-release.yml`) and Test Build (`cayenslate-test-build.yml`)
beside CayenChat's; `package.yml`, `release.yml` and `beta-release.yml` build
and publish CayenChat alone. Targets: Linux x86_64 `.deb`, Windows x86_64 and
ARM64 `.zip`, macOS ARM64 `.zip`, FreeBSD x86_64 `.pkg` for 14 and 15. Each
package holds `cayenslate` (the command), `cayenslate-gui` (the window) and
`cayenslated` (the daemon), built with `cayenslated/llama`.

The Linux, Windows and FreeBSD x86_64 packages have llama.cpp's backends as modules
(D121, `scripts/backends/`): every CPU variant and Vulkan, from the same build
as the daemon (`--cfg cayenchat_dynamic_backends --cfg cayenchat_vulkan`, with
the key and manifest of `build-key.sh` and `collect-build.sh`). The libraries
are beside the programs and the modules in `backends/` below them
(`/usr/lib/cayenslate/` in the `.deb`, which only recommends `libvulkan1`).
Building Vulkan needs its headers, SPIRV-Headers and `glslc`
(`libvulkan-dev glslc spirv-headers` on Ubuntu; the pinned LunarG SDK on
Windows), so `cargo deb -p cayenslate-gui` needs `target/backend-package` made
first. A local `cargo build` without the two cfgs stays statically linked and
needs none of this. `cayenslated --check-engine` starts the engine without a
model as a CPU translation does and prints the devices it sees (with `gpu`
appended, as a GPU translation does, which loads Vulkan), which also helps a
bug report. Windows ARM64 and macOS have no modules.

The FreeBSD packages (platform `freebsd-x86_64`, #2070) follow CayenChat's
above: built on 14.4, `LINKED_PKGS` checked, made by the same
`scripts/freebsd/make-pkg.sh` and `pkg-version.sh` (with Cayenslate's
version). The package is `cayenslate`, a Test Build's `cayenslate-test` with
the same files. The three programs are in `/usr/local/lib/cayenslate`, linked
as `/usr/local/bin/cayenslate` and `cayenslate-gui`, with no scripts.

The libraries and `backends/` are in that directory too (#2071). The VM build
installs `vulkan-headers spirv-headers shaderc` (and `bash git jq` for the
scripts), sets `VULKAN_SDK=/usr/local` so the linker finds the loader, links
with `-z origin` for the `$ORIGIN` rpath, and runs the same key, collect and
verify scripts as Linux. The `ldd` check covers the libraries and modules too;
the package depends on `vulkan-loader` and on no driver.
`scripts/freebsd/check-cayenslate.sh` runs on clean 14.4 and 15.1 VMs: it
installs the package beside stand-in CayenChat packages made by the same
script (one updated from a package that still had the `cayenslate` link),
runs the three programs as far as they go without a display or a model (the
command reaches the daemon), updates and removes each product with the other
left working, and checks that the regular and Test Build packages are never
both installed. It also runs `cayenslated --check-engine` without a driver and
with Mesa's software driver (`mesa-dri`), each with and without the Vulkan
module: the CPU is always there, and Vulkan appears only with the driver, the
module and `gpu`. No model is read there, so translation on the CPU is not
checked by the workflow, and the window is not checked at all. Both were
looked at once by hand (#2070, a 14.4 VM emulated without a GPU, the
package the workflow built): the command translated with the 2B model, and
the window opened under Xvfb with software rendering. That is not a check on
a real machine. The maintainer left that check to reports from beta users
(#2070), not a condition of merging: the README and the beta and release notes
say the window and translation on a GPU are unchecked and ask for reports, and
reported problems are handled one by one.

To release: set the `version` of `cayenslate` and `cayenslate-gui` (the same
number; `scripts/release/product-version.sh cayenslate` prints it) and merge;
rehearse with `gh workflow run cayenslate-release.yml -f ref=<branch or SHA>`
(it checks the version and builds the packages, publishes nothing); then
`git tag -a cayenslate-v0.1.0 -m "Cayenslate 0.1.0"` and
`git push origin cayenslate-v0.1.0`. The checks of the tag, the artifact names
(`cayenslate-<version>-linux-x86_64.deb`, `-macos-arm64.zip`,
`-windows-arm64.zip`, `-windows-x86_64.zip`, `-freebsd14-x86_64.pkg`,
`-freebsd15-x86_64.pkg`, `SHA256SUMS`) and the release are
those of "Versioned releases", with `cayenslate-v*` for `v*`, and it is never
the "latest" release. `scripts/test-release.sh` covers the artifact and
version checks of both products and that each workflow lists only its own tag
pattern.

The rolling beta is `cayenslate-beta.yml`, once a day at 11:17 JST (cron
`17 2 * * *`) and on `workflow_dispatch`. It follows the rules of CayenChat's
beta above, with the `cayenslate-beta` tag and release (also created once by
hand) in place of `beta`, and shares its scripts and `beta-retry.yml`. Any newer
commit of `master` that passed CI counts, not only one that changes Cayenslate:
the crates it is built from change almost daily anyway. The files are
`cayenslate-<platform>.<deb|zip|pkg>`, without a version.

A Test Build is `gh workflow run cayenslate-test-build.yml -f ref=<SHA> -f
platform=<platform> [-f isolated=true]`; its files are
`cayenslate-test-<short SHA>-<platform>[-isolated].<deb|zip|pkg>` (the Debian
package `cayenslate-test` conflicts with `cayenslate`; the macOS app is
`Cayenslate Test.app`). Before the Cayenslate-only workflow is registered on
the default branch, use the already registered Test Build workflow from this
PR branch: `gh workflow run test-build.yml --ref <branch> -f ref=<SHA> -f
platform=all -f product=both`. It builds both products from the same commit.
To rehearse the Cayenslate release before merge, use the registered Release
workflow from this PR branch: `gh workflow run release.yml --ref <branch> -f
ref=<SHA> -f product=cayenslate`. It builds release-profile artifacts and
publishes nothing. A missing or mismatched Cayenslate crate version fails the
check before any package job starts. The selected workflow ref supplies its
local reusable workflow definitions; `ref` selects the source commit to build.

The Linux job installs the `.deb` on its runner with CayenChat's
`cayenslate` link in place, runs `cayenslate --help`, checks the libraries and
removes it again (the link comes back). Before that it installs the `.deb` in a
clean container without Vulkan and runs `cayenslated --check-engine`, with and
without `gpu` (the CPU only), then with the loader and Mesa's software driver
(Vulkan loads only with `gpu`). The Windows x86_64 job does the same from the
unpacked zip with the runner's loader and no GPU driver, then, with `gpu` only,
with the loader renamed away. Neither translates, since no model is downloaded
in CI, and no real GPU is involved; translating from the packages is checked on
real machines (#2065). The Windows jobs also check that the window
has the GUI subsystem and run the unpacked zip from a path with a space; the
macOS job signs (ad hoc), verifies and runs the command of the unzipped app.
`assets/linux/cayenslate/debian/{postinst,postrm}` were also run against a
copy of `/usr/bin` for the cases: CayenChat's link, none, somebody's file.

Not verified by anyone yet (needs the workflows run on all four platforms,
and, for the last item, a person): the four packages built and installed
beside the same commit's CayenChat packages; update over an older Cayenslate;
removal of each product with the other left working; and the
copy-twice and Keychain checks listed in #1588.

##### Checking the background copy helper in a package (#1695)

Use the macOS and Windows packages (an ordinary Test Build shares the real
Cayenslate's settings; in an isolated one set `CAYENCHAT_TEST_DIR` for the
whole user session, or the helper started at login reads an empty directory).
In Settings, "Other apps", turn on "Translate from other apps" and then "Keep
it on while Cayenslate is not running", and check:

1. Close Cayenslate: copying twice starts it once and shows the text. With it
   open and text being edited, the edit is kept.
2. Log out and in: only `cayenslate-gui copy-helper --resident` runs (no
   window, no `cayenslated`), and copying twice still works.
3. With Cayenslate open (a second helper of its own waits beside the
   background one), change the key, turn off "Keep it on", then the watch:
   one `--resident` helper with the new key, then none and no registration,
   then no helper at all.
4. Turn the registration off in the system (macOS: System Settings > General >
   Login Items & Extensions; Windows: Task Manager, Startup apps), with the
   settings window closed: copying twice still works while Cayenslate is open
   and not after it is closed. The settings window says so, and Cayenslate
   does not turn it on again.

The registration is the launch agent
`~/Library/LaunchAgents/com.cayenchat.cayenslate.copy-helper.plist` on macOS
(`com.cayenchat.cayenslate.test.copy-helper.plist` for a test package;
`launchctl print gui/$UID/<name without .plist>` once loaded at login) and the
value `Cayenslate` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
on Windows. On macOS move a downloaded app (to Applications, say) before turning
the switch on. To remove the registration, turn the switch off before deleting
the app; after deleting it first, delete the plist or the value by hand. On
Windows the running helper keeps `cayenslate-gui.exe` open, so turn the switch
off before updating too.

#### Changes that need a person's confirmation

Most changes are verified without a person: tests, CI on every platform,
and, for anything the GUI shows or how it reacts, a run on Linux under Xvfb
("Visual checks under Xvfb" below). Once those pass, a PR is merged even
though nobody has looked at it on macOS or Windows; how it looks and feels
there is checked afterwards on the beta, and what is found becomes a new
issue. "It may look different on macOS or Windows" alone does not hold a
merge.

A person's check before merging is needed only when the change depends on
what Xvfb on Linux cannot exercise:

- platform-specific code: `cfg(target_os = ...)` branches, the macOS and
  Windows backends, packaging for one platform;
- input methods (IME) and keyboard layouts;
- the desktop around the app: monitor layouts, display scaling and HiDPI,
  native file dialogs, the system credential stores, notifications, starting
  at login, drag and drop from other apps;
- anything the issue itself asks a person to confirm.

**What Linux under Xvfb alone settles.** GPUI draws the app's own widgets
(buttons, menus, inputs, settings screens), so their look and movement are
mostly the same on macOS and Windows. The exception is anything that depends
on the OS's text rendering or fonts, listed in the next section. When Xvfb
shows no problem, do not ask for a pre-merge check for another OS on a change
that does not touch that exception and only affects:

- layout, spacing, colors, themes (light and dark) and icons;
- the order of items in menus and pop-ups, which are grayed out, and where
  they open;
- hover, selection and scrolling, and wrapping that does not depend on glyph
  widths, fonts or line height (wrapping of text, where those decide the
  break, belongs to the next section).

A change that only touches these (removing one background color of a log
decoration, say) needs no person, however many items a checklist could list.

**What can differ by OS, so Linux alone may not be enough.** GPUI still uses
the OS for the following. Think about a per-OS check only when the change
touches one of them, and judge it together with the list above (`cfg(target_os
= ...)`, IME, the desktop around the app):

- text rendering: GPUI uses cosmic-text on Linux, Core Text on macOS and
  DirectWrite on Windows, so font selection, fallback fonts, emoji, weight,
  glyph widths and line height can change;
- which fonts exist: fonts the app does not bundle, and the Japanese fonts
  the OS provides;
- the window frame: title bar, border, minimize and maximize buttons,
  position across several monitors, and what the OS draws itself (the macOS
  application menu);
- display scale and HiDPI sharpness;
- where the IME candidate window appears.

**When a person must judge how it looks** (a design decision, say), put
Linux (Xvfb) screenshots on the issue and let them decide from the images
("Visual checks under Xvfb"). Handing out test builds for each OS is only for
changes that fall under the second list above.

Changes that only run after they are merged, such as workflows triggered by
pushes to `master`, tags or releases, cannot be tried on the PR branch and
are an exception: review them, run what can run from the branch (for
example `workflow_dispatch` on the PR branch), merge without waiting for a
person, then check the first real run on `master` and fix forward.

When a person's check is needed before merging, do not just ask them to
wait for the beta. In this order, every time:

1. **Get the review to pass first.** Read every review and comment on the PR
   and answer each point (a fix, or a reason for not making it), then ask for
   a re-review. A review that approves "except for the real-machine check" has
   not passed until its suggestions are dealt with. Nobody is called before
   this: a person would test code that is still going to change, and the build
   would have to be made again. Building with `Test Build` early only to see
   that it packages is fine; do not announce it.
2. **Check what Xvfb can show first** ("Visual checks under Xvfb" below):
   run the change on Linux under Xvfb, look at it, and write in the PR what
   was verified that way (with the screenshots that matter) and what is left
   for a person. Ask a person only for what is left. When nothing is left,
   no one is called.
3. Build with `Test Build` for the platform they use, from the PR branch
   (before the merge) or from `master` when it is already merged by a person.
   Use `isolated=true` when their saved settings and passwords must not be
   touched; leave it off when the check needs their existing settings (for
   example restoring a saved window position).
4. Comment on the issue, mentioning the reporter with `@name`, with the run
   link, the commit SHA, the artifact name, how to start it (unzip and run;
   a signed-in GitHub account is needed; kept for 7 days), and what to look
   at. Ask for the environment details that matter (OS version, display
   scale, IME), say what was already checked under Xvfb and what is still
   unverified.
5. Take the report on the issue, and rebuild with `Test Build` for each new
   commit that needs checking again (and, if the change was reviewed again,
   only after that review has passed too). An LLM reviewer never merges a PR
   that needs this check before the report arrives; only a person may decide
   to merge without one.

The project license is GPL-3.0-only; the adapted GPUI input file retains Apache-2.0.
Review `THIRD_PARTY_NOTICES.md` and dependency licenses before distributing binaries.

### Windows (not yet verified)

Use stable Rust for an MSVC target, Visual Studio or Build Tools with Desktop
development with C++, matching MSVC/Spectre libraries, and the Windows SDK. Upstream
Zed documents SDK 10.0.20348.0 or later and CMake; its complete application requirements
are broader than this app. Validate the actual standalone GPUI build on a Windows
machine before claiming support. Run from a Developer shell if needed. See
[upstream Windows guidance](https://zed.dev/docs/development/windows).
No Windows target/toolchain or SDK was installed during bootstrap.

Windows release builds set `windows_subsystem = "windows"` in the executable
crate, so launching the distributed exe does not create a console. Debug
builds keep the console. See the [Rust subsystem attribute](https://doc.rust-lang.org/reference/runtime.html#the-windows_subsystem-attribute).

On all platforms, **Settings → Experimental → Save debug logs (stderr)**
selects an append-only log file through the native save dialog. The switch
and path are saved and applied immediately, including in release builds.
Enabling without a selected file opens the dialog; Cancel leaves it off.
Disabling restores the original stderr destination. The logger switches to
debug while enabled and retains its credential/IRC/HTTP target filters.
Existing logs are preserved; users should turn logging off after diagnosis
and review the contents before sharing them. There is no log rotation.

Manual checks: select a path with spaces and Japanese characters, enable
logging, change its path while enabled, disable it, and relaunch to verify
persistence. Check the active destination label and appended session marker.
Cancel the picker and try an unwritable destination: preferences must not
claim a successful save, and an already active log must continue receiving
stderr. On Windows, launch the release exe directly from Explorer and verify
that neither enabling nor disabling logging opens a console. Inspect the
PE header with `dumpbin /headers cayenchat.exe` (subsystem Windows GUI).
The isolated subprocess tests in `ui::diagnostics` cover direct stderr,
logger output, panic hooks, failed switches, append/re-enable and restoration;
a Windows-only test also starts with a null standard-error handle. The Windows
x86_64 release CI job builds release and checks the PE subsystem is Windows GUI.

### Linux (not yet verified)

The `ui` crate enables GPUI's `wayland` and `x11` features only for Linux. Build
with the same Cargo commands above on a machine with a Vulkan-capable GPU/driver
and the native development libraries required by the chosen window backend.
[Zed's Linux build guide](https://zed.dev/docs/development/linux) is an upstream
reference, though its full application needs more packages than this app.
On Debian/Ubuntu the link step needs `libxcb1-dev`, `libxkbcommon-dev` and
`libxkbcommon-x11-dev` (a missing one fails as `cannot find -lxkbcommon-x11`),
plus `libwayland-dev`, `build-essential` and `pkg-config`; at runtime `libvulkan1`
and a Vulkan driver such as `mesa-vulkan-drivers`. This set built in the Debian
bookworm container below.

libheif is optional and not needed to build: it is loaded when a HEIC is to be
converted for upload (D109; `libheif1` on Debian/Ubuntu, plus
`libheif-plugin-libde265` where that package exists, and `libheif` on FreeBSD).
The test of a real conversion is ignored by default; with libheif and its HEVC
decoder installed, run `cargo test -p cayenchat-ui heic -- --include-ignored`.

The application menu text on Linux and FreeBSD is `GenericName` and `Comment`
in `assets/linux/cayenchat.desktop`, translated there (`GenericName[ja]`,
`Comment[ja]`) for every language `locales/` supports; the login autostart entry
takes the same lines. The wording (#1514) names a chat client, not IRC, because
2.0 plans more protocols; README, About and package descriptions are separate
texts.

The Debian package (`cargo deb`, configured in `crates/ui/Cargo.toml`) installs
`assets/linux/cayenchat.desktop` to `/usr/share/applications/` and the canonical
SVG `assets/icons/cayenchat.svg` to
`/usr/share/icons/hicolor/scalable/apps/cayenchat.svg`, so desktop menus list
CayenChat with `Icon=cayenchat`. dpkg triggers of the desktop and icon-cache
packages refresh their caches; no maintainer script is needed. Verify with
`dpkg-deb -c target/debian/*.deb` and
`desktop-file-validate assets/linux/cayenchat.desktop`. Its `recommends` names
what is used at run time without being linked: libheif (above) and, for the
file chooser, `xdg-desktop-portal` with a backend (D112). Check a new backend
name on Debian and Ubuntu, and that its `.portal` file lists
`org.freedesktop.impl.portal.FileChooser`.

Every package carries the licenses and notices the binary must be distributed
with: `LICENSE`, `THIRD_PARTY_NOTICES.md` and `licenses/`. They go to
`/usr/share/doc/<package>/` in the `.deb` (`cayenchat-ui`, or `cayenchat-test`
for the Test Build, Debian Policy 12.5), next to `cayenchat.exe` in the
Windows zips, to `/usr/local/share/doc/<package>/` in the FreeBSD packages and to
`Contents/Resources/` in the macOS
bundle. Adding a file
to `licenses/` needs no packaging change. The `.deb`'s `copyright` in that
directory is `assets/linux/copyright` (`license-file` in `crates/ui/Cargo.toml`),
which says which files carry which license and points at `LICENSE` and
`licenses/`. The Test Build's variant in `.github/workflows/package.yml`
repeats the `assets` list for its own directory; change both together. Verify
with `dpkg-deb -c` and by extracting `copyright` with `dpkg-deb -x`.
The `Maintainer` field is `maintainer` in `crates/ui/Cargo.toml`; the Test
Build inherits it.

The notices of the dependency crates are one more file, `THIRD_PARTY_LICENSES.html`,
installed beside the others. `package.yml` generates it in each job with
`cargo about generate --locked --workspace about.hbs`
with the same `--features` as the build (`FEATURES`; `--workspace` because the
daemon's dependencies are not the app's, so that every package
lists `llama-cpp-2` and `llama-cpp-sys-2`; llama.cpp's own MIT notice is
`licenses/LLAMA-CPP-MIT.txt`, whose text `about.hbs` also prints at the end
of the file, since llama.cpp is not a Rust crate)
(cargo-about, installed at a pinned version like cargo-deb) and it is not
committed (`.gitignore`). `about.toml` lists the platforms packaged, plus
`wasm32-unknown-unknown` for the bundled WebUI (FreeBSD's `--target` flags name
it too, and each job checks that `gpui-pre-web` is listed), and skips
dev- and build-dependencies; its `accepted` list repeats `allow` in
`deny.toml`, so change both together. A `cargo deb` run outside the workflow
needs the file generated first. Verify with `dpkg-deb -c`, `unzip -l`,
`tar -tJf` and the bundle's `Contents/Resources/`, and check that `gpui`, `rustls`, `ring` and
`tokio` appear in it.

GPUI reports renderer, display-server and font failures through the `log` crate.
The app installs a small stderr logger (`crates/ui/src/diagnostics.rs`) that
prints warnings and errors by default; run with `RUST_LOG=info` (or `debug`) from
a terminal to collect details when the window does not appear.

### Linux container check (2026-09-26)

A tester reported many warnings and a failure to start on Linux. In a Podman
`rust:1-bookworm` container (aarch64, rustc 1.98.1) the build emitted the
`float_literal_f32_fallback` future-incompatibility warning from GPUI's
`taffy.rs`; the vendored copy now types those literals as `f32`. The remaining
note concerns `proc-macro-error2`, pulled in by GPUI's `stacksafe` dependency.
Workspace Clippy passed for Linux. Under Xvfb with Mesa lavapipe (plus openbox),
GPUI initialized Vulkan and X11 and both windows were created and managed, but the
root-window capture showed black window contents, so rendering is still
unconfirmed. The reported start failure was not reproduced; Wayland, real GPUs
and interaction still need a Linux desktop.

The tester's log then showed the actual failure on Wayland: when the XDG desktop
portal reported the color scheme, GPUI's Wayland client called each window's
appearance callback while holding its own `RefCell` borrow. The app's appearance
observer calls `App::window_appearance()`, which borrows the same state, so the
app panicked with "RefCell already borrowed". The vendored Wayland and X11
clients now release the borrow before notifying windows. Linux Clippy passes;
the fix still needs confirmation on the tester's Wayland desktop, including a
light/dark switch while the app is running.

With the window up, the tester's Debian machine kept reconnecting to IRCnet.
A Linux-container probe of `irc-core` against `irc.ircnet.ne.jp:6667` received
`020 Please wait` and then nothing until the 30-second registration timeout;
with a longer limit the 001 welcome and MOTD arrived after about 32 seconds
(the server waiting out its ident lookup). The registration timeout is now 90
seconds. Dropped (not rejected) inbound port 113 on the client network causes
this delay.

### Manual settings and UI checks

1. Launch and confirm the separate settings window opens over the four-pane
   chat window. After closing it, reopen it through **CayenChat → 設定…**
   or Cmd+, on macOS; use **ファイル → 設定…** or Ctrl+, on Windows/Linux. With new settings (the
   test build always starts with new settings) verify the server list says no
   servers are registered, the main log explains how to add one, and the
   drop-down offers IRCnet, IRCnet (IPv6), IRCnet (dev) and another server.
2. Add IRCnet and a blank server from the drop-down, assign different hosts and
   encodings, and verify both are listed in the order added. Switch among them
   to check that host, port, TLS, and encoding values remain independent.
   Remove one; remove the other and verify the form returns to the empty state.
3. Toggle TLS and verify the standard port changes to `6697`. The certificate
   verification option should appear, default to on, and show a warning when
   turned off. Turn TLS off and on again; verification should reset to on.
   Toggle SASL and verify account/password fields appear. Type a dummy password and verify the
   screen masks it. Switch servers and confirm the values follow only their server.
4. With **パスワードを保存する** off, type passwords, leave the fields and inspect
   the settings file: neither password should be present. Turn it on (no prompt
   with system storage). Nothing is stored while typing, leaving the field or
   switching servers (the store stays unchanged, and the typed text returns when
   switching back); pressing **Save** (new server) or **Connect** (registered
   server, which has no Save button, #634) stores it. Verify the fields become empty with the "saved" placeholder, the settings
   file still has no password, and Keychain Access (macOS), Credential Manager
   (Windows) or Seahorse/`secret-tool search service CayenChat` (Linux) shows
   `connection/<id>/…` entries (on macOS, one `secrets` item whose data lists
   those names). On macOS, after rebuilding, connecting should ask for the
   login password once however many passwords are saved, and opening settings
   afterwards should not ask again. Restart with startup connection on and verify
   they are used. Turn saving off (a registered server asks first) and verify the entries disappear right after confirming; for a new, unsaved server they disappear when **Save** is pressed.
   Settings versions 1–10 should be rejected without changing the file; startup
   should keep an unreadable copy before any later save replaces it. Settings
   from version 11 onward should continue to load.
5. Close settings with its window close button and verify CayenChat stays open.
   Reopen settings from the menu and shortcut. Verify text editing, draft retention,
   and channel navigation in the chat window.
6. During connection or after a failed attempt, verify the full diagnostic trace
   appears without toggling the View menu, even when a channel is selected. It must
   distinguish DNS, TCP/TLS, certificate-verification mode, and registration
   progress, and show outgoing `→` and incoming `←` IRC lines. After registration,
   enable the full server transcript from the View menu. Copy it; PASS and SASL
   credentials must be masked even though normal message bodies are included.
   On a failed connection, confirm the copied transcript includes the final
   disconnect reason shown in the window.

7. In **資格情報の保存先**, verify the system-store status line. Choose the local
   file, confirm, and verify `credentials.json` (mode `0600` on Unix) holds the
   saved entries while the system store no longer does; switch back. On a Linux
   session without a Secret Service, the status must say it is unavailable and
   the local file must still work.
8. In **画像アップロード**, select ImgBB, connect with a test account's API key,
   and paste a screenshot (`Cmd+Ctrl+Shift+4`) into a channel draft: the
   confirmation must name ImgBB,
   Cancel must leave the draft unchanged, and Upload must show progress and then
   insert an `https://i.ibb.co/…` link without sending. Drop a PNG on the
   draft row for the same flow; drop a text file and two files for the refusals.
   Paste plain text to confirm ordinary paste. Disconnect the account and paste
   again for the reconnect guidance; select None for the configure guidance.
   Use a wrong key for the authentication-failure prompt. On macOS, drag a
   HEIC photo from Photos and a screenshot thumbnail onto the draft row; both
   must reach the confirmation, and `$TMPDIR/gpui-file-promises/` must be
   empty afterwards.

9. Image previews, with a `preview-fixture` build (above) and a local load
   fixture started with `--image-every 2`: in **起動と動作**, **画像リンクのプレビューを表示する**
   is off for new settings. Turn it on: image links in the selected
   channel show a thumbnail below the text (an outlined box while loading),
   the link text stays, a double-click on the link or the thumbnail opens it,
   drag selection and copy still cover only the text, and the combined log
   and server log show no images. Scroll up and down while images load and
   switch channels; the log must not jump or reset, and at the bottom it must
   keep following new lines. Turn previews off: the thumbnails and
   their space disappear at once and no further link is read (the fixture
   directory's access times do not change).
10. User avatars, with a `preview-fixture` build and a local IRC fixture
   that offers `batch` and `draft/metadata-2` (never a public server): in
   **起動と動作**, **ユーザーのアバターを表示する** is off for new settings and is
   the only avatar switch; the IRCv3 tab has no metadata option (its
   **ピア間のアバター** option is D025's, step 12). Connect (the
   transcript shows `CAP REQ batch` and `CAP REQ draft/metadata-2` even with
   **メッセージのバッチ** off) and have the fixture send
   `METADATA <nick> avatar * :https://images.cayenchat.test/<file>`: nothing
   is downloaded and the layout is unchanged while the Appearance setting is
   off. Turn it on: 16×16 images appear before nicknames in the channel log
   and the member list, rows keep their height and the nickname stays
   readable while images load or fail; the combined log, server log and
   activity lines stay text-only. Scroll while images load, switch channels
   and servers; the log must not jump and must keep following at the
   bottom. Change a user's nick and reuse the old nick from another client:
   the old lines keep the old image, the new user's lines show none until
   their own avatar arrives. Users without an avatar, and those whose image
   failed, show a default avatar whose colors, hat and eyes match
   `defaultAvatar.js` for the same nickname. Turn the setting off: the
   column disappears at once and no further image is read.
11. Own avatar, with the same setup against a disposable local server (for
   example the pinned Ergo below; never a public server or real account):
   in **IRCv3**, the section
   **このサーバーでの自分のアバター** shows the URL field and no explanatory
   text. Type a URL and wait for autosave: nothing is sent (the transcript
   shows no `METADATA * SET`). While disconnected neither **IRCサーバに送信**
   nor **IRCサーバから削除** is shown. Connected, **IRCサーバに送信** shows
   the waiting line, then disappears (the field matches what the server
   confirmed) and **IRCサーバから削除** appears; another client in the
   channel receives it, and our own lines show the image when avatars are
   displayed. Edit the URL: **IRCサーバに送信** reappears; send again; then
   **IRCサーバから削除** (right-aligned in the warning color; hovering
   **IRCサーバに送信** shows the exposure warning as a tooltip): a
   confirmation dialog appears, Cancel sends nothing, and 削除 sends only
   `METADATA * SET avatar`. A URL with `user:pass@`,
   `?token=` or a private host is refused before sending; an over-long URL
   is refused by Ergo (`INVALID_VALUE`) and more than 10 changes in 2
   minutes show the rate limit with its delay. Turning **ユーザーのアバターを
   表示する** off does not change what the server holds. Reconnect: the
   draft stays, nothing is republished, and the buttons follow what the
   server kept. A user joining the channel after us gets an avatar in the
   member list about 2 s after joining. With an image host set up on
   **画像アップロード** (a test account), drop a PNG on the section, paste a
   screenshot into the URL field and use **画像を選択…** (also a large
   phone photo, which must appear upright): each opens the square editor;
   the corner handles resize the square and dragging inside moves it
   (also when the mouse leaves the view); dropping it below half of the
   image shows it centered with the area around it at twice its size,
   growing it again shows the whole image, **全体に戻す** resets, and the
   result preview follows; Cancel uploads nothing; **… にアップロードして
   送信** shows progress, puts the host's URL into the field and sends it
   (if the connection ends during the upload, a line says it was not
   sent; while disconnected, or on a server without avatar metadata, the
   image only fills the field, still with **画像を選択…**, drop and paste;
   connected to a server without `draft/metadata-2`, the section says
   **この IRC サーバーはアバターに対応していません。**), and the uploaded image is at most 256×256. A HEIC file is refused with the
   export hint.
   Switch servers during an upload: the URL goes to the server it was for.
   With no host set up there is no **画像を選択…** and no drop target; an
   image paste says to set up image upload.
12. Peer avatars (D025), against a disposable local server without
   `draft/metadata-2` (never a public server), with a raw client or KVIrc
   as the peer: **ピア間のアバター (CTCP AVATAR、実験的)** is off for new
   settings; with it off, `\x01AVATAR\x01` from the peer is never answered
   and shows `CTCP AVATAR request from <peer> (not answered)` (D029), and the `USER` line ends in `CayenChat`. Turn it on
   and type a URL: autosave shares nothing (no **ピアに共有中** line; a
   query from the peer gets no NOTICE). **ピアに共有** (tooltip: the
   exposure warning) shows **ピアに共有中: <url>**, the peer's query is now
   answered with `NOTICE <peer> :\x01AVATAR <url>\x01`, and, while
   connected, **実名欄のアバター表示を更新するには再接続してください。**
   appears until reconnecting; after reconnecting the `USER` line ends in
   `\x034\x0fCayenChat`. Editing the field or uploading an image does not
   change the shared URL; a URL with `{size}`, credentials or a private host
   is refused. From the peer, set the realname to `\x034\x0f…` and speak in
   the channel: the transcript shows one `WHO <peer>`, then one
   `PRIVMSG <peer> \x01AVATAR\x01`; answer
   `NOTICE <me> :\x01AVATAR https://images.cayenchat.test/<file> M\x01`: with
   **ユーザーのアバターを表示する** on, the image appears; nothing shows in
   the chat, server log, unread marks or notifications. A file-name answer
   (`\x01AVATAR me.png 2048\x01`) removes it and sends no DCC. Speaking
   again asks nothing more; a user without the mark is never queried;
   joining a large channel sends no WHO. Change the peer's nick: the avatar
   follows. Quit and rejoin with the same mask (D058): the avatar returns
   without a query. Use the same nick with another mask: the last avatar
   stays; it goes away when a WHO finds a user without the mark, or when an
   answer carries no image (an accepted problem, D058). **共有を停止**
   and turning the option off stop answering at once.

The upper channel-message body and the server log lines can be drag-selected and copied with Cmd/Ctrl+C or the right-click menu.
The channel body's HTTP(S) links open on a double-click. The lower combined log uses double-clicks
for channel switching. Long-draft horizontal scrolling,
native/custom text bindings, general tab traversal, and exhaustive IME/accessibility
behavior remain future work. Chat history does not survive application exit.

### Manual live IRC checks

Add the server in the in-app settings. For a local plaintext fixture,
choose Custom, set its host and port, and leave TLS off; do not enter credentials.

1. Launch and verify the server row changes from connecting to registered, and the
   configured channel joins. Select the server to inspect registration and errors.
2. Send a channel `PRIVMSG` with Enter (the default send key) and `NOTICE` with
   `/notice :text`; verify the IRC peer receives each and the draft clears only after
   local queue acceptance. In Settings → Keyboard try Ctrl+Enter and Enter twice: only
   the chosen operation sends, once, and nothing sends a NOTICE. Then choose a NOTICE key (Ctrl+Enter or Alt+Enter): it sends
   a `NOTICE`, and with Off (the default) no key does.
3. Deliver a channel message and a NAMES list from the peer; verify the main log and
   upper-right member pane update. Messages in another channel should mark it unread.
4. Send `/topic new topic`, `/mode +o bob`, `/part`, `/join #test`, and an explicit
   `/raw WHOIS bob`; verify the server receives the expected commands and the
   selected channel is inserted where required. Confirm a malformed command leaves
   the draft with an error.
   Choose Whois from a member's context menu and reply with 311/319/312/317/318;
   verify a raised WHOIS window shows the merged details, Update re-sends WHOIS,
   and an unrequested WHOIS reply only reaches the server log.
5. Disconnect the peer; verify the status becomes disconnected and an unsent draft
   is retained. Reconnect manually from the toolbar or the Connection menu.
6. With a local ISO-2022-JP fixture, join `#がが` and exchange Japanese text.
   Verify its encoded comma bytes on JOIN/PRIVMSG and decoded channel
   routing. An unrepresentable emoji must show an error while retaining the draft.
7. Deliver enough channel history on initial connection to overflow the upper
   log, then deliver new messages. The selected channel, server log, and lower
   subwindow should each show their newest line. Scroll upward in one log and
   verify it stays put while new lines arrive; scroll back to the bottom and
   verify following resumes. Long channel/server labels in the lower log must
   remain on one line with an ellipsis.

8. Run two local fixtures on different ports (for example
   `python3 scripts/perf/irc_load_server.py --port 16671 --control-port 16672`
   and `--port 16673 --control-port 16674`), add both as servers with
   different nicknames and the same channel name, and mark both to connect
   at startup. Restart: both must register and join, each channel log and
   roster must stay with its server, and the tree must show every saved
   server (servers not used yet without a status mark). Disconnect one from
   its context menu; the other keeps receiving. Remove one in settings and
   confirm the prompt; it disappears with its channels. Add a server, fill it
   in without connecting, and connect it from the tree: with a nickname saved it
   connects, otherwise settings open on it.

The deterministic `irc-core` local-server tests cover registration, automatic join,
inbound message/NAMES translation, outgoing `PRIVMSG`/`NOTICE`, flushing `QUIT`,
slash-command normalization, and SASL PLAIN negotiation against a local protocol
fixture. The ISO-2022-JP fixture covers channel names and messages in both wire
directions. The SASL fixture bypasses the production TLS requirement by calling the
private worker directly; external TLS/SASL interoperability and long-running
sessions remain unverified.

### Lean member-model PoC (#1617, 2026-12-16)

`spec/irc-member-model.md` maps the first formal model to D123 and the existing
member behavior. Lean 4.19.0 proves that folded nicknames are unique within
each roster after any finite input sequence from the empty state, and that the
NICK transition preserves a member's roles in every channel where the member
is listed. The Linux `irc-core` unit test compares the model with `MemberTable`
after every event in representative sequences and 64 fixed-seed sequences of
40 generated events each. The comparison and intentional-mismatch check pass
locally; the cached comparison test takes about 0.7 seconds. CI installs the
pinned Lean toolchain in the Linux test job only. The hosted cache-hit setup and workspace
test timings are recorded in `spec/irc-member-model.md`. The model omits network
timing, resource limits and server-specific PREFIX/CASEMAPPING; see the model
specification for the full abstraction and the proposed next steps.

### Bootstrap verification (2026-09-24)

On Apple Silicon macOS 26.6.2 with Homebrew Rust/Cargo 1.95.0 and Xcode 26.6:

- `cargo fmt --check` passed.
- `cargo clippy --workspace --all-targets --all-features --offline` passed.
- `cargo test --workspace --offline` passed (two application-state tests: distinct
  logs/identity and invalid selection; bidirectional navigation/wraparound).
- `cargo build -p cayenchat-ui --offline` and the development bundle build passed.
- `cargo tree -p cayenchat-irc-core` confirmed no dependencies, including GPUI.
- Native launch and rendered sidebar, all mock channels, Japanese log text,
  mouse selection, Alt+Down switching across networks, input focus and typing were
  observed. A Japanese/emoji multiline paste appeared as a single-line draft.
- Subsequent automated editing/draft-retention/quit checks were inconclusive because
  the UI automation connection returned stale state and `noWindowsAvailable` errors.
  A one-second process sample showed the live application servicing its normal event
  loop and drawing; it did not establish a deadlock. Full IME composition, draft
  retention through UI interaction, long input, accessibility and Windows remain
  unverified; do not infer these from successful compilation.

Xcode emitted sandbox-related FSEvents/cache diagnostics while linking some tests;
all test processes exited successfully. The separate Metal Toolchain and rustup are
absent; neither blocks this configuration. No system development tools were installed.

### Four-pane and editor correction (2026-09-24)

On the same macOS machine, the updated development bundle visibly rendered the
channel tree, main log, other-channel subwindow, user list, and draft row. Ctrl+Tab
selected #rust with its distinct user list; Ctrl+Shift+Tab wrapped from the first
to the last channel; clicking a subwindow line opened its source channel and the
original draft was retained. In the input, Option+Left moved by word, Command+Left
moved to the line start, and Command+Z / Command+Shift+Z undid/redid an insertion.

This does not establish complete OS text-system behavior. Additional UI automation
became inconclusive after its connection returned `noWindowsAvailable`; in
particular Option+Backspace, exhaustive IME composition, custom macOS key bindings,
accessibility and Windows behavior remain unverified.

### Reference four-pane placement (2026-09-24)

The updated macOS bundle visibly matched the supplied quadrant arrangement:
main log at upper left, user list at upper right, other-channel subwindow at lower
left, and network/channel tree at lower right, with the input between left logs.
Ctrl+Tab and a click in the lower-right tree updated the selected main log, users,
subwindow exclusion, selection highlight and window title. Clicking a lower-left
subwindow message opened its source channel. Windows runtime was not tested.

### Shortcut implementation check (2026-09-25)

On Apple Silicon macOS, `cargo fmt --check`, workspace Clippy, workspace tests,
and the UI build passed with the locked dependencies. The Linux-target dependency
tree showed both GPUI `wayland` and `x11` enabled; Linux and Windows builds/runs
remain unverified. In the updated macOS development bundle, Ctrl+Tab visited #rust
then #random and stopped when no unread channel remained. Ctrl+Shift+Tab and
Option+Shift+Space selected unread channels in reverse. Option+Tab returned to the
previous channel, Command+Down and Command+{ changed active channels, Ctrl+Left
and Command+Option+Right changed servers, and numbered shortcuts selected a
channel or server. Selecting a server showed its offline view; channel navigation
from a server selected a channel in that server. Tab completed `al` to `alice`,
then cycled to `alex`. Ctrl+Enter retained the draft and visibly reported that
NOTICE was not sent. Native interaction was not checked on Windows or Linux.

### Initial IRC connection check (2026-09-25)

On Apple Silicon macOS, `irc` 1.1.0 was integrated behind `irc-core` with rustls and
channel-list features. The workspace compiled and its Clippy and test checks passed.
A local TCP IRC fixture received registration, channel JOIN, a UI-entered `PRIVMSG`,
and a UI-entered `NOTICE`. The native GPUI window visibly showed the incoming channel
message, the NAMES roster, the local send echoes and the registered server marker.
A separate deterministic test confirmed that an explicit core disconnect flushes
QUIT to the peer. External TLS servers, reconnect, SASL, Windows and Linux remain
unverified.

### Settings and command implementation check (2026-09-25)

The app now opens the connection settings screen rather than using startup IRC
environment variables. The updated macOS development bundle visibly showed both
IRCnet presets, the custom server field, TLS-driven standard-port switching, SASL
fields, masked password text, validation feedback, and the four-pane Back action.
After correcting the GPUI punctuation key name, Command+Comma reopened settings
from the four-pane view. No external IRC server or real credentials were used for
this check.

Workspace tests cover settings round-trip without password fields, slash-command
target inference and control-character rejection, CAP/SASL PLAIN success and
failure, and the earlier local registration/message flows. External TLS/SASL
interoperability and Windows/Linux UI behavior remain unverified.

### Separate settings window check (2026-09-25)

On macOS, the development bundle opened the settings window separately at
startup. Closing it with the title-bar close button returned to the still-running
four-pane chat window. The native application menu and Command+Comma reopened
settings. Turning on password saving displayed the native plaintext-warning
sheet; Cancel left the checkbox off. The View menu changed from Show to Hide
diagnostics after toggling it. Workspace formatting, Clippy, and tests passed.
No real credentials or Tiarra endpoint were used in this check.

### TLS certificate verification option (2026-09-25)

The macOS development bundle displayed **証明書の検証: オン** for an existing
TLS-enabled server after migrating its version 3 settings. Workspace formatting,
Clippy, and tests passed. A unit test checks that only a TLS profile with
verification explicitly disabled sets `irc`'s invalid-certificate flag. A live
connection to a self-signed Tiarra server was not exercised.

### GUI TLS provider failure diagnosis (2026-09-25)

A screenshot of a TLS connection to Tiarra showed DNS resolution followed by
"Opening TCP connection and performing TLS handshake without certificate
verification", then an immediate worker panic reported as a disconnect. The
locked GUI dependency graph enables rustls `ring` through GPUI's HTTP client and
`aws-lc-rs` through `irc`; rustls cannot infer a default provider with both
features enabled. `irc` calls `ClientConfig::builder()` before opening the TCP
socket, which accounts for the missing wire or handshake output. `irc-core` now
installs the ring provider before starting its TLS worker. A regression test
checks that a default exists and `ClientConfig::builder()` succeeds with the
workspace's unified dependency features. The final disconnect reason is added
to diagnostic clipboard output. A temporary core probe without credentials
connected to a user-provided Tiarra endpoint with certificate verification off and
reached "TLS transport established"; the probe source was then removed. IRC
registration with credentials and the rebuilt GUI still need manual confirmation.

### Log labels and live scroll follow (2026-09-25)

The lower subwindow now keeps channel and server labels on one line, ellipsizing
each within its column. Both left logs follow their latest line until the user
scrolls upward; the main log keeps this state per selected server or channel.
Channel messages carry a monotonic arrival sequence so the combined subwindow
ends with the newest arrival even when several channels receive messages in one
displayed minute. Workspace formatting, strict Clippy, and tests passed,
including a cross-channel arrival-order test. The macOS development bundle was
rebuilt and launched to its disconnected view. A live initial Tiarra history
burst and manual scroll pause/resume still need visual confirmation.

### Appearance and Windows IME investigation (2026-09-25)

Settings version 5 adds Connection and Appearance tabs. Appearance saves colors,
alternating message rows, and per-pane font families. The channel log uses a
roughly 12-character nickname column and a platform-specific monospaced time
font. Unit tests cover version 4 migration, color validation, URL detection, and
cross-message selection ranges. On Windows, verify Japanese IME toggling with
Microsoft IME, ATOK, and Google Japanese Input; compose, convert, cancel, and
confirm with Enter/Tab in both draft and settings fields, and test surrogate-pair
characters. The app guards Send and completion while GPUI reports a marked
composition. GPUI 0.2.2 predates the merged upstream
[Windows IME keyboard fix](https://github.com/zed-industries/zed/pull/41259),
so the unpatched dependency could still fail to switch modes. The later
language-key audit and focused local patch are recorded below. Windows runtime
was not available for this check.

### Windows language-key handling audit (2026-09-25)

The app's Windows key bindings do not register Half-width/Full-width, Kanji, or
other IME mode keys. The published GPUI 0.2.2 Windows backend instead discards
keydown messages when `parse_normal_key` cannot name a key, skipping
`TranslateMessage`; it also unwraps `VK_PROCESSKEY` into a shortcut candidate.
The [upstream IME fix](https://github.com/zed-industries/zed/pull/41259)
identifies these paths as causes of Japanese/Korean language-key failures,
including the MS-IME Half-width/Full-width toggle. `vendor/gpui` is a local
GPUI 0.2.2 copy with a targeted patch to these paths. A macOS build can check
dependency integration but not compile or verify the Windows event path here.
On Windows 11, test the toggle in both the draft and settings text fields,
followed by composition, conversion, cancellation, Enter, Tab, and Alt+Space.
Compare against the same MS-IME and layout in a native Windows text editor.

### Japanese and English localization (2026-09-25)

Settings version 7 stores System, Japanese, or English. System resolves the OS
locale through `sys-locale`; Japanese uses `ja`, and all other or unavailable
languages use English. UI catalogs live in `locales/`; the executable reads
packaged JSON files at runtime and uses embedded copies when the files are
missing. Check that macOS, Windows, and Debian packages include both JSON files.
Texts are named in code by `Key`, an enum that `crates/ui/build.rs` generates
from `locales/en.json` (#263): `i18n.text(Key::SettingsTitle)`. A text with
placeholders has a generated `Localizer` method with one argument per
placeholder, in order of first appearance in the English text:
`i18n.event_nick_changed(nickname)`. A mistyped key or placeholder, a key
missing from one catalog or present in only one, and a placeholder that differs
between the catalogs all fail the build. `Localizer::format(Key, &[...])` is
only for a key chosen at run time; it asserts in debug builds that the values
cover the text's placeholders. A text that shows `{size}` as it is (not a
placeholder) is listed in `LITERAL_BRACES` in `build.rs`. A key built from
another (`{key}_desc`) is passed beside it instead. The catalogs on disk that
the executable prefers are not checked at build time; a placeholder missing
there stays as written.
For UI verification, switch each language in the 起動と動作 (Startup & Behavior)
settings, reopen settings, and inspect the chat window and native menus without
reconnecting.

Manual check of the Startup & Behavior page (#192): it is the second category,
right after Connection. It shows the language, "Start CayenChat when you log
in", restoring the window layout, on Windows and Linux the menu bar auto-hide,
and on Linux the display (Wayland / X11); none of these remain on Connection,
Appearance or Keyboard. Change each, press すべて元に戻す on that page and
confirm: the language returns to System (the UI switches at once), the other
items return to their defaults, and the login startup checkbox keeps its state
and the system's registration is unchanged. Then change an item on Appearance
and Keyboard and confirm resetting Startup & Behavior leaves them, and the
reverse.

### Linux performance tuning (2026-09-26, issue #5)

Channel switching and typing were sluggish on Debian (Radeon, Wayland). Measured
in a Debian container, cosmic-text shaping cost 0.1–0.3 ms per new line, so a
switch reshaped about 50 visible lines. The vendored GPUI now caches shaping per
word (bounded), log lists splice only changed rows, the combined log rebuilds
only on new messages or selection changes, IRC events are awaited instead of
polled every 50 ms, QUIT/NICK republish only affected rosters, and the log
panes, user list and channel tree are cached views that typing does not redraw.
A GPUI test asserts that draft input leaves the panes cached. On the Debian
machine, channel switching became noticeably faster, and typing plus pane
updates (messages, switching, selection, scrolling, hover, appearance changes)
behaved correctly.
Follow-up: the channel tree is virtualized too, and message times are stored
as minutes (`TimeOfDay`), shrinking each retained message from 88 to 64 bytes
plus one fewer heap allocation. Not done: formatting wire diagnostics lazily and
sending roster deltas instead of full NAMES snapshots on JOIN/PART in large
channels. The 2026-09-27 baseline and remaining candidates are in
`performance.md`.

### Window close error logs on Windows (2026-09-26)

Closing a window (typically the settings window shown at startup) printed
`window not found` twice and two "invalid window handle" HRESULTs
(`0x80040102` from `RevokeDragDrop`, `0x80070578` from `DestroyWindow`). All
four came from GPUI's Windows teardown, not the app: the deferred drop task ran
on an HWND that `DefWindowProcW` had already destroyed, and platform callbacks
fired for a window GPUI had already removed. The vendored GPUI now checks
`IsWindow` first and drops the removed-window callback errors quietly (see
`vendor/gpui/PATCHES.md`). macOS `cargo check`, Clippy and tests pass; the
Windows build and runtime were not verified.

### Credential storage and image upload (2026-09-26)

On Apple Silicon macOS (rustc 1.95.0), `cargo fmt --check`, workspace Clippy
and workspace tests passed. Automated coverage: credential store get/set/delete,
backend migration, unavailable backend without fallback, local file round trip
with `0600`/`0700` permissions and re-tightening, sanitized errors, XDG path
rules, redacted `Debug` output, rejection of settings versions 1–10 and settings
version 11 migration (username from nickname), USER/NICK/PASS/SASL on the
wire in local `irc-core` fixtures, multipart construction, ImgBB reply
mapping, the attachment state machine, and GPUI tests for text paste, image
paste, drop, confirmation/cancel, configure/reconnect guidance, failed upload
and link insertion without sending, using a fake uploader and an in-memory
credential store. An ignored test (`-- --ignored`) probes the real system store:
available on macOS; in a Debian bookworm container without D-Bus it reported
"no system credential store was found" (Unavailable). In that container
(aarch64, rustc 1.98.1) the non-GUI crate tests and the 30 UI tests passed, and
workspace Clippy was
clean apart from the existing `proc-macro-error2` future-incompatibility note.
No real ImgBB upload, Photos drag, Windows build, Secret Service desktop (GNOME Keyring or
KWallet) or GUI interaction was exercised.

### Inline image previews (2026-09-27)

On Apple Silicon macOS 26.6.2 (rustc 1.95.0), `cargo fmt --check`, workspace
Clippy with all features and workspace tests passed with the lockfile.
Automated coverage: settings version 14 migration and round trip (off by
default); candidate recognition, including ImgBB links and refused schemes,
credentials, ports and local/private addresses; address classification;
the HTTP loader against a local fixture server (headers sent, non-image and
SVG responses, error statuses, declared and streamed size limits, redirect
limit and re-checked targets, the production policy never contacting
127.0.0.1 or `localhost`, timeout and cancellation); decoding of small and
large PNG/JPEG/GIF/WebP/BMP/ICO, malformed and oversized content and the decoder
allocation cap; the cache (deduplication, bounded queue and in-flight
loads, byte-budget eviction, bounded records and retries, disabling while
loading, stale completions, removed rows); and GPUI tests for no loading
while off, loading once per link when switched on live, local echoes,
typing reusing the panes, disabling during a load, removed conversations and
a removed server. The GUI check and measurements are in `performance.md`.
Selection/copy, link opening by double-click and channel switching with
previews were not exercised in the real window (no input automation was
available); Windows and Linux were not run.

### User avatars and IRCv3 metadata (2026-09-27)

In the Linux x86_64 cloud container (rustc 1.94.1), `cargo fmt --check`,
workspace Clippy with all features and workspace tests passed with the
lockfile. The container lacked `libxkbcommon-dev` and
`libxkbcommon-x11`; their Ubuntu packages were unpacked into a scratch
directory and used through `LIBRARY_PATH`/`LD_LIBRARY_PATH` without
installing anything. Automated coverage: default-off settings, migration of
files without the fields, per-server independence and the batch-dependency
warning; CAP ordering (metadata only after batch ACK, never
`metadata-notify`), NAK, DEL of either capability, NEW, SASL together and
legacy encodings; a local IRC fixture for SUB after 001 and before JOIN,
avatar values, updates, removal, the metadata batch, deferred SYNC, NICK,
PART, QUIT, withdrawal and no server-log lines; bounded syncs and users;
occupancies across nickname changes, reuse, reconnects and server removal;
extensionless avatar URLs with the same safety checks, square crop and
limits; GPUI tests for no lookups or fetches while off, live on/off with
deduplicated, visible-only loads, unchanged row heights, the shared fetch
limit with previews, typing reusing the panes and a removed server.

GUI check: the `preview-fixture` release build ran under Xvfb with Mesa's
llvmpipe Vulkan driver (also unpacked into a scratch directory), an
isolated `HOME` with a prepared settings file (the `test-build` feature
always starts from empty settings, so it could not be preseeded) and a
local IRC fixture offering `batch` and `draft/metadata-2`; `xdotool` drove
the settings window and `xwd` captured windows (captures only show content
after an input event triggers a frame). Verified: the IRCv3 row, its hint
and the batch warning; live on/off from the Appearance tab with autosave;
avatars in log and member rows at the same row spacing as off; scrolling
up during a burst and following at the bottom; a renamed user keeping the
avatar, the old nickname's earlier line keeping the old image and a new
user of that nickname showing none until their own avatar arrived. Not
verified: macOS and Windows, a real IRC server, IME, HiDPI sharpness, and
whether no image file is read while off (the file system's `relatime` made
access times inconclusive; the GPUI tests cover it).

### Avatar downscaling quality (2026-10-16)

**Superseded (#906, 2026-11-02):** avatars were shrunk with Lanczos3
(`Limits::smooth_resize`, premultiplied for transparency) to keep outlines
sharp. In the 16 logical px slot that mixed colors of pixel art and
illustrations, and a photo did not reliably gain. The maintainer chose to
show the same image identically as a preview and as an avatar and to keep the
code simple, so `thumbnail` now shrinks avatars with `thumbnail_exact` (area
average) like previews; `smooth_resize` and `downscale` are removed. Accepted
limitation: transparent pixels are no longer premultiplied, so the color of
fully transparent pixels can tint an edge slightly, as in previews. The tests
`avatars_use_the_area_average_of_previews_*` pin the result to
`thumbnail_exact`. **#1296 (2026-12-11)** lifted that limitation: `thumbnail`
still uses `thumbnail_exact` for previews and avatars alike, but multiplies
colors by alpha around it (`avatar_edit::scaled_to`, in place, no extra
copy), so a white shape on transparent black keeps white edges; the test is
`shrinking_weights_colours_by_alpha`. Wallpapers, drawn without alpha, keep
the plain average (`wallpaper_thumbnail`). The text below is the earlier
record.

`media::decode::thumbnail` shrank avatars (`Limits::smooth_resize`, set by
`Limits::avatar`) with Lanczos3 instead of `thumbnail_exact`, premultiplying
images that have transparency before the filter so transparent pixels leave
no dark or light fringe (output stays straight alpha). Link previews share
`thumbnail` but kept `thumbnail_exact`: the filter needs an RGBA copy of the
source, which would exceed the 48 MiB decode budget for large previews.
`avatar_edit.rs` (the own-avatar editor) also keeps `thumbnail_exact`, and
uses it to reduce the decoded image to the 2048 px working size too: the
Lanczos/Triangle `resize` allocated a floating-point intermediate (about
90 MB for 4096×2800) outside the decode budget (#730). Crop,
sizes, limits and cache budgets are unchanged; images are still never
enlarged. Default avatars are rasterized by GPUI at the
SVG's own pixel size, so `Avatars::default_sized(nick, pixels)` makes one
per look and size (log and members keep 32 px; a larger slot such as WHOIS
asks for twice its logical size) instead of enlarging the 32 px image.
Tests: transparent-edge and sharp-edge regressions in `decode`, sized
defaults in `avatars`. Not compared: screenshots at 1×/2×/150% on
Windows/macOS, which need a person.

### Transparent edges drawn at another size (#1303, 2026-12-10)

GPUI draws a preview at another size than its thumbnail (at 1× a 400×200
preview is drawn at 200×100) and interpolates straight alpha, colour and
alpha apart, so the colour of a fully transparent pixel darkened or tinted
the edge next to it, on every OS. The maintainer chose to fix it where the
thumbnail is made rather than vendor GPUI or change its shaders (an earlier
attempt, PR #1306, did that and was closed): `load_thumbnail` and
`load_avatar_thumbnail` pass the result through `decode::bleed_alpha`, which
gives each fully transparent pixel next to a visible one (eight directions)
the alpha-weighted colour of its visible neighbours, alpha kept at 0. One
pixel is enough because a linear sample mixes only adjacent pixels. Wallpapers
call `decode::thumbnail` directly and skip it: they draw the colour without
alpha, so a bleed would outline shapes. Not covered: the own-avatar editor's
previews (`avatar_edit`), and the colour mixing while shrinking (#1296), a
separate stage. Test:
`thumbnails_drawn_smaller_keep_the_colour_of_edges_on_transparency` draws
preview and avatar thumbnails at half size the way GPUI interpolates.

### Verifying what is drawn

Rendering is checked at the level that fits what is being claimed, so that a
person's eyes are spent only where nothing else can decide (#959; #951 found
its wallpaper, fit-mode, preview-follow and quit-reentry problems only by
full manual GUI runs, repeated for every review):

- **Computable expectations are tests.** When the specification fixes the
  pixels (a color, a size, a blend of background and opacity, "mode A draws
  differently from mode B"), write a test that asserts them. Cut out only the
  pane concerned, never the whole screen, and compare exact values or
  mode-to-mode differences, not "looks right".
  `scripts/e2e/pixel_check.py` is the base for this on Linux/Xvfb: a fixed
  fixture (loopback IRC server, given settings) starts the real app through
  `gui_session.py`, `FixtureSession.pane(Rect)` returns the settled pane's
  pixels, and `expect_uniform`, `expect_present` and `expect_absent` assert
  colors. A settled screen is not necessarily a complete one (a wallpaper is
  loaded after the window is first drawn), so a check of such content passes
  its assertions to `FixtureSession.expect_screen`, which repeats them on new
  screens until they hold or a time limit passes (#1304); a fixed sleep is not
  used. The first frame also waits past an all-black framebuffer, and the
  fixture retries a settled all-black screen; if it times out, it leaves its
  last full-screen PNG in the session directory and names that path in the
  failure. Its pure parts are unit tested in `test_pixel_check.py` (including
  that a wrong expectation fails). `scripts/e2e/log_colors_gui.py` is the
  first user: the log's configured background and alternate-row colors, and
  the alternate-row modes drawing differently; `--expect-background` shows it
  failing. `scripts/e2e/opacity_gui.py` checks a log at 40 % opacity (every
  row (the status row of a disconnected log too), the part above a short log and the bare sides of a contain wallpaper at the same opacity, composed over the
  window base an X server without a compositor leaves; with a wallpaper, pane/wallpaper opacities of 100/80,
  40/80 and 40/100, in the rows, the frame and over the picture). A new check must be seen to fail once with a deliberately wrong
  expectation, and to pass twice in a row with the same build.
- **What cannot be computed is judged once, then guarded.** A look that no
  formula gives (glyph shapes, a photo's scaling, overall taste) is confirmed
  by the maintainer in a test build. That image becomes the reference
  (golden) and later runs only check for regressions against it. A golden is
  replaced only together with a person's confirmation of the new look in a
  test build, never by a script on its own. The references and the way to
  replace them are described below ("Reference images").
- **Lifecycle goes through the real path.** Quit, save and re-entry (a window
  closing while another is open, saving on exit) are tested through the same
  path the user takes (an integration test that quits the way the user does,
  such as `gui_session.py quit`), not by calling the internal function. #951's
  test that called the save-on-exit function directly did not reproduce the
  window stack's re-entry.
- **Manual GUI checks are for first intent and the rest.** A person (or the
  developer on Xvfb, "Visual checks under Xvfb") looks at a new look once to
  confirm it is what was meant, and at what cannot be automated. A re-check
  covers only the items the change touches, not the full set.

Only Linux/Xvfb is covered; as everywhere, a platform that was not tested is
not called verified.

#### Reference images

References (golden) live in `assets/golden/<name>.png`, one pane of a fixed
fixture each, with their provenance in `assets/golden/provenance.json`: the
commit and whether the app sources were uncommitted (`dirty`), the SHA-256 of
the binary and of the image, the capture time and system, what the picture
shows, and who confirmed it and when. `scripts/e2e/golden_gui.py` handles
them, in the style of `demo.py check`:

- `compare --app BIN` renders the fixture and fails on any differing pixel,
  saving the actual picture under `target/e2e/golden/`. It never writes a
  reference. Text is drawn with the system's fonts, so the comparison means
  something only on the system recorded in the entry; it is not run in CI.
  Anything that changes with time (the log's timestamps) is cut out of the
  picture, not tolerated.
- `check` needs neither display nor build. It fails when a reference is more
  than 100 commits to `crates/ui` / `crates/app` behind HEAD, comes from
  uncommitted sources, or its file is not the recorded image, and it reports
  one that no person has confirmed.
- Replacing a reference: build the test build, run `update --app BIN` (it
  writes the image and an entry with no confirmation), have a person look at
  the new image in the test build and decide that it is the intended look,
  and only then run `confirm --by NAME`. Commit the image and the entry
  together and say in the PR what changed in the look. A script or a failing
  `compare` never replaces a reference by itself.

The first reference, `log-rows` (the log's text and alternate rows), stays
unconfirmed until the maintainer has looked at it in a test build.

### GUI end-to-end test (Linux)

`scripts/e2e/history_gui.py` runs the real `cayenchat` binary on a virtual
X display against the pinned Ergo, with a local proxy between them, and
checks channel history as a user sees it. It adds no test hook to the
application; everything is observed from outside:

- **wire**: the proxy records the CHATHISTORY commands CayenChat sends
  (LATEST on join, nothing older until scrolled, BEFORE with a new msgid
  per page, none repeated after the beginning, LATEST with a msgid after a
  reconnect), holds the answer to the first BEFORE, and cuts and refuses
  the link to cause a real unexpected disconnect;
- **pixels**: the main log pane is grabbed from the X server while that
  answer is held and again after it was inserted; the two must be
  identical (rows wrapping to two lines make the heights vary);
- **text**: the log's own drag selection and Ctrl+C, read back with
  `xclip`, show which lines are on screen and in which order (the first
  line of the channel after paging; A, our rejoin, the missed B and C,
  then D after the reconnect, each once).

Screenshots of every step and the app and Ergo logs go to `--out` (default
`target/e2e`). The throwaway `HOME` the app runs with is deleted when the
run ends, pass or fail. Two
deliberate breakages were checked to fail it: resetting the log list when
rows are inserted above (the pixel check fails) and placing recovered lines
before our rejoin instead of after it (the order check fails).

The first wait (for `CHATHISTORY LATEST` after the window opens) allows 90 s
and logs how far the proxy saw the app get (connected, registered, joined),
so a slow runner is told apart from a stuck step; a failure also saves a
screenshot (`failed`). One CI failure (#1055) had the window open after 19 s
and no connection reaching the proxy for the next 30 s.

```sh
cargo build --locked -p cayenchat-ui
ERGO_SETUP_ONLY=1 ERGO_NO_FAKELAG=1 scripts/ergo-metadata-interop.sh /tmp/cayenchat-ergo 36667
python3 scripts/e2e/history_gui.py --app target/debug/cayenchat --ergo-dir /tmp/cayenchat-ergo --out /tmp/cayenchat-e2e
```

Required packages, running without root, reading the output and adding
checks are in `HOW_TO_TEST.md` ("GUI end-to-end test"). Operating-system
packages cannot be declared in Cargo; that list and the `gui-e2e-linux` job
in `.github/workflows/ci.yml` name the same packages and change together.
It takes about two minutes. CI runs it in the `gui-e2e-linux` job and
uploads the screenshots. It is Linux/X11 only: the driving tools are X11
ones. The same scenario on macOS or Windows would need a logged-in desktop
session and platform tools (for example `screencapture` and synthetic
events on macOS); the proxy, peer and assertions would carry over.

`scripts/e2e/url_bubble_gui.py` is a second, smaller test in the same job. It
needs no Ergo: a one-message IRC server on loopback sends two long URLs, the
app shortens them, and the script drives the pointer through
`gui_session.py` and reads which URLs the app opened. It checks that the
bubble's transparent margin opens nothing, that the visible bubble opens the
URL it shows, and that moving to another URL (inside or outside the margin)
replaces the bubble. It waits for the bubble to be drawn, because under Xvfb
a still pointer can take seconds to show it.

### Desktop WebUI

With the wasm32 target and matching wasm-bindgen CLI described in
[Headless operation](../HEADLESS.md), run `scripts/webui/package.sh target/debug/webui dev`
once before starting the debug desktop build. Use a fresh output directory
beside the executable, including when overriding `CARGO_TARGET_DIR`. Rebuild
the files together with the host when changing the stream.

The package workflow builds the browser files once for the same commit as
the native programs. It stages `webui/` beside the Windows executable, under
`Contents/Resources/` on macOS and under `share/cayenchat/` on Linux and
FreeBSD. The intermediate artifact is excluded from release downloads.
The headless archive reuses the same files. Running
`scripts/headless/package.sh` locally builds them automatically.

### Visual checks under Xvfb (Linux)

Much of what used to be left for a person to look at can be seen by the
developer (an LLM included) on a virtual display. `scripts/e2e/gui_session.py`
keeps the real app running under Xvfb between commands: `start`,
`click X Y`, `type`, `key`, `scroll`, `drag`, `move`, `focus`, `wait`,
`shot [--crop x0,y0,x1,y1 --scale N]`, `clipboard`, `opened`, `windows`, `quit` and
`restart-app` (both with Ctrl+Q, as a user quits; a restart says so when it
had to terminate the app instead, which skips what quitting saves), `stop`.
`start` takes a free display (`Xvfb -displayfd`), so sessions and the tests
built on it (`url_bubble_gui.py`, the pixel checks) can run side by side;
`--display` names one instead.
A session directory holds one session: sessions run at the same time each
need their own `--session` (or `CAYENCHAT_GUI_SESSION`), since the default is
one shared directory. `start` locks the directory while it runs and refuses a
second `start` there, at the same time or while the session is running.
The user's settings and passwords are never touched: the app's HOME, XDG
directories and runtime directory are in the session directory, passwords
go to the session's local file even when `--settings` names a copy of real
settings with the system store, and the desktop's D-Bus session (whose
Secret Service holds the user's passwords under the same service name) is
not passed on. Without that session GPUI cannot reach the desktop portal and
opens links with `xdg-open` (or `gio` and the like); the session puts
stand-ins for them first on the app's `PATH` that only append the URL to
the session's `opened.txt`, so no browser starts and `opened` prints the
URLs opened since it last ran. `start` refuses a non-empty directory it did not make and
clears only its own entries when a session is started again;
`scripts/e2e/test_gui_session.py` checks both, without a display (CI runs it
in the `gui-e2e-linux` job). Each input command prints the
path of a PNG taken once the screen has settled; an LLM reads it as an
image. `scripts/e2e/gui_session.py --help` lists the options, and the
`gui-check` skill (`.claude/skills/gui-check/SKILL.md`) is the step-by-step
guide with the known pitfalls. It shares `Display` with the end-to-end test
and reads Xvfb's framebuffer file (`-fbdir`), so it needs only Xvfb and
xdotool (xclip for `clipboard`), a Vulkan driver (lavapipe works) and at
least one font (`--fonts` lends a directory when the system has none).
A real server comes from the local Ergo playground
(`scripts/e2e/manual_history.py`) with `start --server`.

Use it for every change to what the GUI shows or how it reacts, before
asking anyone ("Changes that need a person's confirmation", step 2), and
record in the PR what was verified and what was not. It can show: layout
and wording in both languages and themes, settings screens and their
controls, menus, drop-downs and dialogs drawn by the app, mouse and keyboard
behavior (ASCII), focus moves, scrolling, which URL a clicked link opens
(`opened`), what is written to the settings
file, what survives `restart-app`, and connected behavior against the
local Ergo. It cannot show: macOS and Windows, Wayland, a real GPU, display
scaling and HiDPI sharpness, multiple monitors, IME and non-ASCII typing,
native file dialogs, the system credential stores, notifications, drag and
drop from other apps, and how smooth motion feels (screens are stills).
Which of these must be checked by a person before merging, and which on the
beta afterwards, is in "Changes that need a person's confirmation", which
also says what Xvfb alone settles (the app's own drawing) and what can differ
by OS (text rendering, fonts, window frame, scale, IME). When a person has to
judge how something looks, attach the `shot` images to the issue instead of
asking for a test build. Coordinates from one screenshot go stale after the
layout changes, and judging an image is not a pixel comparison: a lasting
check belongs in a test.

First run (2026-10-03, on Debian trixie without system fonts or the X
`-dev` packages, unpacked into a scratch directory): the debug build
started under Xvfb with lavapipe; adding IRCnet from the drop-down, the TLS
switch moving the port to `6697` with certificate verification shown on,
typing a nickname (autosaved to the session's settings file), reading it
back through the clipboard and keeping all of it across `restart-app` were
all seen in screenshots. The run also found that the app panicked on
startup without servers, fixed separately.

### Local translation (experimental, #1162, D098)

The local model runs in the daemon `cayenslated` (D125), which the app and
`cayenslate` start from the directory of their own executable:

```text
cargo build -p cayenslated --features llama --release
cargo build -p cayenchat-ui --release
```

The first builds the llama.cpp engine (CMake and a C++ compiler are needed; the
first build compiles llama.cpp, about two minutes). Without it the daemon
answers that there is no engine, and without the executable the Experimental
tab says so. `cargo tree -p cayenchat-ui --all-features` has no llama crate (CI
checks this on Linux; `clippy --all-features` builds the engine on every CI
platform).
On FreeBSD the base system's Clang and libc++ are the C++ compiler and library;
only `cmake` is needed from packages (`pkg install cmake`, already in the
CI job's list). The bindings are pre-generated, so libclang is not needed, and
the engine is built without OpenMP.

The real model is not part of the ordinary tests. To translate with it:

```text
CAYENCHAT_TRANSLATE_DIR=$PWD/target/tmp/models \
  cargo test -p cayenchat-translate --features llama --release \
  --test real_model -- --ignored --nocapture --test-threads=1
```

It downloads the model on the first run (573,126,848 bytes for the default
0.8B), prints the translations and the time of each, and the resident memory
before and after the model is loaded. `CAYENCHAT_TRANSLATE_MODEL=2b` (or `8b`,
`31b`) runs the same tests with another size (#1189); the files are 1.8, 5.3 and
19.5 GB, so check the disk and the memory first (D103). This is also how to tell whether a crates.io release of
`llama-cpp-2` can replace the git commit (D098). For the GUI, build both as
above, download a model from its row in Settings → Experimental and accept
the license (the first one turns the translation on, D106); the model goes to
`<data directory>/CayenChat/models` (`models` in a test build's directory).
To look at the settings with a model without downloading one, a sparse file of
the model's name and exact size there counts as installed (it fails the hash
check when loaded).

### Translating from other programs: `cayenslate` (experimental, #1179, D102)

Since the final migration in #1693, CayenChat keeps the standard-input translation
command but no longer opens a panel. `cayenchat translate --panel` prints how to
run the standalone Cayenslate executable with `--panel` before reading standard
input. A `cayenslate` compatibility link made by CayenChat still runs its ordinary
CLI and cannot open the panel; if an old link shadows the standalone command,
check its target before removing it or run the standalone executable by its full
path. The historical details below are superseded where they describe CayenChat
opening the panel.

While the experimental translation is on, `cayenchat translate` translates
text with the translation of the app's settings: the daemon (with a downloaded
model) or the external server. The app need not be running, except for
`--panel`, which asks it through a local socket (a named pipe on Windows).
Started under the name `cayenslate` (a link or a copy of the executable) it is
the same command.

```text
echo "こんにちは" | cayenslate                  # Japanese into English (the "translate and send" languages)
echo "Hello"      | cayenslate --from en --to ja
echo "Hello"      | cayenslate --from auto --to ja   # the language of the text is detected
echo "Hello"      | cayenslate --panel          # opens it in the translation window, prints nothing
echo "Hello"      | cayenslate --model 8b       # with the 8B instead of the settings' model
```

It reads standard input to the end (at most 2000 bytes of UTF-8) and writes
the translation and a line break to standard output. `--from` and `--to` take
the codes of the model card (`ja`, `en`, `zh-hans`, ...; `--from auto` detects).
`--model 0.8b|2b|8b|31b` names the model (#1189, D103); left out, it is the
default model of the settings, and with `--panel` the model selected in the
open translation window (a new window starts with the settings' model for it,
#1235). A named model that is not downloaded is an error (never another model
in its place). When the translation is off, the model is missing or, for
`--panel`, CayenChat is not running, it says so on standard error and exits
with 1 (2 for a wrong command line, an unknown model included).

- **Linux:** the Debian package makes `/usr/bin/cayenslate`. With another
  package, `ln -s cayenchat /usr/local/bin/cayenslate` (not on FreeBSD, where
  that path is Cayenslate's package's, #2070). A shortcut for the
  selection is up to the user's desktop: on X11 `xclip -o | cayenslate --panel`,
  on Wayland `wl-paste --primary | cayenslate --panel` (no helper watches other
  applications' clipboards on Linux).
- **macOS:** Settings > Experimental > Command line tool makes the link
  `~/.local/bin/cayenslate` to the app's executable (and removes it). Add that
  folder to `PATH` if Terminal does not find it. A test build's settings and
  sockets are in its own directory, so set `CAYENCHAT_TEST_DIR` to the same
  directory for the app and for the command.
- **Windows:** nothing is put on `PATH`. A batch file such as
  `cayenslate.cmd` in a folder of the user's choice calls the app:

  ```bat
  @echo off
  "%LOCALAPPDATA%\Programs\CayenChat\cayenchat.exe" translate %*
  ```

  (use the folder CayenChat is installed in). Pipe text in as usual:
  `echo Hello | cayenslate.cmd --from en --to ja` (an omitted language follows
  the "translate and send" defaults, so `--to ja` alone would be Japanese into
  Japanese; `--from auto` detects it). The release build is a GUI program, so
  run it from a console or redirect its output.

#### Cayenslate without CayenChat (#1586, D139)

`cargo build -p cayenslate -p cayenslate-gui -p cayenslated [--features llama]`
makes the command `cayenslate`, the window `cayenslate-gui` and the daemon
`cayenslated`; the first two look for the daemon (and `cayenslate` for the
window) in the folder of their own executable. `cayenslate` is the command of
the section above as an executable of its own: the same options, input and
output, but with Cayenslate's settings (`Cayenslate/settings.json`; see D139)
and, for `--panel`, Cayenslate's window, which it starts when it is not running.
`cayenslate-gui [--settings]` opens the translation window; Ctrl+, (Cmd+, on
macOS) opens the settings, where the models are downloaded after the license
question and an external server is set up. Its buttons and fields are tab stops:
Tab and Shift+Tab move through them in the order drawn, Enter or Space presses
a button. The model directory and the daemon
are CayenChat's, so a model downloaded by either is used by both. To check
that the dependency tree has no chat code:
`cargo tree -p cayenslate -p cayenslate-gui | grep -E "irc-core|cayenchat-app|cayenchat-upload|cayenchat-media|cayenchat-ui "`
prints nothing.

#### Copy twice (macOS and Windows)

Settings > Experimental > "Translate when copying twice" (shown once there is a model; off by default;
needs the translation on) keeps a small helper running while CayenChat runs.
Select text in another app and copy it twice in a row (Cmd/Ctrl+C, C within
half a second): the translation window opens with the text, already translated
(the language is detected and translated into the OS locale; the window opens in front). Nothing runs when CayenChat is not running
and the helper starts nothing by itself. On macOS it watches the clipboard's
change count, not the keyboard, so no accessibility permission is asked for;
two changes within half a second are the double copy. On Windows it counts a
clipboard change only if Ctrl and C are down then, and needs C let go between
the two (it looks at those two keys only, right after a copy; no hook), so
copying from a menu or with Ctrl+Insert does not open the window (D102). It
never reads the clipboard for a single copy: only at a double copy does it
read the text once (so two different texts copied that fast open the window
too), logs and keeps nothing, never looks at what a password manager marks as
secret and passes on only that text. "Copy and close" in the window copies the
translation and closes it.

Check on Windows (#1271): in Notepad, single Ctrl+C presses two or more
seconds apart and copies from the right-click menu open nothing; Ctrl+C twice
within half a second, also with Ctrl held down throughout, opens the window
with the selected text.

In Settings, Experimental, "Shortcut" is the double copy until you record a key of your own (it opens the text on the clipboard when pressed once: copy first, then press it); "Restore default" goes back. Check on a Mac and on Windows that the key works from other apps, that a key another program holds does not break the app, and that changing it restarts the helper.

Linux has no helper; bind a desktop shortcut to the commands above.

Update effects of the translation window (#1188, D104): a text from outside
lights up the original (the OS accent color at 30 %, or the theme's selection color where none is available, D105; its color is the one when it started; held 500 ms, then faded over 500 ms; not for typing or a paste), and
the translation field shows `*` for each grapheme of the original (white space
kept) until the result is there, then is replaced by it grapheme by grapheme
from the start. Settings > Experimental > "Translation animation: longest time
(ms)" (default 600, 0 to 2000; the field's `+` and `-` step by 100) caps the replacement; 0 and the OS's
reduced-motion setting turn them off. Tests: `cargo test -p cayenchat-ui
translate` (the pure part is `translate_effect`).

The tests (`cargo test -p cayenchat-translate ipc`, and in `cayenchat-ui` one
filter at a time: `cargo test -p cayenchat-ui cli`, `... translate`; the copy helper's are
`cargo test -p cayenchat-translate-ui copy_helper`) run the socket and shared command against a fake
translator. The command logic is in `cayenchat-translate-cli`; its host adapter
in CayenChat reads settings, supplies its
help text, and performs panel IPC. Other hosts can supply their own help and
panel behavior through the same interface. The shared crate's dependency tree
has only `cayenchat-model` and `cayenchat-translate`, so the command logic does
not link IRC credentials or chat features. The real model is the one above.

The translation daemon (D125) is `cayenslated`:

```text
cargo build -p cayenslated --features llama --release
cargo test -p cayenchat-translate daemon
cargo test -p cayenslated
```

The second runs the daemon's requests in the test process, the third starts the
executable (without the engine). With a downloaded model, which is only read:

```text
CAYENCHAT_TRANSLATE_DIR=<model directory> CAYENCHAT_TRANSLATE_MODEL=2b \
  cargo test -p cayenslated --features llama --release -- --ignored --nocapture
```

Memory and response times against loading the model in each client are
measured by `crates/cayenslated/tests/measure.rs` (Linux, run by hand; see
`spec/performance.md`).

### Store screenshots

For short, copy-and-run Linux, macOS and Windows instructions, see the
[screenshot capture guide](../scripts/screenshots/README.md)
([日本語](../scripts/screenshots/README.ja.md)). The guide is the entry point
for retaking screenshots; this section explains the implementation details.

Screenshots for the Mac App Store, the Microsoft Store and the README show a
scripted conversation instead of real channels, so no one else's nickname,
words or avatar appear and the same picture can be taken again after the look
changes. `scripts/screenshots/demo.py` (Python standard library only) is a
small IRC server on 127.0.0.1 that registers the client, offers `server-time`
and `draft/metadata-2`, answers JOINs with topics, members and avatars, and
then plays fixed lines in three channels and one private message, with
today's local times from 20:30. The shown channel has an image preview, a
mention of our nickname, a compacted long link, a `/me` line (CTCP ACTION,
shown as `* bob raises a glass ...`) and avatars (a few
users keep the app's default one); the others are left unread, one of them
with a mention. The avatars and the photo are drawn by the script, so nothing
with a license of its own is involved. There is an English and a Japanese
script (`--language`).

The app is a `demo` build (`cargo build --release --locked -p cayenchat-ui
--features demo`): the settings directory of `test-build`
(`CAYENCHAT_TEST_DIR`) and the local images of `preview-fixture`, without
"[test build]" in the window title. It never reaches the network, the user's
settings or the system credential store. Never ship a `demo` build.

`demo.py run --app BINARY [--language japanese] [--theme dark] [--size
1280x800]` writes the settings, the window size (`window.json`) and the
images under `target/tmp/screenshots-<language>-<theme>/`, starts the server
and the app and says when the conversation has been played; take the
screenshots then, and press Enter to quit. Store sizes (check each store's
current requirements before submitting):

- **Mac App Store**: 16:10, 1280×800, 1440×900, 2560×1600 or 2880×1800.
  Run `python3 scripts/screenshots/demo.py run --size 1440x900`, which builds
  and starts a staged copy of the current demo binary. Either capture the
  whole screen at 1440×900 (a Retina display gives 2880×1800), or capture
  only the window without its shadow:
  `swift scripts/screenshots/window_id.swift PID` prints the window IDs
  (PID is printed by `demo.py`; largest window first), then
  `screencapture -o -l ID shot.png` (Terminal may need Screen Recording
  permission). `screencapture -o -w shot.png` lets you click the window.
  Put a window capture on a 16:10 background. The optional
  `scripts/bundle-macos.sh --demo` builds a .app bundle, but `demo.py run`
  launches its verified staged executable, not that bundle; do not rely on
  the bundle's Dock/menu-bar identity for this capture.
- **Microsoft Store**: at least 1366×768, 16:9 recommended. Run
  `python scripts/screenshots/demo.py run --size 1600x900` at 100 % display
  scale (or `--size 1280x720` at 150 %) and capture the window
  (Win+Shift+S, window mode), or the whole screen at 1920×1080.

Take both themes and both languages. Captions or backgrounds are added
afterwards in an image editor; they are not part of this procedure.

The README screenshot is taken under Xvfb with Openbox (Linux): it includes
Openbox's title bar and borders, with the app centered on a neutral desktop
background. Install `openbox` and `xsetroot` (`x11-xserver-utils` on
Debian/Ubuntu) in addition to the existing Xvfb dependencies. The window
frame and fonts still differ from macOS and Windows, so it is not used for
the stores.

```sh
python3 scripts/screenshots/demo.py readme --out assets/screenshots/cayenchat-en.png
python3 scripts/screenshots/demo.py readme --language japanese --out assets/screenshots/cayenchat-ja.png
python3 scripts/screenshots/demo.py check
```

`--variant no-avatars|reiwa|parts` takes the other README pictures
(`cayenchat-{en,ja}-{noicon,reiwa,parts}.png`): `user_avatars` off for the
demo server, `appearance.reiwa_mode` on, or the standard window with the four
panes outlined and named (channel log, combined log, member list, channel
tree; drawn by ImageMagick `convert` at fixed positions of the 1280×800
picture, so the size must stay 1280×800). Nothing else differs from the
standard settings.

```sh
python3 scripts/screenshots/demo.py readme --variant no-avatars --out assets/screenshots/cayenchat-en-noicon.png
python3 scripts/screenshots/demo.py readme --variant reiwa --out assets/screenshots/cayenchat-en-reiwa.png
python3 scripts/screenshots/demo.py readme --variant parts --out assets/screenshots/cayenchat-en-parts.png
python3 scripts/screenshots/demo.py readme --language japanese --variant no-avatars --out assets/screenshots/cayenchat-ja-noicon.png
python3 scripts/screenshots/demo.py readme --language japanese --variant reiwa --out assets/screenshots/cayenchat-ja-reiwa.png
python3 scripts/screenshots/demo.py readme --language japanese --variant parts --out assets/screenshots/cayenchat-ja-parts.png
```

`readme` builds the `demo` build from the checked-out sources, starts the demo
server and `scripts/e2e/gui_session.py` with `--wm openbox`, takes the picture with the pointer
off the menu bar, then runs the app a second time with `show_toolbar` off and
refuses the picture unless the top of the window differs, so a picture
without the toolbar is never kept. Add `--theme dark`, `--size` or `--display`
as needed. When the screen stays black, set `VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`
in the environment of `demo.py`. The demo
settings always say `show_toolbar: true`, so the picture does not depend on
the default or on an older saved file; hiding a part of the window on purpose
is a separate option of `settings()`.

`demo.py run` and `readme` always build the `demo` build of the checked-out
sources first (`cargo build --release --locked -p cayenchat-ui --features
demo`; cargo decides from file contents what is out of date, so `locales/`
and `assets/` count too) and take the executable from cargo's own JSON
artifact message, so `CARGO_TARGET_DIR` or `build.target` do not matter. The
picture is taken from a staged copy in `target/tmp/demo-app/` with the current
`locales/` beside it, because the app prefers catalogs next to the executable
(or in a bundle or `/usr/share`) over the compiled-in ones. An `--app` is
accepted only when it is byte for byte
(SHA-256) that build, e.g. a copy of it, and the staged copy runs instead of
it; nothing is guessed from file times or
strings, so an old build, another feature set such as `test-build` or a
rebuilt-by-copying binary is refused. A signed or repackaged Windows/macOS
bundle differs from the build and is refused too: take the store pictures
from `demo.py run` without `--app`, which starts the build itself.
`run` writes `provenance.json` next to its settings, and `readme` records
the commit, whether the sources were uncommitted, features, the binary's and
the picture's SHA-256, capture time, OS, language, theme and size for each picture in
`assets/screenshots/provenance.json`. `check` fails when a README picture has no entry, a
file is not the recorded one (hash), or a recorded picture
is more than 25 commits to `crates/ui` and `crates/app` behind `HEAD` (or was
taken from uncommitted sources); run it before a release and after changes to
what the window shows. `python3 -m unittest discover -s scripts/screenshots -p
'test_*.py'` checks the settings and the `--app` check (also run in CI).

Without `CAYENCHAT_PREVIEW_FIXTURE_DIR` the image previews and avatars do not
load (`readme` sets it). The picture should show the toolbar, the avatars,
the photo preview and the unread `#random` and `erin` entries.

### IRC metadata interoperability (Ergo)

Independent server: Ergo v2.19.1 (tag commit
`63c743a70644f0f19109508ade8580bf37f7d23d`, 2026-08-04). Its source
(`irc/caps/defs.go`, `irc/metadata.go`, `irc/handlers.go`) implements
`draft/metadata-2` by also enabling its `draft/metadata-3` code, and the
default configuration enables metadata. Run it isolated, with a scratch
directory for the source, Go caches, database and configuration, a
loopback-only plaintext listener, no TLS and no accounts:

```sh
scripts/ergo-metadata-interop.sh /tmp/cayenchat-ergo 36667
```

It needs `git`, Go (1.26.4 was used, `GOTOOLCHAIN=local`, vendored
dependencies) and `awk`; nothing is installed. Then, in another terminal:

```sh
CAYENCHAT_INTEROP_IRC=127.0.0.1:36667 cargo test --locked -p cayenchat-irc-core --test metadata_interop -- --ignored --nocapture --test-threads 1
```

The tests use CayenChat's `Connection` as the client under test and a
minimal raw client for the other users, with per-run nicknames and
channels and example.com URLs (nothing is fetched). Stop the server with
Ctrl-C and delete the directory afterwards.

### Recent channel history (2026-09-28)

The same pinned Ergo serves the chathistory check (its default
configuration keeps in-memory channel history and advertises
`CHATHISTORY=1000`, `MSGREFTYPES=msgid,timestamp` and `draft/chathistory`):

```sh
CAYENCHAT_INTEROP_IRC=127.0.0.1:36667 cargo test --locked -p cayenchat-irc-core --test chathistory_interop -- --ignored --nocapture
```

Result against Ergo v2.19.1 on loopback (macOS, debug build; passed):
`CAP REQ message-tags`, `server-time`, `batch`, then `draft/chathistory`
after batch's ACK; one `CHATHISTORY LATEST <channel> * 50` per joined
channel, the second only after the first reply ended; a reply of at most
50 lines ending with the newest line, with msgid and server-time; a live
line afterwards arriving as an ordinary live message and no history line
arriving as live. A fake-server regression covers nested-batch overflow
remaining consumed through the reply end; unit tests cover that boundary and
replay-reference overflow keeping unknown batch-tagged lines classified as
replayed until reset. Observed: Ergo returns
our own JOIN (and other joins) as
`HistServ` PRIVMSGs ("<nick> joined the channel") counted within the
limit when event-playback is not negotiated, so a channel nobody spoke in
still returns those lines; and its fakelag lets the filling client send
about two lines a second (the test waits up to 60 s). Empty replies, FAIL,
malformed/unended/nested batches, bounds, timeouts and stale replies are
covered by fixtures and unit tests, not by Ergo.

### Older channel history pages (2026-09-28)

`chathistory_interop.rs` also has
`older_channel_history_pages_against_a_real_server` (same command as
above; `--test-threads 1` keeps the output readable). Result against the
pinned Ergo v2.19.1 on loopback (Linux container, debug build; both tests
passed): after `LATEST`, `CHATHISTORY BEFORE <channel> msgid=<oldest> 50`
returned exactly the older lines (and HistServ join lines) and its batch
carried `draft/chathistory-end`; a following
`BEFORE ... timestamp=<oldest>` returned an empty batch with the same tag;
no page line arrived as live traffic. Ergo 2.19.1 needs Go 1.26 while the
container had 1.24.7, so it was built as `scripts/ergo-metadata-interop.sh`
does but with `GOTOOLCHAIN=go1.26.4`, which downloads that toolchain into
the scratch `GOPATH` only. Headless UI tests there linked against a
libxkbcommon-x11 extracted into a scratch directory (`LIBRARY_PATH`,
`LD_LIBRARY_PATH`) rather than installed. Scrolling in a real window was
not exercised; the viewport behavior is covered by the headless GPUI test
with rows of different heights.

### Reconnect gap recovery (2026-09-28)

`chathistory_interop.rs` also has
`reconnect_recovers_missed_lines_against_a_real_server`. Against the
pinned Ergo v2.19.1 on loopback (Linux container, debug build; all three
tests passed): a first session saw line A live and quit; a peer sent B
and C; a new connection with A as its resume point sent
`CHATHISTORY LATEST <channel> msgid=<A> 50` and got exactly B and C (plus
HistServ quit/join lines) with `draft/chathistory-end`, and a later live
line arrived live; a third connection resuming by timestamp only got A
again (the 5 s skew allowance; the application drops it as a duplicate)
followed by B, C and the later line. Reconnect timing inside the UI, the
limit-reached note and duplicate merging are covered by unit and headless
UI tests, not by Ergo.

### Own avatar publishing and later joiners (2026-09-28)

On Apple Silicon macOS (rustc 1.95.0), `cargo fmt --check`, workspace
Clippy with all features and workspace tests passed with the lockfile.
Automated coverage: per-server draft persistence and files without the
field; no publishing from autosave or from turning display off; explicit
publish/remove with server-confirmed outcomes, rewritten values,
`KEY_NOT_SET` on removal, rejections under both draft and Ergo names,
rate limits with and without a delay, timeouts, repeated clicks, capability
loss, disconnects and stale answers; answers addressed to `*` or changes
made elsewhere never confirming a request; command injection and length
limits; URL policy (credentials, token-like parameters, blocked hosts);
later joiners' lookups with the pause, deduplication, bounds, spacing,
timeouts, `RATE_LIMITED` retry, `INVALID_TARGET`, departures, rejoin
before the answer, NICK and replayed JOINs; a GPUI test driving a real
`Connection` against a local fixture through `ChatWindow`; and no chat
rows, lookups or fetches from metadata events while display is off.

Interoperability against Ergo v2.19.1 (both ignored tests passed):
negotiation (`CAP REQ batch`, then `CAP REQ draft/metadata-2`), `SUB`
answered by `770` and `774 * *ALL 0`, our `GET` answered in a `metadata`
batch with `766 <nick> <nick> avatar`; initial delivery of an existing
member's avatar in a `metadata` batch after our JOIN (before NAMES) as
`761 * <nick> avatar * <url>`; publish and change answered with `761 <nick>
<nick> avatar * <url>` and relayed to the other member as `761 * <nick>
…`; removal answered with `766 <nick> <nick> avatar :Key deleted` and
relayed as `766 * <nick> …`; another member's change relayed as `761 *`;
a user joining after us not announced (our `GET` found the avatar);
NICK moving it and QUIT ending it; a new user of the same nickname
without avatar answered with `766` and shown none; a 350-byte value
refused with `FAIL METADATA INVALID_VALUE avatar :Value is too long`; the
11th change within 2 minutes refused with `FAIL METADATA RATE_LIMITED
<nick> avatar 113`; after reconnecting Ergo reported no avatar (no
account) and CayenChat sent no `SET`. See D023 for the discrepancies with
the draft this handles.

Real GUI check (macOS, debug build with `preview-fixture`, isolated
`HOME` and a prepared settings file with the local-file credential
backend, connected to the Ergo above, `https://images.cayenchat.test/…`
avatars read from a scratch directory): the chat window showed the
existing member's avatar in the member list after joining, and a user
who joined afterwards got theirs about 2 s later through the lookup; that
user's message sent right after joining showed no avatar, as the identity
policy requires. Only window captures were possible: this session had no
permission to send input (macOS Accessibility was not granted, and was not
changed), so the settings window, Publish/Remove feedback and the display
toggle were not exercised in the real window; the GPUI tests above cover
their logic, and manual step 11 lists the check. Windows and Linux were
not run.

### Peer avatars with CTCP AVATAR (2026-09-28)

On Apple Silicon macOS (rustc 1.95.0), `cargo fmt --check`, workspace
Clippy with all targets and features, and workspace tests passed. The
performance suite was not run: no rendering or event-path code outside
the opt-in worker state changed. Automated coverage: the realname mark
(digits `0`–`7`, bit 2, KVIrc's color tag after it, malformed marks);
CTCP parsing (tag case, optional closing 0x01, KVIrc's `M`/`F`/`?` field,
`avatar.notify`'s size, empty and `""` answers, file names with `\040`,
Windows and Unix paths, `file:`/`ftp:`, controls, legacy encodings);
shareable URLs; answers only while sharing, per-user and total rate
limits, no answer to channel, replayed, self or server queries; answers
and announcements only from users present now; discovery bounds (queue,
spacing, outstanding, timeouts, no re-ask, `263`), our WHO/315/401
consumed and others shown; NICK, QUIT, PART and our own PART; stale
lookups after NICK; metadata precedence, fallback and reset; settings
defaults and files without the fields; explicit Share, draft edits and
uploads not changing it, Stop and turning the option off; the reconnect
line; avatar fetch limits with declared, missing, understated and
overstated lengths; and two fixture connections through the real worker
(one KVIrc-format exchange end to end, one with the option off) plus a
GPUI test through `ChatWindow` (autosave shares nothing, Share answers at
once, turning the option off stops answering).

Interoperability: the fixtures reproduce KVIrc's lines as its source
writes them (see D025); no running KVIrc was available in this
environment (it is not installed and was not built), so interoperation
with KVIrc itself is an assumption from its source, not a tested result.
No GUI run was made for this change; manual step 12 lists the check.

### CTCP answers (2026-09-28)

On Apple Silicon macOS, `cargo fmt --check`, workspace Clippy with all
targets and features (`-D warnings`) and workspace tests passed. The
performance suite was not run: only the worker's handling of CTCP lines
changed. Automated coverage (`irc-core::ctcp` and one fixture connection
through the real worker): PING with and without an argument and without
the closing 0x01, VERSION, TIME with a fixed clock, CLIENTINFO with and
without peer avatars; USERINFO, DCC, AVATAR with peer avatars off, channel
requests, server-prefixed requests, oversized PING and odd tags shown but
not answered; replies shown with formatting stripped and long text cut;
replayed, own and misaddressed CTCP dropped silently; ACTION and plain
text left to chat; STATUSMSG targets; controls stripped from shown names;
per-user and total limits, one refusal line per window even when other
users are still answered, the reply budget kept separate; and through the worker, private VERSION and
PING answered in order while a channel TIME is not, ACTION and chat still
channel rows, no private rows.

Real server: `crates/irc-core/tests/ctcp_interop.rs` (ignored by default)
runs CayenChat's connection against the pinned Ergo 2.19.1 from
`scripts/ergo-metadata-interop.sh`, with raw clients as peers:

```sh
CAYENCHAT_INTEROP_IRC=127.0.0.1:PORT cargo test --locked -p cayenchat-irc-core --test ctcp_interop -- --ignored --nocapture
```

It clears Ergo's default `+C` channel mode, checks the four answers as
received by the peers, a channel VERSION and a USERINFO left unanswered,
and a six-request flood from each of three peers: five answers in total,
at most two per peer, one refusal line, and chat still arriving without a
disconnection. It passed on 2026-09-28. The first run found that the
refusal line came back after another user was answered; it is now limited
to once per window.

Issue 427 (2026-10-16) extended the same test: USERINFO, FINGER, SOURCE,
ERRMSG and an unknown tag are answered (at most two per peer, five in
total), DCC and an incoming ERRMSG NOTICE are not, `/ctcp bob VERSION`
shows the peer's NOTICE in the server log, and `/ping bob` gives one
`… reply from bob… ms` line only for the reply echoing the token (a wrong
token and a reply from another user are not measured). It passed against
Ergo 2.19.1 on 2026-10-16. Unit tests cover the token matching, timeout,
pending bound, pacing and request validation.

Manual check in the app, against a disposable local server with a raw
client as the peer: `PRIVMSG <me> :\x01VERSION\x01`, `…PING 123…`, `…TIME…` and
`…CLIENTINFO…` each get a NOTICE and a `CTCP … request from <peer>` line in
the server log; `PRIVMSG #chan :\x01VERSION\x01` shows
`… to #chan (not answered)` and gets nothing; ten quick requests get at
most five answers (two per sender) and one "Too many CTCP requests" line.
No GUI run was made for this change.

### CTCP AVATAR pictures by user mask (D058)

Unit tests cover the mask (host names, IPv4, IPv6, cloaks, ident marks,
case), the bounded cache, rejoining with the same mask without a lookup,
another nickname being asked afresh, forgetting on an empty answer, the
worker over a reconnect that shares the cache, the name table's bounds and
its use for earlier lines. Real server:
`crates/irc-core/tests/peer_avatar_interop.rs` (ignored by default) runs
CayenChat's connection against the pinned Ergo 2.19.1 from
`scripts/ergo-metadata-interop.sh`, with a raw bot that marks its realname
and answers CTCP AVATAR:

```sh
CAYENCHAT_INTEROP_IRC=127.0.0.1:PORT cargo test --locked -p cayenchat-irc-core --test peer_avatar_interop -- --ignored --nocapture
```

The picture arrives after the bot's first line (`PeerAvatar` follows the
`ChannelMessage`, which the application shows on that line); after the bot
quits and joins again under the same nick and username, `PeerAvatar` comes
with the JOIN and neither a WHO nor a query is sent; `bot_` is looked up
with a WHO. It passed on 2026-10-20.

### Native settings appearance checks (D019)

The regression tests in `ui::settings_theme` render macOS Sonoma, Windows 11,
Adwaita and KDE Breeze presets in light/dark modes on GPUI's test platform.
This validates mapping, rendering, input retention and click callbacks; it
is not native Windows/Linux runtime validation.

On each desktop, check the Connection, Appearance, Notifications, Image Upload
and Credential Storage tabs. Verify native fonts/fills, readable light/dark
text, input focus borders, TLS/SASL/certificate and notification check states,
password masking, save/connect/back behavior and large-font layout. Set the
app to Light while the OS is dark and vice versa; the explicit app choice must
win. Reopen settings after changing only the OS accent or font. Without a
working desktop portal the UI must remain interactive and fall back to the
platform preset or app colors. No data-model or authentication behavior changed.

Tab/Shift+Tab move between settings text fields and wrap (D020); Tab in a
chat draft still completes nicknames. Known limits: widgets are GPUI drawings,
not embedded OS controls; CayenChat's own buttons and selectors are not
focusable (switches, checkbox rows and sliders are, D107). New Windows/Linux native
reader behavior requires real desktop testing. System-only accent/font changes
are not watched continuously; reopening settings refreshes them.

### Server-confirmed sending checks (D036)

Unit tests: label uniqueness and size, labeled echo with a rewritten text,
ACK, error numeric, FAIL, labeled batch, unlabeled matching by target and
text, replayed history leaving a pending send untouched followed by a live
echo confirming it, self-messages, bounds, expiry and its next deadline
(`echo.rs`); CAP
requests and dependency order, legacy encodings, off (`cap.rs`); fake-server
flows for
labeled echo/batch/error, echo-only and no-echo servers; app confirm/fail and
duplicate handling; UI in-place confirmation, failure mark, disconnect with
pending messages. No live Ergo/soju run was made.

### User account tracking checks (D035)

Unit tests (`accounts.rs`): extended JOIN with account, with `*`, plain JOIN,
ACCOUNT login/change/logout, PART/KICK/QUIT/own PART cleanup, NICK with IRC
casemapping, republished member lists, WHOX (ISUPPORT gate, queue, token,
consumed reply, timeout), memory bounds. CAP request tests, a fake-server test
of the whole flow and of the feature being off, a UI test of the mirror and
WHOIS completion. No live Ergo/soju run was made.

`cargo clippy --workspace --all-targets` fails in `crates/app` tests on master itself.

### CHATHISTORY TARGETS checks (D034)

Unit tests (`history.rs`): reply parsing and batch framing, unknown/known and
case-duplicate peers, channel targets, invalid names, bounds (64 entries, 16
peers, queue), FAIL and timeout, both directions of direct-message lines.
Fake-server test: TARGETS → JOIN's LATEST → the direct message's LATEST →
`ChannelHistory` with no live events. UI test: quiet conversation creation,
overlap dropped, one notification only for the live line. Existing fixtures
now expect the TARGETS request after registration. No live Ergo/soju run was
made; `cargo clippy --workspace --all-targets` fails in `crates/app` tests on
master itself.

### account-tag checks (D033)

Unit tests: tag parsing (`*`, empty, absent), account changing between
messages, history lines with the tag, CAP request rule (with negotiation,
UTF-8 only), the UI metadata mapping and `ServicesAccount` bounds; the
`Message` size guard is now 104 bytes. `cargo clippy --workspace
--all-targets` fails in `crates/app` tests (`while let`) on master itself. No
live Ergo/soju run was made for this change.

### Real name and SETNAME checks (D032)

Unit and fake-server tests cover: default/explicit/marked wire realname,
`USER` registration, SETNAME accepted, without the capability, and rejected by
`FAIL SETNAME`, the CAP request rule, settings migration and persistence, and
the reconnect configuration. `cargo clippy --workspace --all-targets`
currently fails in `crates/app` tests (`while let` lint) on master itself,
unrelated to this change. No live Ergo/soju run was made for this change.

### X server loss (2026-10-06, issue #196)

Killing the Xvfb of a running session left the app at 100% CPU, repeating
"error while polling for X11 events" (166 GB of log in one case). The vendored
GPUI now stops its event loop on an X11 connection error, so the app quits
through its normal quit path (`vendor/gpui/PATCHES.md`).
`scripts/e2e/xserver_loss.py --app target/debug/cayenchat` starts a session,
kills only its Xvfb and asserts that the app exits and `app.log` stops
growing.

### Sleep and wake checks (2026-10-17, issue #437)

Automated: `cargo test -p cayenchat-irc-core alive` runs the connection check
against a local server (an answer keeps the connection and releases the
commands held meanwhile, silence disconnects after the deadline and reports
the held commands, overlapping requests send one `PING`, any line answers).
The wall-clock fallback is unit-tested in `ui/src/wake.rs` with a fake clock.
The OS notifications cannot be tested here.

QUIT before sleep (issue #445): `cargo test -p cayenchat-irc-core sleep` (the
QUIT carries the sleep message and a server that never closes cannot hold the
worker past 1 s), `cargo test -p cayenchat-ui wake` (a simulated sleep notice
then wake against local servers: both live servers are quit at once within the
limit, no retry is scheduled while asleep, only those are reconnected, a
manually disconnected server is untouched; the unannounced-sleep path is the
existing wake test) and `cargo test -p cayenchat-storage sleep_quit` (round
trip, blank in older files). By a person on each OS, with the Test Build and
a server whose log shows QUITs: suspend, check the server saw
`Quit: <sleep message>` before the machine went quiet (not a ping timeout);
resume and see the reconnect after about 3 s with the nickname and channel
status back; a manually disconnected server stays disconnected; on Linux also
that `systemd-inhibit --list` shows the CayenChat delay lock while running.
On macOS specifically: connect to a server, watch it from a second client
(another machine or a second nick), put the Mac to sleep from the Apple menu
and check the second client sees `Quit: <sleep message>` for the first, then
wake the Mac and check it reconnects after about 3 s; also idle-sleep once and
check the sleep is not refused or delayed by 30 s.

By a person, on each of macOS, Windows and Linux (GNOME or another desktop
with systemd-logind), with a Test Build connected to a real network and a
channel joined:

1. Suspend for a few seconds (or close the lid) and resume with the network
   back: nothing is disconnected or reconnected; typing works at once.
2. Suspend for several minutes (long enough for the server or router to drop
   idle sessions, ideally past the server's ping timeout) and resume: within
   about 20 s the server log shows the disconnect "No response from the server
   after waking from sleep." and then a reconnect with channels rejoined.
3. Resume with Wi-Fi off, turn it on after a minute: the app reconnects with
   the usual 3 to 30 s backoff, with no loop of reconnects while the network
   is back.
4. With two servers (one that survives, one that drops sessions), only the
   dropped one reconnects.
5. A server disconnected by the user stays disconnected after resume.

Report the OS and version, the desktop, the suspend length, the network, and
the connection diagnostics and server log lines around the wake-up (success
and failure alike). On Linux also say whether logind is in use; without it
the clock fallback notices the wake-up within about 5 s.

### Sleep without a QUIT (2026-10-30, issue #780)

A Mac that entered "Maintenance Sleep" (`pmset -g log`) showed "No response from
the server after waking from sleep." instead of a QUIT-and-reconnect, so the
wake went down the PING path of #437/#505 and not the `asleep` path of #445.
The cause is **not confirmed**: whether IOKit sent `kIOMessageSystemWillSleep`
for that sleep, whether registration had failed, or whether the UI missed the
notice cannot be told from the code. The change only makes the next case
readable and stops one wrong choice:

- On macOS the clock check slows to 60 s only when `IORegisterForSystemPower`
  was confirmed. A refused registration, a thread that ended, a thread that
  did not answer in 2 s, or a thread that could not start keep the 5 s
  check (only `Ok(true)` from `recv_timeout` counts). Before, all of these counted as native.
  The clock check still only finds a wake-up; it cannot send the QUIT after
  the fact.
- The connection's diagnostics (Overview) get lines stamped with the local
  time of the event and the connection generation: the sleep notice and what
  was done (`sending QUIT`, `closing without QUIT`, retry held, left alone for
  a manual disconnect or already asleep), whether the worker ended within the
  shared 1 s wait, and at the wake whether the connection was reconnected
  after its sleep QUIT (`asleep`) or checked with PING because no sleep notice
  had been handled. The stamp is when the UI handled the event, not the
  `server-time` of a message, so it separates the display time of a log line
  from when this machine did anything.
- The application log (`log::info`) has the OS side: the clock-check interval
  chosen and the IOKit registration result at start, each `CanSystemSleep` and
  `WillSleep` with whether the UI acknowledged within 1.5 s, and the
  notices reaching the UI task.

DarkWake (2026-10-31, issue #780): a Mac reconnected at 02:51, right after a
`DarkWake` (rtc/Maintenance) at 02:50:52 and four minutes before the next
Maintenance Sleep, with no person at the machine. A DarkWake moves the wall
clock like a full wake, so the clock check can report it; whether
`NSWorkspaceDidWakeNotification` also fires for a DarkWake is **not confirmed**.
The wake channel now carries its source (`WakeSource::Os` or `Clock`), shown in
the `Wake-up (connection #n, Os|Clock)` Overview line and in the application log
line `wake notice (…) received by the UI`, so the next report says which one
caused the reconnect. Behaviour was unchanged until that was known (a clock-only
wake must still be acted on, since it is the fallback for missed notices).

Result (2026-10-31, ~50 min test): three DarkWakes (05:30, 05:47, 06:04) each
produced `Wake-up (…, Clock)`; macOS sent no `NSWorkspaceDidWakeNotification`
for them, while the ordinary `Wake` (UserActivity) at 05:08 gave `Os`. The
first DarkWake reconnected the connection that the sleep QUIT had closed, the
Mac slept again without a sleep notice, and the next DarkWakes took the PING
path, whose 15 s timeout ran into the sleep. A first fix (#793) held a clock
jump while `CGDisplayIsAsleep` was true (`HeldJump`); it was removed by #808
(below).

#### macOS without the clock check (2026-10-31, issue #808)

`CGDisplayIsAsleep` is also true when only the display sleeps on a fully awake
Mac, so a missed `Os` notice there held the clock jump until someone lit the
screen. Rather than distinguish the two (an IOPMrootDomain capability read
was considered and not taken: unstable key, or SPI), macOS now has **no clock
check**: `install()` starts no `wake-clock` thread, and `HeldJump`,
`dark_wake()` and the CoreGraphics calls are gone. Other OSes keep the clock
check unchanged. On macOS a wake is `NSWorkspaceDidWakeNotification`
(`WakeSource::Os`) only, and a DarkWake reconnects nothing; a display-only
sleep changes nothing, and the existing PING/timeout/retry paths stay.

Accepted limitation: if macOS misses the `Os` notice at a real wake after a
sleep QUIT, nothing finds the wake-up, and the servers stay disconnected until
the user reconnects them or another existing path (retry, PING timeout) acts.
The ~50 min test saw `Os` for every user wake. If misses show up, add a check
when the window becomes active (not done).

By a person on a Mac: sleep, several DarkWakes (`pmset -g log`), then a user
wake. The Overview must show no `Wake-up` line for the DarkWakes and one
`Wake-up (…, Os)` line for the user wake, which reconnects once. With
`pmset displaysleepnow` on a connected Mac, the connection stays up.

Reading a report: a "Sleep notice" line before the sleep and then a reconnect
on wake is the #445 path working. No "Sleep notice" line and a "Wake-up …
checking the connection with PING" line means the UI never got the notice; the
application log then says whether IOKit sent `WillSleep` (and the UI was late
or gone) or sent nothing (the OS does not announce that kind of sleep to
this registration). Compare with `pmset -g log` for the sleep's reason.

The history part: the reconnect's CAP exchange is in the IRC protocol
diagnostics (`CAP LS`, `CAP REQ`, `CAP ACK` with `draft/chathistory` and
`batch`, then `CHATHISTORY LATEST` after the own JOIN). History is off by
default and a local bouncer may replay by itself; no `CHATHISTORY` there is
not a sleep defect by itself.

By a person on a Mac (not verifiable here): enable the protocol diagnostics,
connect, leave the Mac idle until a Maintenance Sleep happens (or run
`pmset sleepnow` and wake it for the ordinary case), then give the Overview and
Protocol diagnostics, the application log lines containing `IOKit` and
`wake`, and `pmset -g log | grep -E "Sleep|Wake"` for the period.
