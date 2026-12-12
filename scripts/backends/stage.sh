#!/usr/bin/env bash
# Usage: stage.sh KEY OUT_DIR VERIFICATION MODULE_FILE...
#
# Copies backend modules (`[lib]ggml-<backend>[-<cpu variant>].<so|dll|dylib>`)
# into OUT_DIR and writes OUT_DIR/manifest.json in the format the app checks
# before it loads anything (crates/translate/src/backends.rs): the key, and
# each module's file name and SHA-256. The llama.cpp MIT notice goes next to
# them. A set without a CPU module is refused: with the dynamic backends the
# CPU is a module too, and the app cannot translate without it.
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

sha256() {
  if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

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
  [ "$backend" = cpu ] && cpu=1
  cp "$module" "$out/$file"
  entries+="${entries:+,}{\"backend\":\"$backend\",\"path\":\"$file\",\"sha256\":\"$(sha256 "$out/$file")\"}"
done
[ "$cpu" = 1 ] || { echo "stage.sh: no CPU module in the set" >&2; exit 1; }

cp "$notice" "$out/LICENSE-llama.cpp-MIT.txt"
printf '{"schema":1,"key":"%s","verification":"%s","notices":["LICENSE-llama.cpp-MIT.txt"],"modules":[%s]}\n' \
  "$key" "$verification" "$entries" > "$out/manifest.json"
