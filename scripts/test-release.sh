#!/usr/bin/env bash
# Tests the release workflow's artifact and tag checks without a real tag,
# release or network: `gh` is replaced by a stub that serves canned answers.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/release" && pwd)"
mkdir -p "$ROOT/../../target/tmp"
WORK="$(mktemp -d "$ROOT/../../target/tmp/release-test.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
FAILED=0

expect() { # expect pass|fail DESCRIPTION COMMAND...
  local want="$1" what="$2"
  shift 2
  if "$@" >/dev/null 2>&1; then got=pass; else got=fail; fi
  if [ "$got" != "$want" ]; then
    echo "FAIL: $what (expected $want)"
    FAILED=1
  fi
}

artifacts() { # artifacts VERSION [LINUX_FILE] -> directory
  local dir="$WORK/artifacts-$1-${2:-default}"
  mkdir -p "$dir"
  touch "$dir/cayenchat-$1-macos-arm64.zip" "$dir/cayenchat-$1-windows-arm64.zip" \
    "$dir/cayenchat-$1-windows-x86_64.zip" "$dir/${2:-cayenchat-$1-linux-x86_64.deb}" \
    "$dir/cayenchat-$1-freebsd14-x86_64.pkg" "$dir/cayenchat-$1-freebsd15-x86_64.pkg" \
    "$dir/cayenchat-$1-headless-linux-x86_64.tar.gz"
  echo "$dir"
}

