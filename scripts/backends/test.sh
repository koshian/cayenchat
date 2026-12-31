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
[ "$(awk '/^  [a-z-]+:$/ {job=$1} /contents: write/ {print job}' ../../.github/workflows/gpu-modules.yml | LC_ALL=C sort)" = $'publish-addon:\npublish:' ] \
  || { echo "FAIL: write permission outside the publish jobs"; FAILED=1; }
grep -qF "if: inputs.publish && github.ref == 'refs/heads/master'" ../../.github/workflows/gpu-modules.yml \
  || { echo "FAIL: the add-on is published without being asked to"; FAILED=1; }

# --- the ROCm/HIP add-on set (#2111): staged and checked as it is shipped
echo hip > "$WORK/libggml-hip.so"
echo licence > "$WORK/LICENSE-HIP.txt"
stage_hip() { # OUT MODULE...
  local out=$1
  shift
  STAGE_PACKAGE='{"backend":"hip","sdk":"rocm-x","gpu_arch":"gfx1100"}' STAGE_NOTICES="$WORK/LICENSE-HIP.txt" \
    ./stage.sh "$KEY1" "$out" build-only "$@"
}
expect pass "stage an add-on set" stage_hip "$WORK/hip" "$WORK/libggml-hip.so"
expect pass "check an add-on set" ./check-addon.sh "$KEY1" "$WORK/hip" hip
[ "$(jq -r '[.package.backend, .package.gpu_arch, .notices[1]] | join(",")' "$WORK/hip/manifest.json")" = hip,gfx1100,LICENSE-HIP.txt ] \
  || { echo "FAIL: add-on manifest"; FAILED=1; }
expect fail "no add-on set with a CPU module" stage_hip "$WORK/hip2" "$WORK/in/libggml-cpu-x64.so"
expect fail "no add-on set with a second module" stage_hip "$WORK/hip3" "$WORK/libggml-hip.so" "$WORK/in/libggml-vulkan.so"
expect fail "no add-on set with another backend's module" stage_hip "$WORK/hip4" "$WORK/in/libggml-vulkan.so"
expect fail "an add-on set for another regular package" ./check-addon.sh "$KEY2" "$WORK/hip" hip
for extra in libggml-base.so.1 librocblas.so.5 model.gguf .hidden; do
  cp -r "$WORK/hip" "$WORK/extra"
  echo extra > "$WORK/extra/$extra"
  expect fail "an add-on set with $extra" ./check-addon.sh "$KEY1" "$WORK/extra" hip
  rm -r "$WORK/extra"
done
cp -r "$WORK/set" "$WORK/nopackage"
expect fail "a regular set is not an add-on set" ./check-addon.sh "$KEY1" "$WORK/nopackage" hip

# --- the add-on release (#2114): prepared, installed and published, with a
# small fake regular package and a fake gh.
if command -v dpkg-deb >/dev/null; then
  REL="$WORK/release"
  LINUXKEY="llama_cpp=abc123;target=x86_64-unknown-linux-gnu;profile=dist"
  mkdir -p "$REL/source/crates/translate/src" "$REL/old/crates/translate/src" "$REL/bin"
  echo 'const ADDON_DIRECTORY: &str = "backends.d";' > "$REL/source/crates/translate/src/backends.rs"
  : > "$REL/old/crates/translate/src/backends.rs"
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

  SHA=0123456789012345678901234567890123456789
  STAGE_PACKAGE=$(jq -cn --arg source "$SHA" \
    '{backend: "hip", sdk: "rocm-x", gpu_arch: "gfx1100", runtime: ["libamdhip64.so.7"], source: $source, build: "run/1"}') \
    ./stage.sh "$LINUXKEY" "$REL/set" build-only "$WORK/libggml-hip.so" >/dev/null
  prepare() { # OUT NUMBER [SET [DEB [SOURCE [RELEASE]]]]
    REGULAR_RELEASE=${6:-cayenslate-v1.0.0} RELEASE_NUMBER=$2 ./addon-release.sh hip "${3:-$REL/set}" \
      "${4:-$REL/cayenslate-1.0.0-1.deb}" "${5:-$REL/source}" "$1"
  }
  expect pass "prepare an add-on release" prepare "$REL/out" 7
  [ "$(cat "$REL/out/tag")" = cayenslate-addon-rocm-v1.0.0-7 ] || { echo "FAIL: add-on tag"; FAILED=1; }
  grep -qF "= '$LINUXKEY' ] && echo match" "$REL/out/notes.md" && grep -q 'apt remove cayenslate-rocm' "$REL/out/notes.md" \
    && grep -q 'build-only' "$REL/out/notes.md" || { echo "FAIL: add-on release notes"; FAILED=1; }
  expect fail "an add-on for a regular release that reads none" prepare "$REL/no" 7 "" "" "$REL/old"
  expect fail "an add-on for another build's package" prepare "$REL/no" 7 "" "$REL/cayenslate-2.0.0-1.deb"
  expect fail "an add-on for the test package" prepare "$REL/no" 7 "" "$REL/cayenslate-test-1.0.0-1.deb"
  expect fail "an add-on tagged for another product" prepare "$REL/no" 7 "" "" "" v1.2.0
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
    HIP_DEB=cayenslate-rocm_1.0.0-1+addon7_amd64.deb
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

  # Publishing: only what was prepared by this run, whole, and never over an
  # existing release.
  cat > "$REL/bin/gh" <<'EOF_GH'
