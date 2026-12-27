#!/bin/sh
# Checks Cayenslate's package on the FreeBSD it runs on (a clean VM, as root,
# after `pkg update`), in cayenslate-package.yml. The environment names the
# FreeBSD 14 package (SOURCE), the one for this release (PACKAGE; made here
# from SOURCE's files when MAJOR is not 14), PKG_NAME, PKG_VERSION, DEPENDS and
# EXPECTED_SHA256, of the programs built on 14.4; MODULES=true when the package
# has the backend modules.
set -eu

here=$(dirname "$0")

fail() {
  echo "::error::$1"
  exit 1
}

gone() { # gone PATH: no file and no dangling link there
  [ ! -e "$1" ] && [ ! -L "$1" ] || fail "$1 is left"
}

if [ "$MAJOR" != 14 ]; then
  mkdir slate-root
  tar -xf "$SOURCE.pkg" -C slate-root --exclude '+*'
  sh "$here/make-pkg.sh" slate-root "$PKG_NAME" "$PKG_VERSION" "$PACKAGE.pkg" $DEPENDS
fi

# The other packages, from the same scripts: Cayenslate's other name (regular
# or Test Build) and a newer version, from the same files; and CayenChat's,
# with stand-in programs, as it is now and as it was, with the `cayenslate`
# link it had before #2070.
mkdir files
tar -xf "$PACKAGE.pkg" -C files --exclude '+*'
case $PKG_NAME in
  *-test) other=${PKG_NAME%-test} ;;
  *) other=$PKG_NAME-test ;;
esac
sh "$here/make-pkg.sh" files "$other" "$PKG_VERSION" other.pkg
sh "$here/make-pkg.sh" files "$PKG_NAME" "${PKG_VERSION}_1" newer.pkg $DEPENDS

chat() { # chat VERSION OUTPUT [old]
  root=chat-$1
  mkdir -p "$root/usr/local/bin" "$root/usr/local/share/doc/cayenchat"
  printf '#!/bin/sh\necho cayenchat %s\n' "$1" > "$root/usr/local/bin/cayenchat"
  echo stand-in > "$root/usr/local/share/doc/cayenchat/LICENSE"
  if [ "${3:-}" = old ]; then
    ln -s cayenchat "$root/usr/local/bin/cayenslate"
  fi
  sh "$here/make-pkg.sh" "$root" cayenchat "$1" "$2"
}
chat 0.0.1 chat-old.pkg old
chat 0.0.2 chat.pkg
chat 0.0.3 chat-newer.pkg

slate_works() {
  [ "$(readlink /usr/local/bin/cayenslate)" = ../lib/cayenslate/cayenslate ] || fail "cayenslate is not Cayenslate's"
  cayenslate --help > /dev/null
  cayenslate-gui --help > /dev/null
  # The daemon without its arguments loads and prints its usage.
  status=0
  /usr/local/lib/cayenslate/cayenslated || status=$?
  [ "$status" = 2 ] || fail "cayenslated did not start ($status)"
}
chat_works() {
  [ "$(cayenchat)" = "cayenchat $1" ] || fail "CayenChat $1 does not run"
}

# Beside CayenChat from before, pkg refuses Cayenslate and keeps CayenChat;
# with CayenChat updated first, as the README says, it installs.
pkg install -y ./chat-old.pkg
if pkg install -y "./$PACKAGE.pkg"; then
  fail "installed over CayenChat's cayenslate link"
fi
chat_works 0.0.1
pkg install -y ./chat.pkg
gone /usr/local/bin/cayenslate

pkg install -y "./$PACKAGE.pkg"
pkg info "$PKG_NAME"
case $(pkg query %q "$PKG_NAME") in
  "FreeBSD:$MAJOR:"* | "freebsd:$MAJOR:"*) ;;
  *) fail "not a FreeBSD $MAJOR package" ;;
esac
pkg check -d -n "$PKG_NAME"
pkg check -s -a
for name in $DEPENDS; do
  pkg info -e "$name" || fail "$name was not installed"
