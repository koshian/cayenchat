#!/usr/bin/env bash
# Runs the jobs of a failed beta run again, ten minutes later, when all
# that went wrong is that GitHub had no runner for them.
#
# usage: retry-beta.sh WORKFLOW_ID RUN ATTEMPT   (needs GH_TOKEN and GH_REPO)
set -euo pipefail

workflow=$1 run=$2 attempt=$3

# No runner took the job: it was cancelled without one, and the run failed
# (one cancelled by hand is "cancelled"). The jobs of an attempt do not change.
jobs=$(gh api --paginate "repos/${GH_REPO}/actions/runs/${run}/attempts/${attempt}/jobs" \
  --jq '.jobs[] | select(.conclusion != "success" and .conclusion != "skipped")
    | if .conclusion == "cancelled" and (.runner_id // 0) == 0 then "no-runner" else "failed" end')
if [ "$(sort -u <<<"$jobs")" != no-runner ]; then
  echo "::notice::Not a missing runner; not retried."
  exit 0
fi
sleep 600

# Everything that may have changed meanwhile is read after the wait. A run keeps
# its ID when it is run again, so its attempt tells whether someone did that.
state=$(gh api "repos/${GH_REPO}/actions/runs/${run}" --jq '"\(.run_attempt) \(.status) \(.conclusion)"')
if [ "$state" != "$attempt completed failure" ]; then
  echo "::notice::The run has been run again since attempt ${attempt}; not retried."
  exit 0
fi
# A newer run publishes a newer commit; do not replace it with this one.
latest=$(gh run list --workflow "$workflow" --limit 1 --json databaseId --jq '.[0].databaseId')
if [ "$latest" != "$run" ]; then
  echo "::notice::A newer run of this beta has started; not retried."
  exit 0
fi
gh run rerun "$run" --failed
