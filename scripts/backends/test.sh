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
PKEY=$(env -u VULKAN_VERSION PROFILE=release ./package-key.sh | sed -n 1p)
VKEY=$(env PROFILE=release VULKAN_VERSION=1.4.370.0 ./package-key.sh | sed -n 1p)
[ "$VKEY" = "$PKEY;vulkan=1.4.370.0" ] || { echo "FAIL: package key with the Vulkan version"; FAILED=1; }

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

# An add-on set (#2110): its own module only, without a CPU module.
mkdir "$WORK/addon"
cp "$WORK/set/LICENSE-llama.cpp-MIT.txt" "$WORK/addon/"
echo cuda > "$WORK/addon/libggml-cuda.so"
jq --arg sum "$(./sha256.sh "$WORK/addon/libggml-cuda.so")" \
  '.modules = [{"backend":"cuda","path":"libggml-cuda.so","sha256":$sum}]' \
  "$WORK/set/manifest.json" > "$WORK/addon/manifest.json"
expect pass "reuse an add-on set" ./select.sh "$KEY1" "$WORK/addon" cuda
expect fail "no reuse of an add-on set for another key" ./select.sh "$KEY2" "$WORK/addon" cuda
expect fail "an add-on set is not a complete set" ./select.sh "$KEY1" "$WORK/addon"
expect fail "an add-on set of another backend" ./select.sh "$KEY1" "$WORK/addon" hip
# Only the file name of the key's target, as the app takes it.
cp -r "$WORK/addon" "$WORK/addon-windows"
cp "$WORK/addon/libggml-cuda.so" "$WORK/addon-windows/ggml-cuda.dll"
jq '.modules += [.modules[0] | .path = "ggml-cuda.dll"]' "$WORK/addon/manifest.json" > "$WORK/addon-windows/manifest.json"
expect fail "an add-on set with both file names" ./select.sh "$KEY1" "$WORK/addon-windows" cuda
WKEY=${KEY1/x86_64-unknown-linux-gnu/x86_64-pc-windows-msvc}
jq --arg key "$WKEY" '.key = $key | .modules[0].path = "ggml-cuda.dll"' "$WORK/addon/manifest.json" > "$WORK/addon-windows/manifest.json"
expect pass "reuse a Windows add-on set" ./select.sh "$WKEY" "$WORK/addon-windows" cuda
jq --arg key "$KEY1" '.key = $key' "$WORK/addon-windows/manifest.json" > "$WORK/addon-windows/linux.json"
mv "$WORK/addon-windows/linux.json" "$WORK/addon-windows/manifest.json"
expect fail "a Windows file in a Linux add-on set" ./select.sh "$KEY1" "$WORK/addon-windows" cuda

# --- collect.sh: the libraries and CPU modules of one build
OUT="$WORK/out"
mkdir -p "$OUT/lib" "$OUT/backends"
for n in llama ggml ggml-base; do
  echo "$n" > "$OUT/lib/lib$n.so.1.0.0"
  ln -s "lib$n.so.1.0.0" "$OUT/lib/lib$n.so.1"
  ln -s "lib$n.so.1" "$OUT/lib/lib$n.so"
done
variants=$(cat linux-x86_64-cpu-variants.txt)
for v in $variants; do
  echo "$v" > "$OUT/backends/libggml-cpu-$v.so"
done
expect pass "collect a complete build" ./collect.sh "$OUT" "$KEY1" "$WORK/pkg"
[ -f "$WORK/pkg/lib/libllama.so.1" ] && [ ! -L "$WORK/pkg/lib/libllama.so.1" ] || { echo "FAIL: soname file"; FAILED=1; }
[ "$(jq -r '.modules | length' "$WORK/pkg/backends/manifest.json")" = "$(wc -w <<<"$variants")" ] \
  || { echo "FAIL: collected modules"; FAILED=1; }
[ "$(jq -r '.key' "$WORK/pkg/backends/manifest.json")" = "$KEY1" ] || { echo "FAIL: collected key"; FAILED=1; }
for v in $variants; do
  mv "$OUT/backends/libggml-cpu-$v.so" "$WORK/kept.so"
  expect fail "collect without the $v CPU module" ./collect.sh "$OUT" "$KEY1" "$WORK/pkg2"
  mv "$WORK/kept.so" "$OUT/backends/libggml-cpu-$v.so"
done
expect pass "collect the restored build" ./collect.sh "$OUT" "$KEY1" "$WORK/pkg2"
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
  echo daemon > "$WORK/winzip/cayenslated.exe"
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

# A macOS build: `.dylib` libraries, `.so` modules, and Metal among them.
MAC="$WORK/mac"
mkdir -p "$MAC/lib" "$MAC/backends"
for n in llama ggml ggml-base; do
  # The sonames of the pinned llama.cpp.
  echo "$n" > "$MAC/lib/lib$n.1.0.0.dylib"
  ln -s "lib$n.1.0.0.dylib" "$MAC/lib/lib$n.1.dylib"
  ln -s "lib$n.1.dylib" "$MAC/lib/lib$n.dylib"
done
for v in apple_m1 apple_m2_m3 apple_m4; do
  echo "$v" > "$MAC/backends/libggml-cpu-$v.so"
