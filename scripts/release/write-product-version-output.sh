#!/usr/bin/env bash
# Validate a product's package version before writing release workflow outputs.
set -euo pipefail

PRODUCT="${1:?product}"
SHA="${2:?commit SHA}"
OUTPUT="${GITHUB_OUTPUT:?GITHUB_OUTPUT}"

VERSION="$("$(dirname "$0")/product-version.sh" "$PRODUCT")"
printf 'sha=%s\nversion=%s\n' "$SHA" "$VERSION" >> "$OUTPUT"
