#!/usr/bin/env bash
# Usage: linux-key.sh BACKEND -> prints the compatibility key and its id for
# the Linux x86_64 GPU module build of gpu-modules.yml. The probed values come
# in as environment variables so the whole assembly can be checked without a
# build: LLAMA_CPP_RS, LLAMA_CPP_REV, TARGET, IMAGE, CXX_VERSION, CMAKE_VERSION,
# GLSLC_VERSION, VULKAN_HEADERS_VERSION. The CMake options enter as the SHA-256
# of cmake-options.txt, the very list the build configures with.
set -euo pipefail
[ "$#" -eq 1 ] || { echo "usage: linux-key.sh BACKEND" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
clean() { tr -c 'A-Za-z0-9._:+/@,-' '_' <<<"$1" | sed 's/_\{2,\}/_/g;s/^_//;s/_$//'; }
"$here/key.sh" \
  "schema=1" \
  "llama_cpp_rs=${LLAMA_CPP_RS:?}" \
  "llama_cpp=${LLAMA_CPP_REV:?}" \
  "target=${TARGET:?}" \
  "image=$(clean "${IMAGE:?}")" \
  "cxx=$(clean "${CXX_VERSION:?}")" \
  "cmake=$(clean "${CMAKE_VERSION:?}")" \
  "glslc=$(clean "${GLSLC_VERSION:?}")" \
  "vulkan_headers=$(clean "${VULKAN_HEADERS_VERSION:?}")" \
  "backend=$1" \
  "gpu_arch=generic" \
  "profile=release" \
  "cmake_options_sha256=$("$here/cmake-args.sh" --key)"
