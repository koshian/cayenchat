#!/usr/bin/env bash
# Usage: addon-publish.sh BACKEND DIR -> publishes the add-on release that
# addon-release.sh prepared in DIR, as a pre-release that is never "Latest".
# Run from a checkout of the repository with its history, by the workflow run
# that built the set: BUILD_URL is that run, GITHUB_SHA its commit, and
# REGULAR_RELEASE and RELEASE_NUMBER are what it was asked to prepare.
#
# DIR comes from a job that ran the built source, so nothing in it says what is
# expected: that is derived here from BACKEND, REGULAR_RELEASE and
# RELEASE_NUMBER. Checked: the tag; that assets/ is the one .deb of this
# backend with the manifest and notices inside it, and their checksums
# (SHA256SUMS); that this run built it from the commit REGULAR_RELEASE is at
# now (regular-release.sh). An existing release is never replaced.
set -euo pipefail
[ "$#" -eq 2 ] || { echo "usage: addon-publish.sh BACKEND DIR" >&2; exit 2; }
backend=$1 dir=$2
here=$(cd "$(dirname "$0")" && pwd)
fail() { echo "addon-publish.sh: $*" >&2; exit 1; }
: "${BUILD_URL:?}" "${GITHUB_SHA:?}" "${REGULAR_RELEASE:?}" "${RELEASE_NUMBER:?}"
. "$here/addon-target.sh"
addon_target "$backend" "$REGULAR_RELEASE" "$RELEASE_NUMBER" || fail "no such add-on"
[ "$(cat "$dir/tag")" = "$tag" ] || fail "the prepared tag '$(cat "$dir/tag")' is not $tag"

debs=("$dir/assets/cayenslate-${name}_"*"+addon${RELEASE_NUMBER}_amd64.deb")
[ "${#debs[@]}" -eq 1 ] && [ -f "${debs[0]}" ] || fail "no single cayenslate-$name package of this run"
deb=${debs[0]}
[ "$(dpkg-deb -f "$deb" Package)" = "cayenslate-$name" ] || fail "$deb is not cayenslate-$name"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
dpkg-deb -x "$deb" "$work"
set_dir="$work/usr/lib/cayenslate/backends.d/$backend"
[ -z "$(find "$work" ! -type d ! -path "$set_dir/*")" ] || fail "$deb installs more than its add-on"
"$here/check-addon.sh" "$(jq -er .key "$set_dir/manifest.json")" "$set_dir" "$backend"

mapfile -t beside < <(jq -r '"manifest.json", .notices[]' "$set_dir/manifest.json")
expected=$(printf '%s\n' "${deb##*/}" "${beside[@]}" | LC_ALL=C sort)
listed=$(sed 's/^[0-9a-f]*  //' "$dir/assets/SHA256SUMS" | LC_ALL=C sort)
found=$(cd "$dir/assets" && find . -mindepth 1 ! -name SHA256SUMS | sed 's|^\./||' | LC_ALL=C sort)
[ "$found" = "$expected" ] && [ "$listed" = "$expected" ] || {
  diff <(echo "$expected") <(echo "$found") >&2 || true
  fail "the assets or SHA256SUMS are not the package, its manifest and its notices"
}
[ -z "$(find "$dir/assets" -mindepth 1 ! -type f)" ] || fail "an asset is not a regular file"
(cd "$dir/assets" && sha256sum --check --strict SHA256SUMS >/dev/null) || fail "an asset does not match its checksum"
for file in "${beside[@]}"; do
  cmp -s "$set_dir/$file" "$dir/assets/$file" || fail "$file is not the one in the package"
done

manifest="$dir/assets/manifest.json"
[ "$(jq -r .package.build "$manifest")" = "$BUILD_URL" ] || fail "the set was not built by this run"
"$here/regular-release.sh" "$REGULAR_RELEASE" "$(jq -r .package.source "$manifest")" >/dev/null \
  || fail "the set is not built from what $REGULAR_RELEASE is at"

# Only "release not found" means the tag is free.
if gh release view "$tag" >/dev/null 2>"$dir/view.err"; then
  fail "$tag exists and is never replaced"
fi
grep -q 'release not found' "$dir/view.err" || fail "could not look up $tag: $(cat "$dir/view.err")"
gh release create "$tag" --prerelease --latest=false --target "$GITHUB_SHA" \
  --title "$(cat "$dir/title")" --notes-file "$dir/notes.md" "$dir"/assets/*
