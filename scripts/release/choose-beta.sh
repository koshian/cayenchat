#!/usr/bin/env bash
# Prints the commit the rolling beta should publish: the newest one on MASTER
# after BETA whose CI passed. Prints nothing when there is nothing to publish
# yet, and fails when commits wait for a beta but none can be published.
#
# usage: choose-beta.sh BETA MASTER < runs.json
# runs.json: the CI push runs on master, [{headSha, status, conclusion}, ...]
set -euo pipefail

beta=$1 master=$2
runs=$(cat)

# First parents only: those are what was pushed to master and has a CI run.
waiting=$(git rev-list --first-parent "$beta..$master")
if [ -z "$waiting" ]; then
  echo "::notice::beta already points at ${master}; nothing to publish." >&2
  exit 0
fi

jq -rn --argjson runs "$runs" --arg waiting "$waiting" '
  ($waiting | split("\n")) as $commits
  | ($runs | map(select(.headSha as $sha | $commits | index($sha)))) as $new
  | ($new | map(select(.conclusion == "success") | .headSha)) as $passed
  | if ($passed | length) > 0 then
      first($commits[] | select(. as $sha | $passed | index($sha)))
    elif any($new[]; .status != "completed") then
      "::notice::CI is still running for the commits after beta; nothing to publish yet.\n"
      | stderr | empty
    else
      "::error::No commit after beta has passed CI (\($commits | length) waiting); the beta is held back.\n"
      | halt_error(1)
    end'
