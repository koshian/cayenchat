#!/usr/bin/env bash
# Usage: build-key.sh -> prints the compatibility key and its id
# (package-key.sh) of the package build about to run on this runner. Run in the
# repository root with the build's GGML_* variables set, and with
# BUILD_PROFILE. A build that makes the Vulkan module sets VULKAN_VERSION, the
# version of the headers and shader compiler it builds with.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)

source_env=$("$here/llama-source.sh")
while IFS= read -r line; do export "${line?}"; done <<<"$source_env"
TARGET=$(rustc -vV | sed -n 's/^host: //p')
case $(uname -s) in
  Darwin | FreeBSD) CXX_VERSION=$(c++ -dumpversion) ;;
  MINGW* | MSYS*)
    # The newest MSVC toolset of the newest Visual Studio, which CMake picks.
    CXX_VERSION=$(pwsh -NoProfile -Command '
      $ErrorActionPreference = "Stop"
      $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio/Installer/vswhere.exe"
      $vs = & $vswhere -latest -products "*" -property installationPath
      (Get-ChildItem (Join-Path $vs "VC/Tools/MSVC") -Directory | Sort-Object Name -Descending | Select-Object -First 1).Name' | tr -d '\r')
    ;;
  *) CXX_VERSION=$(c++ -dumpfullversion) ;;
esac
export TARGET CXX_VERSION
export IMAGE="${ImageOS:-unknown}-${ImageVersion:-unknown}"
export PROFILE="${BUILD_PROFILE:?}"
GGML_FLAGS=$(env | grep '^GGML_' | sort | tr '\n' ',' || true)
export GGML_FLAGS
"$here/package-key.sh"
