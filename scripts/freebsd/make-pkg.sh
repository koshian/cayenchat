#!/bin/sh
# Usage: make-pkg.sh ROOT NAME VERSION OUTPUT DEPENDENCY...
# Runs on FreeBSD. Makes OUTPUT, a package for the FreeBSD it runs on (its
# ABI), from the files under ROOT/usr/local. DEPENDENCY names a package in
# that release's repository.
set -eu

root=$1
name=$2
version=$3
output=$4
shift 4

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# `cayenslate` is `cayenchat translate` under another name (#1179).
ln -sf cayenchat "$root/usr/local/bin/cayenslate"
find "$root/usr/local" -type d -exec chmod 755 {} +
find "$root/usr/local" -type f -exec chmod 644 {} +
chmod 755 "$root/usr/local/bin/cayenchat"
# The translation daemon (D125); a ref from before it has none.
if [ -f "$root/usr/local/bin/cayenslated" ]; then
  chmod 755 "$root/usr/local/bin/cayenslated"
fi
(cd "$root/usr/local" && find . -type f -o -type l) | sed 's|^\./||' | sort > "$work/plist"

cat > "$work/manifest" <<EOF_MANIFEST
name: "$name"
version: "$version"
origin: "irc/$name"
comment: "Compact native IRC client with IRCv3 support"
desc: "CayenChat is a compact native IRC desktop client written in Rust and GPUI."
maintainer: "koshian@foxking.org"
www: "https://github.com/koshian/cayenchat"
prefix: "/usr/local"
categories: ["irc"]
licenselogic: "single"
licenses: ["GPLv3"]
messages: [
  { type: install, message: <<EOM
CayenChat runs on X11 and needs a Vulkan driver for your GPU.
Optional: libheif, to convert HEIC images for upload, and xdg-desktop-portal
with a backend (for example xdg-desktop-portal-gtk) and a D-Bus session bus,
for the system file chooser.
This build has not been confirmed to work on a real FreeBSD machine; please
report what you find at https://github.com/koshian/cayenchat/issues
EOM
  }
]
deps: {
EOF_MANIFEST
for dependency in "$@"; do
  line=$(pkg rquery '%o %v' "$dependency" | head -n 1)
  if [ -z "$line" ]; then
    echo "::error::no package $dependency"
    exit 1
  fi
  echo "  \"$dependency\": { origin: \"${line% *}\", version: \"${line#* }\" }" >> "$work/manifest"
done
echo '}' >> "$work/manifest"

pkg create -M "$work/manifest" -p "$work/plist" -r "$root" -o "$work/out"
mv "$work/out/$name-$version.pkg" "$output"
