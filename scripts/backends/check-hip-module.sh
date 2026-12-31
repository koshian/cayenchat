#!/usr/bin/env bash
# Usage: check-hip-module.sh MODULE LIB_DIR TARGETS -> checks a built
# libggml-hip.so: it needs only the system's C/C++ runtime, the HIP, rocBLAS
# and hipBLAS of an installed ROCm and the ggml-base of the regular package
# (LIB_DIR); it has no RPATH or RUNPATH; every symbol resolves; and it has code
# for exactly the GPUs of TARGETS (gfx names joined with `;`). ROCm is found in
# ROCM_PATH (/opt/rocm). Prints what it found.
set -euo pipefail
[ "$#" -eq 3 ] || { echo "usage: check-hip-module.sh MODULE LIB_DIR TARGETS" >&2; exit 2; }
module=$1 libs=$2 targets=$3
rocm=${ROCM_PATH:-/opt/rocm}
fail() { echo "check-hip-module.sh: $*" >&2; exit 1; }

dynamic=$(readelf -d "$module")
if grep -E '\((RPATH|RUNPATH)\)' <<<"$dynamic" >&2; then fail "$module has an RPATH or RUNPATH"; fi
needed=$(sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p' <<<"$dynamic" | LC_ALL=C sort)
[ -n "$needed" ] || fail "no dependencies read from $module"
echo "needed:" $needed
for library in $needed; do
  case $library in
    libggml-base.so.* | libamdhip64.so.* | librocblas.so.* | libhipblas.so.*) ;;
    libstdc++.so.6 | libgcc_s.so.1 | libc.so.6 | libm.so.6 | libdl.so.2 | libpthread.so.0 | librt.so.1 | ld-linux-x86-64.so.2) ;;
    *) fail "$module needs $library, which is neither the system's nor listed for ROCm" ;;
  esac
done
for library in libggml-base libamdhip64 librocblas libhipblas; do
  grep -q "^$library\.so\." <<<"$needed" || fail "$module does not link $library"
done

resolved=$(LD_LIBRARY_PATH="$libs:$rocm/lib" ldd -r "$module" 2>&1)
if grep -E 'not found|undefined symbol' <<<"$resolved" >&2; then fail "$module does not resolve"; fi
grep -q "libggml-base\.so\..* => $libs/" <<<"$resolved" || fail "ggml-base is not the one of $libs"

# The code objects are bundled by target name.
built=$(grep -aoE 'amdgcn-amd-amdhsa--gfx[0-9a-f]+' "$module" | sed 's/.*--//' | LC_ALL=C sort -u) || true
wanted=$(tr ';' '\n' <<<"$targets" | LC_ALL=C sort -u)
echo "gfx:" $built
[ "$built" = "$wanted" ] || fail "the module has code for '$(echo $built)', not for '$(echo $wanted)'"
