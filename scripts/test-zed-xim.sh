#!/usr/bin/env bash
# Runs the tests of vendor/zed-xim with its x11rb client and server and its
# xlib client, under Xvfb (needs xvfb-run). The copy is not a workspace member,
# so `cargo test -p zed-xim` cannot enable features and leaves `x11rb.rs` and
# `xlib.rs` out. This builds a scratch copy under target/tmp with an empty
# [workspace].
#
# Dependencies are pinned by scripts/zed-xim-test.Cargo.lock and the test runs
# with `--locked`. Every crate the lock shares with the workspace's Cargo.lock
# must have the workspace's version, so the tests use the app's versions; the
# script checks that before building and fails on a stale lock. The lock adds
# only what the app does not use (x11-dl for the xlib client). After updating
# the workspace's dependencies or changing vendor/zed-xim's manifest, run
# `UPDATE_LOCK=1 scripts/test-zed-xim.sh` and commit the new lock: it starts
# from the workspace's Cargo.lock, so the shared crates keep its versions and
# only the test-only crates are resolved (to their newest compatible release).
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
lock=$root/scripts/zed-xim-test.Cargo.lock
tmp=$root/target/tmp/zed-xim-test
rm -rf "$tmp"
mkdir -p "$tmp"
cp -r "$root/vendor/zed-xim" "$tmp/zed-xim"
printf '\n[workspace]\n' >>"$tmp/zed-xim/Cargo.toml"
cd "$tmp/zed-xim"
export CARGO_TARGET_DIR=$root/target/tmp/zed-xim-target

# Prints "name series version" for each package of a Cargo.lock, where the
# series is the semver-compatible range (1.2.3 -> 1, 0.2.3 -> 0.2, 0.0.3 ->
# 0.0.3), the versions one requirement can resolve to.
packages() {
  awk '/^\[\[package\]\]/ { name = "" }
       /^name = / { name = $3; gsub(/"/, "", name) }
       /^version = / && name != "" {
         v = $3; gsub(/"/, "", v); split(v, p, /[.+-]/)
         s = p[1] != "0" ? p[1] : p[2] != "0" ? "0." p[2] : "0.0." p[3]
         print name, s, v
       }' "$1"
}

if [ "${UPDATE_LOCK:-}" = 1 ]; then
  cp "$root/Cargo.lock" Cargo.lock
  xvfb-run -a cargo test --features x11rb-client,x11rb-server,xlib-client
  cp Cargo.lock "$lock"
  echo "updated $lock; commit it"
  exit
fi

# A crate the workspace also has in the same semver series must be at the
# workspace's version. A series the workspace lacks (convert_case 0.8 for
# xim-gen) is the test's own.
stale=$(
  packages "$root/Cargo.lock" >workspace.txt
  packages "$lock" | awk 'NR == FNR { series[$1 " " $2] = 1; have[$0] = 1; next }
    ($1 " " $2 in series) && !($0 in have) { print $1, $3 }' workspace.txt -
)
if [ -n "$stale" ]; then
  echo "$lock is out of date with Cargo.lock:" >&2
  echo "$stale" | sed 's/^/  /' >&2
  echo "Run UPDATE_LOCK=1 scripts/test-zed-xim.sh and commit the new lock." >&2
  exit 1
fi
cp "$lock" Cargo.lock
run_count=${ZED_XIM_TEST_RUNS:-1}
case $run_count in
  ''|*[!0-9]*|0)
    echo "ZED_XIM_TEST_RUNS must be a positive integer" >&2
    exit 2
    ;;
esac
for ((attempt = 1; attempt <= run_count; attempt++)); do
  echo "zed-xim Xvfb run $attempt of $run_count"
  # These tests share one Xvfb server. Serialize their client connections so
  # they do not all connect while other tests are generating X11 traffic.
  if ((run_count == 1)); then
    test_command=(cargo test --locked --features x11rb-client,x11rb-server,xlib-client -- --test-threads=1)
  else
    if ((attempt == 1)); then
      build_output=$(cargo test --locked --features x11rb-client,x11rb-server,xlib-client --no-run --message-format=json)
      test_binary=
      while IFS= read -r line; do
        if [[ $line =~ \"executable\":\"([^\"]+)\" ]]; then
          test_binary=${BASH_REMATCH[1]}
        fi
      done <<<"$build_output"
      if [ -z "$test_binary" ]; then
        echo "cargo test did not report the zed-xim test binary" >&2
        exit 1
      fi
    fi
    test_command=("$test_binary" --test-threads=1)
  fi
  if ! xvfb-run -a -e "$tmp/xvfb.log" "${test_command[@]}"; then
    cat "$tmp/xvfb.log" >&2
    exit 1
  fi
done
