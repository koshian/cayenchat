#!/usr/bin/env bash
# Usage: addon-build.sh cuda|hip [--check-key] REGULAR_DIR [OUT_DIR]
#
# Builds the CUDA or ROCm/HIP add-on module for one regular Cayenslate x86_64
# package: Linux, whose installed directory (usr/lib/cayenslate of the .deb) is
# REGULAR_DIR, or Windows (CUDA only; Git Bash), whose unpacked .zip is. Run in
# the repository root of the source that package was built from, on the same
# toolchain image (ImageOS, ImageVersion) and, to build, with the SDK
# (install-cuda.sh, install-cuda-windows.sh or install-rocm.sh). Linux needs
# libvulkan-dev and glslc (they are part of the key); Windows an x64 Visual
# Studio developer environment and CUDA_PATH. The build is the package's own
# (cargo through the pinned binding) with GGML_CUDA or GGML_HIP on top; CPU and
# Vulkan modules it makes are not collected.
#
# The package's key is what is asked for: this build computes its own and
# stops when they differ, before it builds anything. --check-key stops there.
#
# OUT_DIR gets backends.d/<backend> (the set), <backend>.tar.gz of it with its
# SHA-256 and report.txt. CUDA_GPU_TARGETS (CMAKE_CUDA_ARCHITECTURES) or
# HIP_GPU_TARGETS (gfx names joined with `;`) override the GPUs built for.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
usage() { echo "usage: addon-build.sh cuda|hip [--check-key] REGULAR_DIR [OUT_DIR]" >&2; exit 2; }
[ "$#" -ge 1 ] || usage
backend=$1
shift
case $(uname -s) in
  MINGW* | MSYS*) windows=1 module_name=ggml-$backend.dll ;;
  *) windows=0 module_name=libggml-$backend.so ;;
esac
# The default GPUs: spec/translation-gpu-ci-distribution-2026-12-11.md.
case $backend in
  cuda)
    targets=${CUDA_GPU_TARGETS:-75-real;80-real;86-real;89-real;90;120a-real}
    target='[0-9]+a?(-real|-virtual)?'
    ;;
  hip)
    [ "$windows" = 0 ] || { echo "addon-build.sh: no ROCm/HIP add-on for Windows (see the spec)" >&2; exit 2; }
    targets=${HIP_GPU_TARGETS:-gfx908;gfx90a;gfx942;gfx950;gfx1030;gfx1100;gfx1101;gfx1200;gfx1201}
    target='gfx[0-9a-f]+'
    ;;
  *) usage ;;
esac
check_key=0
if [ "${1:-}" = --check-key ]; then check_key=1; shift; fi
[ "$#" -ge 1 ] || usage
regular=$(cd "$1" && pwd)
[[ $targets =~ ^$target(\;$target)*$ ]] || { echo "addon-build.sh: bad GPU targets '$targets'" >&2; exit 2; }
started=$SECONDS

required=$(jq -er .key "$regular/backends/manifest.json" | tr -d '\r')
profile=$(tr ';' '\n' <<<"$required" | sed -n 's/^profile=//p')
[[ $profile =~ ^(release|dist)$ ]] || { echo "addon-build.sh: no profile in the package's key" >&2; exit 1; }
# As cayenslate-package.yml builds the regular package.
export GGML_SSE42=OFF GGML_AVX=OFF GGML_AVX2=OFF GGML_BMI2=OFF GGML_FMA=OFF GGML_F16C=OFF
export BUILD_PROFILE=$profile
if [ "$windows" = 1 ]; then
  # The package's Vulkan SDK pin, which its build put in the key. The SDK
  # itself is not needed: no Vulkan module is built.
  VULKAN_VERSION=$(sed -n 's/^ *VERSION: \([0-9][0-9.]*\)\r*$/\1/p' .github/workflows/cayenslate-package.yml)
else
  VULKAN_VERSION="$(dpkg-query -W -f='${Version}' libvulkan-dev)+glslc-$(dpkg-query -W -f='${Version}' glslc)"
fi
export VULKAN_VERSION
key=$(./scripts/backends/build-key.sh | sed -n 1p)
if [ "$key" != "$required" ]; then
  echo "addon-build.sh: this build's key is not the regular package's" >&2
  diff <(tr ';' '\n' <<<"$required") <(tr ';' '\n' <<<"$key") >&2 || true
  exit 1
