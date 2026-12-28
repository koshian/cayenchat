#!/usr/bin/env bash
# Run by package.yml at the root of the ref it packages. A package has what the
# workflow puts in it, so the license texts that depend on that are the
# workflow's (the checkout this script is in), not the ref's: a ref from before
# the translation engine left CayenChat's packages (#2079) says it is in them.
set -euo pipefail

from="$(cd "$(dirname "$0")/../.." && pwd)"
cp "$from/about.hbs" about.hbs
if [ -f assets/linux/copyright ]; then
  cp "$from/assets/linux/copyright" assets/linux/copyright
fi
# The ref's notices are kept, since they list what that ref's code contains.
if ! grep -qF 'packages contain neither the daemon nor llama.cpp' THIRD_PARTY_NOTICES.md; then
  cat >> THIRD_PARTY_NOTICES.md <<'EOF_NOTE'

## This package

CayenChat's packages contain neither the daemon nor llama.cpp: what is said
above about the translation engine being in a package does not apply to this one.
EOF_NOTE
fi
