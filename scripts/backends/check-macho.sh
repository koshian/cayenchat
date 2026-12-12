#!/usr/bin/env bash
# Usage: check-macho.sh FRAMEWORKS FILE...
#
# Checks with otool that every Mach-O FILE of an app bundle takes its libraries
# from the bundle (FRAMEWORKS) or the system only: each dependency is a system
# library or an `@rpath` one that FRAMEWORKS has, and each rpath is one of the
# bundle's or the system's. dyld tries the rpaths in order, so any other one
# (Homebrew's, the build directory) could take the place of a bundled library.
# A failure of otool fails the check.
set -euo pipefail
[ "$#" -ge 2 ] || { echo "usage: check-macho.sh FRAMEWORKS FILE..." >&2; exit 2; }
frameworks=$1
shift
fail() { echo "check-macho.sh: $*" >&2; exit 1; }

for file in "$@"; do
  # Captured first: a failure inside a process substitution would be lost.
  libraries=$(otool -L "$file") || fail "otool -L failed on $file"
  commands=$(otool -l "$file") || fail "otool -l failed on $file"
  while read -r dependency; do
    case $dependency in
      '') ;;
      *..*) fail "$file depends on $dependency, which is not a plain path" ;;
      /usr/lib/* | /System/*) ;;
      @rpath/*)
        [ -f "$frameworks/${dependency#@rpath/}" ] \
          || fail "$file needs $dependency, which the bundle does not have"
        ;;
      *) fail "$file depends on $dependency outside the bundle and the system" ;;
    esac
  done <<<"$(tail -n +2 <<<"$libraries" | awk '{print $1}')"
  while read -r rpath; do
    case $rpath in
      '') ;;
      # Relative to the executable or the file, staying inside the bundle.
      @executable_path/../Frameworks | @loader_path) ;;
      @loader_path/../Frameworks | @loader_path/../../Frameworks) ;;
      *..*) fail "$file has an rpath outside the bundle and the system: $rpath" ;;
      /usr/lib/* | /System/*) ;;
      *) fail "$file has an rpath outside the bundle and the system: $rpath" ;;
    esac
  done <<<"$(awk '$1 == "cmd" {f = ($2 == "LC_RPATH")} f && $1 == "path" {sub(/^[ \t]*path /, ""); sub(/ \(offset [0-9]+\)$/, ""); print; f = 0}' <<<"$commands")"
done