done
echo m > "$MAC/backends/libggml-metal.so"
expect pass "collect a complete macOS build" ./collect.sh "$MAC" "$KEY1" "$WORK/macpkg"
[ -f "$WORK/macpkg/lib/libllama.1.dylib" ] && [ ! -L "$WORK/macpkg/lib/libllama.1.dylib" ] \
  && [ "$(ls "$WORK/macpkg/lib" | wc -l | tr -d ' ')" = 3 ] || { echo "FAIL: macOS soname files"; FAILED=1; }
[ "$(jq -r '[.modules[].backend] | join(",")' "$WORK/macpkg/backends/manifest.json")" = cpu,cpu,cpu,metal ] \
  || { echo "FAIL: macOS modules"; FAILED=1; }
expect pass "every macOS CPU variant" ./check-cpu-variants.sh macos "$WORK/macpkg/backends"
for v in apple_m1 apple_m2_m3 apple_m4; do
  mv "$MAC/backends/libggml-cpu-$v.so" "$WORK/kept.so"
  expect fail "collect a macOS build without $v" ./collect.sh "$MAC" "$KEY1" "$WORK/macpkg-$v"
  mv "$WORK/kept.so" "$MAC/backends/libggml-cpu-$v.so"
  mv "$WORK/macpkg/backends/libggml-cpu-$v.so" "$WORK/kept.so"
  expect fail "a macOS package without $v" ./check-cpu-variants.sh macos "$WORK/macpkg/backends"
  mv "$WORK/kept.so" "$WORK/macpkg/backends/libggml-cpu-$v.so"
done

# --- verify-macos-bundle.sh on a bundle made from the collected result, with
# the macOS tools faked: what it expects there is what collect.sh leaves.
APP="$WORK/CayenChat.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources" "$WORK/mactools"
cp "$WORK/macpkg/lib/"*.dylib "$APP/Contents/Frameworks/"
cp -R "$WORK/macpkg/backends" "$APP/Contents/Resources/backends"
printf '#!/bin/sh\n' > "$APP/Contents/MacOS/CayenChat"
chmod +x "$APP/Contents/MacOS/CayenChat"
# The daemon run without arguments prints its usage and exits with 2.
printf '#!/bin/sh\nexit 2\n' > "$APP/Contents/MacOS/cayenslated"
chmod +x "$APP/Contents/MacOS/cayenslated"
printf '#!/bin/sh\n' > "$WORK/mactools/codesign"
printf '#!/bin/sh\ncat >/dev/null\n' > "$WORK/mactools/python3"
cat > "$WORK/mactools/otool" <<'EOF'
#!/bin/sh
echo "$2:"
case $1 in
  -L) printf '\t@rpath/libllama.1.dylib (compatibility version 1.0.0)\n' ;;
  -l) printf '          cmd LC_RPATH\n         path @executable_path/../Frameworks (offset 12)\n' ;;
esac
EOF
chmod +x "$WORK/mactools/"*
verify_app() { PATH="$WORK/mactools:$PATH" ./verify-macos-bundle.sh "$APP" "$KEY1"; }
expect pass "verify a bundle of the collected files" verify_app
mv "$APP/Contents/MacOS/cayenslated" "$WORK/kept.daemon"
expect fail "verify a bundle without the daemon" verify_app
mv "$WORK/kept.daemon" "$APP/Contents/MacOS/cayenslated"
for n in llama ggml ggml-base; do
  mv "$APP/Contents/Frameworks/lib$n.1.dylib" "$WORK/kept.dylib"
  expect fail "verify a bundle without lib$n" verify_app
  mv "$WORK/kept.dylib" "$APP/Contents/Frameworks/lib$n.1.dylib"
done
rm "$MAC/backends/libggml-metal.so"
expect fail "collect a macOS build without Metal" ./collect.sh "$MAC" "$KEY1" "$WORK/macpkg2"
echo m > "$MAC/backends/libggml-metal.so"
rm "$MAC/lib/libggml.1.dylib"
expect fail "collect a macOS build without a library" ./collect.sh "$MAC" "$KEY1" "$WORK/macpkg3"

# --- check-macho.sh, with a fake otool that prints FILE.L and FILE.l
FAKE="$WORK/fake"
mkdir -p "$FAKE/bin" "$FAKE/Frameworks"
cat > "$FAKE/bin/otool" <<'EOF'
#!/bin/sh
echo "$2:"
cat "$2.${1#-}"
EOF
chmod +x "$FAKE/bin/otool"
touch "$FAKE/Frameworks/libllama.1.dylib"
macho() { # macho DEPENDENCY RPATH... -> the otool output of $FAKE/module.so
  printf '\t%s (compatibility version 0.0.0, current version 0.0.0)\n' /usr/lib/libSystem.B.dylib "$1" > "$FAKE/module.so.L"
  local r
  shift
  : > "$FAKE/module.so.l"
  for r in "$@"; do
    printf 'Load command 1\n          cmd LC_RPATH\n      cmdsize 48\n         path %s (offset 12)\n' "$r" >> "$FAKE/module.so.l"
  done
}
check_macho() { PATH="$FAKE/bin:$PATH" ./check-macho.sh "$FAKE/Frameworks" "$FAKE/module.so"; }
macho @rpath/libllama.1.dylib @executable_path/../Frameworks @loader_path
expect pass "bundle and system libraries only" check_macho
for r in /opt/homebrew/lib "/usr/lib/../local/lib" "/Users/runner/work/target" "@loader_path/../../../lib"; do
  macho @rpath/libllama.1.dylib "$r" @executable_path/../Frameworks
  expect fail "rpath $r beside the bundle's" check_macho
