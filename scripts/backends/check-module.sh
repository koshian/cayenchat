#!/usr/bin/env bash
# Usage: check-module.sh cuda|hip MODULE LIB_DIR TARGETS -> checks a built
# libggml-cuda.so or libggml-hip.so: it needs only the system's C/C++ runtime,
# the listed libraries of the vendor's SDK and the ggml-base of the regular
# package (LIB_DIR); it has no RPATH or RUNPATH; every symbol resolves; and it
# has code for exactly the GPUs of TARGETS (CMAKE_CUDA_ARCHITECTURES or gfx
# names, joined with `;`). The SDK is found in CUDA_PATH (/usr/local/cuda-13.0)
# or ROCM_PATH (/opt/rocm). Prints what it found.
#
# A ggml-cuda.dll (Windows) is checked by its imports (dumpbin): the Visual
# C++ runtime and Windows, the ggml-base and CUDA DLLs listed below. Whether
# they resolve is verify-windows-addon.ps1's to check.
set -euo pipefail
[ "$#" -eq 4 ] || { echo "usage: check-module.sh cuda|hip MODULE LIB_DIR TARGETS" >&2; exit 2; }
backend=$1 module=$2 libs=$3 targets=$4
fail() { echo "check-module.sh: $*" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

windows_dependencies() {
  [ "$backend" = cuda ] || fail "no Windows $backend add-on"
  local listed needed library
  listed=$(dumpbin -nologo -dependents "$module" | tr -d '\r') || fail "dumpbin cannot read $module"
  needed=$(grep -iE '^    [^ ]+\.dll$' <<<"$listed" | tr -d ' ' | tr '[:upper:]' '[:lower:]' | LC_ALL=C sort) || true
  [ -n "$needed" ] || fail "no dependencies read from $module"
  echo "needed:" $needed
  for library in $needed; do
    case $library in
      ggml-base.dll | cublas64_13.dll | cublaslt64_13.dll) ;;
      nvcuda.dll) ;; # comes with the driver, in System32
      kernel32.dll | advapi32.dll | msvcp140.dll | vcruntime140.dll | vcruntime140_1.dll | vcomp140.dll | api-ms-win-*.dll) ;;
      *) fail "$module needs $library, which is neither the system's nor listed for $backend" ;;
    esac
  done
  # No cudart64_13.dll: CUDA 13.5's Windows cudart.lib puts the runtime into
  # the module instead of importing it.
  for library in ggml-base cublas64_13; do
    grep -qx "$library\.dll" <<<"$needed" || fail "$module does not import $library.dll"
  done
}

linux_dependencies() {
  case $backend in
    cuda)
      cuda=${CUDA_PATH:-/usr/local/cuda-13.0}
      vendor='libcudart libcublas libcublasLt libcuda'
      # libcuda.so.1 comes with the driver; a builder has only the SDK's stub.
      ln -s "$cuda/targets/x86_64-linux/lib/stubs/libcuda.so" "$work/libcuda.so.1"
      sdk_libs="$cuda/targets/x86_64-linux/lib:$work"
      ;;
    hip)
      vendor='libamdhip64 librocblas libhipblas'
      sdk_libs=${ROCM_PATH:-/opt/rocm}/lib
      ;;
    *) fail "no add-on backend '$backend'" ;;
  esac

  dynamic=$(readelf -d "$module")
  if grep -E '\((RPATH|RUNPATH)\)' <<<"$dynamic" >&2; then fail "$module has an RPATH or RUNPATH"; fi
  needed=$(sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p' <<<"$dynamic" | LC_ALL=C sort)
  [ -n "$needed" ] || fail "no dependencies read from $module"
  echo "needed:" $needed
  for library in $needed; do
    case $library in
      libggml-base.so.*) ;;
      libstdc++.so.6 | libgcc_s.so.1 | libc.so.6 | libm.so.6 | libdl.so.2 | libpthread.so.0 | librt.so.1 | ld-linux-x86-64.so.2) ;;
      *) [[ " $vendor " == *" ${library%%.so.*} "* ]] \
        || fail "$module needs $library, which is neither the system's nor listed for $backend" ;;
    esac
  done
  for library in libggml-base $vendor; do
    grep -q "^$library\.so\." <<<"$needed" || fail "$module does not link $library"
  done

  resolved=$(LD_LIBRARY_PATH="$libs:$sdk_libs" ldd -r "$module" 2>&1)
  if grep -E 'not found|undefined symbol' <<<"$resolved" >&2; then fail "$module does not resolve"; fi
  grep -q "libggml-base\.so\..* => $libs/" <<<"$resolved" || fail "ggml-base is not the one of $libs"
}

case $module in
  *.dll) windows_dependencies ;;
  *) linux_dependencies ;;
esac

same() { # WHAT BUILT WANTED
  echo "$1:" $2
  [ "$2" = "$3" ] || fail "the module has $1 code for '$(echo $2)', not for '$(echo $3)'"
}
wanted() { # SED_EXPRESSION -> the targets it selects
  tr ';' '\n' <<<"$targets" | sed -n "$1" | LC_ALL=C sort -u
}
if [ "$backend" = cuda ]; then
  # Machine code (cubin) per GPU, and PTX that the driver compiles for newer
  # ones. A target without -real or -virtual is both.
  for kind in elf ptx; do
    listed=$("${CUDA_PATH:-/usr/local/cuda-13.0}/bin/cuobjdump" "--list-$kind" "$module") \
      || fail "cuobjdump cannot read $module"
    built=$(grep -oE 'sm_[0-9]+a?' <<<"$listed" | sed 's/sm_//' | LC_ALL=C sort -u) || true
    case $kind in
      elf) same machine "$built" "$(wanted '/-virtual$/!{s/-real$//;p}')" ;;
      ptx) same PTX "$built" "$(wanted '/-real$/!{s/-virtual$//;p}')" ;;
    esac
  done
else
  # The code objects are bundled by target name.
  built=$(grep -aoE 'amdgcn-amd-amdhsa--gfx[0-9a-f]+' "$module" | sed 's/.*--//' | LC_ALL=C sort -u) || true
  same gfx "$built" "$(wanted p)"
fi
