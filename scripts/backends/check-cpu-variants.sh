#!/usr/bin/env bash
# Usage: check-cpu-variants.sh DIR
#
# Checks that DIR has every CPU module the pinned llama.cpp builds for macOS
# (macos-cpu-variants.txt). A set without one of them would translate on some
# Macs and not on others.
set -euo pipefail
[ "$#" -eq 1 ] || { echo "usage: check-cpu-variants.sh DIR" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
while read -r variant; do
  [ -f "$1/libggml-cpu-$variant.so" ] || { echo "check-cpu-variants.sh: no $variant CPU module in $1" >&2; exit 1; }
done < "$here/macos-cpu-variants.txt"
