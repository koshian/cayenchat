#!/usr/bin/env bash
# Usage: package-key.sh -> prints the compatibility key and its id of a regular
# package build (the app built with the pinned binding's own CMake
# configuration). Inputs in the environment: LLAMA_CPP_RS, LLAMA_CPP_REV,
# TARGET, IMAGE, CXX_VERSION, PROFILE and GGML_FLAGS (the GGML_* variables the
# build is given, as one word). The modules are taken from the same build as
# the app, so the key only has to name everything that could make them
# differ from a module built elsewhere. The configuration enters as `binding`,
# not as a hash of cmake-options.txt: a set made by gpu-modules.yml (plain
# CMake, other options) has another key and is not loaded by this build.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
clean() { tr -c 'A-Za-z0-9._:+/@,-' '_' <<<"$1" | sed 's/_\{2,\}/_/g;s/^_//;s/_$//'; }
"$here/key.sh" \
  "schema=1" \
  "llama_cpp_rs=${LLAMA_CPP_RS:?}" \
  "llama_cpp=${LLAMA_CPP_REV:?}" \
  "target=${TARGET:?}" \
  "image=$(clean "${IMAGE:?}")" \
  "cxx=$(clean "${CXX_VERSION:?}")" \
  "profile=${PROFILE:?}" \
  "build=binding-dynamic-backends" \
  "ggml_flags=$(clean "${GGML_FLAGS:-none}")" \
  ${VULKAN_VERSION:+"vulkan=$(clean "$VULKAN_VERSION")"}
