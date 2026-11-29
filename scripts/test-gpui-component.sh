#!/usr/bin/env bash
# Runs the settings tests of vendor/gpui-component (src/setting/tests.rs).
# The copy is not a workspace member (its dev-dependencies are not vendored),
# so `cargo test -p gpui-component` does not run. This builds a scratch copy
# under target/tmp with an empty [workspace] and the workspace's patches, and
# stubs the files that other tests of the crate include from upstream's tree.
# Extra arguments go to the test binary's filter, default `setting::`.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$root/target/tmp/gpui-component-test
rm -rf "$tmp"
mkdir -p "$tmp/assets/assets/icons" "$tmp/base/src/dock" "$tmp/examples/fixtures" \
  "$tmp/themes" "$tmp/../examples/fixtures" "$tmp/../themes"
cp -r "$root/vendor/gpui-component" "$tmp/gpui-component"
: >"$tmp/assets/assets/icons/arrow-up.svg"
: >"$tmp/assets/assets/icons/search.svg"
: >"$tmp/base/src/dock/mod.rs"
: >"$tmp/examples/fixtures/test.md"
echo '{}' >"$tmp/themes/aurora.json"
: >"$tmp/../examples/fixtures/test.md"
echo '{}' >"$tmp/../themes/aurora.json"
{
  printf '\n[workspace]\n\n[patch.crates-io]\n'
  for crate in gpui-pre gpui-pre-windows gpui-pre-macos gpui-pre-linux zed-xim; do
    printf '%s = { path = "%s/vendor/%s" }\n' "$crate" "$root" "$crate"
  done
} >>"$tmp/gpui-component/Cargo.toml"
cd "$tmp/gpui-component"
CARGO_TARGET_DIR=$root/target/tmp/gpui-component-target cargo test --lib "${1:-setting::}"
