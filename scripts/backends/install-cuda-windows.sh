#!/usr/bin/env bash
# Usage: install-cuda-windows.sh DEST -> unpacks the pinned CUDA redistributables
# (cuda-windows-packages.txt: compiler, runtime, cuBLAS, NVML headers, cuobjdump) from
# NVIDIA into DEST, one CUDA_PATH tree, checking each SHA-256. Nothing is
# installed on the system and no driver is involved. Only the manual add-on
# build runs this (Git Bash); nothing of it is packaged. A new version is taken
# only by changing cuda-windows-packages.txt on purpose.
set -euo pipefail
[ "$#" -eq 1 ] || { echo "usage: install-cuda-windows.sh DEST" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
dest=$1
[ ! -e "$dest" ] || { echo "install-cuda-windows.sh: $dest already exists" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$dest"
grep -v '^#' "$here/cuda-windows-packages.txt" | tr -d '\r' | while read -r path sha256; do
  archive="$work/${path##*/}"
  curl --proto '=https' --tlsv1.2 -fsSL --retry 3 \
    "https://developer.download.nvidia.com/compute/cuda/redist/$path" -o "$archive"
  echo "$sha256  $archive" | sha256sum --check --strict >/dev/null
  # Each archive holds one folder of its own name. Windows' tar reads zip;
  # Git Bash has no unzip.
  mkdir "$work/unpacked"
  "$(cygpath -u "$SYSTEMROOT")/System32/tar.exe" -xf "$(cygpath -m "$archive")" -C "$(cygpath -m "$work/unpacked")"
  cp -r "$work/unpacked/$(basename "$path" .zip)/." "$dest/"
  # Every archive has a LICENSE of its own; the runtime's is the EULA that goes
  # into the add-on's notices (addon-build.sh).
  case $path in cuda_cudart/*) cp "$work/unpacked/$(basename "$path" .zip)/LICENSE" "$dest/EULA.txt" ;; esac
  rm -rf "$work/unpacked" "$archive"
  echo "$path"
done
