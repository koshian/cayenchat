#!/usr/bin/env bash
# Usage: hip-build.sh [--check-key] REGULAR_DIR [OUT_DIR]
#
# Builds the ROCm/HIP add-on module for one regular Cayenslate Linux x86_64
# package, whose installed directory (usr/lib/cayenslate of the .deb) is
# REGULAR_DIR. Run in the repository root of the source that package was built
# from, on the same toolchain image (ImageOS, ImageVersion), with libvulkan-dev
# and glslc (they are part of the key) and, to build, ROCm (install-rocm.sh).
# The build is the package's own (cargo through the pinned binding) with
# GGML_HIP on top; CPU and Vulkan modules it makes are not collected.
#
# The package's key is what is asked for: this build computes its own and
# stops when they differ, before it builds anything. --check-key stops there.
#
# OUT_DIR gets backends.d/hip (the set), hip.tar.gz of it with its SHA-256 and
# report.txt. HIP_GPU_TARGETS overrides the GPUs built for (gfx names joined
# with `;`).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
check_key=0
if [ "${1:-}" = --check-key ]; then check_key=1; shift; fi
[ "$#" -ge 1 ] || { echo "usage: hip-build.sh [--check-key] REGULAR_DIR [OUT_DIR]" >&2; exit 2; }
regular=$(cd "$1" && pwd)
# The GPUs AMD lists as supported by ROCm 7.2.4 (spec/translation-gpu-ci-distribution-2026-12-11.md).
targets=${HIP_GPU_TARGETS:-gfx908;gfx90a;gfx942;gfx950;gfx1030;gfx1100;gfx1101;gfx1200;gfx1201}
[[ $targets =~ ^gfx[0-9a-f]+(\;gfx[0-9a-f]+)*$ ]] || { echo "hip-build.sh: bad HIP_GPU_TARGETS '$targets'" >&2; exit 2; }
started=$SECONDS

required=$(jq -er .key "$regular/backends/manifest.json")
profile=$(tr ';' '\n' <<<"$required" | sed -n 's/^profile=//p')
[[ $profile =~ ^(release|dist)$ ]] || { echo "hip-build.sh: no profile in the package's key" >&2; exit 1; }
# As cayenslate-package.yml builds the regular package.
export GGML_SSE42=OFF GGML_AVX=OFF GGML_AVX2=OFF GGML_BMI2=OFF GGML_FMA=OFF GGML_F16C=OFF
export BUILD_PROFILE=$profile
VULKAN_VERSION="$(dpkg-query -W -f='${Version}' libvulkan-dev)+glslc-$(dpkg-query -W -f='${Version}' glslc)"
export VULKAN_VERSION
key=$(./scripts/backends/build-key.sh | sed -n 1p)
if [ "$key" != "$required" ]; then
  echo "hip-build.sh: this build's key is not the regular package's" >&2
  diff <(tr ';' '\n' <<<"$required") <(tr ';' '\n' <<<"$key") >&2 || true
  exit 1
fi
echo "key: $key"
[ "$check_key" = 0 ] || exit 0

[ "$#" -eq 2 ] || { echo "usage: hip-build.sh REGULAR_DIR OUT_DIR" >&2; exit 2; }
rm -rf "$2"
mkdir -p "$2"
out=$(cd "$2" && pwd)
export ROCM_PATH=${ROCM_PATH:-/opt/rocm}
# CMake finds AMD's clang through hipconfig.
export PATH="$ROCM_PATH/bin:$PATH"
export CAYENCHAT_BACKEND_KEY=$key
export RUSTFLAGS='--cfg cayenchat_dynamic_backends -C link-arg=-Wl,--disable-new-dtags -C link-arg=-Wl,-rpath,$ORIGIN'
# Given to CMake by the binding's build script; not part of the key, which
# names the regular package's configuration.
export GGML_HIP=ON CMAKE_HIP_ARCHITECTURES=$targets
# AMD's clang would add a RUNPATH to the builder's ROCm, after an empty entry
# (the current directory). The user's loader configuration finds ROCm instead.
export CMAKE_HIP_FLAGS=-fno-rtlib-add-rpath
# cargo does not rerun the binding's build script when only these change, and
# CMake keeps what it has cached: each ROCm and GPU list builds apart.
sdk=$(cat "$ROCM_PATH/.info/version")
configuration=$(printf '%s\n' "$sdk" "$CMAKE_HIP_ARCHITECTURES" "$CMAKE_HIP_FLAGS" | "$here/sha256.sh")
target_dir=${CARGO_TARGET_DIR:-$PWD/target}/hip-${configuration:0:16}
export CARGO_TARGET_DIR=$target_dir
mkdir -p "$target_dir/$profile/build/deps"
cargo build --profile "$profile" --locked -p cayenslated --features cayenslated/llama \
  --message-format=json-render-diagnostics > "$out/build-messages.json"
