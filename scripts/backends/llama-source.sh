#!/usr/bin/env bash
# Usage: llama-source.sh -> prints LLAMA_CPP_SRC=, LLAMA_CPP_RS= and
# LLAMA_CPP_REV= (one per line) for the llama.cpp that the pinned binding
# (llama-cpp-sys-2 of Cargo.lock) builds. Run in the repository root.
set -euo pipefail
cargo fetch --locked >&2
manifest=$(cargo metadata --locked --format-version 1 --features cayenchat-translate/llama \
  | jq -r '.packages[] | select(.name == "llama-cpp-sys-2") | .manifest_path')
sys=$(dirname "$manifest")
rs=$(sed -n 's/^llama-cpp-sys-2 = .*rev = "\([0-9a-f]\{40\}\)".*/\1/p' Cargo.toml)
[ -n "$rs" ] || { echo "no llama-cpp-sys-2 rev in Cargo.toml" >&2; exit 1; }
printf 'LLAMA_CPP_SRC=%s\nLLAMA_CPP_RS=%s\nLLAMA_CPP_REV=%s\n' \
  "$sys/llama.cpp" "$rs" "$(git -C "$sys/llama.cpp" rev-parse HEAD)"
