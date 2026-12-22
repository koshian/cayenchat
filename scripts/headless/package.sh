#!/usr/bin/env bash
# Builds the headless daemon and the WebUI it serves and lays them out as they
# are distributed:
#
#   scripts/headless/package.sh DIR [PROFILE] [PREBUILT_WEBUI]
#
# DIR must not exist yet; PROFILE is the Cargo profile (default: release).
# Needs the wasm32-unknown-unknown target and the wasm-bindgen-cli of the
# version in Cargo.lock.
set -euo pipefail

if [ $# -lt 1 ]; then
  echo "usage: $0 DIR [PROFILE] [PREBUILT_WEBUI]" >&2
  exit 2
fi
out=$1
profile=${2:-release}
root=$(cd "$(dirname "$0")/../.." && pwd)
if [ -e "$out" ]; then
  echo "$out already exists" >&2
  exit 1
fi

if [ -n "${3:-}" ]; then
  mkdir -p "$out"
  cp -R "$3" "$out/webui"
else
  "$root/scripts/webui/package.sh" "$out/webui" "$profile"
fi

manifest="$root/Cargo.toml"
cargo build --manifest-path "$manifest" --profile "$profile" --locked -p cayenchat-headless
target=$(cargo metadata --manifest-path "$manifest" --format-version 1 --no-deps |
  sed 's/.*"target_directory":"\([^"]*\)".*/\1/')
built=$profile
[ "$profile" = dev ] && built=debug

mkdir -p "$out/licenses"
cp "$target/$built/cayenchatd" "$out/"
cp "$root/HEADLESS.md" "$root/HEADLESS.ja.md" "$root/LICENSE" \
  "$root/THIRD_PARTY_NOTICES.md" "$root/assets/headless/cayenchatd.service" "$out/"
cp "$root"/licenses/* "$out/licenses/"
mv "$out/webui/IBMPlexSans-OFL.txt" "$out/licenses/"
