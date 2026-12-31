#!/usr/bin/env bash
# Usage: regular-release.sh TAG [SHA] -> prints the commit the regular
# Cayenslate release TAG was built from, and fails unless it is a commit of
# origin/master (and SHA, when given). The package's compatibility key does not
# name its source, so an add-on is bound to it here: before building, after
# downloading the package and again before publishing.
#
# A versioned release has an annotated tag that never moves. The rolling beta
# is updated in steps (scripts/release/publish-beta.sh: the release's target,
# then the packages, then the tag), so its tag and target must agree.
#
# Run in a checkout with history; needs GITHUB_REPOSITORY and an
# authenticated `gh`.
set -euo pipefail
[ "$#" -ge 1 ] && [ "$#" -le 2 ] || { echo "usage: regular-release.sh TAG [SHA]" >&2; exit 2; }
tag=$1
fail() { echo "regular-release.sh: $*" >&2; exit 1; }
[[ $tag =~ ^cayenslate-(beta|v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?)$ ]] \
  || fail "'$tag' is not a Cayenslate release"

ref=$(gh api "repos/${GITHUB_REPOSITORY:?}/git/ref/tags/$tag")
type=$(jq -r .object.type <<<"$ref")
sha=$(jq -r .object.sha <<<"$ref")
if [ "$type" = tag ]; then
  sha=$(gh api "repos/$GITHUB_REPOSITORY/git/tags/$sha" --jq '.object | select(.type == "commit") | .sha')
elif [ "$tag" != cayenslate-beta ]; then
  fail "$tag is not an annotated tag"
fi
[[ $sha =~ ^[0-9a-f]{40}$ ]] || fail "$tag names no commit"
if [ "$tag" = cayenslate-beta ]; then
  target=$(gh api "repos/$GITHUB_REPOSITORY/releases/tags/$tag" --jq .target_commitish)
  [ "$target" = "$sha" ] || fail "$tag is being updated (tag $sha, release $target): run again later"
fi
[ "$#" -eq 1 ] || [ "$sha" = "$2" ] || fail "$tag is at $sha, not $2"
git merge-base --is-ancestor "$sha" origin/master || fail "$sha of $tag is not on master"
echo "$sha"
