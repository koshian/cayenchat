#!/usr/bin/env bash
# Usage: collect.sh OUT_DIR KEY DEST
#
# Takes the dynamic backends of one build of the pinned binding (OUT_DIR is the
# `out_dir` cargo reports for llama-cpp-sys-2) into DEST: the shared libraries
# the app links against, as regular files named after their sonames, in
# DEST/lib, and the backend modules (every CPU variant) with manifest.json,
# checksums and the llama.cpp notice in DEST/backends. A build without one of
# the CPU variants of its platform (check-cpu-variants.sh), or without the
# libraries, is an error: the package would not translate, or not on every
# CPU. A macOS build (`.dylib` libraries) must also have the Metal module, and
# on macOS every binary is signed before its checksum is taken, since signing
# changes the file.
set -euo pipefail
[ "$#" -eq 3 ] || { echo "usage: collect.sh OUT_DIR KEY DEST" >&2; exit 2; }
out=$1 key=$2 dest=$3
here=$(cd "$(dirname "$0")" && pwd)

[ -d "$out/backends" ] && [ -d "$out/lib" ] || { echo "collect.sh: $out has no backends and lib" >&2; exit 1; }
shopt -s nullglob
# Every module of the build (a GPU module here would come from the same build).
all=("$out"/backends/*ggml-*.so)
# The modules are `.so` files on macOS too; only the libraries are `.dylib`.
dylibs=("$out"/lib/*.dylib)
macos=0
platform=linux-x86_64
if [ "${#dylibs[@]}" -gt 0 ]; then
  macos=1
  platform=macos
  [ -f "$out/backends/libggml-metal.so" ] || { echo "collect.sh: no Metal module in $out/backends" >&2; exit 1; }
fi
"$here/check-cpu-variants.sh" "$platform" "$out/backends"

sign() { # FILE... -> ad-hoc signatures, like the app bundle's
  if [ "$(uname -s)" = Darwin ]; then
    codesign --force --sign - "$@"
  fi
}

rm -rf "$dest"
mkdir -p "$dest/lib"
for name in llama ggml ggml-base; do
  # The file the soname names (`libllama.so.1` or `libllama.1.dylib`, a link to
  # the versioned real file), copied as a regular file.
  if [ "$macos" = 1 ]; then
    sonamed=("$out"/lib/lib"$name".[0-9].dylib)
  else
    sonamed=("$out"/lib/lib"$name".so.[0-9])
  fi
  [ "${#sonamed[@]}" -eq 1 ] || { echo "collect.sh: no unique lib$name soname in $out/lib" >&2; exit 1; }
  library="$dest/lib/$(basename "${sonamed[0]}")"
  cp -L "${sonamed[0]}" "$library"
  sign "$library"
done
mkdir -p "$dest/signed"
cp "${all[@]}" "$dest/signed/"
sign "$dest"/signed/*.so
"$here/stage.sh" "$key" "$dest/backends" same-build "$dest"/signed/*.so
rm -rf "$dest/signed"
"$here/select.sh" "$key" "$dest/backends"
