#!/usr/bin/env bash
# Usage: install-cuda.sh -> installs the pinned CUDA compiler and the runtime,
# driver stub and cuBLAS development files (cuda-packages.txt) from NVIDIA's
# apt repository (Ubuntu 24.04, as root). Only the manual add-on build runs
# this; nothing of it is packaged. A new version is taken only by changing
# cuda-packages.txt on purpose.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# The package that sets up NVIDIA's repository, its signing key and its pin.
keyring=cuda-keyring_1.1-1_all.deb
keyring_sha256=d2a6b11c096396d868758b86dab1823b25e14d70333f1dfa74da5ddaf6a06dba

. /etc/os-release
[ "$ID $VERSION_ID" = "ubuntu 24.04" ] || { echo "install-cuda.sh: Ubuntu 24.04 only" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl --proto '=https' --tlsv1.2 -fsSL "https://developer.download.nvidia.com/compute/cuda/repos/ubuntu2404/x86_64/$keyring" -o "$work/$keyring"
echo "$keyring_sha256  $work/$keyring" | sha256sum --check --strict >/dev/null
dpkg -i "$work/$keyring"
apt-get update
mapfile -t packages < "$here/cuda-packages.txt"
DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "${packages[@]}"
