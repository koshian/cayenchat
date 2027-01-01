#!/usr/bin/env bash
# Tests generate.sh offline: a canned SHA256SUMS and release date stand in for
# the download and the GitHub API.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
mkdir -p "$ROOT/target/tmp"
WORK="$(mktemp -d "$ROOT/target/tmp/winget-test.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
FAILED=0
fail() { echo "FAIL: $*"; FAILED=1; }

X="$(printf 'a%.0s' $(seq 64))"
A="$(printf 'b%.0s' $(seq 64))"
printf '%s  cayenchat-1.2.0-windows-x86_64.zip\n%s  cayenchat-1.2.0-windows-arm64.zip\n' "$X" "$A" > "$WORK/SUMS"
export CAYENCHAT_SUMS_FILE="$WORK/SUMS" RELEASE_DATE=2026-01-02

gen() { "$HERE/generate.sh" "$@" >/dev/null 2>&1; }
if ! gen 1.2.0 "$WORK/out" 14.52.37029.0; then fail "normal generation"; fi
M="$WORK/out/manifests/k/Koshian/CayenChat/1.2.0/Koshian.CayenChat.installer.yaml"
[ -f "$M" ] || { fail "installer manifest missing"; exit 1; }

check() { grep -q -- "$2" "$M" || fail "$1 ($2)"; }
check "x64 URL" "InstallerUrl: https://github.com/koshian/cayenchat/releases/download/v1.2.0/cayenchat-1.2.0-windows-x86_64.zip"
check "arm64 URL" "InstallerUrl: https://github.com/koshian/cayenchat/releases/download/v1.2.0/cayenchat-1.2.0-windows-arm64.zip"
check "x64 hash" "InstallerSha256: ${X^^}"
check "arm64 hash" "InstallerSha256: ${A^^}"
check "x64 dependency" "PackageIdentifier: Microsoft.VCRedist.2015+.x64"
check "arm64 dependency" "PackageIdentifier: Microsoft.VCRedist.2015+.arm64"
check "alias" "PortableCommandAlias: cayenchat"
check "schema" "ManifestVersion: 1[.]28[.]0$"
check "date" "ReleaseDate: 2026-01-02"
[ "$(grep -c 'MinimumVersion: 14.52.37029.0' "$M")" = 2 ] || fail "MinimumVersion on both architectures"
L="$WORK/out/manifests/k/Koshian/CayenChat/1.2.0/Koshian.CayenChat.locale.en-US.yaml"
grep -q '^PrivacyUrl: https://github.com/koshian/cayenchat/blob/master/PRIVACY.md$' "$L" || fail "PrivacyUrl in locale manifest"
if grep -q '^ *Scope:' "$M"; then fail "Scope must be absent for a portable installer"; fi

if gen 1.2.0 "$WORK/o2"; then fail "missing MIN_VCREDIST accepted"; fi
if gen 1.2.0 "$WORK/o3" 14.52; then fail "malformed MIN_VCREDIST accepted"; fi
if gen 1.3.0-beta.1 "$WORK/o4" 14.52.37029.0; then fail "pre-release accepted"; fi
if gen beta "$WORK/o5" 14.52.37029.0; then fail "beta accepted"; fi

# API failure: a stub curl that always fails stands in for the GitHub API, so
# generation must still succeed and the optional field must be left out.
mkdir "$WORK/bin"
printf '#!/bin/sh\nexit 22\n' > "$WORK/bin/curl"
chmod +x "$WORK/bin/curl"
if ! RELEASE_DATE= PATH="$WORK/bin:$PATH" gen 1.2.0 "$WORK/o6" 14.52.37029.0; then
  fail "generation must succeed when the release date cannot be fetched"
fi
M6="$WORK/o6/manifests/k/Koshian/CayenChat/1.2.0/Koshian.CayenChat.installer.yaml"
if [ ! -f "$M6" ]; then
  fail "installer manifest missing without a release date"
elif grep -q 'ReleaseDate:' "$M6"; then
  fail "ReleaseDate written although the API failed"
fi

[ "$FAILED" = 0 ] && echo "winget generate tests passed"
exit "$FAILED"
