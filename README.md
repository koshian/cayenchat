# CayenChat

[Japanese README](README.ja.md)

A compact native IRC desktop client written in Rust and GPUI, for macOS, Windows and Linux. A FreeBSD x86_64 build is published too, but it has not yet been confirmed on a real FreeBSD (see [FreeBSD](#freebsd)).

- Multiple servers at once, with per-server nickname, auto-join channels, TLS and SASL
- UTF-8, ISO-2022-JP, Shift_JIS and EUC-JP encodings
- Passwords kept in the OS credential store
- Image sharing through your own image hosting account (ImgBB)
- Japanese and English UI

![CayenChat on Linux: a channel log with avatars and an image preview, the member list and the channel tree](assets/screenshots/cayenchat-en.png)

| Without avatars | Reiwa mode |
|---|---|
| ![CayenChat with avatars turned off](assets/screenshots/cayenchat-en-noicon.png) | ![CayenChat in Reiwa mode, where each avatar spans two lines](assets/screenshots/cayenchat-en-reiwa.png) |

The four panes are the channel tree, the channel log, the combined log and the member list:

![The four panes of the CayenChat window, named: channel log, combined log, member list and channel tree](assets/screenshots/cayenchat-en-parts.png)

## Build and run

Requires Rust 1.88 or later.

```sh
cargo run --locked -p cayenchat-ui
```

On macOS, you can also build a development `.app` bundle:

```sh
sh scripts/bundle-macos.sh
open target/CayenChat.app
```

See [development requirements](spec/development.md) for platform prerequisites and checks.

## Usage

Add a server in the settings window that opens at startup (`Cmd+,` / `Ctrl+,`), then choose **Connect**. See [keyboard shortcuts and IRC commands](SHORTCUTS.md).

## Windows

The releases include `cayenchat-<version>-windows-x86_64.zip` and `cayenchat-<version>-windows-arm64.zip`. Unpack the whole ZIP and run `cayenchat.exe`; keep the files beside it (`locales/` and `webui/`).

The program needs the Microsoft Visual C++ runtime (`VCRUNTIME140.dll`, `MSVCP140.dll`; the x64 build also `VCRUNTIME140_1.dll`). Windows does not always include it; without it, starting the program fails with a message about a missing DLL. Install the latest "Microsoft Visual C++ Redistributable" for your architecture (x64 or ARM64) from [Microsoft's download page](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist). An older runtime may also be too old, so update it the same way.

A WinGet package (`Koshian.CayenChat`, which would install the runtime too) is being prepared and is not published yet; see [scripts/winget](scripts/winget/README.md).

## FreeBSD

The releases include `cayenchat-<version>-freebsd14-x86_64.pkg` and `cayenchat-<version>-freebsd15-x86_64.pkg` (the beta: `cayenchat-freebsd14-x86_64.pkg` and `cayenchat-freebsd15-x86_64.pkg`), one binary built for FreeBSD 14 on 14.4 and packaged for each release series. The packaging workflow installs them on 14.4 and 15.1 VMs and runs the program through argument parsing, but they have not been confirmed to work on a real FreeBSD machine, so please report what you find in an issue. They run on X11 only.

Download the file for your FreeBSD version and install it as root. `pkg` installs the libraries it needs; you also need a Vulkan driver for your GPU:

```sh
pkg install ./cayenchat-<version>-freebsd14-x86_64.pkg
```

A newer file installed the same way upgrades it, and `pkg delete cayenchat` removes it; your settings and logs stay. `libheif` (HEIC conversion for uploads) and the file chooser below are optional. A Test Build is the package `cayenchat-test`, which cannot be installed beside `cayenchat`.

## Cayenslate

Cayenslate is the translator of CayenChat as a program of its own, with its own releases: the tags are `cayenslate-v<version>` (CayenChat's are `v<version>`) and the files `cayenslate-<version>-linux-x86_64.deb`, `-windows-x86_64.zip`, `-windows-arm64.zip`, `-macos-arm64.zip` (`Cayenslate.app`), `-freebsd14-x86_64.pkg` and `-freebsd15-x86_64.pkg`. Find them in the [Cayenslate releases](https://github.com/koshian/cayenchat/releases?q=cayenslate). The `cayenslate-beta` release there is a test version, updated at most once a day. It has its own version and settings, can be installed, updated and removed beside CayenChat, and shares with it only the translation daemon's socket and the downloaded models. It has no About window or in-app version display yet; third-party license notices are included in the packages. The Linux, Windows and FreeBSD x86_64 packages can also translate on an NVIDIA, AMD or Intel GPU through Vulkan: choose it in the settings (the CPU is the default) and install the GPU driver. Windows ARM64 uses the CPU, and macOS uses Metal. A vendor's own GPU module (AMD ROCm/HIP or NVIDIA CUDA on Linux x86_64, not run on real hardware) is a separate add-on package: see the [GPU add-on guide](CAYENSLATE_GPU_ADDONS.md) for what there is and how to install and remove it. Its releases are never marked "latest", which stays CayenChat's. See [packaging and releasing Cayenslate](spec/development.md).

CayenChat's packages contain no translation engine: the experimental translation in CayenChat needs Cayenslate, installed and started once.

On FreeBSD, install the file for your version as root with `pkg install ./cayenslate-<version>-freebsd14-x86_64.pkg` (`pkg delete cayenslate` removes it). If CayenChat is installed, update it first: its older FreeBSD packages also own `/usr/local/bin/cayenslate`, and `cayenslate` is now Cayenslate's command alone (CayenChat's is `cayenchat translate`). A Test Build is the package `cayenslate-test`, which cannot be installed beside `cayenslate`. The window needs X11 and a Vulkan driver. The command needs neither for CPU translation.

CI checks installation and startup on FreeBSD 14.4 and 15.1 VMs. A beta user [reported successful Vulkan translation](https://github.com/koshian/cayenchat/issues/2096) with Cayenslate `aa17b49` on FreeBSD 15.2-RELEASE using a Radeon R9 280X (3 GB VRAM). The report covers translation only. We welcome [reports](https://github.com/koshian/cayenchat/issues) on the GUI and other GPU and driver combinations.

On macOS and Windows, turning on "Translate from other apps" and then "Keep it on while Cayenslate is not running" (Settings, "Other apps"; off by default) keeps only a small helper watching after you close Cayenslate and from login on. Turn the same switch off to remove it, before you delete or move Cayenslate (on Windows, before you update it too). On macOS, move a downloaded Cayenslate to Applications before turning it on. If you deleted it first, delete `~/Library/LaunchAgents/com.cayenchat.cayenslate.copy-helper.plist` on macOS, or remove the `Cayenslate` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` on Windows.

## File choosers on Linux and FreeBSD

The system's chooser for files, folders and save destinations needs all of:

- a D-Bus session bus
- XDG Desktop Portal (`xdg-desktop-portal`)
- a portal backend with a file chooser (such as `xdg-desktop-portal-gtk`, `-gnome`, `-kde` or `-lxqt`; `xdg-desktop-portal-wlr` alone has none)

GNOME and KDE normally provide them. With a lightweight window manager, installing the packages may not be enough: the session bus has to be started too (for example by starting the window manager from `dbus-run-session`). The `.deb` recommends the portal and a backend.

Where the chooser cannot be opened, a dialog to type the path opens instead. A backend that fails, however, counts as a cancellation, so nothing may appear ([#1344](https://github.com/koshian/cayenchat/issues/1344)).

## Tips

- **Avatars through Tiarra, or on ISO-2022-JP servers (peer avatars).** KVIrc's mark for "has an avatar" cannot survive ISO-2022-JP, so on those servers CayenChat adds an invisible mark (control codes that other clients do not display) to the start of the real name instead, from the next connection. There is no switch for it. CayenChat clients that see the mark ask you for your avatar; KVIrc does not recognize it.
  Through a bouncer (Tiarra, soju and so on), on a server of any encoding, the mark CayenChat adds (KVIrc's on UTF-8 and similar, the invisible one on ISO-2022-JP) does not reach the server, because the bouncer sends its own real name for that network. Write a mark that fits the network's encoding in the bouncer's real name for it. See [Bouncer setup](https://github.com/koshian/cayenchat/wiki/Bouncer-setup) on the wiki for how. See [D025](spec/decisions.md) and [D057](spec/decisions.md).

## WebUI

In a desktop package, go to **Settings → Experimental → WebUI**, turn on **Enable the local WebUI** and click **Open in browser**. You can read conversations on your current connections. Sending messages and changing settings are disabled. No separate daemon is needed.

The WebUI is off by default. When enabled it listens on the IPv4 and IPv6 loopback addresses without authentication. Other users and programs on the same computer that can reach the port can also read conversations.

## Headless operation

`cayenchatd` runs CayenChat without a desktop, keeps the conversation logs and serves the read-only WebUI (for a NAS or VPS). See [Headless operation](HEADLESS.md).

The [Ruby terminal client](examples/ruby/README.md) is an interactive source example using the same Rust core through the `ffi` gem.

## Conversation logs

Saving conversations to files is off by default. In the Application settings, turn on channel conversations and, separately, private conversations (they are written to your disk too), and choose the folder (by default `CayenChat/logs` in your data directory). CayenChat appends one UTF-8 text file per conversation and day, `<folder>/<server>/channels/<channel>/<date>.log` and `<folder>/<server>/private/<nick>/<date>.log`, each line being `time`, `kind` (`msg`, `action`, `notice`, `join`, `part`, `quit`, `nick`, `kick`, `topic`, `mode`), `nick` and `text` separated by tabs. Of mode changes only operator and voice changes (`+o nick`) are saved; keys, bans and other modes are not. Passwords, the server log and history fetched from the server are never saved. Turning a log off stops writing and keeps the files. The format is specified in [D044](spec/decisions.md).

## Customizing UI text

CayenChat loads the packaged `locales/ja.json` and `locales/en.json` at runtime. Edit these files to customize or override UI text locally. If the external files are missing, CayenChat falls back to the catalogs embedded in the executable.

## Documentation

See [GPUI downstream fixes and extensions](vendor/README.md#gpui-downstream-fixes-and-extensions) for keyboard navigation, IME, clipboard and window behavior in GPUI, GPUI Kit and XIM. Each entry links to the patch notes for the affected crate.

The specifications under [`spec/`](spec/) are authoritative; start with [architecture](spec/architecture.md) and [feature parity](spec/feature-parity.md). To run the tests and view their coverage, see [How to test](HOW_TO_TEST.md). To retake Linux, macOS or Windows screenshots, see the [screenshot capture guide](scripts/screenshots/README.md).

## Privacy

CayenChat has no account system, advertising, analytics, or telemetry; see the [privacy policy](PRIVACY.md) for what stays on your device and what is sent to the servers and services you configure.

## License

- The [GPUI-free core crates](spec/architecture.md#license-boundary-d042) use the [Mozilla Public License 2.0](licenses/MPL-2.0.txt). Anyone may build and publish their own user interface on them. MPL-2.0 also covers the Rust FFI example in `crates/headless` and the [Ruby binding, terminal client and tests](examples/ruby/) (`*.rb`).
- The GPUI applications and components, including the WebUI, use [GPL version 3 only](LICENSE). This also applies to other files without a separate license. The GPUI code adapted in `crates/ui-common/src/input/text_input.rs` retains its Apache-2.0 notice.
- Vendored and third-party dependencies keep their own licenses ([notices](THIRD_PARTY_NOTICES.md)).

The source code is available at <https://github.com/koshian/cayenchat>. Releases up to 0.9.x were published under GPL version 3 only. See [CONTRIBUTING](CONTRIBUTING.md) for how contributions are licensed.
