#!/usr/bin/env bash
# Runs the settings tests of vendor/gpui-component (src/setting/tests.rs).
# The copy is not a workspace member (its dev-dependencies are not vendored),
# so `cargo test -p gpui-component` does not run. This builds a scratch copy
# under target/tmp with an empty [workspace] and the workspace's patches, and
# stubs the files that other tests of the crate include from upstream's tree.
# Dependencies are pinned by scripts/gpui-component-test.Cargo.lock and the
# test runs with `--locked`. After changing vendor/gpui-component's manifest,
# its patches or the vendored gpui crates, or to update a dependency on
# purpose, run `UPDATE_LOCK=1 [UPDATE_ARGS="-p crate --precise x.y.z"]
# scripts/test-gpui-component.sh` and commit the new lock. A bare re-resolve
# can pick releases that need a newer rustc (gpui-fast-macros 0.1.20 does).
# The first argument is the test filter, default `setting::`.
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
  for crate in gpui-pre gpui-pre-windows gpui-pre-macos gpui-pre-linux zed-xim zbus; do
    printf '%s = { path = "%s/vendor/%s" }\n' "$crate" "$root" "$crate"
  done
} >>"$tmp/gpui-component/Cargo.toml"
cd "$tmp/gpui-component"
export CARGO_TARGET_DIR=$root/target/tmp/gpui-component-target
lock=$root/scripts/gpui-component-test.Cargo.lock
if [ "${UPDATE_LOCK:-}" = 1 ]; then
  # Intentional dependency update. Start from the stored lock so only what a
  # manifest change needs moves, apply `cargo update $UPDATE_ARGS` (e.g.
  # `-p serde --precise 1.0.200`; empty updates everything), test, store.
  cp "$lock" Cargo.lock
  # shellcheck disable=SC2086
  cargo update ${UPDATE_ARGS:-}
  cargo test --lib "${1:-setting::}"
  cp Cargo.lock "$lock"
  echo "updated $lock; commit it"
else
  # The stored lock is used as it is; `--locked` fails if it is out of date.
  cp "$lock" Cargo.lock
  cargo test --locked --lib "${1:-setting::}"
fi
