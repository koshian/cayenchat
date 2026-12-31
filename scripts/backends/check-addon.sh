#!/usr/bin/env bash
# Usage: check-addon.sh KEY DIR BACKEND -> checks an add-on set as it is to be
# shipped: what select.sh checks (the key of the regular package it is for,
# checksums, only the backend's own module), and that DIR holds nothing its
# manifest does not list (no SDK or runtime library, model or other module).
set -euo pipefail
[ "$#" -eq 3 ] || { echo "usage: check-addon.sh KEY DIR BACKEND" >&2; exit 2; }
key=$1 dir=$2 backend=$3
here=$(cd "$(dirname "$0")" && pwd)

case $backend in cuda | hip) ;; *) echo "check-addon.sh: no add-on backend '$backend'" >&2; exit 2 ;; esac
"$here/select.sh" "$key" "$dir" "$backend"
[ "$(jq -r '.package.backend' "$dir/manifest.json" | tr -d '\r')" = "$backend" ] \
  || { echo "check-addon.sh: the manifest has no package of $backend" >&2; exit 1; }
listed=$(jq -r '"manifest.json", .notices[], .modules[].path' "$dir/manifest.json" | tr -d '\r' | LC_ALL=C sort)
found=$(cd "$dir" && find . -mindepth 1 | sed 's|^\./||' | LC_ALL=C sort)
[ "$found" = "$listed" ] || {
  echo "check-addon.sh: the files of $dir are not those of its manifest:" >&2
  diff <(echo "$listed") <(echo "$found") >&2 || true
  exit 1
}
