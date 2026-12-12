#!/usr/bin/env bash
# Usage: verify-macos-bundle.sh APP KEY
#
# Checks a finished macOS app bundle with the dynamic backends, on macOS: the
# libraries in Contents/Frameworks, every CPU variant and the Metal module with
# their manifest in Contents/Resources/backends (key, checksums, notice), the
# signatures, that every dependency and rpath stays inside the bundle or the
# system (check-macho.sh), that the executable starts (its command line help:
# no window), and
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
shopt -s nullglob
for name in llama ggml ggml-base; do
  # The soname file, found as collect.sh finds it: its number is llama.cpp's.
  sonamed=("$frameworks"/lib"$name".[0-9].dylib)
  [ "${#sonamed[@]}" -eq 1 ] && [ -f "${sonamed[0]}" ] && [ ! -L "${sonamed[0]}" ] \
    || fail "no unique lib$name soname file in Contents/Frameworks"
  libraries+=("${sonamed[0]}")
done

# Manifest, key, checksums, a CPU and the Metal module, the notice.
"$here/select.sh" "$key" "$backends" metal || fail "the backend directory does not verify"
listed=$(jq -r '.modules[].path' "$backends/manifest.json" | sort)
present=$(cd "$backends" && ls -- *.so | sort)
[ "$listed" = "$present" ] || fail "the modules and the manifest differ"
"$here/check-cpu-variants.sh" macos "$backends"

codesign --verify --deep --strict --verbose=2 "$app"
for file in "${libraries[@]}" "$backends"/*.so; do
  codesign --verify --strict "$file"
done

"$here/check-macho.sh" "$frameworks" "$exe" "${libraries[@]}" "$backends"/*.so
# grep reads to the end: with pipefail, `grep -q` could fail the pipe.
otool -L "$exe" | grep -F "@rpath/${libraries[0]##*/} " >/dev/null || fail "the executable does not use the bundled libllama"
otool -l "$exe" | grep '@executable_path/\.\./Frameworks ' >/dev/null || fail "the executable has no rpath to Contents/Frameworks"

# dyld resolves every library of the executable before this runs.
"$exe" translate --help >/dev/null || fail "the executable does not start"

# Registration as the app does it: the best CPU variant, then Metal.
python3 -I - "${libraries[2]}" "${libraries[1]}" "$backends" <<'EOF_PY'
import ctypes, glob, sys

base_path, ggml_path, backends = sys.argv[1:]
base = ctypes.CDLL(base_path, mode=ctypes.RTLD_GLOBAL)
ggml = ctypes.CDLL(ggml_path, mode=ctypes.RTLD_GLOBAL)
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