fi
echo "key: $key"
[ "$check_key" = 0 ] || exit 0

[ "$#" -eq 2 ] || usage
rm -rf "$2"
mkdir -p "$2"
out=$(cd "$2" && pwd)

# The GGML_* and CMAKE_* given here reach CMake through the binding's build
# script. They are not part of the key, which names the regular package's
# configuration, so nothing but the backend and what it needs is added.
case $backend in
  cuda)
    if [ "$windows" = 1 ]; then
      : "${CUDA_PATH:?the SDK of install-cuda-windows.sh}"
      cuda=$(cygpath -u "$CUDA_PATH")
      export CUDA_PATH=$(cygpath -m "$CUDA_PATH")
      # MSVC's link.exe before Git's, and the Ninja generator the package uses.
      export PATH="$cuda/bin:$(dirname "$(command -v cl.exe)"):$PATH"
      export CMAKE_GENERATOR=Ninja
    else
      export CUDA_PATH=${CUDA_PATH:-/usr/local/cuda-13.0}
      export PATH="$CUDA_PATH/bin:$PATH"
    fi
    sdk=$(nvcc --version | tr -d '\r' | sed -n 's/.*, V\([0-9][0-9.]*\)$/\1/p')
    [ -n "$sdk" ] || { echo "addon-build.sh: nvcc names no version" >&2; exit 1; }
    sdk="cuda-$sdk"
    # Keep Linux on the shared runtime. On Windows choose the library named
    # in CUDA Attachment A for both ggml's link and nvcc's implicit runtime.
    # GGML_STATIC selects cudart_static, while the backend remains a DLL.
    settings=(GGML_CUDA=ON GGML_CUDA_NCCL=OFF "CMAKE_CUDA_ARCHITECTURES=$targets"
      CMAKE_SKIP_RPATH=ON)
    if [ "$windows" = 1 ]; then
      settings+=(GGML_STATIC=ON CMAKE_CUDA_RUNTIME_LIBRARY=Static)
    else
      settings+=(CMAKE_CUDA_RUNTIME_LIBRARY=Shared)
    fi
    runtime='cudart|cublas|cublasLt|cuda'
    ;;
  hip)
    export ROCM_PATH=${ROCM_PATH:-/opt/rocm}
    # CMake finds AMD's clang through hipconfig.
    export PATH="$ROCM_PATH/bin:$PATH"
    sdk="rocm-$(cat "$ROCM_PATH/.info/version")"
    # AMD's clang would add a RUNPATH to the builder's ROCm, after an empty
    # entry (the current directory). The user's loader configuration finds
    # ROCm instead.
    settings=(GGML_HIP=ON "CMAKE_HIP_ARCHITECTURES=$targets" CMAKE_HIP_FLAGS=-fno-rtlib-add-rpath)
    runtime='amdhip64|rocblas|hipblas'
    ;;
esac
export "${settings[@]}"
export CAYENCHAT_BACKEND_KEY=$key
if [ "$windows" = 1 ]; then
  export RUSTFLAGS='--cfg cayenchat_dynamic_backends'
  digits=8 # MSVC's paths are short
else
  export RUSTFLAGS='--cfg cayenchat_dynamic_backends -C link-arg=-Wl,--disable-new-dtags -C link-arg=-Wl,-rpath,$ORIGIN'
  digits=16
fi
# cargo does not rerun the binding's build script when only CMAKE_* change,
# and CMake keeps what it has cached: each SDK and configuration builds apart.
configuration=$(printf '%s\n' "$sdk" "${settings[@]}" | "$here/sha256.sh")
target_dir=${CARGO_TARGET_DIR:-$PWD/target}/$backend-${configuration:0:digits}
export CARGO_TARGET_DIR=$target_dir
mkdir -p "$target_dir/$profile/build/deps"
cargo build --profile "$profile" --locked -p cayenslated --features cayenslated/llama \
  --message-format=json-render-diagnostics > "$out/build-messages.json"
