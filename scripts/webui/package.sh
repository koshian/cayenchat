#!/usr/bin/env bash
# Build the browser files shared by the desktop packages and cayenchatd.
# Usage: scripts/webui/package.sh DIR [PROFILE]
set -euo pipefail

if [ $# -lt 1 ]; then
  echo "usage: $0 DIR [PROFILE]" >&2
  exit 2
fi
out=$1
profile=${2:-release}
root=$(cd "$(dirname "$0")/../.." && pwd)
if [ -e "$out" ]; then
  echo "$out already exists" >&2
  exit 1
fi

wanted=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print; exit }' "$root/Cargo.lock")
found=$(wasm-bindgen --version 2>/dev/null | awk '{ print $2 }' || true)
if [ "$found" != "$wanted" ]; then
  echo "wasm-bindgen-cli $wanted is needed (found: ${found:-none}):" >&2
  echo "  cargo install wasm-bindgen-cli --version $wanted --locked" >&2
  exit 1
fi

manifest="$root/Cargo.toml"
cargo build --manifest-path "$manifest" --profile "$profile" --locked \
  --target wasm32-unknown-unknown -p cayenchat-webui --lib
target=$(cargo metadata --manifest-path "$manifest" --format-version 1 --no-deps |
  sed 's/.*"target_directory":"\([^"]*\)".*/\1/')
built=$profile
[ "$profile" = dev ] && built=debug

mkdir -p "$out/pkg"
cp "$root/crates/webui/web/index.html" "$out/"
wasm-bindgen --target web --no-typescript --out-dir "$out/pkg" \
  "$target/wasm32-unknown-unknown/$built/cayenchat_webui.wasm"
# The font built into the WebUI.
cp "$root/crates/webui/assets/OFL.txt" "$out/IBMPlexSans-OFL.txt"
