#!/usr/bin/env bash
# Usage: collect-build.sh MESSAGES KEY DEST
#
# Collects the backends of the build whose `cargo build
# --message-format=json-render-diagnostics` output is MESSAGES, with the
# collector of this OS (collect.sh or collect-windows.ps1). The output
# directory comes from those messages, so it does not depend on Cargo's layout.
set -euo pipefail
[ "$#" -eq 3 ] || { echo "usage: collect-build.sh MESSAGES KEY DEST" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
out=$(jq -rs '[.[] | select(.reason == "build-script-executed" and (.package_id | test("llama-cpp-sys-2"))) | .out_dir] | last // empty' "$1")
out=${out%$'\r'}
[ -n "$out" ] || { echo "collect-build.sh: no llama-cpp-sys-2 build output" >&2; exit 1; }
case $(uname -s) in
  MINGW* | MSYS*) pwsh -NoProfile -File "$here/collect-windows.ps1" "$out" "$2" "$3" ;;
  *) "$here/collect.sh" "$out" "$2" "$3" ;;
esac
