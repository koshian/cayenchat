#!/usr/bin/env bash
# Usage: generate.sh VERSION OUTDIR MIN_VCREDIST
#
# Writes the WinGet manifests (Koshian.CayenChat, schema 1.28.0) for the final
# release VERSION into OUTDIR/manifests/k/Koshian/CayenChat/VERSION/, ready to be
# copied into a microsoft/winget-pkgs checkout. The URLs point at the
# version-pinned ZIPs of the GitHub release and the SHA-256 values are taken
# from the release's SHA256SUMS (compare them with the ZIPs by hand, see
# scripts/winget/README.md).
# Only final releases are accepted: a pre-release or the rolling beta changes
# under the same URL, which a pinned hash cannot follow.
#
# MIN_VCREDIST (required, for example 14.52.37029.0) becomes the MinimumVersion of
# the Microsoft.VCRedist.2015+ dependency of both architectures, so that an older
# installed runtime is upgraded; see scripts/winget/README.md.
#
# Test hooks: CAYENCHAT_SUMS_FILE (a local SHA256SUMS instead of the download) and
# RELEASE_DATE (YYYY-MM-DD instead of the GitHub API lookup).
set -euo pipefail

USAGE="usage: generate.sh VERSION OUTDIR MIN_VCREDIST"
VERSION="${1:?$USAGE}"
OUT="${2:?$USAGE}"
MIN_VC="${3:?$USAGE}"
REPO="${CAYENCHAT_REPO:-koshian/cayenchat}"

if ! [[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "error: $VERSION is not a final release version (MAJOR.MINOR.PATCH)" >&2
  exit 1
fi
if ! [[ "$MIN_VC" =~ ^[0-9]+(\.[0-9]+){3}$ ]]; then
  echo "error: MIN_VCREDIST $MIN_VC is not a four-part version" >&2
  exit 1
fi

BASE="https://github.com/$REPO/releases/download/v$VERSION"
if [ -n "${CAYENCHAT_SUMS_FILE:-}" ]; then
  SUMS="$(cat "$CAYENCHAT_SUMS_FILE")"
else
  SUMS="$(curl -fsSL "$BASE/SHA256SUMS")"
fi
sha_of() {
  local sum
  sum="$(printf '%s\n' "$SUMS" | awk -v f="$1" '$2 == f { print toupper($1) }')"
  if ! [[ "$sum" =~ ^[0-9A-F]{64}$ ]]; then
    echo "error: no SHA-256 for $1 in SHA256SUMS" >&2
    exit 1
  fi
  printf '%s' "$sum"
}
X64="cayenchat-$VERSION-windows-x86_64.zip"
ARM64="cayenchat-$VERSION-windows-arm64.zip"
SHA_X64="$(sha_of "$X64")"
SHA_ARM64="$(sha_of "$ARM64")"

DIR="$OUT/manifests/k/Koshian/CayenChat/$VERSION"
mkdir -p "$DIR"
ID=Koshian.CayenChat
SCHEMA=1.28.0

cat > "$DIR/$ID.yaml" <<YAML
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.version.$SCHEMA.schema.json

PackageIdentifier: $ID
PackageVersion: $VERSION
DefaultLocale: en-US
ManifestType: version
ManifestVersion: $SCHEMA
YAML

cat > "$DIR/$ID.locale.en-US.yaml" <<YAML
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.defaultLocale.$SCHEMA.schema.json

PackageIdentifier: $ID
PackageVersion: $VERSION
PackageLocale: en-US
Publisher: koshian
PublisherUrl: https://github.com/koshian
PublisherSupportUrl: https://github.com/$REPO/issues
PackageName: CayenChat
PackageUrl: https://github.com/$REPO
License: MPL-2.0 AND GPL-3.0-only
LicenseUrl: https://github.com/$REPO/blob/v$VERSION/LICENSE
PrivacyUrl: https://github.com/$REPO/blob/master/PRIVACY.md
ShortDescription: A compact native IRC desktop client written in Rust and GPUI.
Tags:
- irc
- chat
- client
ReleaseNotesUrl: https://github.com/$REPO/releases/tag/v$VERSION
ManifestType: defaultLocale
ManifestVersion: $SCHEMA
YAML

dependency() { # dependency ARCH
  echo "    PackageDependencies:"
  echo "    - PackageIdentifier: Microsoft.VCRedist.2015+.$1"
  echo "      MinimumVersion: $MIN_VC"
}
installer() { # installer ARCH FILE SHA
  cat <<YAML
- Architecture: $1
  InstallerType: zip
  NestedInstallerType: portable
  NestedInstallerFiles:
  - RelativeFilePath: cayenchat.exe
    PortableCommandAlias: cayenchat
  InstallerUrl: $BASE/$2
  InstallerSha256: $3
  Dependencies:
$(dependency "$1")
YAML
}
# ReleaseDate is optional: leave it out when it cannot be determined. No Scope:
# winget validate warns about a Scope on a portable installer.
if [ -z "${RELEASE_DATE:-}" ]; then
  RELEASE_DATE="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/tags/v$VERSION" 2>/dev/null |
    sed -n 's/.*"published_at": *"\([0-9-]*\)T.*/\1/p' | head -1 || true)"
fi
if [ -n "$RELEASE_DATE" ] && ! [[ "$RELEASE_DATE" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]]; then
  RELEASE_DATE=""
fi
{
  cat <<YAML
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.installer.$SCHEMA.schema.json

PackageIdentifier: $ID
PackageVersion: $VERSION
Platform:
- Windows.Desktop
InstallModes:
- silent
UpgradeBehavior: install
YAML
  if [ -n "$RELEASE_DATE" ]; then echo "ReleaseDate: $RELEASE_DATE"; fi
  echo "Installers:"
  installer x64 "$X64" "$SHA_X64"
  installer arm64 "$ARM64" "$SHA_ARM64"
  echo "ManifestType: installer"
  echo "ManifestVersion: $SCHEMA"
} > "$DIR/$ID.installer.yaml"

echo "$DIR"
