#!/usr/bin/env bash
# Usage: sha256.sh [FILE] -> prints the SHA-256 (64 hex digits) of FILE, or of
# standard input without it. macOS has `shasum` rather than `sha256sum`.
set -euo pipefail
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum "$@" | cut -d' ' -f1
else
  shasum -a 256 "$@" | cut -d' ' -f1
fi