done
macho /opt/homebrew/lib/libomp.dylib
expect fail "a dependency outside the bundle and the system" check_macho
macho @rpath/libmissing.dylib
expect fail "a dependency the bundle does not have" check_macho
macho @rpath/libllama.1.dylib
rm "$FAKE/module.so.l"
expect fail "otool -l failing" check_macho
macho @rpath/libllama.1.dylib
rm "$FAKE/module.so.L"
expect fail "otool -L failing" check_macho

# --- the dpkg-shlibdeps stand-in keeps the Vulkan loader of the Vulkan module,
# and of nothing else, out of the dependencies.
cat > "$WORK/shlibdeps" <<'EOF'
#!/bin/sh
echo "shlibs:Depends=libvulkan1 (>= 1.2), libc6 (>= 2.38), libvulkan1, libstdc++6 (>= 14)"
EOF
chmod +x "$WORK/shlibdeps"
shim() { CAYENCHAT_PRIVATE_LIBS="$WORK" CAYENCHAT_REAL_SHLIBDEPS="$WORK/shlibdeps" shlibdeps/dpkg-shlibdeps -O "$1"; }
[ "$(shim /x/libggml-vulkan.so)" = "shlibs:Depends=libc6 (>= 2.38), libstdc++6 (>= 14)" ] \
  || { echo "FAIL: the Vulkan loader stays a dependency"; FAILED=1; }
case $(shim /x/cayenslated) in *libvulkan1*) ;; *) echo "FAIL: a program's dependencies were changed"; FAILED=1 ;; esac

# --- the regular workflows build no GPU module and set up no GPU SDK
# The FreeBSD package names the Vulkan loader and driver the app's drawing
# (wgpu) needs at run time; those words alone are not a GPU backend.
runtime='vulkan-loader|libvulkan\\\.so|Vulkan (loader|driver)'
for workflow in package beta-release test-build release; do
  file="../../.github/workflows/$workflow.yml"
  if sed -E "s/$runtime//g" "$file" | grep -Eiq 'vulkan|cuda|rocm|hipcc|glslc|gpu-modules'; then
    echo "FAIL: $workflow.yml mentions a GPU backend, SDK or module"
    FAILED=1
  fi
done

# Cayenslate's package carries the CPU modules of its own build and the Vulkan
# module, which its dependencies only recommend (CayenChat's has neither:
# scripts/test-release.sh).
cayenslate=../../.github/workflows/cayenslate-package.yml
grep -q 'collect-build.sh' "$cayenslate" && grep -q 'target/backend-package/backends vulkan' "$cayenslate" \
  || { echo "FAIL: cayenslate-package.yml does not collect the Vulkan module"; FAILED=1; }
grep -qx 'recommends = "libvulkan1"' ../../crates/cayenslate-gui/Cargo.toml \
  || { echo "FAIL: Cayenslate's .deb does not recommend the Vulkan loader"; FAILED=1; }
grep -q 'CAYENCHAT_BACKEND_KEY' "$cayenslate" || { echo "FAIL: cayenslate-package.yml does not pass the key"; FAILED=1; }
grep -q 'backends/shlibdeps' "$cayenslate" && [ -x shlibdeps/dpkg-shlibdeps ] \
  || { echo "FAIL: cayenslate-package.yml cannot resolve the dependencies of the .deb"; FAILED=1; }
# Only the jobs that publish hold the write permission.
[ "$(awk '/^  [a-z-]+:$/ {job=$1} /contents: write/ {print job}' ../../.github/workflows/gpu-modules.yml | LC_ALL=C sort)" = $'publish-addon:\npublish-windows-cuda:\npublish:' ] \
  || { echo "FAIL: write permission outside the publish jobs"; FAILED=1; }
grep -qF "inputs.publish && github.ref == 'refs/heads/master'" ../../.github/workflows/gpu-modules.yml \
  || { echo "FAIL: the add-on is published without being asked to"; FAILED=1; }

# --- the CUDA and ROCm/HIP add-on sets (#2111, #2112): staged and checked as
# they are shipped
echo licence > "$WORK/LICENSE-SDK.txt"
stage_addon() { # BACKEND OUT MODULE...
  local backend=$1 out=$2
  shift 2
  STAGE_PACKAGE="{\"backend\":\"$backend\",\"sdk\":\"x\",\"gpu_arch\":\"a\"}" STAGE_NOTICES="$WORK/LICENSE-SDK.txt" \
    ./stage.sh "$KEY1" "$out" build-only "$@"
}
for backend in cuda hip; do
  set_dir="$WORK/$backend"
  echo "$backend" > "$WORK/libggml-$backend.so"
  expect pass "stage a $backend add-on set" stage_addon "$backend" "$set_dir" "$WORK/libggml-$backend.so"
  expect pass "check a $backend add-on set" ./check-addon.sh "$KEY1" "$set_dir" "$backend"
  [ "$(jq -r '[.package.backend, .package.gpu_arch, .notices[1]] | join(",")' "$set_dir/manifest.json")" = "$backend,a,LICENSE-SDK.txt" ] \
    || { echo "FAIL: $backend add-on manifest"; FAILED=1; }
  expect fail "no $backend set with a CPU module" stage_addon "$backend" "$set_dir-cpu" "$WORK/in/libggml-cpu-x64.so"
  expect fail "no $backend set with a second module" stage_addon "$backend" "$set_dir-two" "$WORK/libggml-$backend.so" "$WORK/in/libggml-vulkan.so"
  expect fail "no $backend set with another backend's module" stage_addon "$backend" "$set_dir-other" "$WORK/in/libggml-vulkan.so"
  expect fail "a $backend set for another regular package" ./check-addon.sh "$KEY2" "$set_dir" "$backend"
  for extra in libggml-base.so.1 libcudart.so.13 librocblas.so.5 model.gguf .hidden; do
    cp -r "$set_dir" "$WORK/extra"
    echo extra > "$WORK/extra/$extra"
    expect fail "a $backend set with $extra" ./check-addon.sh "$KEY1" "$WORK/extra" "$backend"
    rm -r "$WORK/extra"
  done