#!/bin/sh
case "$2" in
  view) [ -n "${GH_EXISTS:-}" ] && exit 0; echo "${GH_ERROR:-release not found}" >&2; exit 1 ;;
  create) echo "$@" > "$GH_CREATED" ;;
esac
EOF_GH
  printf '#!/bin/sh\n[ "$3" = %s ]\n' "$SHA" > "$REL/bin/git"
  chmod +x "$REL/bin/gh" "$REL/bin/git"
  publish() { # DIR [BUILD_URL]
    rm -f "$REL/created"
    PATH="$REL/bin:$PATH" GH_CREATED="$REL/created" BUILD_URL=${2:-run/1} GITHUB_SHA=$SHA ./addon-publish.sh "$1"
  }
  expect pass "publish the prepared release" publish "$REL/out"
  grep -q 'release create cayenslate-addon-rocm-v1.0.0-7 --prerelease --latest=false' "$REL/created" \
    || { echo "FAIL: how the add-on is published"; FAILED=1; }
  GH_EXISTS=1 expect fail "publish over an existing release" publish "$REL/out"
  GH_ERROR="HTTP 500" expect fail "publish when the release cannot be looked up" publish "$REL/out"
  expect fail "publish a set of another run" publish "$REL/out" run/2
  spoil() { rm -rf "$REL/spoilt"; cp -r "$REL/out" "$REL/spoilt"; }
  spoil; echo x > "$REL/spoilt/assets/extra"
  expect fail "publish an unlisted asset" publish "$REL/spoilt"
  spoil; rm "$REL/spoilt/assets/manifest.json"
  expect fail "publish with a missing asset" publish "$REL/spoilt"
  spoil; echo x >> "$REL/spoilt/assets/LICENSE-llama.cpp-MIT.txt"
  expect fail "publish a changed asset" publish "$REL/spoilt"
  spoil; echo v1.2.0 > "$REL/spoilt/tag"
  expect fail "publish under another tag" publish "$REL/spoilt"
  [ ! -e "$REL/created" ] || { echo "FAIL: a refused release was created"; FAILED=1; }
fi

