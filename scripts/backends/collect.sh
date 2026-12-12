#!/usr/bin/env bash
# Usage: collect.sh OUT_DIR KEY DEST
#
# Takes the dynamic backends of one build of the pinned binding (OUT_DIR is the
# `out_dir` cargo reports for llama-cpp-sys-2) into DEST: the shared libraries
# the app links against, as regular files named after their sonames, in
# DEST/lib, and the CPU modules (every variant) with manifest.json,
# checksums and the llama.cpp notice in DEST/backends. A build without a CPU
# module, or without the libraries, is an error: the package would not
# translate.
set -euo pipefail
[ "$#" -eq 3 ] || { echo "usage: collect.sh OUT_DIR KEY DEST" >&2; exit 2; }
out=$1 key=$2 dest=$3
here=$(cd "$(dirname "$0")" && pwd)

[ -d "$out/backends" ] && [ -d "$out/lib" ] || { echo "collect.sh: $out has no backends and lib" >&2; exit 1; }
shopt -s nullglob
modules=("$out"/backends/*ggml-cpu*.so "$out"/backends/*ggml-cpu*.dll "$out"/backends/*ggml-cpu*.dylib)
[ "${#modules[@]}" -gt 0 ] || { echo "collect.sh: no CPU module in $out/backends" >&2; exit 1; }
# Every module of the build (a GPU module here would come from the same build).
all=("$out"/backends/*ggml-*.so "$out"/backends/*ggml-*.dll "$out"/backends/*ggml-*.dylib)

rm -rf "$dest"
mkdir -p "$dest/lib"
for name in llama ggml ggml-base; do
  # The file the soname names (`libllama.so.1`, a link to the versioned real
  # file), copied as a regular file.
  sonamed=("$out"/lib/lib"$name".so.[0-9])
  [ "${#sonamed[@]}" -eq 1 ] || { echo "collect.sh: no unique lib$name soname in $out/lib" >&2; exit 1; }
  cp -L "${sonamed[0]}" "$dest/lib/$(basename "${sonamed[0]}")"
done
"$here/stage.sh" "$key" "$dest/backends" same-build "${all[@]}"
"$here/select.sh" "$key" "$dest/backends"