done
programs="cayenslate cayenslate-gui cayenslated"
[ "$(cd /usr/local/lib/cayenslate && sha256sum $programs | sha256sum | cut -d' ' -f1)" = "$EXPECTED_SHA256" ] ||
  fail "not the programs built on 14.4"
for name in $programs; do
  file "/usr/local/lib/cayenslate/$name" | grep -q 'ELF 64-bit LSB .*x86-64.*FreeBSD'
  if ldd "/usr/local/lib/cayenslate/$name" | grep -q 'not found'; then
    fail "a library of $name is missing on FreeBSD $RELEASE"
  fi
done
for file in share/applications/cayenslate.desktop share/icons/hicolor/scalable/apps/cayenslate.svg \
  "share/doc/$PKG_NAME/LICENSE" "share/doc/$PKG_NAME/THIRD_PARTY_LICENSES.html"; do
  [ -f "/usr/local/$file" ] || fail "$file is not installed"
done
slate_works
chat_works 0.0.2

# The command starts the daemon beside itself, which translates on the CPU. No
# model is downloaded here (that needs the user's consent to its license), so
# it answers that there is none.
status=0
answer=$(echo Hello | cayenslate --from en --to ja 2>&1) || status=$?
echo "$answer"
[ "$status" = 1 ] || fail "cayenslate without a model exited with $status"
case $answer in
  *"the translation model is not downloaded"*) ;;
  *) fail "the daemon did not answer" ;;
esac

# The engine starts from the modules beside the daemon (the manifest and the
# checksums are verified there) with the CPU alone while there is no driver,
# also without the Vulkan module. No model is read; this is not a translation
# and not a test of a GPU.
if [ "${MODULES:-}" = true ]; then
  backends=/usr/local/lib/cayenslate/backends
  module=$backends/libggml-vulkan.so
  [ -f "$module" ] || fail "no Vulkan module"
  check() { # check [gpu]: the devices of the engine, which always has the CPU
    devices=$(GGML_VK_VISIBLE_DEVICES=0 /usr/local/lib/cayenslate/cayenslated --check-engine "$@")
    echo "$devices"
    echo "$devices" | grep -q "^CPU: " || fail "the engine has no CPU"
  }
  no_vulkan() {
    if echo "$devices" | grep -q "^Vulkan: "; then fail "unexpected Vulkan device"; fi
  }
  without_module() {
    mv "$module" vulkan-module.saved
    check gpu
    no_vulkan
    mv vulkan-module.saved "$module"
  }
  check
  no_vulkan
  check gpu
  no_vulkan
  without_module
  # With Mesa's software driver: the CPU still leaves Vulkan alone, and asking
  # for a GPU loads the module.
  pkg install -y mesa-dri
  check
  no_vulkan
  check gpu
  echo "$devices" | grep -q "^Vulkan: " || fail "the Vulkan module found no device"
  without_module
fi

# Updating or removing one leaves the other working.
pkg install -y ./chat-newer.pkg
slate_works
chat_works 0.0.3
pkg install -y ./newer.pkg
pkg info -e "$PKG_NAME-${PKG_VERSION}_1" || fail "Cayenslate was not updated"
slate_works
chat_works 0.0.3
pkg delete -y cayenchat
slate_works
pkg install -y ./chat.pkg
pkg delete -y "$PKG_NAME"
chat_works 0.0.2
gone /usr/local/bin/cayenslate
gone /usr/local/bin/cayenslate-gui
gone /usr/local/lib/cayenslate
gone "/usr/local/share/doc/$PKG_NAME"

# Regular and Test Build never both.
pkg install -y "./$PACKAGE.pkg"
pkg install -y ./other.pkg || true
if pkg info -e "$PKG_NAME" && pkg info -e "$other"; then
  fail "$PKG_NAME and $other are both installed"
fi
for installed in "$PKG_NAME" "$other" cayenchat; do
  if pkg info -e "$installed"; then
    pkg delete -y "$installed"
  fi
done
gone /usr/local/bin/cayenslate
gone /usr/local/lib/cayenslate
