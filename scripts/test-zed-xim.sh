#!/usr/bin/env bash
# Runs the tests of vendor/zed-xim with its x11rb client and server and its
# xlib client, under Xvfb (needs xvfb-run). The copy is not a workspace member,
# so `cargo test -p zed-xim` cannot enable features and leaves `x11rb.rs` and
# `xlib.rs` out. This builds a scratch copy under target/tmp with an empty
# [workspace], starting from the workspace's Cargo.lock so the versions are the
# app's (x11-dl, which the app does not use, is resolved here).
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$root/target/tmp/zed-xim-test
rm -rf "$tmp"
mkdir -p "$tmp"
cp -r "$root/vendor/zed-xim" "$tmp/zed-xim"
printf '\n[workspace]\n' >>"$tmp/zed-xim/Cargo.toml"
cp "$root/Cargo.lock" "$tmp/zed-xim/Cargo.lock"
cd "$tmp/zed-xim"
export CARGO_TARGET_DIR=$root/target/tmp/zed-xim-target
xvfb-run -a cargo test --features x11rb-client,x11rb-server,xlib-client
