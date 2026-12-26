#!/usr/bin/env bash
# Replaces the rolling beta of a product with the packages in DIR, built from
# SHA. Run it in a clone that has SHA and may push tags (needs GH_TOKEN).
#
# usage: publish-beta.sh TAG NAME SHA DIR [NOTE]
#   e.g. publish-beta.sh cayenslate-beta Cayenslate "$SHA" dist
# NOTE is appended to the release notes.
set -euo pipefail

tag=$1 name=$2 sha=$3 dir=$4 note=${5:-}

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

# Upload first so a failed upload never leaves the release empty, then drop
# assets from older builds whose names no longer exist.
gh release upload "$tag" "$dir"/* --clobber
gh release view "$tag" --json assets --jq '.assets[].name' |
  while IFS= read -r asset; do
    if [ ! -e "${dir}/${asset}" ]; then
      gh release delete-asset "$tag" "$asset" --yes
    fi
  done

# Last, so a failed run leaves the tag on the previous beta and the next run
# publishes again.
git tag -f "$tag" "$sha"
git push origin "refs/tags/${tag}" --force