done
# As on the Windows runner, whose jq ends its lines with CRLF.
mkdir "$WORK/crlf"
printf '#!/bin/bash\nset -o pipefail\n%q "$@" | sed "s/$/\\r/"\n' "$(command -v jq)" > "$WORK/crlf/jq"
chmod +x "$WORK/crlf/jq"
PATH="$WORK/crlf:$PATH" expect pass "stage an add-on set with a CRLF jq" stage_addon cuda "$WORK/crlf-set" "$WORK/libggml-cuda.so"
expect fail "a hip set is not a cuda set" ./check-addon.sh "$KEY1" "$WORK/hip" cuda
cp -r "$WORK/set" "$WORK/nopackage"
expect fail "a regular set is not an add-on set" ./check-addon.sh "$KEY1" "$WORK/nopackage" hip

# check-module.sh, with readelf, ldd and cuobjdump faked: they print what the
# module file's neighbours say.
MOD="$WORK/modcheck"
mkdir -p "$MOD/bin" "$MOD/libs" "$MOD/cuda/bin"
printf '#!/bin/sh\ncat "$2.dynamic"\n' > "$MOD/bin/readelf"
printf '#!/bin/sh\ncat "$2.ldd"\n' > "$MOD/bin/ldd"
printf '#!/bin/sh\ncat "$2.${1#--list-}"\n' > "$MOD/cuda/bin/cuobjdump"
chmod +x "$MOD/bin/readelf" "$MOD/bin/ldd" "$MOD/cuda/bin/cuobjdump"
printf 'amdgcn-amd-amdhsa--gfx1100\0amdgcn-amd-amdhsa--gfx90a\0' > "$MOD/module.so"
printf 'ELF file    1: m.1.sm_75.cubin\nELF file    2: m.2.sm_90.cubin\nELF file    3: m.3.sm_120a.cubin\n' > "$MOD/module.so.elf"
printf 'PTX file    1: m.1.sm_90.ptx\n' > "$MOD/module.so.ptx"
needed() { # BACKEND NEEDED... -> the dynamic section of the module
  local library libraries
  case $1 in
    cuda) libraries="libcudart.so.13 libcublas.so.13 libcublasLt.so.13 libcuda.so.1" ;;
    hip) libraries="libamdhip64.so.7 librocblas.so.5 libhipblas.so.3" ;;
  esac
  shift
  for library in libggml-base.so.0 $libraries libstdc++.so.6 "$@"; do
    echo " 0x0001 (NEEDED) Shared library: [$library]"
  done > "$MOD/module.so.dynamic"
  echo "	libggml-base.so.0 => $MOD/libs/libggml-base.so.0 (0x0)" > "$MOD/module.so.ldd"
}
check_module() { # BACKEND TARGETS
  PATH="$MOD/bin:$PATH" CUDA_PATH="$MOD/cuda" ./check-module.sh "$1" "$MOD/module.so" "$MOD/libs" "$2"
}
for backend in cuda hip; do
  case $backend in
    cuda) gpus='75-real;90;120a-real' ;;
    hip) gpus='gfx90a;gfx1100' ;;
  esac
  needed "$backend"
  expect pass "a $backend module with the listed dependencies and GPUs" check_module "$backend" "$gpus"
  expect fail "$backend code for a GPU that was not asked for" check_module "$backend" "${gpus%;*}"
  expect fail "no $backend code for a GPU that was asked for" check_module "$backend" "$gpus;$([ "$backend" = cuda ] && echo 80-real || echo gfx1200)"
  needed "$backend" libamd_comgr.so.3
  expect fail "a $backend dependency that is not listed" check_module "$backend" "$gpus"
  needed "$backend"
  echo " 0x001d (RUNPATH) Library runpath: [/opt/sdk/lib]" >> "$MOD/module.so.dynamic"
  expect fail "a $backend module with a RUNPATH" check_module "$backend" "$gpus"
  needed "$backend"
  echo "undefined symbol: ggml_missing	($MOD/module.so)" >> "$MOD/module.so.ldd"
  expect fail "an unresolved $backend symbol" check_module "$backend" "$gpus"
  needed "$backend"
  echo "	libggml-base.so.0 => /usr/lib/libggml-base.so.0 (0x0)" > "$MOD/module.so.ldd"
  expect fail "another ggml-base for $backend" check_module "$backend" "$gpus"
done
needed cuda
expect fail "PTX that was not asked for" check_module cuda '75-real;90-real;120a-real'
expect fail "no PTX that was asked for" check_module cuda '75;90;120a-real'

