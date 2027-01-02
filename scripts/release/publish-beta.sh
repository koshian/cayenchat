#!/usr/bin/env bash
# Replaces the rolling beta of a product with the packages in DIR, built from
# SHA. Run it in a clone that has SHA and may push tags (needs GH_TOKEN).
#
# usage: publish-beta.sh TAG NAME SHA DIR [NOTE [RETAINED]]
#   e.g. publish-beta.sh cayenslate-beta Cayenslate "$SHA" dist
# NOTE is appended to the release notes.
# RETAINED has markers for add-ons verified against this beta before upload.
set -euo pipefail

tag=$1 name=$2 sha=$3 dir=$4 note=${5:-} retained=${6:-}

# Match the Windows bundle's notice and source before changing the release.
cuda="$dir/cayenslate-windows-x86_64-with-cuda.zip"
if [ "$tag" = cayenslate-beta ] && [ -f "$cuda" ]; then
  notice=$(sed 's/\r$//' "$(dirname "$0")/CUDA-NOTICE.txt")
  expected="$notice

Cayenslate source — https://github.com/koshian/cayenchat/tree/$sha"
  # Compare the bytes as a stream: a shell variable would drop NULs.
  if [ -z "$notice" ] || ! unzip -p "$cuda" CUDA-NOTICE.txt | sed 's/\r$//' |
    cmp -s - <(printf '%s\n' "$expected"); then
    echo "::error::CUDA-NOTICE.txt does not match this beta" >&2
    exit 1
  fi
  note="$note

$expected"
fi

# The release must already exist: creating it here would create the tag before
# the upload, and a failed upload would then look published.
if ! gh release view "$tag" >/dev/null 2>&1; then
  echo "::error::The ${tag} release does not exist. Create it once by hand (a prerelease on the ${tag} tag) and run this workflow again."
  exit 1
fi
gh release edit "$tag" \
  --title "${name} Beta $(date -u +'%Y-%m-%d') (${sha::7})" \
  --target "$sha" \
  --prerelease \
  --latest=false \
  --notes "Rolling beta build of ${name} from master (${sha}).${note:+

$note}"

# Drop incompatible optional packages before the new .deb can be visible.
# Keep old base packages until their replacements have uploaded.
obsolete=()
assets=$(gh release view "$tag" --json assets --jq '.assets[].name')
while IFS= read -r asset; do
  [ -n "$asset" ] && [ ! -e "$dir/$asset" ] || continue
  if [ -n "$retained" ] && [[ $asset == cayenslate-linux-x86_64-*.deb* ]]; then
    [ -f "$retained/$asset" ] || gh release delete-asset "$tag" "$asset" --yes
  else
    obsolete+=("$asset")
  fi
done <<< "$assets"
gh release upload "$tag" "$dir"/* --clobber
for asset in "${obsolete[@]}"; do
  gh release delete-asset "$tag" "$asset" --yes
done

# Last, so a failed run leaves the tag on the previous beta and the next run
# publishes again.
git tag -f "$tag" "$sha"
git push origin "refs/tags/${tag}" --force
