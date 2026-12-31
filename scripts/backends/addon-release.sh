#!/usr/bin/env bash
# Usage: addon-release.sh --check-source SOURCE_DIR
#        addon-release.sh BACKEND SET_DIR REGULAR_DEB SOURCE_DIR OUT_DIR
#
# Prepares the GitHub Release of one add-on (cuda, hip) without publishing it:
# SET_DIR is the set addon-build.sh made, REGULAR_DEB the regular Cayenslate
# Linux x86_64 package it is for and SOURCE_DIR the source that package was
# built from. REGULAR_RELEASE is that package's release tag and RELEASE_NUMBER
# the number of the run, which makes the add-on's version and tag new.
#
# OUT_DIR gets tag, title, notes.md (the facts of this set followed by
# CAYENSLATE_GPU_ADDONS*.md) and assets/: the .deb, manifest.json, the licence
# notices and SHA256SUMS of them all. addon-publish.sh publishes exactly that.
#
# --check-source only checks that the regular package of SOURCE_DIR reads
# add-ons at all, before anything is built for it.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
fail() { echo "addon-release.sh: $*" >&2; exit 1; }
check_source() {
  grep -qF '"backends.d"' "$1/crates/translate/src/backends.rs" 2>/dev/null \
    || fail "the regular release does not load add-ons: take a newer one"
}
if [ "${1:-}" = --check-source ]; then
  [ "$#" -eq 2 ] || fail "usage: addon-release.sh --check-source SOURCE_DIR"
  check_source "$2"
  exit 0
fi
[ "$#" -eq 5 ] || fail "usage: addon-release.sh BACKEND SET_DIR REGULAR_DEB SOURCE_DIR OUT_DIR"
backend=$1 set_dir=$2 regular=$3 source_dir=$4 out=$5
release=${REGULAR_RELEASE:?} number=${RELEASE_NUMBER:?}
[[ $release =~ ^cayenslate-(beta|v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?)$ ]] \
  || fail "'$release' is not a Cayenslate release"
[[ $number =~ ^[0-9]+$ ]] || fail "bad RELEASE_NUMBER '$number'"
case $backend in
  cuda) name=cuda label=CUDA ;;
  hip) name=rocm label=ROCm/HIP ;;
  *) fail "no add-on backend '$backend'" ;;
esac
check_source "$source_dir"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
[ "$(dpkg-deb -f "$regular" Package)" = cayenslate ] || fail "$regular is not the regular Cayenslate package"
[ "$(dpkg-deb -f "$regular" Architecture)" = amd64 ] || fail "$regular is not for x86_64"
dpkg-deb -x "$regular" "$work/regular"
key=$(jq -er .key "$work/regular/usr/lib/cayenslate/backends/manifest.json" | tr -d '\r')
[[ ";$key;" == *';target=x86_64-unknown-linux-gnu;'* ]] || fail "$regular is not a Linux x86_64 build"
"$here/check-addon.sh" "$key" "$set_dir" "$backend"
# Nothing here has run on a GPU, and the notes say so.
[ "$(jq -r .verification "$set_dir/manifest.json" | tr -d '\r')" = build-only ] \
  || fail "only a build-only set is prepared here"
field() { jq -er ".package.$1 | if type == \"array\" then join(\", \") else . end" "$set_dir/manifest.json" | tr -d '\r'; }
sdk=$(field sdk) gpu_arch=$(field gpu_arch) runtime=$(field runtime)
source=$(field source) build=$(field build)
regular_version=$(dpkg-deb -f "$regular" Version)
version="$regular_version+addon$number"
package="cayenslate-$name"
tag="cayenslate-addon-$name-${release#cayenslate-}-$number"
title="Cayenslate $label add-on for $release, $regular_version (Linux x86_64, not run on a GPU)"

rm -rf "$out"
mkdir -p "$out/assets"
# The set is what check-addon.sh just accepted: its files and nothing else.
root="$work/package"
directory="$root/usr/lib/cayenslate/backends.d/$backend"
mkdir -p "$directory" "$root/DEBIAN"
cp "$set_dir"/* "$directory/"
find "$root" -type d -exec chmod 755 {} +
find "$root" -type f -exec chmod 644 {} +
# No version on the dependency: an update of the regular package is never held
# back, and it ignores an add-on whose key is not its own.
cat > "$root/DEBIAN/control" <<EOF_CONTROL
Package: $package
Version: $version
Architecture: amd64
Maintainer: $(dpkg-deb -f "$regular" Maintainer)
Depends: cayenslate
Section: utils
Priority: optional
Description: $label add-on for Cayenslate's local translation
 Built for Cayenslate $regular_version ($release). Not run on a GPU.
 The $label runtime and the GPU driver are not included.
EOF_CONTROL
deb="${package}_${version}_amd64.deb"
dpkg-deb --root-owner-group --build "$root" "$out/assets/$deb" >/dev/null
cp "$set_dir/manifest.json" "$set_dir"/LICENSE* "$out/assets/"
(cd "$out/assets" && find . -type f ! -name SHA256SUMS | sed 's|^\./||' | LC_ALL=C sort | xargs sha256sum -- > ../SHA256SUMS)
mv "$out/SHA256SUMS" "$out/assets/"

printf '%s\n' "$tag" > "$out/tag"
printf '%s\n' "$title" > "$out/title"
{
  cat <<EOF_NOTES
**実 GPU で一度も動かしていません（build-only）。 / This add-on has never run on a GPU (build-only).**

| | |
|---|---|
| 対象の本体 / For | \`$release\`, \`cayenslate\` $regular_version (Linux x86_64) |
| 本体の .deb の SHA-256 / Regular package | \`$("$here/sha256.sh" "$regular")\` |
| 入れるファイル / File to install | \`$deb\` |
| Backend, SDK | $label, \`$sdk\` |
| 対象 GPU / GPU targets | \`$gpu_arch\` |
| 必要な runtime / Runtime needed | \`$runtime\` |
| ソース / Source | \`$source\` |
| ビルド / Build | $build |

対象の本体かを確かめる（\`match\` と出れば一致） / Check that your installation is the one it is for (prints \`match\`):

\`\`\`sh
[ "\$(jq -r .key /usr/lib/cayenslate/backends/manifest.json)" = '$key' ] && echo match
\`\`\`

EOF_NOTES
  cat "$here/../../CAYENSLATE_GPU_ADDONS.ja.md"
  echo
  cat "$here/../../CAYENSLATE_GPU_ADDONS.md"
} > "$out/notes.md"

echo "tag: $tag"
echo "title: $title"
echo "key: $key"
echo "source: $source"
(cd "$out/assets" && wc -c -- *)