# A ggml-cuda.dll, with dumpbin faked too.
printf '#!/bin/sh\ncat "$3.imports"\n' > "$MOD/bin/dumpbin"
chmod +x "$MOD/bin/dumpbin"
cp "$MOD/module.so.elf" "$MOD/ggml-cuda.dll.elf"
cp "$MOD/module.so.ptx" "$MOD/ggml-cuda.dll.ptx"
imports() { # DLL... -> what dumpbin lists
  { echo '  Image has the following dependencies:'; printf '\n'; printf '    %s\r\n' "$@"; printf '\n  Summary\n'; } \
    > "$MOD/ggml-cuda.dll.imports"
}
check_dll() { # BACKEND
  PATH="$MOD/bin:$PATH" CUDA_PATH="$MOD/cuda" ./check-module.sh "$1" "$MOD/ggml-cuda.dll" "$MOD/libs" '75-real;90;120a-real'
}
listed=(ggml-base.dll cublas64_13.dll cublasLt64_13.dll KERNEL32.dll MSVCP140.dll VCRUNTIME140.dll api-ms-win-crt-heap-l1-1-0.dll)
imports "${listed[@]}"
expect pass "a ggml-cuda.dll with the listed imports and GPUs" check_dll cuda
expect fail "no Windows hip module" check_dll hip
imports "${listed[@]}" zlib1.dll
expect fail "a DLL that is not listed" check_dll cuda
imports ggml-base.dll KERNEL32.dll
expect fail "a ggml-cuda.dll without cuBLAS" check_dll cuda
imports ggml-base.dll cublas64_13.dll
expect fail "a ggml-cuda.dll without cuBLASLt" check_dll cuda

# The add-on is built with the regular Linux package's GGML_* values, so that
# its key can be the same.
for flag in $(sed -n 's/^export \(GGML_SSE42=.*\)$/\1/p' addon-build.sh); do
  grep -q "^ *${flag%=*}: \"${flag#*=}\"$" ../../.github/workflows/cayenslate-package.yml \
    || { echo "FAIL: cayenslate-package.yml does not build with $flag"; FAILED=1; }
done
grep -q '^export GGML_SSE42=' addon-build.sh || { echo "FAIL: addon-build.sh sets no GGML flags"; FAILED=1; }

# Another GPU list or SDK builds in another cargo directory, the same one in
# the same. cargo is faked: it records the directory and stops the build.
RE="$WORK/rebuild"
mkdir -p "$RE/bin" "$RE/scripts/backends" "$RE/regular/backends" "$RE/rocm/.info"
printf '#!/bin/sh\necho "profile=release"\n' > "$RE/scripts/backends/build-key.sh"
printf '#!/bin/sh\necho "$CARGO_TARGET_DIR" > "%s"\nexit 1\n' "$RE/target-dir" > "$RE/bin/cargo"
printf '#!/bin/sh\necho 1\n' > "$RE/bin/dpkg-query"
printf '#!/bin/sh\necho "Cuda compilation tools, release 1, V$(cat "%s")"\n' "$RE/rocm/.info/version" > "$RE/bin/nvcc"
chmod +x "$RE/scripts/backends/build-key.sh" "$RE/bin/cargo" "$RE/bin/dpkg-query" "$RE/bin/nvcc"
echo '{"key":"profile=release"}' > "$RE/regular/backends/manifest.json"
ADDON_BUILD="$PWD/addon-build.sh"
build_dir() { # BACKEND SDK_VERSION GPU_TARGETS -> where cargo was told to build
  echo "$2" > "$RE/rocm/.info/version"
  rm -f "$RE/target-dir"
  (cd "$RE" && PATH="$RE/bin:$PATH" ROCM_PATH="$RE/rocm" CUDA_PATH="$RE/nocuda" CARGO_TARGET_DIR="$RE/target" \
    HIP_GPU_TARGETS="$3" CUDA_GPU_TARGETS="$3" "$ADDON_BUILD" "$1" regular out >/dev/null 2>&1) || true
  cat "$RE/target-dir"
}
for backend in cuda hip; do
  case $backend in
    cuda) gpu=80-real other=90 ;;
    hip) gpu=gfx1100 other=gfx90a ;;
  esac
  FIRST=$(build_dir "$backend" 7.2.4 "$gpu")
  [ -n "$FIRST" ] && [ "$(build_dir "$backend" 7.2.4 "$gpu")" = "$FIRST" ] || { echo "FAIL: the same $backend build is not reused"; FAILED=1; }
  [ "$(build_dir "$backend" 7.2.4 "$other")" != "$FIRST" ] || { echo "FAIL: another GPU list reuses the $backend build"; FAILED=1; }
  [ "$(build_dir "$backend" 7.3.0 "$gpu")" != "$FIRST" ] || { echo "FAIL: another SDK reuses the $backend build"; FAILED=1; }
done
# The pinned CUDA packages are versions, not whatever is newest.
grep -qv '^[a-z0-9-]*=[0-9.]*-1$' cuda-packages.txt && { echo "FAIL: an unpinned CUDA package"; FAILED=1; }

