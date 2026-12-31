#!/usr/bin/env bash
# Usage: stage.sh KEY OUT_DIR VERIFICATION MODULE_FILE...
#
# Copies backend modules (`libggml-<backend>[-<cpu variant>].so`)
# into OUT_DIR and writes OUT_DIR/manifest.json in the format the app checks
# before it loads anything (crates/translate/src/backends.rs): the key, and
# each module's file name and SHA-256. The llama.cpp MIT notice goes next to
# them. A set without a CPU module is refused: with the dynamic backends the
# CPU is a module too, and the app cannot translate without it.
#
# With STAGE_PACKAGE (a JSON object naming at least its "backend") the set is
# an add-on package instead: the one module of that backend and no other, and
# the object as the manifest's "package". STAGE_NOTICES names further licence
# files (one per line) to put beside the module and list.
#
# VERIFICATION is what was checked about the modules: same-build (made with
# the app that loads them), build-only,
# software-vulkan or real-gpu.
set -euo pipefail

[ "$#" -ge 4 ] || { echo "usage: stage.sh KEY OUT_DIR VERIFICATION MODULE_FILE..." >&2; exit 2; }
key=$1 out=$2 verification=$3
shift 3

here=$(cd "$(dirname "$0")" && pwd)
notice="$here/../../licenses/LLAMA-CPP-MIT.txt"
[[ $key =~ ^[A-Za-z0-9._:+/@,=\;-]+$ ]] || { echo "stage.sh: bad key" >&2; exit 2; }
case $verification in build-only | same-build | software-vulkan | real-gpu) ;; *) echo "stage.sh: bad verification '$verification'" >&2; exit 2 ;; esac
[ -f "$notice" ] || { echo "stage.sh: $notice is missing" >&2; exit 1; }
addon="" package=""
if [ -n "${STAGE_PACKAGE:-}" ]; then
  # jq on Windows ends its lines with CRLF.
  addon=$(jq -er '.backend | select(test("^[a-z0-9_]+$"))' <<<"$STAGE_PACKAGE" | tr -d '\r') \
    || { echo "stage.sh: STAGE_PACKAGE names no backend" >&2; exit 2; }
  package=$(jq -c . <<<"$STAGE_PACKAGE" | tr -d '\r')
  [ "$#" -eq 1 ] || { echo "stage.sh: an add-on set has one module" >&2; exit 1; }
fi

mkdir -p "$out"
entries=""
cpu=0
for module in "$@"; do
  [ -f "$module" ] && [ ! -L "$module" ] || { echo "stage.sh: $module is not a regular file" >&2; exit 1; }
  file=$(basename "$module")
  stem=${file%.*}
  stem=${stem#lib}
  [[ $stem == ggml-* ]] || { echo "stage.sh: $file is not a ggml backend module" >&2; exit 1; }
  backend=${stem#ggml-}
  backend=${backend%%-*}
  [[ $backend =~ ^[a-z0-9_]+$ ]] || { echo "stage.sh: no backend name in $file" >&2; exit 1; }
  [ -z "$addon" ] || [ "$stem" = "ggml-$addon" ] || { echo "stage.sh: $file is not the $addon module" >&2; exit 1; }
  [ "$backend" = cpu ] && cpu=1
  cp "$module" "$out/$file"
  entries+="${entries:+,}{\"backend\":\"$backend\",\"path\":\"$file\",\"sha256\":\"$("$here/sha256.sh" "$out/$file")\"}"
done
[ -n "$addon" ] || [ "$cpu" = 1 ] || { echo "stage.sh: no CPU module in the set" >&2; exit 1; }

cp "$notice" "$out/LICENSE-llama.cpp-MIT.txt"
notices='"LICENSE-llama.cpp-MIT.txt"'
while IFS= read -r extra; do
  [ -n "$extra" ] || continue
  file=$(basename "$extra")
  [[ $file =~ ^[A-Za-z0-9._-]+$ ]] || { echo "stage.sh: bad notice name '$file'" >&2; exit 1; }
  [ -f "$extra" ] || { echo "stage.sh: $extra is missing" >&2; exit 1; }
  cp "$extra" "$out/$file"
  notices+=",\"$file\""
done <<<"${STAGE_NOTICES:-}"
printf '{"schema":1,"key":"%s",%s"verification":"%s","notices":[%s],"modules":[%s]}\n' \
  "$key" "${package:+\"package\":$package,}" "$verification" "$notices" "$entries" > "$out/manifest.json"
