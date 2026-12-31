#!/usr/bin/env bash
# Usage: addon-publish.sh DIR -> publishes the add-on release that
# addon-release.sh prepared in DIR, as a pre-release that is never "Latest".
# Run from a checkout of the repository with its history, by the workflow run
# that built the set: BUILD_URL is that run and GITHUB_SHA its commit.
#
# Two separate things are checked. Where it comes from: the manifest names
# this run as its build and a commit of origin/master as its source. That it
# is whole: assets/ holds exactly the files SHA256SUMS lists, with those
# checksums. An existing release is never replaced.
set -euo pipefail
[ "$#" -eq 1 ] || { echo "usage: addon-publish.sh DIR" >&2; exit 2; }
dir=$1
fail() { echo "addon-publish.sh: $*" >&2; exit 1; }
: "${BUILD_URL:?}" "${GITHUB_SHA:?}"

tag=$(cat "$dir/tag")
[[ $tag =~ ^cayenslate-addon-(cuda|rocm)-(beta|v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?)-[0-9]+$ ]] \
  || fail "'$tag' is not an add-on tag"

listed=$({ echo SHA256SUMS; sed 's/^[0-9a-f]*  //' "$dir/assets/SHA256SUMS"; } | LC_ALL=C sort)
found=$(cd "$dir/assets" && find . -mindepth 1 | sed 's|^\./||' | LC_ALL=C sort)
[ "$found" = "$listed" ] || {
  diff <(echo "$listed") <(echo "$found") >&2 || true
  fail "the assets are not those SHA256SUMS lists"
}
[ -z "$(find "$dir/assets" -mindepth 1 ! -type f)" ] || fail "an asset is not a regular file"
(cd "$dir/assets" && sha256sum --check --strict SHA256SUMS >/dev/null) || fail "an asset does not match its checksum"

manifest="$dir/assets/manifest.json"
[ "$(jq -r .package.build "$manifest")" = "$BUILD_URL" ] || fail "the set was not built by this run"
source=$(jq -r .package.source "$manifest")
[[ $source =~ ^[0-9a-f]{40}$ ]] || fail "no source commit"
git merge-base --is-ancestor "$source" origin/master || fail "the source $source is not on master"

# Only "release not found" means the tag is free.
if gh release view "$tag" >/dev/null 2>"$dir/view.err"; then
  fail "$tag exists and is never replaced"
fi
grep -q 'release not found' "$dir/view.err" || fail "could not look up $tag: $(cat "$dir/view.err")"
gh release create "$tag" --prerelease --latest=false --target "$GITHUB_SHA" \
  --title "$(cat "$dir/title")" --notes-file "$dir/notes.md" "$dir"/assets/*
