#!/usr/bin/env bash
# Usage: verify-macos-bundle.sh APP KEY
#
# Checks a finished macOS app bundle with the dynamic backends, on macOS: the
# libraries in Contents/Frameworks, the CPU and Metal modules with their
# manifest in Contents/Resources/backends (key, checksums, notice), the
# signatures, that every dependency and rpath stays inside the bundle or the
# system, that the executable starts (its command line help: no window), and
# that ggml registers the CPU and Metal modules from the bundle.
set -euo pipefail
[ "$#" -eq 2 ] || { echo "usage: verify-macos-bundle.sh APP KEY" >&2; exit 2; }
app=$(cd "$1" && pwd) key=$2
here=$(cd "$(dirname "$0")" && pwd)
frameworks="$app/Contents/Frameworks"
backends="$app/Contents/Resources/backends"
exe="$app/Contents/MacOS/CayenChat"
fail() { echo "verify-macos-bundle.sh: $*" >&2; exit 1; }

[ -x "$exe" ] || fail "no executable"
libraries=()
for name in llama ggml ggml-base; do
  library="$frameworks/lib$name.0.dylib"
  [ -f "$library" ] && [ ! -L "$library" ] || fail "no lib$name.0.dylib in Contents/Frameworks"
  libraries+=("$library")
done

# Manifest, key, checksums, a CPU and the Metal module, the notice.
"$here/select.sh" "$key" "$backends" metal || fail "the backend directory does not verify"
listed=$(jq -r '.modules[].path' "$backends/manifest.json" | sort)
present=$(cd "$backends" && ls -- *.so | sort)
[ "$listed" = "$present" ] || fail "the modules and the manifest differ"

codesign --verify --deep --strict --verbose=2 "$app"
for file in "${libraries[@]}" "$backends"/*.so; do
  codesign --verify --strict "$file"
done

for file in "$exe" "${libraries[@]}" "$backends"/*.so; do
  while read -r dependency; do
    case $dependency in
      /usr/lib/* | /System/*) ;;
      @rpath/*)
        [ -f "$frameworks/${dependency#@rpath/}" ] \
          || fail "$file needs $dependency, which the bundle does not have"
        ;;
      *) fail "$file depends on $dependency outside the bundle and the system" ;;
    esac
  done < <(otool -L "$file" | tail -n +2 | awk '{print $1}')
  while read -r rpath; do
    case $rpath in
      "$HOME"/* | "$PWD"/*) fail "$file has the build directory in its rpath: $rpath" ;;
    esac
  done < <(otool -l "$file" | awk '/cmd LC_RPATH/ {f=1} f && $1 == "path" {print $2; f=0}')
done
# grep reads to the end: with pipefail, `grep -q` could fail the pipe.
otool -L "$exe" | grep '@rpath/libllama\.0\.dylib' >/dev/null || fail "the executable does not use the bundled libllama"
otool -l "$exe" | grep '@executable_path/\.\./Frameworks ' >/dev/null || fail "the executable has no rpath to Contents/Frameworks"

# dyld resolves every library of the executable before this runs.
"$exe" translate --help >/dev/null || fail "the executable does not start"

# Registration as the app does it: the best CPU variant, then Metal.
python3 -I - "$frameworks" "$backends" <<'EOF_PY'
import ctypes, glob, sys

frameworks, backends = sys.argv[1:]
base = ctypes.CDLL(frameworks + "/libggml-base.0.dylib", mode=ctypes.RTLD_GLOBAL)
ggml = ctypes.CDLL(frameworks + "/libggml.0.dylib", mode=ctypes.RTLD_GLOBAL)
ggml.ggml_backend_load.restype = ctypes.c_void_p
ggml.ggml_backend_load.argtypes = [ctypes.c_char_p]
base.ggml_backend_reg_name.restype = ctypes.c_char_p
base.ggml_backend_reg_name.argtypes = [ctypes.c_void_p]
base.ggml_backend_reg_dev_count.restype = ctypes.c_size_t
base.ggml_backend_reg_dev_count.argtypes = [ctypes.c_void_p]


def register(path, name):
    reg = ggml.ggml_backend_load(path.encode())
    if not reg:
        sys.exit(f"{path} did not register")
    found = base.ggml_backend_reg_name(reg).decode()
    if found != name:
        sys.exit(f"{path} registered as {found}, not {name}")
    print(f"registered {found} ({base.ggml_backend_reg_dev_count(reg)} devices) from {path}")


scores = {}
for path in glob.glob(glob.escape(backends) + "/libggml-cpu-*.so"):
    module = ctypes.CDLL(path)
    scores[path] = module.ggml_backend_score()
    print(f"score {scores[path]}: {path}")
best = max(scores, key=scores.get)
if scores[best] <= 0:
    sys.exit("no CPU module this processor can run")
register(best, "CPU")
register(backends + "/libggml-metal.so", "MTL")
EOF_PY
echo "verified $app"
