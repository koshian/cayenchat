#!/usr/bin/env bash
# Tests key.sh, stage.sh and select.sh with fake modules, and checks that the
# regular workflows stay free of GPU SDK setup and GPU module builds.
set -euo pipefail

cd "$(dirname "$0")"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
FAILED=0

expect() { # expect pass|fail DESCRIPTION COMMAND...
  local want=$1 what=$2 got
  shift 2
  if "$@" >/dev/null 2>&1; then got=pass; else got=fail; fi
  if [ "$got" != "$want" ]; then
    echo "FAIL: $what (expected $want)"
    FAILED=1
  fi
}

# --- key.sh
KEY1=$(./key.sh llama_cpp=abc123 target=x86_64-unknown-linux-gnu backend=vulkan | sed -n 1p)
ID1=$(./key.sh llama_cpp=abc123 target=x86_64-unknown-linux-gnu backend=vulkan | sed -n 2p)
KEY2=$(./key.sh llama_cpp=abc124 target=x86_64-unknown-linux-gnu backend=vulkan | sed -n 1p)
ID2=$(./key.sh llama_cpp=abc124 target=x86_64-unknown-linux-gnu backend=vulkan | sed -n 2p)
[ "$KEY1" = "llama_cpp=abc123;target=x86_64-unknown-linux-gnu;backend=vulkan" ] || { echo "FAIL: key text"; FAILED=1; }
[ "$ID1" != "$ID2" ] && [ ${#ID1} = 32 ] || { echo "FAIL: key id"; FAILED=1; }
expect fail "key without inputs" ./key.sh
expect fail "key input without a value" ./key.sh llama_cpp=
expect fail "key value with a space" ./key.sh "llama_cpp=a b"
expect fail "key value with a semicolon" ./key.sh "llama_cpp=a;b=c"

# --- the GPU module key and CMake configuration come from the same list
export LLAMA_CPP_RS=0123456789abcdef0123456789abcdef01234567 LLAMA_CPP_REV=fedcba9876543210fedcba9876543210fedcba98
export TARGET=x86_64-unknown-linux-gnu IMAGE=ubuntu24-20260101 CXX_VERSION=13.3.0 CMAKE_VERSION="cmake version 3.28.3" \
  GLSLC_VERSION="glslang 14" VULKAN_HEADERS_VERSION=1.3.275.0-1build1
expect pass "the GPU module key assembles" ./linux-key.sh vulkan
LKEY=$(./linux-key.sh vulkan | sed -n 1p)
case $LKEY in *"cmake_options_sha256=$(./cmake-args.sh --key)"*) ;; *) echo "FAIL: key lacks the CMake option list hash"; FAILED=1 ;; esac
[ "$(CXX_VERSION=14.1.0 ./linux-key.sh vulkan | sed -n 1p)" != "$LKEY" ] || { echo "FAIL: key ignores the compiler"; FAILED=1; }
[ "$(./linux-key.sh cuda | sed -n 1p)" != "$LKEY" ] || { echo "FAIL: key ignores the backend"; FAILED=1; }
expect fail "no key without the llama.cpp revision" env -u LLAMA_CPP_REV ./linux-key.sh vulkan
./cmake-args.sh | grep -qx -- '-DGGML_OPENMP=OFF' || { echo "FAIL: OpenMP is not off"; FAILED=1; }
./cmake-args.sh | grep -qx -- '-DLLAMA_BUILD_APP=OFF' || { echo "FAIL: llama app is not off"; FAILED=1; }
./cmake-args.sh | grep -qx -- '-DGGML_BACKEND_DL=ON' || { echo "FAIL: backends are not modules"; FAILED=1; }
expect pass "the package key assembles" env PROFILE=release GGML_FLAGS=GGML_AVX=OFF, ./package-key.sh

