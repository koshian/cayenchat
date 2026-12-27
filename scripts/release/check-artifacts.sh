#!/usr/bin/env bash
# Usage: check-artifacts.sh DIR VERSION [PRODUCT]
# Fails unless DIR holds exactly the release packages of PRODUCT (cayenchat,
# the default, or cayenslate) for VERSION.
set -euo pipefail

DIR="$1"
VERSION="$2"
PRODUCT="${3:-cayenchat}"
case "$PRODUCT" in
  cayenchat)
    EXPECTED="cayenchat-${VERSION}-freebsd14-x86_64.pkg
cayenchat-${VERSION}-freebsd15-x86_64.pkg
cayenchat-${VERSION}-headless-linux-x86_64.tar.gz
cayenchat-${VERSION}-linux-x86_64.deb
cayenchat-${VERSION}-macos-arm64.zip
cayenchat-${VERSION}-windows-arm64.zip
cayenchat-${VERSION}-windows-x86_64.zip"
    ;;
  cayenslate)
    EXPECTED="cayenslate-${VERSION}-freebsd14-x86_64.pkg
cayenslate-${VERSION}-freebsd15-x86_64.pkg
cayenslate-${VERSION}-linux-x86_64.deb
cayenslate-${VERSION}-macos-arm64.zip
cayenslate-${VERSION}-windows-arm64.zip
cayenslate-${VERSION}-windows-x86_64.zip"
    ;;
  *)
    echo "::error::Unknown product $PRODUCT"
    exit 1
    ;;
esac
if [ "$(ls "$DIR")" != "$EXPECTED" ]; then
  echo "::error::Unexpected release artifacts:"
  ls "$DIR"
  exit 1
fi
