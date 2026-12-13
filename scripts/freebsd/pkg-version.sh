#!/usr/bin/env bash
# Usage: pkg-version.sh CARGO_VERSION [BUILD_TIME]
# Prints the FreeBSD package version. A release is the Cargo version with
# `-rc.1` written `.rc1`. A beta or Test Build passes BUILD_TIME (UTC,
# YYYYMMDDHHMM), so that it sorts before the release of the same version and
# after the builds made before it (spec/development.md, "FreeBSD packages").
set -euo pipefail

version=$1
base=${version%%-*}
pre=
if [ "$base" != "$version" ]; then
  pre=${version#*-}
  pre=.${pre//./}
fi
result=$base$pre
if ! [[ $result =~ ^[0-9]+\.[0-9]+\.[0-9]+(\.(alpha|beta|rc)[0-9]+)?$ ]]; then
  echo "::error::No FreeBSD package version for $version" >&2
  exit 1
fi
if [ $# -gt 1 ]; then
  [[ $2 =~ ^[0-9]{12}$ ]] || { echo "::error::Not a build time: $2" >&2; exit 1; }
  result=$result.beta$2
fi
echo "$result"
