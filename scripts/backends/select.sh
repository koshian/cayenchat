#!/usr/bin/env bash
# Usage: select.sh KEY DIR
#
# Decides whether the stored modules in DIR (a downloaded artifact) may be
# reused for KEY: succeeds only when the manifest's key is exactly KEY, it has
# a CPU module, and every listed file has the listed SHA-256. Otherwise the
# modules have to be built again. Run before anything of DIR is used.
set -euo pipefail

[ "$#" -eq 2 ] || { echo "usage: select.sh KEY DIR" >&2; exit 2; }
key=$1 dir=$2
manifest="$dir/manifest.json"
[ -f "$manifest" ] && [ ! -L "$manifest" ] || { echo "no manifest" >&2; exit 1; }

[ "$(jq -r '.schema' "$manifest")" = 1 ] || { echo "unsupported schema" >&2; exit 1; }
[ "$(jq -r '.key' "$manifest")" = "$key" ] || { echo "key differs" >&2; exit 1; }
jq -e '[.modules[].backend] | index("cpu")' "$manifest" >/dev/null || { echo "no CPU module" >&2; exit 1; }

while IFS=$'\t' read -r path sha; do
  [[ $path =~ ^[A-Za-z0-9._-]+$ && $path != .* ]] || { echo "bad path $path" >&2; exit 1; }
  file="$dir/$path"
  [ -f "$file" ] && [ ! -L "$file" ] || { echo "$path is missing" >&2; exit 1; }
  if command -v sha256sum >/dev/null; then actual=$(sha256sum "$file" | cut -d' ' -f1); else actual=$(shasum -a 256 "$file" | cut -d' ' -f1); fi
  [ "$actual" = "$sha" ] || { echo "$path does not match its checksum" >&2; exit 1; }
done < <(jq -r '.modules[] | [.path, .sha256] | @tsv' "$manifest")