# --- stage.sh and select.sh
mkdir "$WORK/in"
echo cpu-base > "$WORK/in/libggml-cpu-x64.so"
echo cpu-zen4 > "$WORK/in/libggml-cpu-zen4.so"
echo vulkan > "$WORK/in/libggml-vulkan.so"
expect pass "stage a complete set" ./stage.sh "$KEY1" "$WORK/set" build-only "$WORK"/in/*.so
expect pass "reuse for the same key" ./select.sh "$KEY1" "$WORK/set"
expect pass "reuse with the requested GPU module" ./select.sh "$KEY1" "$WORK/set" vulkan
expect fail "no reuse without the requested backend" ./select.sh "$KEY1" "$WORK/set" cuda
expect fail "no reuse for another key" ./select.sh "$KEY2" "$WORK/set"
[ "$(jq -r '.modules | length' "$WORK/set/manifest.json")" = 3 ] || { echo "FAIL: module count"; FAILED=1; }
[ "$(jq -r '[.modules[].backend] | join(",")' "$WORK/set/manifest.json")" = cpu,cpu,vulkan ] || { echo "FAIL: backend names"; FAILED=1; }
[ -f "$WORK/set/LICENSE-llama.cpp-MIT.txt" ] || { echo "FAIL: notice"; FAILED=1; }
expect fail "stage without a CPU module" ./stage.sh "$KEY1" "$WORK/nocpu" build-only "$WORK/in/libggml-vulkan.so"
expect fail "stage with an unknown verification" ./stage.sh "$KEY1" "$WORK/v" tested "$WORK"/in/*.so
expect fail "stage a file that is not a ggml module" ./stage.sh "$KEY1" "$WORK/x" build-only "$WORK/in/libggml-cpu-x64.so" /bin/sh

cp -r "$WORK/set" "$WORK/tampered"
echo changed > "$WORK/tampered/libggml-vulkan.so"
expect fail "no reuse of a changed module" ./select.sh "$KEY1" "$WORK/tampered"
cp -r "$WORK/set" "$WORK/missing"
rm "$WORK/missing/libggml-cpu-x64.so"
expect fail "no reuse with a module missing" ./select.sh "$KEY1" "$WORK/missing"
cp -r "$WORK/set" "$WORK/nomanifest"
rm "$WORK/nomanifest/manifest.json"
expect fail "no reuse without a manifest" ./select.sh "$KEY1" "$WORK/nomanifest"
cp -r "$WORK/set" "$WORK/dropped-cpu"
jq 'del(.modules[] | select(.backend == "cpu"))' "$WORK/set/manifest.json" > "$WORK/dropped-cpu/manifest.json"
expect fail "no reuse of a manifest without a CPU module" ./select.sh "$KEY1" "$WORK/dropped-cpu"
cp -r "$WORK/set" "$WORK/escape"
jq '.modules[0].path = "../x"' "$WORK/set/manifest.json" > "$WORK/escape/manifest.json"
expect fail "no reuse of a manifest with a path outside the directory" ./select.sh "$KEY1" "$WORK/escape"

# A set that was cut down (the GPU module, its checksum line and the notice gone)
cp -r "$WORK/set" "$WORK/cut"
rm "$WORK/cut/libggml-vulkan.so"
jq 'del(.modules[] | select(.backend == "vulkan"))' "$WORK/set/manifest.json" > "$WORK/cut/manifest.json"
expect pass "a cut-down set is still a valid CPU set" ./select.sh "$KEY1" "$WORK/cut"
expect fail "a cut-down set lacks the requested GPU module" ./select.sh "$KEY1" "$WORK/cut" vulkan
cp -r "$WORK/set" "$WORK/nonotice"
rm "$WORK/nonotice/LICENSE-llama.cpp-MIT.txt"
expect fail "no reuse without the notice" ./select.sh "$KEY1" "$WORK/nonotice"
cp -r "$WORK/set" "$WORK/badnotice"
echo changed > "$WORK/badnotice/LICENSE-llama.cpp-MIT.txt"
expect fail "no reuse with a changed notice" ./select.sh "$KEY1" "$WORK/badnotice"
# A manifest row that cannot be parsed fails the whole check, even after good rows.
cp -r "$WORK/set" "$WORK/objectpath"
jq '.modules += [{"backend":"vulkan","path":{"a":1},"sha256":"00"}]' "$WORK/set/manifest.json" > "$WORK/objectpath/manifest.json"
expect fail "no reuse with an unparsable row after good ones" ./select.sh "$KEY1" "$WORK/objectpath"
cp -r "$WORK/set" "$WORK/badsum"
jq '.modules[0].sha256 = "zz"' "$WORK/set/manifest.json" > "$WORK/badsum/manifest.json"
expect fail "no reuse with a malformed checksum" ./select.sh "$KEY1" "$WORK/badsum"
printf 'not json' > "$WORK/nomanifest/manifest.json"
expect fail "no reuse with a broken manifest" ./select.sh "$KEY1" "$WORK/nomanifest"

# --- collect.sh: the libraries and CPU modules of one build
OUT="$WORK/out"
mkdir -p "$OUT/lib" "$OUT/backends"
for n in llama ggml ggml-base; do
  echo "$n" > "$OUT/lib/lib$n.so.1.0.0"
  ln -s "lib$n.so.1.0.0" "$OUT/lib/lib$n.so.1"
  ln -s "lib$n.so.1" "$OUT/lib/lib$n.so"
done
echo a > "$OUT/backends/libggml-cpu-x64.so"
echo b > "$OUT/backends/libggml-cpu-haswell.so"
expect pass "collect a complete build" ./collect.sh "$OUT" "$KEY1" "$WORK/pkg"
[ -f "$WORK/pkg/lib/libllama.so.1" ] && [ ! -L "$WORK/pkg/lib/libllama.so.1" ] || { echo "FAIL: soname file"; FAILED=1; }
[ "$(jq -r '.modules | length' "$WORK/pkg/backends/manifest.json")" = 2 ] || { echo "FAIL: collected modules"; FAILED=1; }
[ "$(jq -r '.key' "$WORK/pkg/backends/manifest.json")" = "$KEY1" ] || { echo "FAIL: collected key"; FAILED=1; }
rm "$OUT/backends"/*cpu*
expect fail "collect without a CPU module" ./collect.sh "$OUT" "$KEY1" "$WORK/pkg2"
echo a > "$OUT/backends/libggml-cpu-x64.so"
rm "$OUT/lib/libllama.so.1"
expect fail "collect without a library" ./collect.sh "$OUT" "$KEY1" "$WORK/pkg3"

# --- the Windows scripts refuse a build or a ZIP lacking one CPU variant
if command -v pwsh >/dev/null 2>&1; then
  WOUT="$WORK/win"
  mkdir -p "$WOUT/bin" "$WOUT/backends"
  for n in llama ggml ggml-base; do echo "$n" > "$WOUT/bin/$n.dll"; done
  while read -r n; do echo "$n" > "$WOUT/backends/$n"; done < windows-cpu-variants.txt
  collect_windows() { (cd ../.. && pwsh -NoProfile -File scripts/backends/collect-windows.ps1 "$WOUT" "$KEY1" "$WORK/winpkg"); }
  expect pass "collect a complete Windows build" collect_windows
  # A package of that collection with one variant gone, manifest and all: the
  # ZIP check must still name it (it stops before any DLL is loaded).
  cp -r "$WORK/winpkg" "$WORK/winzip"
  echo app > "$WORK/winzip/cayenchat.exe"
  rm "$WORK/winzip/backends/ggml-cpu-x64.dll"
  jq 'del(.modules[] | select(.path == "ggml-cpu-x64.dll"))' "$WORK/winpkg/backends/manifest.json" > "$WORK/winzip/backends/manifest.json"
  (cd "$WORK/winzip" && pwsh -NoProfile -Command 'Compress-Archive -Path * -DestinationPath ../short.zip')
  short=$(cd ../.. && pwsh -NoProfile -File scripts/backends/verify-windows-package.ps1 "$WORK/short.zip" "$KEY1" 2>&1) && short="passed: $short"
  case $short in
    passed:*) echo "FAIL: a ZIP without a CPU variant passed"; FAILED=1 ;;
    *"lacks CPU variants"*) ;;
    *) echo "FAIL: ZIP without a CPU variant: $short"; FAILED=1 ;;
  esac
  rm "$WOUT/backends/ggml-cpu-x64.dll"
  expect fail "collect a Windows build lacking one CPU variant" collect_windows
else
  echo "pwsh not found: Windows script tests skipped"
fi

# --- the regular workflows build no GPU module and set up no GPU SDK
for workflow in package beta-release test-build release; do
  file="../../.github/workflows/$workflow.yml"
  if grep -Eiq 'vulkan|cuda|rocm|hipcc|glslc|gpu-modules' "$file"; then
    echo "FAIL: $workflow.yml mentions a GPU backend, SDK or module"
    FAILED=1
  fi
done

# The regular package carries the CPU modules of its own build and is given the key.
grep -q 'collect.sh' ../../.github/workflows/package.yml || { echo "FAIL: package.yml does not collect the modules"; FAILED=1; }
grep -q 'CAYENCHAT_BACKEND_KEY' ../../.github/workflows/package.yml || { echo "FAIL: package.yml does not pass the key"; FAILED=1; }
grep -q 'backends/shlibdeps' ../../.github/workflows/package.yml && [ -x shlibdeps/dpkg-shlibdeps ] \
  || { echo "FAIL: package.yml cannot resolve the dependencies of the .deb"; FAILED=1; }
# The workflow that publishes holds the write permission alone.
awk '/^  [a-z-]+:$/ {job=$1} /contents: write/ {print job}' ../../.github/workflows/gpu-modules.yml | grep -qx 'publish:' \
  && [ "$(grep -c 'contents: write' ../../.github/workflows/gpu-modules.yml)" = 1 ] || { echo "FAIL: write permission outside the publish job"; FAILED=1; }

[ "$FAILED" = 0 ] && echo "backend script tests passed"
exit "$FAILED"
