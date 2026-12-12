#!/usr/bin/env bash
# Usage: key.sh NAME=VALUE... -> prints the compatibility key and its id.
#
# The key of a set of backend modules is the exact list of everything that
# decides whether the modules can be loaded by a build (llama-cpp-rs and
# llama.cpp revisions, OS/arch/ABI, toolchain and SDK versions, CMake
# configuration, profile, GPU backend and architecture). It is compared as a
# whole string, never as a range (spec/translation-gpu-ci-distribution-2026-12-11.md).
# The build passes it to the app as CAYENCHAT_BACKEND_KEY and the manifest
# repeats it. The id (first 32 hex digits of its SHA-256) only names the
# stored artifact; reuse still compares the whole key.
#
# Output: line 1 the key, line 2 the id.
set -euo pipefail

[ "$#" -gt 0 ] || { echo "key.sh: no inputs" >&2; exit 2; }
key=""
for input in "$@"; do
  case $input in
    [a-z]*=?*) ;;
    *) echo "key.sh: '$input' is not NAME=VALUE with a value" >&2; exit 2 ;;
  esac
  name=${input%%=*}
  value=${input#*=}
  # The key is one line of a JSON string and a shell word; keep both trivial.
  if [[ ! $name =~ ^[a-z0-9_]+$ || ! $value =~ ^[A-Za-z0-9._:+/@,-]+$ ]]; then
    echo "key.sh: unsupported characters in '$input'" >&2
    exit 2
  fi
  key+="${key:+;}$input"
done

if command -v sha256sum >/dev/null; then
  id=$(printf '%s' "$key" | sha256sum | cut -c1-32)
else
  id=$(printf '%s' "$key" | shasum -a 256 | cut -c1-32)
fi
printf '%s\n%s\n' "$key" "$id"
