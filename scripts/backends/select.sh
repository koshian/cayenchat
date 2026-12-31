#!/usr/bin/env bash
# Usage: select.sh KEY DIR [BACKEND]
#
# Decides whether the stored modules in DIR (a downloaded artifact) may be
# reused for KEY. It succeeds only when the whole manifest parses, its key is
# exactly KEY, it lists a CPU module and (when given) a BACKEND module, every
# listed file exists as a regular file with the listed SHA-256, and the
# llama.cpp notice is present and identical to the repository's. Otherwise
# the modules have to be built again. Run before anything of DIR is used.
#
# With an add-on BACKEND (cuda, hip; #2110) DIR is an add-on set, which the app
# loads only when it lists nothing but that backend's own module: no CPU.
set -euo pipefail

[ "$#" -ge 2 ] && [ "$#" -le 3 ] || { echo "usage: select.sh KEY DIR [BACKEND]" >&2; exit 2; }
key=$1 dir=$2 want=${3:-}
here=$(cd "$(dirname "$0")" && pwd)
notice="$here/../../licenses/LLAMA-CPP-MIT.txt"
manifest="$dir/manifest.json"
[ -f "$manifest" ] && [ ! -L "$manifest" ] || { echo "no manifest" >&2; exit 1; }

# The whole manifest is parsed and its types are checked before anything else
# is trusted: a failure here is not hidden by a process substitution.
lines=$(jq -er '
  if (.schema == 1 and (.key | type) == "string" and (.modules | type) == "array"
      and (.notices | type) == "array" and (.notices | all(type == "string"))
      and (.modules | all(
        (.backend | type) == "string" and (.path | type) == "string"
        and (.sha256 | type) == "string" and (.sha256 | test("^[0-9a-f]{64}$"))
        and (.backend | test("^[a-z0-9_]+$")))))
  then ([.key] + (.notices | map("N\t" + .)) + (.modules | map("M\t" + .backend + "\t" + .path + "\t" + .sha256)))[]
  else error("unexpected manifest shape") end' "$manifest") || { echo "manifest is unusable" >&2; exit 1; }
# jq on Windows ends its lines with CRLF.
lines=${lines//$'\r'/}

[ "$(printf '%s\n' "$lines" | head -n1)" = "$key" ] || { echo "key differs" >&2; exit 1; }

safe_file() { # a plain file name directly in DIR
  [[ $1 =~ ^[A-Za-z0-9._-]+$ && $1 != .* ]] && [ -f "$dir/$1" ] && [ ! -L "$dir/$1" ]
}

addon=0 own=''
case $want in
  cuda | hip)
    addon=1
    # The one file name the app of the key's target accepts.
    case ";$key;" in
      *';target='*-windows-*) own="ggml-$want.dll" ;;
      *';target='*-linux-* | *';target='*-freebsd*) own="libggml-$want.so" ;;
      *) echo "the key names no target with add-ons" >&2; exit 1 ;;
    esac
    ;;
esac
cpu=0 gpu=0 notice_ok=0 other=0
while IFS=$'\t' read -r kind a b c; do
  case $kind in
    N)
      safe_file "$a" || { echo "notice $a is missing" >&2; exit 1; }
      [ "$a" = LICENSE-llama.cpp-MIT.txt ] && cmp -s "$dir/$a" "$notice" && notice_ok=1
      ;;
    M)
      safe_file "$b" || { echo "$b is missing or not a plain file name" >&2; exit 1; }
      [ "$("$here/sha256.sh" "$dir/$b")" = "$c" ] || { echo "$b does not match its checksum" >&2; exit 1; }
      [ "$a" = cpu ] && cpu=1
      [ -n "$want" ] && [ "$a" = "$want" ] && gpu=1
      [[ $a = "$want" && $b = "$own" ]] || other=1
      ;;
  esac
done < <(printf '%s\n' "$lines" | tail -n +2)

if [ "$addon" = 1 ]; then
  [ "$other" = 0 ] || { echo "an add-on set lists only its own module" >&2; exit 1; }
else
  [ "$cpu" = 1 ] || { echo "no CPU module" >&2; exit 1; }
fi
[ -z "$want" ] || [ "$gpu" = 1 ] || { echo "no $want module" >&2; exit 1; }
[ "$notice_ok" = 1 ] || { echo "the llama.cpp notice is missing or changed" >&2; exit 1; }