built=$(jq -rs '[.[] | select(.reason == "build-script-executed" and (.package_id | test("llama-cpp-sys-2"))) | .out_dir] | last // empty' "$out/build-messages.json" | tr -d '\r')
[ "$windows" = 0 ] || built=$(cygpath -u "$built")
if [ "$windows" = 1 ]; then
  # dumpbin cannot distinguish the two loaders compiled into the DLL.
  links=$(grep -iE '^ *LINK_LIBRARIES = .*cudart' "$built/build/build.ninja")
  echo "$links"
  if [[ $links != *cudart_static.lib* || $links == *cudart.lib* ]]; then
    echo "addon-build.sh: expected only cudart_static.lib for Windows" >&2
    exit 1
  fi
fi
module="$built/backends/$module_name"
[ -f "$module" ] || { echo "addon-build.sh: the build made no $module" >&2; exit 1; }
rm "$out/build-messages.json"

found=$("$here/check-module.sh" "$backend" "$module" "$regular" "$targets")

# The licences of what is compiled into the module, from the SDK it was built
# with.
notices="$out/notices"
mkdir "$notices"
notice() { # NAME FILE
  [ -n "$2" ] && [ -f "$2" ] || { echo "addon-build.sh: no licence of $1: not to be published" >&2; exit 1; }
  cp "$2" "$notices/LICENSE-$1.txt"
}
case $backend in
  cuda)
    # The CUDA Toolkit EULA (crt headers, what nvcc adds), and CCCL's licences
    # (ggml-cuda compiles CUB's kernels in; its packages carry only the EULA).
    if [ "$windows" = 1 ]; then eula=$cuda/EULA.txt; else eula=/usr/share/doc/cuda-cudart-13-0/copyright; fi
    notice CUDA-EULA "${CUDA_EULA:-$eula}"
    notice CCCL "$here/CCCL-LICENSE.txt"
    ;;
  hip)
    # HIP and rocBLAS/hipBLAS headers, the device libraries' GPU code and
    # LLVM's compiler support code.
    for entry in HIP:hip ROCm-Device-Libs:rocm-device-libs rocBLAS:rocblas hipBLAS:hipblas LLVM:rocm-llvm; do
      component=${entry#*:}
      notice "${entry%%:*}" "$(find "$ROCM_PATH/share/doc/$component" "/usr/share/doc/$component" -maxdepth 2 \
        \( -iname 'LICENSE*' -o -name copyright \) -type f 2>/dev/null | LC_ALL=C sort | head -n1)"
    done
    ;;
esac

if [ "$windows" = 1 ]; then
  needs=$(sed -n 's/^needed: //p' <<<"$found" | tr ' ' '\n' | grep '^cublas') || true
else
  needs=$(readelf -d "$module" | sed -n "s/.*(NEEDED).*\[\(lib\($(sed 's/|/\\|/g' <<<"$runtime")\)\.so[.0-9]*\)\]$/\1/p")
fi
package=$(jq -cn \
  --arg backend "$backend" \
  --arg sdk "$sdk" \
  --arg gpu_arch "$targets" \
  --argjson runtime "$(jq -Rsc 'split("\n") - [""]' <<<"$needs")" \
  --arg source "$(git rev-parse HEAD)" \
  --arg build "${BUILD_URL:-local}" \
  '{backend: $backend, sdk: $sdk, gpu_arch: $gpu_arch, runtime: $runtime, source: $source, build: $build}' | tr -d '\r')
set_dir="$out/backends.d/$backend"
# No GPU on the builder: build-only until it has run on a real one.
STAGE_PACKAGE=$package STAGE_NOTICES=$(find "$notices" -type f | LC_ALL=C sort) \
  "$here/stage.sh" "$key" "$set_dir" build-only "$module"
rm -rf "$notices"
"$here/check-addon.sh" "$key" "$set_dir" "$backend"
tar -C "$out" --sort=name --owner=0 --group=0 --numeric-owner -czf "$out/$backend.tar.gz" "backends.d/$backend"
(cd "$out" && sha256sum "$backend.tar.gz" > "$backend.tar.gz.sha256")

{
  echo "key: $key"
  echo "package: $package"
  echo "$found"
  echo "size:"
  (cd "$out" && wc -c "$backend.tar.gz" "backends.d/$backend"/*)
  echo "sha256:"
  (cd "$out" && cat "$backend.tar.gz.sha256" && sha256sum "backends.d/$backend"/*)
  echo "seconds: $((SECONDS - started))"
  echo "verification: build-only (no GPU)"
} | tee "$out/report.txt"