# --- the add-on release (#2114): bound to the regular release, prepared,
# installed and published, with a small fake regular package and a fake gh.
if command -v dpkg-deb >/dev/null; then
  REL="$WORK/release"
  LINUXKEY="llama_cpp=abc123;target=x86_64-unknown-linux-gnu;profile=dist"
  mkdir -p "$REL/bin"
  export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid
  export GIT_CONFIG_GLOBAL=/dev/null
  # A history with two commits of master and one that is not on it.
  git init -qb master "$REL/source"
  mkdir -p "$REL/source/crates/translate/src"
  echo 'const ADDON_DIRECTORY: &str = "backends.d";' > "$REL/source/crates/translate/src/backends.rs"
  git -C "$REL/source" add .
  git -C "$REL/source" commit -qm one
  SHA=$(git -C "$REL/source" rev-parse HEAD)
  git -C "$REL/source" commit -qm two --allow-empty
  SHA2=$(git -C "$REL/source" rev-parse HEAD)
  git -C "$REL/source" update-ref refs/remotes/origin/master HEAD
  git -C "$REL/source" commit -qm side --allow-empty
  SIDE=$(git -C "$REL/source" rev-parse HEAD)
  git -C "$REL/source" checkout -q "$SHA"
  git clone -q "$REL/source" "$REL/old"
  : > "$REL/old/crates/translate/src/backends.rs"

  # gh: the tag $GH_TAG_SHA (annotated but for the beta), the beta release's
  # target, its Linux package $GH_DEB, no add-on release yet. The assets of a
  # created release are kept in $GH_CREATED.assets.
  cat > "$REL/bin/gh" <<'EOF_GH'
