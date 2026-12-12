#!/usr/bin/env bash
# Usage: check-cpu-variants.sh macos|linux-x86_64 DIR
#
# Checks that DIR has every CPU module the pinned llama.cpp builds for the
# platform (PLATFORM-cpu-variants.txt). A set without one of them would
# translate on some processors and not on others. Update the lists with
# llama.cpp.
set -euo pipefail
[ "$#" -eq 2 ] || { echo "usage: check-cpu-variants.sh macos|linux-x86_64 DIR" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
while read -r variant; do
  [ -f "$2/libggml-cpu-$variant.so" ] || { echo "check-cpu-variants.sh: no $variant CPU module in $2" >&2; exit 1; }
done < "$here/$1-cpu-variants.txt"
