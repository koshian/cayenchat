#!/bin/sh
# Usage: make-pkg.sh ROOT NAME VERSION OUTPUT DEPENDENCY...
# Runs on FreeBSD. Makes OUTPUT, a package for the FreeBSD it runs on (its
# ABI), from the files under ROOT/usr/local. NAME is cayenchat or cayenslate,
# or its Test Build (`-test`), which installs the same files, so only one of
# the two can be installed. DEPENDENCY names a package in that release's
# repository.
set -eu

root=$1
name=$2
version=$3
output=$4
shift 4

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

find "$root/usr/local" -type d -exec chmod 755 {} +
find "$root/usr/local" -type f -exec chmod 644 {} +

case ${name%-test} in
  cayenchat)
    comment="Compact native IRC client with IRCv3 support"
    desc="CayenChat is a compact native IRC desktop client written in Rust and GPUI."
    category=irc
    chmod 755 "$root/usr/local/bin/cayenchat"
    # The translation daemon (D125); a ref from before it has none.
    if [ -f "$root/usr/local/bin/cayenslated" ]; then
      chmod 755 "$root/usr/local/bin/cayenslated"
    fi
    message="CayenChat runs on X11 and needs a Vulkan driver for your GPU.
Optional: libheif, to convert HEIC images for upload, and xdg-desktop-portal
with a backend (for example xdg-desktop-portal-gtk) and a D-Bus session bus,
for the system file chooser."
    ;;
  cayenslate)
    comment="Translate text on your own computer"
    desc="Cayenslate is the translator of CayenChat as a program of its own."
    category=textproc
    # The programs and their copy of the daemon are in one directory, where
    # they look for each other; the two commands are links to them (D130).
    chmod 755 "$root/usr/local/lib/cayenslate/"*
    mkdir -p "$root/usr/local/bin"
    for command in cayenslate cayenslate-gui; do
      ln -sfn "../lib/cayenslate/$command" "$root/usr/local/bin/$command"
    done
    # A ref from before the Vulkan module (#2071) has none.
    if [ -f "$root/usr/local/lib/cayenslate/backends/libggml-vulkan.so" ]; then
      translation="Translation uses the CPU; a GPU with a Vulkan driver can be chosen in the
settings."
    else
      translation="Translation uses the CPU."
    fi
    message="The window runs on X11 and needs a Vulkan driver. $translation
A CayenChat package from before Cayenslate had its own FreeBSD package also
has /usr/local/bin/cayenslate: update CayenChat before installing this.
The window and translation with a GPU have not been checked on a real FreeBSD."
    ;;
  *)
    echo "::error::unknown package $name"
    exit 1
    ;;
esac
(cd "$root/usr/local" && find . -type f -o -type l) | sed 's|^\./||' | sort > "$work/plist"

cat > "$work/manifest" <<EOF_MANIFEST
name: "$name"
version: "$version"
origin: "$category/$name"
comment: "$comment"
desc: "$desc"
maintainer: "koshian@foxking.org"
www: "https://github.com/koshian/cayenchat"
prefix: "/usr/local"
categories: ["$category"]
licenselogic: "single"
licenses: ["GPLv3"]
messages: [
  { type: install, message: <<EOM
$message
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
