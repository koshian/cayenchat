#!/usr/bin/env bash
# Chooses the CI jobs a pull request needs from the paths it changes, read one
# per line from stdin, and prints them as GitHub step outputs: `matrix`, the
# build-and-test platforms as JSON, `windows`, whether the Windows x86_64
# release check runs, `gui`, whether the Linux GUI end-to-end test runs, and
# `freebsd`, whether the FreeBSD build check runs.
# With --all (pushes to master, and the final checks ghwatch starts on an
# approved pull request by workflow_dispatch) every job runs.
#
# A pull request runs only the Linux jobs: the other platforms are checked
# once, by the final checks, not on every push while it is reworked.
# A path the cases below do not name runs everything. Documentation runs
# nothing; scripts used by one job run only that job. The vendored crates
# under vendor/ run everything: gpui-pre-windows's clipboard_data.rs is also
# compiled into the ui tests on every platform.
set -euo pipefail

linux=false windows=false macos=false gui=false wasm=false freebsd=false
all() { linux=true gui=true wasm=true; }

if [[ ${1-} == --all ]]; then
  all
  windows=true macos=true freebsd=true
else
  while IFS= read -r path; do
    case $path in
      '' | *.md | spec/* | .claude/* | licenses/*) ;;
      scripts/check-windows-subsystem.ps1) ;; # the Windows release check, in the final checks
      scripts/e2e/* | scripts/ergo-metadata-interop.sh) gui=true ;;
      *) all ;;
    esac
  done
fi

entries=()
$linux && entries+=('{"name":"Linux x86_64","os":"ubuntu-24.04"}')
$windows && entries+=('{"name":"Windows x86_64","os":"windows-latest"}' '{"name":"Windows ARM64","os":"windows-11-arm"}')
$macos && entries+=('{"name":"macOS ARM64","os":"macos-latest"}')

(IFS=,; echo "matrix=[${entries[*]}]")
echo "windows=$windows"
echo "gui=$gui"
echo "wasm=$wasm"
echo "freebsd=$freebsd"
