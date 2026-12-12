#!/usr/bin/env bash
# Usage: cmake-args.sh -> prints the CMake -D arguments (one per line) and, with
# `--key`, the SHA-256 of the option list. One list (cmake-options.txt) feeds
# both the CMake configure step and the compatibility key, so a changed option
# changes the key and a stored set of another configuration is never reused.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
list="$here/cmake-options.txt"
if [ "${1:-}" = --key ]; then
  if command -v sha256sum >/dev/null; then sha256sum "$list" | cut -d' ' -f1; else shasum -a 256 "$list" | cut -d' ' -f1; fi
else
  sed 's/^/-D/' "$list"
fi
