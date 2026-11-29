#!/bin/sh
# Self-test for the app icon (issue #484): the checked-in .icns holds every
# size, and on Linux x86_64 install.sh puts the icons and the desktop entry in
# the user's XDG data dir. It packages a fake release (two copies of `true` as
# coqo and coqod) and installs it into a throwaway HOME. Run from anywhere.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
fail() { printf 'test-install-icons: FAIL: %s\n' "$*" >&2; exit 1; }
ok() { printf 'test-install-icons: ok: %s\n' "$*"; }

python3 "$root/scripts/brand/pack_icons.py" check-icns "$root/assets/brand/icon/coqo.icns"

if [ "$(uname -s)-$(uname -m)" != Linux-x86_64 ]; then
  ok "install step skipped (install.sh has Linux builds for x86_64 only)"
  exit 0
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM
version=0.0.0-icontest
target=x86_64-unknown-linux-gnu

mkdir -p "$tmp/bin" "$tmp/dist"
true_bin=/usr/bin/true
[ -x "$true_bin" ] || true_bin=/bin/true
cp "$true_bin" "$tmp/bin/coqo"
cp "$true_bin" "$tmp/bin/coqod"
sh "$root/scripts/release/package-linux.sh" "$version" "$target" "$tmp/bin" "$tmp/dist"
(cd "$root" && sh scripts/release/make-manifest.sh "$version" "$tmp/dist" >/dev/null)

# The updater refuses archives with anything outside coqo/bin/.
outside=$(tar -tzf "$tmp/dist/coqo-$version-$target.tar.gz" | grep -v -E '^coqo/(bin/.*)?$' || true)
[ -z "$outside" ] || fail "the archive has entries outside coqo/bin/: $outside"
tar -tzf "$tmp/dist/coqo-$version-$target.tar.gz" | grep -qx 'coqo/bin/icons/hicolor/512x512/apps/coqo.png' \
  || fail "the archive has no icons"

# Sign with a throwaway key when minisign is there; install.sh needs it then.
if command -v minisign >/dev/null 2>&1; then
  minisign -G -W -f -p "$tmp/release.pub" -s "$tmp/release.key" >/dev/null
  for f in "$tmp/dist/manifest.json" "$tmp/dist/coqo-$version-$target.tar.gz"; do
    minisign -S -s "$tmp/release.key" -m "$f" >/dev/null
  done
  set -- COQO_PUBKEY_FILE="$tmp/release.pub"
else
  set -- COQO_SKIP_SIGNATURE=1
fi

# install <home> [VAR=value...]: run install.sh against the fake release.
install() {
  home=$1; shift
  mkdir -p "$home"
  env -u XDG_DATA_HOME HOME="$home" COQO_BASE_URL="file://$tmp/dist" "$@" \
    sh "$root/scripts/install.sh" >"$tmp/install.log" 2>&1 \
    || { cat "$tmp/install.log" >&2; fail "install.sh failed"; }
}

# check <data-dir>: the icons and the desktop entry are in <data-dir>.
check() {
  for s in 16 22 24 32 48 64 128 256 512; do
    png="$1/icons/hicolor/${s}x${s}/apps/coqo.png"
    [ -s "$png" ] || fail "missing $png"
    cmp -s "$png" "$root/assets/brand/icon/hicolor/${s}x${s}/apps/coqo.png" || fail "$png differs from the checked-in icon"
  done
  [ -s "$1/icons/hicolor/scalable/apps/coqo.svg" ] || fail "missing the scalable icon"
  desktop="$1/applications/coqo.desktop"
  grep -qx 'Icon=coqo' "$desktop" || fail "$desktop has no Icon=coqo"
  grep -qx 'StartupWMClass=dev.coqo.Coqo' "$desktop" || fail "$desktop's StartupWMClass is not the window app id"
  if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$desktop" || fail "$desktop does not validate"
  fi
}

# The default data dir, ~/.local/share.
install "$tmp/home" "$@"
check "$tmp/home/.local/share"
ok "icons and desktop entry in ~/.local/share"

# XDG_DATA_HOME wins when it's set, and a reinstall over existing icons works.
install "$tmp/home2" "$@" XDG_DATA_HOME="$tmp/xdg"
install "$tmp/home2" "$@" XDG_DATA_HOME="$tmp/xdg"
check "$tmp/xdg"
[ ! -e "$tmp/home2/.local/share/icons" ] || fail "icons went to ~/.local/share although XDG_DATA_HOME was set"
ok "icons and desktop entry in \$XDG_DATA_HOME"
