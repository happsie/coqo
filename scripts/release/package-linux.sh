#!/bin/sh
# Tar the built binaries as coqo/bin/{coqo,coqod}, with the app icons as
# coqo/bin/icons/hicolor/<size>/apps/coqo.{png,svg} for install.sh. The icons
# sit inside coqo/bin because the updater accepts nothing outside it.
# usage: package-linux.sh <version> <target> <bin-dir> <out-dir>
set -eu
version=${1:?}; target=${2:?}; bindir=${3:?}; out=${4:?}
# The app icons, made by scripts/brand/render.sh from assets/brand/icon/.
hicolor="$(cd "$(dirname "$0")/../.." && pwd)/assets/brand/icon/hicolor"
[ -s "$hicolor/512x512/apps/coqo.png" ] || { echo "package-linux.sh: missing icons in $hicolor" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/coqo/bin" "$out"
cp "$bindir/coqo" "$bindir/coqod" "$work/coqo/bin/"
strip "$work/coqo/bin/coqo" "$work/coqo/bin/coqod"
mkdir -p "$work/coqo/bin/icons"
cp -R "$hicolor" "$work/coqo/bin/icons/hicolor"
tar -czf "$out/coqo-$version-$target.tar.gz" -C "$work" coqo
