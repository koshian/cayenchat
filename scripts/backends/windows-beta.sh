#!/usr/bin/env bash
# Git Bash on a fresh Windows runner. Never execute the build's DLLs here.
# Like the Linux publisher, rebuild the package from this run's module set.
set -euo pipefail
dir=${1:?}
here=$(cd "$(dirname "$0")" && pwd)
tag=cayenslate-beta
base=cayenslate-windows-x86_64.zip
backend=${2:-cuda}
[[ $backend == cuda || $backend == rocm ]] || exit 2
zip=${base%.zip}-$backend.zip
tarwin="$(cygpath -u "$SYSTEMROOT")/System32/tar.exe"
check_beta() {
  "$here/regular-release.sh" "$tag" "${ATTACH_SHA:?}" >/dev/null
  digest=$(gh api "repos/$GITHUB_REPOSITORY/releases/tags/$tag" |
    jq -ej --arg name "$base" --arg zip "$zip" '
      if any(.assets[]; .name == $zip or .name == ($zip + ".sha256"))
      then error("Windows add-on already exists, check both files before retrying")
      else .assets[] | select(.name == $name and .state == "uploaded") | .digest end')
  [ "$digest" = "sha256:$base_hash" ] || { echo "Windows beta changed" >&2; exit 1; }
}

gh release download "$tag" -p "$base"
base_hash=$(sha256sum "$base" | cut -d' ' -f1)
printf '%s\n' "$base_hash" | cmp - "$dir/regular.sha256"
check_beta
"$tarwin" -xf "$base" backends/manifest.json
key=$(jq -ej .key backends/manifest.json)
if [ "$backend" = rocm ]; then
  python -I "$here/pack-windows-rocm.py" verify "$base" "$zip" "$dir"
  "$here/check-addon.sh" "$key" backends.d/hip hip
  sha256sum "$zip" > "$zip.sha256"
  check_beta
  # The static ROCm instructions ship with the base. Only CUDA edits the body.
  gh release upload "$tag" "$zip" "$zip.sha256"
  exit 0
fi

(cd "$dir" && sha256sum cuda.tar.gz | cmp - cuda.tar.gz.sha256)
# Take only the files the publisher needs, never paths or links from the tar.
addon=backends.d/cuda
mkdir -p "$addon"
for name in manifest.json ggml-cuda.dll LICENSE-llama.cpp-MIT.txt LICENSE-CCCL.txt LICENSE-CUDA-EULA.txt; do
  tar -xOzf "$dir/cuda.tar.gz" "$addon/$name" > "$addon/$name"
done
"$here/check-addon.sh" "$key" "$addon" cuda
cmp "$here/CCCL-LICENSE.txt" "$addon/LICENSE-CCCL.txt"
jq -e --arg sha "$ATTACH_SHA" --arg url "${BUILD_URL:?}" '
  .package.source == $sha and .package.build == $url and
  .package.gpu_arch == "75-real;80-real;86-real;89-real;90;120a-real" and
  .verification == "build-only"' "$addon/manifest.json"

# Fetch only cuBLAS. The packer also verifies the two DLLs and CUDA EULA.
read -r path sha < <(grep '^libcublas/' "$here/cuda-windows-packages.txt" | tr -d '\r')
curl --proto '=https' -fsSL --retry 3 "https://developer.download.nvidia.com/compute/cuda/redist/$path" -o blas.zip
echo "$sha  blas.zip" | sha256sum --check --strict
"$tarwin" -xf blas.zip
pwsh -NoProfile -File "$here/pack-windows-cuda.ps1" -AddOn "$addon" -Cuda "$(basename "$path" .zip)" -Archive "$zip"
sha256sum --check --strict "$zip.sha256"
"$tarwin" -xOf "$zip" CUDA-NOTICE.txt | bash "$here/../release/cuda-notice.sh" "$ATTACH_SHA" > notice.txt

# A retry after a failed upload may already have the notes for this build.
gh release view "$tag" --json body --jq .body | sed 's/\r$//' > notes.md
section=$(sed 's/\r$//' "$here/../release/windows-cuda.md" && printf '\n' && cat notice.txt)
check_beta
if [[ $(cat notes.md) != *"$section" ]]; then
  printf '\n%s\n' "$section" >> notes.md
  gh release edit "$tag" --notes-file notes.md
fi
gh release upload "$tag" "$zip" "$zip.sha256"
