#!/usr/bin/env bash
# Usage: addon-publish.sh BACKEND DIR -> publishes the add-on release of the set
# in DIR, the artifact of the build job, as a pre-release that is never
# "Latest". Run from a checkout of the repository with its history, by the
# workflow run that built the set: BUILD_URL is that run, GITHUB_SHA its commit,
# and REGULAR_RELEASE and RELEASE_NUMBER are what it was asked to publish.
#
# DIR comes from a job that ran the built source, so only the set
# (BACKEND.tar.gz, checked against its .sha256) is taken from it. The release
# is made here, by addon-release.sh, from the set and from the regular package
# that this job downloads itself: the set must have that package's key and be
# built by this run from the commit REGULAR_RELEASE is at. An existing release
# is never replaced.
set -euo pipefail
[ "$#" -eq 2 ] || { echo "usage: addon-publish.sh BACKEND DIR" >&2; exit 2; }
backend=$1 dir=$2
here=$(cd "$(dirname "$0")" && pwd)
fail() { echo "addon-publish.sh: $*" >&2; exit 1; }
: "${BUILD_URL:?}" "${GITHUB_SHA:?}" "${REGULAR_RELEASE:?}" "${RELEASE_NUMBER:?}"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
source=$("$here/regular-release.sh" "$REGULAR_RELEASE")
"$here/regular-release.sh" "$REGULAR_RELEASE" "$source" "$work/regular" >/dev/null
mkdir "$work/set"
# The .sha256 the build wrote must name this archive and match it.
(cd "$dir/addon" && sha256sum "$backend.tar.gz" | cmp -s - "$backend.tar.gz.sha256") \
  || fail "$backend.tar.gz does not match its checksum, or one of them is missing"
tar -xzf "$dir/addon/$backend.tar.gz" -C "$work/set"
set_dir="$work/set/backends.d/$backend"
[ "$(jq -r .package.build "$set_dir/manifest.json")" = "$BUILD_URL" ] || fail "the set was not built by this run"
out="$work/release"
"$here/addon-release.sh" "$backend" "$set_dir" "$work"/regular/*.deb "$source" "$out"
tag=$(cat "$out/tag")

# Only "release not found" means the tag is free.
if gh release view "$tag" >/dev/null 2>"$work/view.err"; then
  fail "$tag exists and is never replaced"
fi
grep -q 'release not found' "$work/view.err" || fail "could not look up $tag: $(cat "$work/view.err")"
gh release create "$tag" --prerelease --latest=false --target "$GITHUB_SHA" \
  --title "$(cat "$out/title")" --notes-file "$out/notes.md" "$out"/assets/*
