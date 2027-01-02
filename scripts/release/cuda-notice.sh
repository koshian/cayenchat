#!/usr/bin/env bash
# Compare the bytes from the ZIP on stdin: a shell variable would drop NULs.
# Only the trusted notice and the expected source go into release notes.
set -euo pipefail
notice=$(sed 's/\r$//' "$(dirname "$0")/CUDA-NOTICE.txt")
expected="$notice

Cayenslate source — https://github.com/koshian/cayenchat/tree/${1:?}"
if [ -z "$notice" ] || ! sed 's/\r$//' | cmp -s - <(printf '%s\n' "$expected"); then
  echo "::error::CUDA-NOTICE.txt does not match this beta" >&2
  exit 1
fi
printf '%s\n' "$expected"
