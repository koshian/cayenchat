# Third-party notices

The application uses [GPUI](https://github.com/zed-industries/zed) through the
`gpui-pre` 0.3.12 and `gpui-pre-platform` 0.3.12 crates of GPUI Kit (Cargo
dependencies, Copyright Zed Industries, licensed under Apache License 2.0).
CayenChat's patches to GPUI 0.3.12 are in `vendor/gpui-pre*` (see each
`PATCHES.md`); the older GPUI 0.2.2 copy was removed (#1144) and remains in
Git history. In addition,
`crates/ui-common/src/input/text_input.rs` adapts its
[text input example](https://docs.rs/crate/gpui/0.2.2/source/examples/input.rs)
and remains under Apache License 2.0. The license is retained in
`licenses/GPUI-APACHE-2.0.txt`.
Modifications cover styling, focus, scoped shortcuts, line-break normalization,
and IME selection offsets. No LimeChat implementation code is included.

The IRC line parser and codec are [`irc-proto` 1.1.0](https://github.com/aatxe/irc),
from the `irc` project, licensed under MPL-2.0. A copy with local changes is in
`vendor/irc-proto` (see `vendor/README.md`); no source code from it is copied into
this project's crates. The license is retained in `licenses/IRC-MPL-2.0.md`.
Include the dependency's required license and source availability materials when
preparing a distributable binary.

Settings appearance uses [native-theme and native-theme-gpui 0.7.1](https://github.com/tiborgats/native-theme)
(MIT OR Apache-2.0 OR 0BSD) and [gpui-component 0.9.1](https://github.com/longbridge/gpui-component)
(Apache-2.0). They are Cargo dependencies, used unpatched (native-theme 0.7.1
reads Windows fonts at 96 DPI itself, so the patched copy of 0.5.7 in
`vendor/native-theme` is gone), under the 0BSD option of the native-theme
license. Include their license notices and those of their transitive
dependencies when preparing a distributable binary.

AVIF previews decode with [rav1d 1.1.0](https://github.com/memorysafety/rav1d), the
Rust port of [dav1d](https://code.videolan.org/videolan/dav1d), licensed under the
BSD 2-Clause License (Copyright the dav1d and rav1d authors), and read the container
with [mp4parse](https://github.com/mozilla/mp4parse-rust) (MPL-2.0). Both are Cargo
dependencies and no C code is built. rav1d is used as a patched copy in `vendor/rav1d`
(see its `PATCHES.md`); its license text is kept there as `COPYING`.

On Linux and FreeBSD, D-Bus is spoken with [zbus 5.19.0](https://github.com/z-galaxy/zbus),
licensed under the MIT License. It is used as a patched copy in `vendor/zbus`
(see its `PATCHES.md`); its license text is kept there as `LICENSE`.

UI icons in `assets/icons/ui/` are individual SVG files copied from
[Lucide](https://github.com/lucide-icons/lucide), licensed under the ISC License;
icons derived from Feather (including `link` and `external-link`) are
additionally under the MIT License. The upstream LICENSE, with both texts, is
retained verbatim in `licenses/LUCIDE-ISC.txt`; the icons in use are listed in
`assets/icons/ui/README.md`.

Cayenslate's app icon (`assets/icons/cayenslate.svg` and the images generated
from it, in every Cayenslate package) includes the glyph of Lucide's
`languages` icon, under the ISC License (`licenses/LUCIDE-ISC.txt`). This icon
is not among those derived from Feather.

The experimental translation (in every Cayenslate package, run by the daemon
`cayenslated`) links [llama.cpp](https://github.com/ggml-org/llama.cpp) through
the `llama-cpp-2` and `llama-cpp-sys-2` crates, which compile it. llama.cpp is
licensed under the MIT License, Copyright (c) 2023-2026 The ggml authors; its
LICENSE is retained verbatim in `licenses/LLAMA-CPP-MIT.txt`. CayenChat's
packages contain neither the daemon nor llama.cpp.

Cayenslate's Linux, Windows and FreeBSD x86_64 packages also have llama.cpp's
Vulkan backend as a module, built with
[Vulkan-Headers](https://github.com/KhronosGroup/Vulkan-Headers) and
[SPIRV-Headers](https://github.com/KhronosGroup/SPIRV-Headers), Copyright The
Khronos Group Inc., under the MIT License
(`licenses/KHRONOS-VULKAN-MIT.txt`). No Vulkan loader or GPU driver is
distributed.

## Dependency crates in distributed binaries

The license texts and copyright notices of every Rust crate linked into a
distributed binary, including the transitive ones above, are collected in
`THIRD_PARTY_LICENSES.html`. The package workflow generates it with
`cargo about` (configured by `about.toml` and `about.hbs`) and puts it next to
this file in every package. It is not committed to the repository.

## System libraries loaded at run time

CayenChat does not bundle the libraries below. On Linux and FreeBSD it uses the
system's copies, when they are installed, to convert HEIC/HEIF images for upload:

- [libheif](https://github.com/strukturag/libheif), licensed under the GNU
  Lesser General Public License, version 3 or later. CayenChat loads it.
- [libde265](https://github.com/strukturag/libde265), licensed under the GNU
  Lesser General Public License, version 3 or later. libheif uses it, directly
  or as a plugin, as its HEVC decoder.

## BudouX Japanese model

`crates/model/data/budoux-ja-v0.9.3.json` is `budoux/models/ja.json` from
[BudouX v0.9.3](https://github.com/google/budoux/releases/tag/v0.9.3),
Copyright 2021 Google LLC, licensed under Apache License 2.0
(`licenses/BUDOUX-APACHE-2.0.txt`). It is embedded unchanged;
`crates/model/src/phrase.rs` is our own implementation of its scoring.
