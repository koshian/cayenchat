#!/usr/bin/env bash
# Usage: product-version.sh PRODUCT
# Prints the Cargo version of PRODUCT (cayenchat or cayenslate), read from the
# crate that is the product's program: `cayenchat-ui`, or `cayenslate` and
# `cayenslate-gui`, which must agree. Cayenslate's version is its own; the
# shared daemon `cayenslated` has the workspace version and is not read here.
set -euo pipefail

PRODUCT="${1:?product}"
case "$PRODUCT" in
  cayenchat) CRATES='["cayenchat-ui"]' ;;
  cayenslate) CRATES='["cayenslate","cayenslate-gui"]' ;;
  *) echo "::error::Unknown product $PRODUCT" >&2; exit 1 ;;
esac
VERSIONS="$(cargo metadata --no-deps --format-version 1 | jq -r --argjson crates "$CRATES" \
  '[.packages[] | select(.name as $n | $crates | index($n)) | .version] | unique | join(" ")')"
case "$VERSIONS" in
  "") echo "::error::No crate of $PRODUCT found" >&2; exit 1 ;;
  *" "*) echo "::error::The crates of $PRODUCT have different versions: $VERSIONS" >&2; exit 1 ;;
esac
echo "$VERSIONS"
