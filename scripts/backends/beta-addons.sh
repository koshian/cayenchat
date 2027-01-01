#!/usr/bin/env bash
# Verify previous beta packages against the new regular .deb. Leave markers
# for publish-beta.sh and print the list to build as a JSON matrix.
set -euo pipefail
regular=$1 keep=$2
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$keep"
dpkg-deb -x "$regular" "$work/regular"
key=$(jq -er .key "$work/regular/usr/lib/cayenslate/backends/manifest.json")

# Only trust this repository's own release. Obtain the digest separately
# from the release API, then check the package's contents and full key.
reuse() {
  local name=$1 backend=$2 deb="cayenslate-linux-x86_64-$1.deb" digest root
  root="$work/$name"
  digest=$(jq -er --arg file "$deb" '.assets[] | select(.name == $file and .state == "uploaded") | .digest' "$work/assets") || return 1
  gh release download cayenslate-beta -D "$root" -p "$deb" -p "$deb.sha256" || return 1
  (cd "$root" && sha256sum "$deb" > computed && cmp computed "$deb.sha256") || return 1
  [ "$digest" = "sha256:$(cut -d' ' -f1 "$root/computed")" ] || return 1
  [ "$(dpkg-deb -f "$root/$deb" Package)" = "cayenslate-$name" ] || return 1
  [ "$(dpkg-deb -f "$root/$deb" Architecture)" = amd64 ] || return 1
  dpkg-deb -x "$root/$deb" "$root/pkg" || return 1
  "$here/check-addon.sh" "$key" "$root/pkg/usr/lib/cayenslate/backends.d/$backend" "$backend" || return 1
  touch "$keep/$deb" "$keep/$deb.sha256"
}

missing=()
gh api "repos/$GITHUB_REPOSITORY/releases/tags/cayenslate-beta" > "$work/assets" || echo '{}' > "$work/assets"
reuse cuda cuda >&2 || missing+=(cuda)
reuse rocm hip >&2 || missing+=(rocm)
jq -cn --args '$ARGS.positional' "${missing[@]}"
