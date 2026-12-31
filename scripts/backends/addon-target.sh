# shellcheck shell=bash
# Sourced by addon-release.sh and addon-publish.sh: what the add-on release of
# one backend for one regular release is called.
#
# addon_target BACKEND REGULAR_RELEASE RUN_NUMBER sets name (the package is
# cayenslate-$name), label and tag, and fails on anything else.
addon_target() {
  case $1 in
    cuda) name=cuda label=CUDA ;;
    hip) name=rocm label=ROCm/HIP ;;
    *) echo "no add-on backend '$1'" >&2; return 1 ;;
  esac
  [[ $2 =~ ^cayenslate-(beta|v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?)$ ]] \
    || { echo "'$2' is not a Cayenslate release" >&2; return 1; }
  [[ $3 =~ ^[0-9]+$ ]] || { echo "bad run number '$3'" >&2; return 1; }
  tag="cayenslate-addon-$name-${2#cayenslate-}-$3"
}
