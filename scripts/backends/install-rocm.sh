#!/usr/bin/env bash
# Usage: install-rocm.sh -> installs the pinned ROCm compiler and the HIP,
# rocBLAS and hipBLAS development files from AMD's apt repository (Ubuntu
# 24.04, as root). Only the manual add-on build runs this; nothing of it is
# packaged. A new version is taken only by changing it here on purpose.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
version=$(cat "$here/rocm-version.txt")
key_sha256=2de99e2354646a90d9903e2a669fc4e36b02c1bbff7075c481e12d7edab2c88b

. /etc/os-release
[ "$ID $VERSION_ID" = "ubuntu 24.04" ] || { echo "install-rocm.sh: Ubuntu 24.04 only" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl --proto '=https' --tlsv1.2 -fsSL https://repo.radeon.com/rocm/rocm.gpg.key -o "$work/rocm.asc"
echo "$key_sha256  $work/rocm.asc" | sha256sum --check --strict >/dev/null
install -m 644 "$work/rocm.asc" /etc/apt/keyrings/rocm.asc
echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/rocm.asc] https://repo.radeon.com/rocm/apt/$version noble main" \
  > /etc/apt/sources.list.d/rocm.list
# AMD's packages win over Ubuntu's of the same names.
printf 'Package: *\nPin: release o=repo.radeon.com\nPin-Priority: 600\n' > /etc/apt/preferences.d/rocm
apt-get update
DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
  rocm-llvm hip-dev rocm-device-libs hipblas-dev rocblas-dev