# check-hip-module.sh, with readelf and ldd faked: they print what the module
# file's neighbours say.
HIP="$WORK/hipcheck"
mkdir -p "$HIP/bin" "$HIP/libs"
printf '#!/bin/sh\ncat "$2.dynamic"\n' > "$HIP/bin/readelf"
printf '#!/bin/sh\ncat "$2.ldd"\n' > "$HIP/bin/ldd"
chmod +x "$HIP/bin/readelf" "$HIP/bin/ldd"
printf 'amdgcn-amd-amdhsa--gfx1100\0amdgcn-amd-amdhsa--gfx90a\0' > "$HIP/module.so"
needed() { # NEEDED... -> the dynamic section of the module
  local library
  for library in libggml-base.so.0 libamdhip64.so.7 librocblas.so.5 libhipblas.so.3 libstdc++.so.6 "$@"; do
    echo " 0x0001 (NEEDED) Shared library: [$library]"
  done > "$HIP/module.so.dynamic"
  echo "	libggml-base.so.0 => $HIP/libs/libggml-base.so.0 (0x0)" > "$HIP/module.so.ldd"
}
check_hip() { PATH="$HIP/bin:$PATH" ./check-hip-module.sh "$HIP/module.so" "$HIP/libs" "${1:-gfx90a;gfx1100}"; }
needed
expect pass "a HIP module with the listed dependencies and GPUs" check_hip
expect fail "code for a GPU that was not asked for" check_hip gfx1100
expect fail "no code for a GPU that was asked for" check_hip "gfx90a;gfx1100;gfx1200"
needed libamd_comgr.so.3
expect fail "a dependency that is not listed" check_hip
needed
echo " 0x001d (RUNPATH) Library runpath: [/opt/rocm/lib]" >> "$HIP/module.so.dynamic"
expect fail "a HIP module with a RUNPATH" check_hip
needed
echo "undefined symbol: ggml_missing	($HIP/module.so)" >> "$HIP/module.so.ldd"
expect fail "an unresolved symbol" check_hip
needed
echo "	libggml-base.so.0 => /usr/lib/libggml-base.so.0 (0x0)" > "$HIP/module.so.ldd"
expect fail "another ggml-base" check_hip

# The add-on is built with the regular Linux package's GGML_* values, so that
# its key can be the same.
for flag in $(sed -n 's/^export \(GGML_SSE42=.*\)$/\1/p' hip-build.sh); do
  grep -q "^ *${flag%=*}: \"${flag#*=}\"$" ../../.github/workflows/cayenslate-package.yml \
    || { echo "FAIL: cayenslate-package.yml does not build with $flag"; FAILED=1; }
done
grep -q '^export GGML_SSE42=' hip-build.sh || { echo "FAIL: hip-build.sh sets no GGML flags"; FAILED=1; }

# Another GPU list or ROCm builds in another cargo directory, the same one in
# the same. cargo is faked: it records the directory and stops the build.
RE="$WORK/rebuild"
mkdir -p "$RE/bin" "$RE/scripts/backends" "$RE/regular/backends" "$RE/rocm/.info"
printf '#!/bin/sh\necho "profile=release"\n' > "$RE/scripts/backends/build-key.sh"
printf '#!/bin/sh\necho "$CARGO_TARGET_DIR" > "%s"\nexit 1\n' "$RE/target-dir" > "$RE/bin/cargo"
printf '#!/bin/sh\necho 1\n' > "$RE/bin/dpkg-query"
chmod +x "$RE/scripts/backends/build-key.sh" "$RE/bin/cargo" "$RE/bin/dpkg-query"
echo '{"key":"profile=release"}' > "$RE/regular/backends/manifest.json"
HIP_BUILD="$PWD/hip-build.sh"
build_dir() { # ROCM_VERSION GPU_TARGETS -> where cargo was told to build
  echo "$1" > "$RE/rocm/.info/version"
  rm -f "$RE/target-dir"
  (cd "$RE" && PATH="$RE/bin:$PATH" ROCM_PATH="$RE/rocm" CARGO_TARGET_DIR="$RE/target" HIP_GPU_TARGETS="$2" \
    "$HIP_BUILD" regular out >/dev/null 2>&1) || true
  cat "$RE/target-dir"
}
FIRST=$(build_dir 7.2.4 gfx1100)
[ -n "$FIRST" ] && [ "$(build_dir 7.2.4 gfx1100)" = "$FIRST" ] || { echo "FAIL: the same HIP build is not reused"; FAILED=1; }
[ "$(build_dir 7.2.4 gfx90a)" != "$FIRST" ] || { echo "FAIL: another GPU list reuses the HIP build"; FAILED=1; }
[ "$(build_dir 7.3.0 gfx1100)" != "$FIRST" ] || { echo "FAIL: another ROCm reuses the HIP build"; FAILED=1; }

[ "$FAILED" = 0 ] && echo "backend script tests passed"
exit "$FAILED"