#!/bin/sh
case "$1 $2" in
  "api repos/o/r/git/ref/tags/cayenslate-beta") echo "{\"object\":{\"type\":\"commit\",\"sha\":\"$GH_TAG_SHA\"}}" ;;
  "api repos/o/r/git/ref/tags/"*) echo "{\"object\":{\"type\":\"${GH_TAG_TYPE:-tag}\",\"sha\":\"$GH_TAG_SHA\"}}" ;;
  "api repos/o/r/git/tags/"*) echo "$GH_TAG_SHA" ;;
  "api repos/o/r/releases/tags/"*)
    if [ -n "$GH_ASSETS" ]; then cat "$GH_ASSETS"; else echo "${GH_TARGET:-$GH_TAG_SHA}"; fi ;;
  "release view") [ -n "${GH_EXISTS:-}" ] && exit 0; echo "${GH_ERROR:-release not found}" >&2; exit 1 ;;
  "release download")
    mkdir -p "$5" || exit 1
    if [ -n "$GH_ASSETS" ]; then cp "$GH_FILES/$7" "$GH_FILES/$9" "$5/"
    else cp "$GH_DEB" "$5/${GH_NAME:-cayenslate-linux-x86_64.deb}"; fi ;;
  "release upload")
    echo "$@" > "$GH_CREATED"
    mkdir -p "$GH_CREATED.assets" && cp "$4" "$5" "$GH_CREATED.assets/" ;;
  "release create")
    echo "$@" > "$GH_CREATED"
    rm -rf "$GH_CREATED.assets" && mkdir "$GH_CREATED.assets"
    for file; do case $file in */assets/*) cp "$file" "$GH_CREATED.assets/" ;; esac; done ;;
  *) exit 2 ;;
esac
EOF_GH
  chmod +x "$REL/bin/gh"
  BACKENDS=$PWD
  regular() { # [VAR=VALUE]... TAG [SHA] -> regular-release.sh in the history
    (cd "$REL/source" && env PATH="$REL/bin:$PATH" GITHUB_REPOSITORY=o/r GH_TAG_SHA="$SHA" "$@")
  }
  script="$BACKENDS/regular-release.sh"
  [ "$(regular "$script" cayenslate-v1.0.0)" = "$SHA" ] || { echo "FAIL: the commit of a release"; FAILED=1; }
  expect pass "the commit of the rolling beta" regular "$script" cayenslate-beta "$SHA"
  expect fail "a beta being updated" regular GH_TARGET="$SHA2" "$script" cayenslate-beta
  expect fail "a release that has moved on" regular "$script" cayenslate-beta "$SHA2"
  expect fail "a release outside master" regular GH_TAG_SHA="$SIDE" "$script" cayenslate-v1.0.0
  expect fail "a versioned release with a lightweight tag" regular GH_TAG_TYPE=commit "$script" cayenslate-v1.0.0
  expect fail "another product's release" regular "$script" v1.0.0

  regular_deb() { # PACKAGE KEY VERSION -> $REL/PACKAGE-VERSION.deb
    local root="$REL/root-$1-$3"
    mkdir -p "$root/DEBIAN" "$root/usr/lib/cayenslate/backends"
    jq -n --arg key "$2" '{key: $key}' > "$root/usr/lib/cayenslate/backends/manifest.json"
    printf 'Package: %s\nVersion: %s\nArchitecture: amd64\nMaintainer: t <t@example.invalid>\nDescription: t\n' \
      "$1" "$3" > "$root/DEBIAN/control"
    dpkg-deb --root-owner-group --build "$root" "$REL/$1-$3.deb" >/dev/null
  }
  regular_deb cayenslate "$LINUXKEY" 1.0.0-1
  regular_deb cayenslate "$LINUXKEY" 1.1.0-1
  regular_deb cayenslate "$KEY2" 2.0.0-1
  regular_deb cayenslate-test "$LINUXKEY" 1.0.0-1

  release_set() { # BACKEND OUT
    STAGE_PACKAGE=$(jq -cn --arg backend "$1" --arg source "$SHA" \
      '{backend: $backend, sdk: "x", gpu_arch: "a", runtime: ["libx.so"], source: $source, build: "run/1"}') \
      STAGE_NOTICES="$WORK/LICENSE-SDK.txt" ./stage.sh "$LINUXKEY" "$2" build-only "$WORK/libggml-$1.so" >/dev/null
  }
  release_set hip "$REL/set"
  release_set cuda "$REL/set-cuda"
  HIP_DEB=cayenslate-rocm_1.0.0-1+addon7_amd64.deb
  prepare() { # OUT NUMBER [SET [DEB [SOURCE_SHA [BACKEND]]]]
    REGULAR_RELEASE=cayenslate-v1.0.0 RELEASE_NUMBER=$2 ./addon-release.sh "${6:-hip}" "${3:-$REL/set}" \
      "${4:-$REL/cayenslate-1.0.0-1.deb}" "${5:-$SHA}" "$1"
  }
  expect pass "prepare an add-on release" prepare "$REL/out" 7
  expect pass "prepare a CUDA add-on release" prepare "$REL/out-cuda" 7 "$REL/set-cuda" "" "" cuda
  [ "$(cat "$REL/out/tag")" = cayenslate-addon-rocm-v1.0.0-7 ] || { echo "FAIL: add-on tag"; FAILED=1; }
  grep -qF "= '$LINUXKEY' ] && echo match" "$REL/out/notes.md" && grep -q 'apt remove cayenslate-<backend>' "$REL/out/notes.md" \
    && grep -q 'build-only' "$REL/out/notes.md" || { echo "FAIL: add-on release notes"; FAILED=1; }
  expect pass "a regular release that reads add-ons" ./addon-release.sh --check-source "$REL/source"
  expect fail "a regular release that reads none" ./addon-release.sh --check-source "$REL/old"
  expect fail "a set built from another source than the release" prepare "$REL/no" 7 "" "" "$SHA2"
  expect fail "an add-on for another build's package" prepare "$REL/no" 7 "" "$REL/cayenslate-2.0.0-1.deb"
  expect fail "an add-on for the test package" prepare "$REL/no" 7 "" "$REL/cayenslate-test-1.0.0-1.deb"
  cp -r "$REL/set" "$REL/set-extra"
  echo x > "$REL/set-extra/extra"
  expect fail "an add-on release with an unlisted file" prepare "$REL/no" 7 "$REL/set-extra"
  cp -r "$REL/set" "$REL/set-changed"
  echo x >> "$REL/set-changed/libggml-hip.so"
  expect fail "an add-on release with a changed module" prepare "$REL/no" 7 "$REL/set-changed"

  # Adding, updating and removing the add-on, as dpkg does it for apt.
  if command -v dpkg >/dev/null; then
    ROOT="$REL/installed"
    mkdir -p "$ROOT/var/lib/dpkg/info" "$ROOT/var/lib/dpkg/updates"
    : > "$ROOT/var/lib/dpkg/status"
    deb() { dpkg --root="$ROOT" --log="$ROOT/dpkg.log" --force-not-root --force-architecture "$@"; }
    files() { (cd "$ROOT/usr/lib/cayenslate" && find . -type f | LC_ALL=C sort); }
    expect fail "install the add-on without Cayenslate" deb -i "$REL/out/assets/$HIP_DEB"
    deb --purge cayenslate-rocm >/dev/null 2>&1 || true
    expect pass "install the regular package" deb -i "$REL/cayenslate-1.0.0-1.deb"
    before=$(files)
    expect pass "install the add-on" deb -i "$REL/out/assets/$HIP_DEB"
    expect pass "the installed add-on is its set" ./check-addon.sh "$LINUXKEY" "$ROOT/usr/lib/cayenslate/backends.d/hip" hip
    expect pass "prepare a newer add-on" prepare "$REL/out2" 8 "" "$REL/cayenslate-1.1.0-1.deb"
    expect pass "update the regular package under the add-on" deb -i "$REL/cayenslate-1.1.0-1.deb"
    expect pass "update the add-on" deb -i "$REL/out2/assets/cayenslate-rocm_1.1.0-1+addon8_amd64.deb"
    expect pass "remove the add-on" deb -r cayenslate-rocm
    [ "$(files)" = "$before" ] && [ ! -e "$ROOT/usr/lib/cayenslate/backends.d" ] \
      || { echo "FAIL: removing the add-on leaves the regular package as it was"; FAILED=1; }
  fi

  # Publishing: the release is made again from the set the run built and the
  # regular package the publish job downloads itself.
  artifact() { # SET BACKEND -> $REL/artifact as the build job uploads it
    rm -rf "$REL/artifact" "$REL/pack"
    mkdir -p "$REL/artifact/addon" "$REL/pack/backends.d"
    cp -r "$1" "$REL/pack/backends.d/$2"
    tar -C "$REL/pack" -czf "$REL/artifact/addon/$2.tar.gz" backends.d
    (cd "$REL/artifact/addon" && sha256sum "$2.tar.gz" > "$2.tar.gz.sha256")
  }
  publish() { # [VAR=VALUE]... -> addon-publish.sh of $REL/artifact
    rm -rf "$REL/created" "$REL/created.assets"
    regular GH_CREATED="$REL/created" GH_DEB="$REL/cayenslate-1.0.0-1.deb" BUILD_URL=run/1 GITHUB_SHA="$SHA2" \
      REGULAR_RELEASE=cayenslate-v1.0.0 RELEASE_NUMBER=7 "$@" \
      "$BACKENDS/addon-publish.sh" "${BACKEND:-hip}" "$REL/artifact"
  }
  refused() { # DESCRIPTION [VAR=VALUE]...
    local what=$1
    shift
    expect fail "$what" publish "$@"
    [ ! -e "$REL/created" ] || { echo "FAIL: $what created a release"; FAILED=1; }
  }
  artifact "$REL/set-cuda" cuda
  BACKEND=cuda expect pass "publish a CUDA add-on" publish
  artifact "$REL/set" hip
  # Whatever else the build job uploads is not what gets published.
  mkdir -p "$REL/artifact/release/assets"
  echo v1.2.0 > "$REL/artifact/release/tag"
  echo x > "$REL/artifact/release/assets/extra"
  expect pass "publish the built set" publish
  grep -q 'release create cayenslate-addon-rocm-v1.0.0-7 --prerelease --latest=false' "$REL/created" \
    || { echo "FAIL: how the add-on is published"; FAILED=1; }
  [ "$(cd "$REL/created.assets" && echo *)" = "$(cd "$REL/out/assets" && echo *)" ] \
    && (cd "$REL/created.assets" && sha256sum --check --strict SHA256SUMS >/dev/null) \
    && [ "$(dpkg-deb -f "$REL/created.assets/$HIP_DEB" Architecture)" = amd64 ] \
    || { echo "FAIL: the published assets"; FAILED=1; }
  refused "publish over an existing release" GH_EXISTS=1
  refused "publish when the release cannot be looked up" GH_ERROR="HTTP 500"
  refused "publish a set of another run" BUILD_URL=run/2
  refused "attach to a release that moved" ATTACH_SHA="$SHA2"
  expect pass "append the versioned add-on" publish ATTACH_SHA="$SHA" GH_NAME=cayenslate-1.0.0-linux-x86_64.deb
  grep -q '^release upload cayenslate-v1.0.0 ' "$REL/created" &&
    (cd "$REL/created.assets" && sha256sum -c cayenslate-1.0.0-linux-x86_64-rocm.deb.sha256) \
    || { echo "FAIL: versioned add-on assets"; FAILED=1; }
  beta="$REL/beta"
  mkdir "$beta"
  for module in hip cuda; do
    if [ "$module" = hip ]; then artifact "$REL/set" hip; else artifact "$REL/set-cuda" cuda; fi
    BACKEND="$module" expect pass "attach $module to the beta" publish REGULAR_RELEASE=cayenslate-beta ATTACH_SHA="$SHA"
    cp "$REL/created.assets"/* "$beta/"
  done
  matrix() {
    local actual
    actual=$(regular GH_ASSETS="$REL/assets" GH_FILES="$beta" bash "$BACKENDS/beta-addons.sh" \
      "$REL/cayenslate-${2:-1.0.0}-1.deb" "$REL/keep-$1") || return 1
    [ "$actual" = "$3" ]
  }
  (cd "$beta" && sha256sum -- *.deb) | jq -Rn '{assets: [inputs | split("  ") | {name: .[1], digest: ("sha256:" + .[0]), state:"uploaded"}]}' > "$REL/assets"
  expect pass "reuse both for a different version with the same key" matrix match 1.1.0 '[]'
  expect pass "rebuild both for a new key" matrix new 2.0.0 '["cuda","rocm"]'
  echo extra >> "$beta/cayenslate-linux-x86_64-cuda.deb"
  (cd "$beta" && sha256sum cayenslate-linux-x86_64-cuda.deb > cayenslate-linux-x86_64-cuda.deb.sha256)
  expect pass "a matching sidecar cannot replace the API digest" matrix tampered 1.0.0 '["cuda"]'
  rm "$beta/cayenslate-linux-x86_64-rocm.deb.sha256"
  expect pass "a missing checksum is a miss too" matrix missing 1.0.0 '["cuda","rocm"]'
  artifact "$REL/set" hip
  refused "publish when the regular release has moved on" GH_TAG_SHA="$SHA2"
  refused "publish for a regular package of another build" GH_DEB="$REL/cayenslate-2.0.0-1.deb"
  BACKEND=cuda refused "publish another backend than was built"
  spoil() { rm -rf "$REL/spoilt"; cp -r "$REL/set" "$REL/spoilt"; }
  spoil; jq '.key |= sub("profile=dist"; "profile=release")' "$REL/set/manifest.json" > "$REL/spoilt/manifest.json"
  artifact "$REL/spoilt" hip
  refused "publish a set whose key is not the package's"
  spoil; echo x > "$REL/spoilt/extra"
  artifact "$REL/spoilt" hip
  refused "publish a set with an unlisted file"
  spoil; rm "$REL/spoilt/LICENSE-SDK.txt"
  artifact "$REL/spoilt" hip
  refused "publish a set without a notice"
  spoil; echo x >> "$REL/spoilt/libggml-hip.so"
  artifact "$REL/spoilt" hip
  refused "publish a changed module"
  # Damage after the build: nothing but the archive's checksum sees it.
  artifact "$REL/set" hip
  cp "$REL/artifact/addon/hip.tar.gz.sha256" "$REL/sum"
  spoil; : > "$REL/spoilt/LICENSE-SDK.txt"
  artifact "$REL/spoilt" hip
  cp "$REL/sum" "$REL/artifact/addon/hip.tar.gz.sha256"
  refused "publish a damaged archive"
  artifact "$REL/set" hip
  rm "$REL/artifact/addon/hip.tar.gz.sha256"
  refused "publish an archive without its checksum"
fi

[ "$FAILED" = 0 ] && echo "backend script tests passed"
exit "$FAILED"