built=$(jq -rs '[.[] | select(.reason == "build-script-executed" and (.package_id | test("llama-cpp-sys-2"))) | .out_dir] | last // empty' "$out/build-messages.json")
module="$built/backends/libggml-hip.so"
[ -f "$module" ] || { echo "hip-build.sh: the build made no $module" >&2; exit 1; }
rm "$out/build-messages.json"

found=$("$here/check-hip-module.sh" "$module" "$regular" "$targets")

# The licences of what is compiled into the module, from the SDK it was built
# with: HIP and rocBLAS/hipBLAS headers, the device libraries' GPU code and
# LLVM's compiler support code.
notices="$out/notices"
mkdir "$notices"
for entry in HIP:hip ROCm-Device-Libs:rocm-device-libs rocBLAS:rocblas hipBLAS:hipblas LLVM:rocm-llvm; do
  name=${entry%%:*} component=${entry#*:}
  source=$(find "$ROCM_PATH/share/doc/$component" "/usr/share/doc/$component" -maxdepth 2 \
    \( -iname 'LICENSE*' -o -name copyright \) -type f 2>/dev/null | LC_ALL=C sort | head -n1) || true
  [ -n "$source" ] || { echo "hip-build.sh: no licence of $component: not to be published" >&2; exit 1; }
  cp "$source" "$notices/LICENSE-$name.txt"
done

package=$(jq -cn \
  --arg sdk "rocm-$sdk" \
  --arg gpu_arch "$targets" \
  --argjson runtime "$(readelf -d "$module" | sed -n 's/.*(NEEDED).*\[\(lib\(amdhip64\|rocblas\|hipblas\)\.so[.0-9]*\)\]$/\1/p' | jq -Rsc 'split("\n") - [""]')" \
  --arg source "$(git rev-parse HEAD)" \
  --arg build "${BUILD_URL:-local}" \
  '{backend: "hip", sdk: $sdk, gpu_arch: $gpu_arch, runtime: $runtime, source: $source, build: $build}')
set_dir="$out/backends.d/hip"
# No GPU on the builder: build-only until it has run on a real one.
STAGE_PACKAGE=$package STAGE_NOTICES=$(find "$notices" -type f | LC_ALL=C sort) \
  "$here/stage.sh" "$key" "$set_dir" build-only "$module"
rm -rf "$notices"
"$here/check-addon.sh" "$key" "$set_dir" hip
tar -C "$out" --sort=name --owner=0 --group=0 --numeric-owner -czf "$out/hip.tar.gz" backends.d/hip
(cd "$out" && sha256sum hip.tar.gz > hip.tar.gz.sha256)

{
  echo "key: $key"
  echo "package: $package"
  echo "$found"
  echo "size:"
  (cd "$out" && wc -c hip.tar.gz backends.d/hip/*)
  echo "sha256:"
  (cd "$out" && cat hip.tar.gz.sha256 && sha256sum backends.d/hip/*)
  echo "seconds: $((SECONDS - started))"
  echo "verification: build-only (no GPU)"
} | tee "$out/report.txt"
