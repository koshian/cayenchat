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
KEY1=$(./key.sh llama_cpp=abc123 target=x86_64-unknown-linux-gnu backend=vulkan | head -n1)
ID1=$(./key.sh llama_cpp=abc123 target=x86_64-unknown-linux-gnu backend=vulkan | tail -n1)
KEY2=$(./key.sh llama_cpp=abc124 target=x86_64-unknown-linux-gnu backend=vulkan | head -n1)
ID2=$(./key.sh llama_cpp=abc124 target=x86_64-unknown-linux-gnu backend=vulkan | tail -n1)
[ "$KEY1" = "llama_cpp=abc123;target=x86_64-unknown-linux-gnu;backend=vulkan" ] || { echo "FAIL: key text"; FAILED=1; }
[ "$ID1" != "$ID2" ] && [ ${#ID1} = 32 ] || { echo "FAIL: key id"; FAILED=1; }
expect fail "key without inputs" ./key.sh
expect fail "key input without a value" ./key.sh llama_cpp=
expect fail "key value with a space" ./key.sh "llama_cpp=a b"
expect fail "key value with a semicolon" ./key.sh "llama_cpp=a;b=c"

# --- stage.sh and select.sh
mkdir "$WORK/in"
echo cpu-base > "$WORK/in/libggml-cpu-x64.so"
echo cpu-zen4 > "$WORK/in/libggml-cpu-zen4.so"
echo vulkan > "$WORK/in/libggml-vulkan.so"
expect pass "stage a complete set" ./stage.sh "$KEY1" "$WORK/set" build-only "$WORK"/in/*.so
expect pass "reuse for the same key" ./select.sh "$KEY1" "$WORK/set"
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

# --- the regular workflows build no GPU module and set up no GPU SDK
for workflow in package beta-release test-build release; do
  file="../../.github/workflows/$workflow.yml"
  if grep -Eiq 'vulkan|cuda|rocm|hipcc|glslc|gpu-modules' "$file"; then
    echo "FAIL: $workflow.yml mentions a GPU backend, SDK or module"
    FAILED=1
  fi
done

[ "$FAILED" = 0 ] && echo "backend script tests passed"
exit "$FAILED"