expect pass "normal release" "$ROOT/check-artifacts.sh" "$(artifacts 0.9.0)" 0.9.0
expect pass "release candidate" "$ROOT/check-artifacts.sh" "$(artifacts 1.0.0-rc.1)" 1.0.0-rc.1
expect fail "Debian-named deb" "$ROOT/check-artifacts.sh" "$(artifacts 1.0.0-rc.1 'cayenchat-ui_1.0.0~rc.1-1_amd64.deb')" 1.0.0-rc.1
# GitHub rewrites special characters in asset names, so a name that is not
# stored as given no longer matches SHA256SUMS or the beta's `dist/`.
for f in "$(artifacts 1.0.0-rc.1)"/*; do
  case "$(basename "$f")" in
    *[!A-Za-z0-9._-]*) echo "FAIL: asset name $(basename "$f") has characters GitHub rewrites"; FAILED=1 ;;
  esac
done
expect fail "wrong version" "$ROOT/check-artifacts.sh" "$(artifacts 0.9.0)" 0.9.1
mkdir "$WORK/missing" && cp "$(artifacts 0.9.0)"/* "$WORK/missing" && rm "$WORK/missing"/*macos*
expect fail "missing platform" "$ROOT/check-artifacts.sh" "$WORK/missing" 0.9.0
mkdir "$WORK/missing-freebsd" && cp "$(artifacts 0.9.0)"/* "$WORK/missing-freebsd" && rm "$WORK/missing-freebsd"/*freebsd*
expect fail "missing FreeBSD" "$ROOT/check-artifacts.sh" "$WORK/missing-freebsd" 0.9.0
mkdir "$WORK/extra" && cp "$(artifacts 0.9.0)"/* "$WORK/extra" && touch "$WORK/extra/stray"
expect fail "extra file" "$ROOT/check-artifacts.sh" "$WORK/extra" 0.9.0

cayenslate_artifacts() { # cayenslate_artifacts VERSION -> directory
  local dir="$WORK/cayenslate-$1"
  mkdir -p "$dir"
  touch "$dir/cayenslate-$1-linux-x86_64.deb" "$dir/cayenslate-$1-macos-arm64.zip" \
    "$dir/cayenslate-$1-windows-arm64.zip" "$dir/cayenslate-$1-windows-x86_64.zip" \
    "$dir/cayenslate-$1-freebsd14-x86_64.pkg" "$dir/cayenslate-$1-freebsd15-x86_64.pkg"
  echo "$dir"
}
expect pass "Cayenslate release" "$ROOT/check-artifacts.sh" "$(cayenslate_artifacts 0.1.0)" 0.1.0 cayenslate
expect fail "Cayenslate release checked as CayenChat" "$ROOT/check-artifacts.sh" "$(cayenslate_artifacts 0.1.0)" 0.1.0
expect fail "CayenChat release checked as Cayenslate" "$ROOT/check-artifacts.sh" "$(artifacts 0.1.0)" 0.1.0 cayenslate
expect fail "Cayenslate wrong version" "$ROOT/check-artifacts.sh" "$(cayenslate_artifacts 0.1.0)" 0.1.1 cayenslate
expect fail "unknown product" "$ROOT/check-artifacts.sh" "$(cayenslate_artifacts 0.1.0)" 0.1.0 other
mkdir "$WORK/cs-missing" && cp "$(cayenslate_artifacts 0.1.0)"/* "$WORK/cs-missing" && rm "$WORK/cs-missing"/*linux*
expect fail "Cayenslate missing Linux" "$ROOT/check-artifacts.sh" "$WORK/cs-missing" 0.1.0 cayenslate
mkdir "$WORK/cs-freebsd" && cp "$(cayenslate_artifacts 0.1.0)"/* "$WORK/cs-freebsd" && rm "$WORK/cs-freebsd"/*freebsd15*
expect fail "Cayenslate missing FreeBSD 15" "$ROOT/check-artifacts.sh" "$WORK/cs-freebsd" 0.1.0 cayenslate
for f in "$(cayenslate_artifacts 0.1.0)"/*; do
  case "$(basename "$f")" in
    *[!A-Za-z0-9._-]*) echo "FAIL: asset name $(basename "$f") has characters GitHub rewrites"; FAILED=1 ;;
  esac
done

# Each product's version is its own: the tag of one never matches the other.
expect pass "CayenChat version" "$ROOT/product-version.sh" cayenchat
expect pass "Cayenslate version" "$ROOT/product-version.sh" cayenslate
expect fail "unknown product version" "$ROOT/product-version.sh" other

# The rehearsal writes workflow outputs only after the version checker succeeds.
mkdir "$WORK/cargo-bin"
cat > "$WORK/cargo-bin/cargo" <<'EOF_CARGO'
#!/usr/bin/env bash
[[ "$1" == metadata && "${2:-}" == --no-deps ]]
printf '%s\n' "$CARGO_METADATA"
EOF_CARGO
chmod +x "$WORK/cargo-bin/cargo"
write_product_output() {
  CARGO_METADATA="$2" GITHUB_OUTPUT="$1" PATH="$WORK/cargo-bin:$PATH" \
    "$ROOT/write-product-version-output.sh" cayenslate \
    1111111111111111111111111111111111111111
}
matches='{"packages":[{"name":"cayenslate","version":"0.1.0"},{"name":"cayenslate-gui","version":"0.1.0"}]}'
mismatched='{"packages":[{"name":"cayenslate","version":"0.1.0"},{"name":"cayenslate-gui","version":"0.2.0"}]}'
missing='{"packages":[{"name":"cayenslate","version":"0.1.0"}]}'
: > "$WORK/release-output"
expect pass "Cayenslate rehearsal outputs after version check" write_product_output "$WORK/release-output" "$matches"
if [ "$(cat "$WORK/release-output")" != $'sha=1111111111111111111111111111111111111111\nversion=0.1.0' ]; then
  echo "FAIL: successful Cayenslate check must write its version and SHA"
  FAILED=1
fi
for invalid in mismatched missing; do
  : > "$WORK/release-output"
  if [ "$invalid" = mismatched ]; then metadata="$mismatched"; else metadata="$missing"; fi
  expect fail "Cayenslate $invalid version blocks rehearsal outputs" write_product_output "$WORK/release-output" "$metadata"
  if [ -s "$WORK/release-output" ]; then
    echo "FAIL: Cayenslate $invalid version must not write workflow outputs"
    FAILED=1
  fi
done

for locale in en ja; do
  if ! jq -e 'has("translation_error_unavailable") and (.translation_error_unavailable | test("Cayenslate"; "i")) and (.translation_error_unavailable | test("cayenslated"; "i"))' \
      "$ROOT/../../crates/cayenslate-gui/locales/$locale.json" >/dev/null; then
    echo "FAIL: Cayenslate $locale catalog must describe its missing daemon"
    FAILED=1
  fi
done

# The release is a pre-release by its version, not by the hyphen the tag has
# after the product name. Check the workflow uses that version and exercise the
# same Bash pattern against a final release and an RC.
for workflow in release.yml cayenslate-release.yml; do
  if ! grep -q '\[\[ "\$VERSION" == \*-\* \]\]' "$ROOT/../../.github/workflows/$workflow"; then
    echo "FAIL: $workflow must decide the pre-release from \$VERSION"
    FAILED=1
  fi
done
is_pre() { [[ "$1" == *-* ]]; }
expect pass "Cayenslate RC is a pre-release" is_pre 0.1.0-rc.1
expect fail "Cayenslate final release is not a pre-release" is_pre 0.1.0

# CayenChat's packages have no translation service or engine (#2079): the
# definitions neither build nor list them, and the pattern package.yml checks
# the finished packages against finds them.
PACKAGE_YML="$ROOT/../../.github/workflows/package.yml"
if grep -nE 'cayenslated/llama|-p cayenslated|collect-build|CAYENCHAT_BACKEND_KEY' "$PACKAGE_YML" ||
    grep -nE 'cayenslated|backend-package' "$ROOT/../../crates/ui/Cargo.toml"; then
  echo "FAIL: CayenChat's package definitions must not have the translation engine"
  FAILED=1
fi
ENGINE_FILES="$(sed -n "s/^  ENGINE_FILES: '\(.*\)'$/\1/p" "$PACKAGE_YML")"
engine_file() { [ -n "$ENGINE_FILES" ] && grep -qE "$ENGINE_FILES" <<<"$1"; }
for path in ./usr/bin/cayenslated cayenslated.exe 'CayenChat.app/Contents/MacOS/cayenslated' \
  /usr/local/bin/cayenslated ./usr/lib/cayenchat/libllama.so.0 ggml-base.dll \
  CayenChat.app/Contents/Frameworks/libggml.dylib backends/manifest.json; do
  expect pass "engine file $path" engine_file "$path"
done
for path in ./usr/bin/cayenchat cayenchat.exe licenses/LLAMA-CPP-MIT.txt \
  ./usr/share/cayenchat/locales/en.json; do
  expect fail "other file $path" engine_file "$path"
done

# A ref from before the engine left the package is packaged with the
# workflow's notices (cayenchat-notices.sh), which every package job applies.
jobs_using="$(grep -c 'run: packaging/scripts/release/cayenchat-notices.sh' "$PACKAGE_YML")"
jobs_generating="$(grep -c 'cargo about generate' "$PACKAGE_YML")"
jobs_checking="$(grep -c 'grep -qE "\$ENGINE_NOTICES"' "$PACKAGE_YML")"
if [ "$jobs_using" != "$jobs_generating" ] || [ "$jobs_checking" != "$jobs_generating" ]; then
  echo "FAIL: each package job must apply the notices and check the licenses it generates"
  FAILED=1
fi
# Test Build's HEIC test zip has licenses of its own to generate.
if ! grep -q 'run: packaging/scripts/release/cayenchat-notices.sh' "$ROOT/../../.github/workflows/test-build.yml"; then
  echo "FAIL: test-build.yml's HEIC test must apply the notices"
  FAILED=1
fi
ENGINE_NOTICES="$(sed -n "s/^  ENGINE_NOTICES: '\(.*\)'$/\1/p" "$PACKAGE_YML")"
engine_notice() { [ -n "$ENGINE_NOTICES" ] && grep -qE "$ENGINE_NOTICES" <<<"$1"; }
expect pass "llama.cpp crate in the notices" engine_notice '<li>llama-cpp-sys-2 0.1.0</li>'
expect pass "llama.cpp notice" engine_notice '<h2 id="llama-cpp">llama.cpp (MIT License)</h2>'
expect fail "another crate" engine_notice '<li>gpui-pre-web 0.3.12</li>'
# llama.cpp's notice is printed once, where its crate is listed: Cayenslate's.
if [ "$(grep -c 'id="llama-cpp"' "$ROOT/../../about.hbs")" != 1 ] ||
    ! sed -n '/{{#if (eq crate.name "llama-cpp-sys-2")}}/,/{{\/if}}/p' "$ROOT/../../about.hbs" |
      grep -q 'id="llama-cpp"'; then
  echo "FAIL: about.hbs must print llama.cpp's notice for llama-cpp-sys-2 only"
  FAILED=1
fi

OLD="$WORK/old-ref"
mkdir -p "$OLD/assets/linux"
echo '<h2 id="llama-cpp">llama.cpp</h2>' > "$OLD/about.hbs"
echo 'Files: usr/bin/cayenslated' > "$OLD/assets/linux/copyright"
echo 'The experimental translation (in every package) links llama.cpp.' > "$OLD/THIRD_PARTY_NOTICES.md"
(cd "$OLD" && "$ROOT/cayenchat-notices.sh")
old_ref_ok() {
  cmp "$OLD/about.hbs" "$ROOT/../../about.hbs" &&
    cmp "$OLD/assets/linux/copyright" "$ROOT/../../assets/linux/copyright" &&
    grep -q 'in every package' "$OLD/THIRD_PARTY_NOTICES.md" &&
    grep -q 'packages contain neither the daemon nor llama.cpp' "$OLD/THIRD_PARTY_NOTICES.md"
}
expect pass "an old ref gets the packaging's notices" old_ref_ok
cp "$ROOT/../../THIRD_PARTY_NOTICES.md" "$OLD/THIRD_PARTY_NOTICES.md"
(cd "$OLD" && "$ROOT/cayenchat-notices.sh")
expect pass "current notices are left as they are" \
  cmp "$OLD/THIRD_PARTY_NOTICES.md" "$ROOT/../../THIRD_PARTY_NOTICES.md"

PKG_VERSION="$ROOT/../freebsd/pkg-version.sh"
pkg_version() { # pkg_version EXPECTED ARGS...
  [ "$("$PKG_VERSION" "${@:2}")" = "$1" ]
}
expect pass "FreeBSD release version" pkg_version 1.3.0 1.3.0
expect pass "FreeBSD release candidate version" pkg_version 1.0.0.rc1 1.0.0-rc.1
expect pass "FreeBSD beta version" pkg_version 1.3.0.beta202612130105 1.3.0 202612130105
expect fail "unknown pre-release name" "$PKG_VERSION" 1.3.0-nightly.1
expect fail "bad build time" "$PKG_VERSION" 1.3.0 today

# gh stub: `gh api .../git/ref/tags/*` prints $STUB_REF, `.../git/tags/*` prints
# $STUB_TAG; STUB_FAIL makes every call fail. A real create would print here.
mkdir "$WORK/bin"
cat > "$WORK/bin/gh" <<'EOF_GH'
#!/usr/bin/env bash
[ -z "${STUB_FAIL:-}" ] || exit 1
case "$2" in
  */git/ref/tags/*) printf '%s' "$STUB_REF" ;;
  */git/tags/*) printf '%s' "$STUB_TAG" ;;
esac
EOF_GH
chmod +x "$WORK/bin/gh"
export PATH="$WORK/bin:$PATH" GITHUB_REPOSITORY=o/r
SHA=1111111111111111111111111111111111111111
OTHER=2222222222222222222222222222222222222222
ref='{"object":{"type":"tag","sha":"aaa"}}'

STUB_REF="$ref" STUB_TAG="$SHA" expect pass "tag unchanged" "$ROOT/verify-tag.sh" v0.9.0 "$SHA"
STUB_REF="$ref" STUB_TAG="$OTHER" expect fail "tag moved" "$ROOT/verify-tag.sh" v0.9.0 "$SHA"
STUB_REF="$ref" STUB_TAG="" expect fail "tag points to a non-commit" "$ROOT/verify-tag.sh" v0.9.0 "$SHA"
STUB_REF='{"object":{"type":"commit","sha":"bbb"}}' STUB_TAG="$SHA" expect fail "lightweight tag" "$ROOT/verify-tag.sh" v0.9.0 "$SHA"
STUB_REF='{"message":"Not Found"}' STUB_TAG="$SHA" expect fail "tag deleted" "$ROOT/verify-tag.sh" v0.9.0 "$SHA"
STUB_FAIL=1 STUB_REF="$ref" STUB_TAG="$SHA" expect fail "API failure" "$ROOT/verify-tag.sh" v0.9.0 "$SHA"

# The workflow must run the tag check before creating the release.
verify="$(grep -n 'release/verify-tag.sh' "$ROOT/../../.github/workflows/release.yml" | head -1 | cut -d: -f1)"
create="$(grep -n 'gh release create' "$ROOT/../../.github/workflows/release.yml" | head -1 | cut -d: -f1)"
if [ -z "$verify" ] || [ -z "$create" ] || [ "$verify" -ge "$create" ]; then
  echo "FAIL: release.yml must verify the tag before gh release create"
  FAILED=1
fi

# Cayenslate's release (tags `cayenslate-v*`) verifies its tag the same way.
verify="$(grep -n 'release/verify-tag.sh' "$ROOT/../../.github/workflows/cayenslate-release.yml" | head -1 | cut -d: -f1)"
create="$(grep -n 'gh release create' "$ROOT/../../.github/workflows/cayenslate-release.yml" | head -1 | cut -d: -f1)"
if [ -z "$verify" ] || [ -z "$create" ] || [ "$verify" -ge "$create" ]; then
  echo "FAIL: cayenslate-release.yml must verify the tag before gh release create"
  FAILED=1
fi
# The two products' tags never trigger each other's workflow: `v*` does not
# match `cayenslate-v*`, and each workflow lists only its own pattern.
if ! grep -q "'cayenslate-v\*'" "$ROOT/../../.github/workflows/cayenslate-release.yml" ||
  ! grep -q "^      - 'v\*'$" "$ROOT/../../.github/workflows/release.yml"; then
  echo "FAIL: the release workflows must each name their own tags only"
  FAILED=1
fi

# Cayenslate's Debian maintainer scripts, run against a stand-in /usr/bin:
# a purge of the old package after a switch to the other one (regular <->
# Test Build) must leave the new package's links, and others' links beside
# the command are kept.
DEB="$ROOT/../../assets/linux/cayenslate/debian"
BIN="$WORK/usr/bin"
mkdir -p "$BIN"
for s in postinst postrm; do sed "s#/usr/bin#$BIN#g" "$DEB/$s" > "$WORK/$s"; done
# A target that differs from ours, or CayenChat's, only by a trailing newline
# is somebody else's link (#2087).
keeps() { # keeps NAME TARGET SCRIPT ARG
  ln -sfn "$2" "$BIN/$1"
  sh "$WORK/$3" "$4" 2>/dev/null
  [ "$(readlink -n "$BIN/$1"; echo x)" = "${2}x" ]
}
for name in cayenslate cayenslate-gui; do
  for target in "../lib/cayenslate/$name"$'\n' $'cayenchat\n'; do
    expect pass "configure keeps $name -> ${target@Q}" keeps "$name" "$target" postinst configure
    expect pass "remove keeps $name -> ${target@Q}" keeps "$name" "$target" postrm remove
  done
  rm -f "$BIN/cayenslate" "$BIN/cayenslate-gui"
done
touch "$BIN/cayenchat"; chmod +x "$BIN/cayenchat"
ln -s cayenchat "$BIN/cayenslate"
ln -s cayenchat "$BIN/cayenslate-gui"
sh "$WORK/postinst" configure 2>/dev/null
sh "$WORK/postrm" remove
sh "$WORK/postinst" configure 2>/dev/null
sh "$WORK/postrm" purge
links_ok() {
  [ "$(readlink "$BIN/cayenslate")" = ../lib/cayenslate/cayenslate ] &&
    [ "$(readlink "$BIN/cayenslate-gui")" = cayenchat ]
}
expect pass "purge leaves the current package's links and others' links" links_ok
sh "$WORK/postrm" remove
gone_ok() { [ ! -e "$BIN/cayenslate" ] && [ ! -L "$BIN/cayenslate" ]; }
expect pass "remove makes no CayenChat link" gone_ok

# CayenChat's postinst removes the link its earlier packages made (#2080), and
# nothing else at that name.
sed "s#/usr/bin#$BIN#g" "$ROOT/../../assets/linux/debian/postinst" > "$WORK/chat-postinst"
sh "$WORK/chat-postinst" configure
expect pass "CayenChat makes no cayenslate" gone_ok
ln -s cayenchat "$BIN/cayenslate"
sh "$WORK/chat-postinst" configure
expect pass "CayenChat removes its old link" gone_ok
for target in ../lib/cayenslate/cayenslate "$BIN/cayenchat" other 'cayenchat
'; do
  ln -sfn "$target" "$BIN/cayenslate"
  sh "$WORK/chat-postinst" configure
  expect pass "CayenChat keeps a link to $target" \
    test "$(readlink -n "$BIN/cayenslate"; echo x)" = "${target}x"
  rm "$BIN/cayenslate"
done
echo mine > "$BIN/cayenslate"
sh "$WORK/chat-postinst" configure
expect pass "CayenChat keeps a file of that name" grep -qx mine "$BIN/cayenslate"
rm "$BIN/cayenslate"

# --- the commit the rolling beta publishes
BETA_REPO="$WORK/beta-repo"
git init -q "$BETA_REPO"
beta_commit() {
  git -C "$BETA_REPO" -c user.name=test -c user.email=test@example.invalid \
    commit -q --allow-empty -m "$1"
  git -C "$BETA_REPO" rev-parse HEAD
}
C0=$(beta_commit 0) C1=$(beta_commit 1) C2=$(beta_commit 2) C3=$(beta_commit 3)
run() { printf '{"headSha":"%s","status":"%s","conclusion":"%s"}' "$1" "$2" "$3"; }
chooses() { # chooses WANT BETA RUN... ; WANT is a commit or empty
  local want="$1" beta="$2" got
  shift 2
  got=$(cd "$BETA_REPO" && IFS=, && echo "[$*]" | "$ROOT/choose-beta.sh" "$beta" "$C3") &&
    [ "$got" = "$want" ]
}
passed=$(run "$C2" completed success)
expect pass "the newest commit when its CI passed" chooses "$C3" "$C0" "$(run "$C3" completed success)" "$passed"
expect pass "an older commit while the newest runs" chooses "$C2" "$C0" "$(run "$C3" in_progress "")" "$passed"
expect pass "an older commit when the newest failed" chooses "$C2" "$C0" "$(run "$C3" completed failure)" "$passed" "$(run "$C1" completed success)"
expect pass "never a commit from before the beta" chooses "" "$C2" "$(run "$C3" queued "")" "$passed" "$(run "$C1" completed success)"
expect pass "nothing after the beta" chooses "" "$C3" "$(run "$C3" completed success)"
expect fail "every newer commit failed" chooses "" "$C2" "$(run "$C3" completed failure)" "$passed"
expect fail "a newer commit without a CI run" chooses "" "$C2" "$passed"

# --- which failed beta runs are run again. The stubbed `sleep` stands for the
# ten minutes: only after it does `gh` answer with $AFTER_STATE and $AFTER_LATEST.
mkdir "$WORK/retry-bin"
cat > "$WORK/retry-bin/sleep" <<'EOF_SLEEP'
#!/usr/bin/env bash
touch "$WAITED"
EOF_SLEEP
cat > "$WORK/retry-bin/gh" <<'EOF_GH'
#!/usr/bin/env bash
filter='' prev=''
for arg; do [ "$prev" = --jq ] && filter=$arg; prev=$arg; done
state='1 completed failure' latest=7
if [ -e "$WAITED" ]; then state=$AFTER_STATE latest=$AFTER_LATEST; fi
read -r attempt status conclusion <<<"$state"
case "$*" in
  *'/runs/7/attempts/1/jobs '*) jq -r "$filter" <<<"$JOBS" ;;
  *'/actions/runs/7 '*) jq -rn "{run_attempt: $attempt, status: \"$status\", conclusion: \"$conclusion\"} | $filter" ;;
  'run list --workflow 5 '*) echo "$latest" ;;
  'run rerun 7 --failed') touch "$RERUN" ;;
  *) exit 1 ;;
esac
EOF_GH
chmod +x "$WORK/retry-bin/sleep" "$WORK/retry-bin/gh"
job() { printf '{"conclusion":"%s","runner_id":%s}' "$1" "$2"; }
retries() { # retries yes|no STATE_AFTER LATEST_AFTER JOB...
  local want="$1" state="$2" latest="$3" got=no
  shift 3
  rm -f "$WORK/waited" "$WORK/rerun"
  (IFS=, && JOBS="{\"jobs\":[$*]}" AFTER_STATE="$state" AFTER_LATEST="$latest" \
    WAITED="$WORK/waited" RERUN="$WORK/rerun" GH_REPO=o/r \
    PATH="$WORK/retry-bin:$PATH" "$ROOT/retry-beta.sh" 5 7 1) || return 1
  [ ! -e "$WORK/rerun" ] || got=yes
  [ "$got" = "$want" ]
}
none=$(job cancelled 0) broke=$(job failure 3)
expect pass "a job without a runner is run again" \
  retries yes '1 completed failure' 7 "$(job success 3)" "$none" "$(job skipped 0)"
expect pass "a failed build is not" retries no '1 completed failure' 7 "$broke"
expect pass "nor a missing runner beside a failed build" retries no '1 completed failure' 7 "$none" "$broke"
expect pass "nor a job cancelled on its runner" retries no '1 completed failure' 7 "$(job cancelled 3)"
expect pass "not while another attempt runs" retries no '2 in_progress null' 7 "$none"
expect pass "not after another attempt failed" retries no '2 completed failure' 7 "$none"
expect pass "not after another attempt was cancelled" retries no '2 completed cancelled' 7 "$none"
expect pass "not when a newer beta run started" retries no '1 completed failure' 8 "$none"

# --- publishing a rolling beta: the tag moves last, and only when the release
# exists and the upload worked
PUB="$WORK/publish"
mkdir "$PUB" "$PUB/bin" "$PUB/dist"
touch "$PUB/dist/new.deb"
git init -q --bare "$PUB/origin.git"
git -C "$BETA_REPO" remote add origin "$PUB/origin.git"
cat > "$PUB/bin/gh" <<'EOF_GH'
#!/usr/bin/env bash
echo "$*" >> "$CALLS"
[ "$3" = cayenslate-beta ] || exit 1
case "$2" in
  view)
    [ "$FAIL" != view ] || exit 1
    if [[ "$*" == *--json* ]]; then
      printf "new.deb\nold.deb\n"
      if [ "$FAIL" = addons ]; then printf "cayenslate-linux-x86_64-%s.deb\n" cuda rocm; fi
      for asset in ${WINDOWS_ASSETS:-}; do echo "$asset"; done
    fi ;;
  upload) [ "$FAIL" != upload ] ;;
  delete-asset) [[ $FAIL != delete || $4 != cayenslate-windows-* ]] ;;
esac
EOF_GH
chmod +x "$PUB/bin/gh"
publishes() { # publishes FAILING_STEP [NOTE] -> whether the tag is at C3 afterwards
  : > "$PUB/calls"
  git -C "$BETA_REPO" push -q --force origin "$C0:refs/tags/cayenslate-beta"
  (cd "$BETA_REPO" && FAIL="$1" CALLS="$PUB/calls" PATH="$PUB/bin:$PATH" \
    "$ROOT/publish-beta.sh" cayenslate-beta Cayenslate "$C3" "$PUB/dist" "${@:2}") || true
  [ "$(git -C "$PUB/origin.git" rev-parse refs/tags/cayenslate-beta)" = "$C3" ]
}
expect pass "a beta is published" publishes none
expect pass "the old build's asset is deleted, and no other" \
  test "$(grep delete-asset "$PUB/calls")" = "release delete-asset cayenslate-beta old.deb --yes"
expect fail "a failed upload keeps the tag" publishes upload
expect fail "a missing release keeps the tag" publishes view
expect pass "a beta with a note is published" publishes none "追記の案内"
expect pass "the note is in the release notes" grep -qx "追記の案内" "$PUB/calls"
mkdir "$PUB/retained"
touch "$PUB/retained/cayenslate-linux-x86_64-cuda.deb"
expect pass "a beta reuses a verified asset" publishes addons "note" "$PUB/retained"
expect fail "a retained asset is not deleted" grep -q 'delete-asset .*cuda.deb' "$PUB/calls"
expect pass "stale add-ons go before the base is updated" \
  test "$(grep -B1 '^release upload ' "$PUB/calls" | head -1)" = "release delete-asset cayenslate-beta cayenslate-linux-x86_64-rocm.deb --yes"

win=cayenslate-windows-x86_64-cuda.zip
rocm=cayenslate-windows-x86_64-rocm.zip
deleted_before_upload() { # deleted_before_upload ASSET
  sed '/^release upload /q' "$PUB/calls" |
    grep -qxF "release delete-asset cayenslate-beta $1 --yes"
}
for present in "$win $win.sha256 $rocm $rocm.sha256" "$win" "$win.sha256" "$rocm" "$rocm.sha256"; do
  WINDOWS_ASSETS=$present expect pass "a beta replaces old $present" publishes none
  for asset in $present; do
    expect pass "$asset goes before the base is updated" deleted_before_upload "$asset"
  done
done
WINDOWS_ASSETS="$win $win.sha256" expect fail "a failed Windows CUDA delete keeps the tag" publishes delete
expect fail "a failed Windows CUDA delete blocks the upload" grep -q '^release upload ' "$PUB/calls"
WINDOWS_ASSETS="$rocm" expect fail "a failed Windows ROCm delete keeps the tag" publishes delete
expect fail "a failed Windows ROCm delete blocks the upload" grep -q '^release upload ' "$PUB/calls"
WINDOWS_ASSETS="$win $win.sha256" expect fail "a failed upload keeps the tag with old CUDA files" publishes upload
expect pass "old CUDA files are gone after a failed upload" deleted_before_upload "$win.sha256"

expect fail "a beta without the Windows CUDA bundle omits its terms" grep -q 'LICENSE-CUDA-EULA' "$PUB/calls"
cuda="$PUB/dist/cayenslate-windows-x86_64-with-cuda.zip"
zip -qj "$cuda" "$PUB/dist/new.deb"
expect fail "a missing CUDA notice blocks the update" publishes none
expect pass "no GitHub changes before validation" test ! -s "$PUB/calls"
add_cuda_notice() {
  {
    cat "$ROOT/CUDA-NOTICE.txt"
    printf '\nCayenslate source — https://github.com/koshian/cayenchat/tree/%s\n' "$1"
  } | sed "${2-}" | sed 's/$/\r/' > "$PUB/CUDA-NOTICE.txt"
  zip -qj "$cuda" "$PUB/CUDA-NOTICE.txt"
}
add_cuda_notice "$C0"
expect fail "a stale CUDA notice blocks the update" publishes none
add_cuda_notice "$C3" 's/only with Cayenslate/with any program/'
expect fail "an altered CUDA notice blocks the update" publishes none
add_cuda_notice "$C3" 's|/tree/|/tree/\x00|'
expect fail "a NUL in the CUDA notice blocks the update" publishes none
expect pass "no GitHub calls for a rejected notice" test ! -s "$PUB/calls"
add_cuda_notice "$C3"
expect pass "a matching Windows CUDA notice with CRLF is accepted" publishes none "追記の案内"
expect pass "the CUDA notice preserves other notes" grep -qx "追記の案内" "$PUB/calls"
expect pass "the release names the CUDA terms" grep -qF 'backends.d/cuda/LICENSE-CUDA-EULA.txt' "$PUB/calls"
expect pass "the release links the exact source" grep -qF "https://github.com/koshian/cayenchat/tree/$C3" "$PUB/calls"

# --- the Cayenslate release bodies, made by the workflows' own shell lines:
# the Windows ROCm add-on exists only beside the beta.
NOTES="$WORK/notes"
mkdir -p "$NOTES/scripts/release"
cp "$ROOT"/*.md "$NOTES/scripts/release/"
printf '#!/bin/sh\nprintf "%%s\\n" "$5" > beta.md\n' > "$NOTES/scripts/release/publish-beta.sh"
chmod +x "$NOTES/scripts/release/publish-beta.sh"
body() { # body WORKFLOW FIRST_LINE END_LINE -> runs those lines of its step
  sed -n "/^ *$2/,/$3/p" "$ROOT/../../.github/workflows/$1" | sed '/gh release create/d; s/^          //' |
    (cd "$NOTES" && TAG=cayenslate-v1.0.0 SHA=$C3 bash -euo pipefail)
}
expect pass "the beta body is made" body cayenslate-beta.yml 'notes=' '" retained$'
expect pass "the release body is made" body cayenslate-release.yml 'cat > intro.md' 'gh release create'
for file in "$rocm" "$rocm.sha256"; do
  expect pass "the beta body offers $file" grep -qF "\`$file\`" "$NOTES/beta.md"
done
expect pass "the release body has the shared notes" grep -q 'linux-x86_64-rocm.deb' "$NOTES/intro.md"
expect fail "the release body omits the Windows ROCm add-on" grep -qF "$rocm" "$NOTES/intro.md"

[ "$FAILED" = 0 ] && echo "release checks OK"
exit "$FAILED"
