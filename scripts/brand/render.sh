#!/bin/sh
# Regenerate Coqo's app icon sets from the master SVGs in assets/brand/icon/.
# The outputs are checked in, so run this only after changing a master, and
# commit what it writes. CI doesn't run it. See assets/brand/README.md.
#
# Needs an SVG renderer (rsvg-convert, resvg or inkscape) and python3.
# On macOS it builds the .icns with iconutil; elsewhere with pack_icons.py.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
icon=$(cd "$here/../../assets/brand/icon" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# render <svg> <size> <out.png>
render() {
  if command -v rsvg-convert >/dev/null 2>&1; then
    rsvg-convert -w "$2" -h "$2" "$1" -o "$3"
  elif command -v resvg >/dev/null 2>&1; then
    resvg -w "$2" -h "$2" "$1" "$3"
  elif command -v inkscape >/dev/null 2>&1; then
    inkscape "$1" --export-type=png --export-width="$2" --export-height="$2" \
      --export-filename="$3" >/dev/null 2>&1
  else
    echo "render.sh: needs rsvg-convert, resvg or inkscape" >&2
    exit 1
  fi
  [ -s "$3" ] || { echo "render.sh: rendering $1 at $2 px failed" >&2; exit 1; }
}

# Linux: the hicolor theme sizes, plus the scalable master.
rm -rf "$icon/hicolor"
for s in 16 22 24 32 48 64 128 256 512; do
  mkdir -p "$icon/hicolor/${s}x${s}/apps"
  render "$icon/coqo-icon-linux.svg" "$s" "$icon/hicolor/${s}x${s}/apps/coqo.png"
done
mkdir -p "$icon/hicolor/scalable/apps"
cp "$icon/coqo-icon-linux.svg" "$icon/hicolor/scalable/apps/coqo.svg"

# macOS: an iconset (1x and 2x of 16, 32, 128, 256 and 512), then the .icns.
set_dir="$work/coqo.iconset"
mkdir -p "$set_dir"
for s in 16 32 128 256 512; do
  render "$icon/coqo-icon-macos.svg" "$s" "$set_dir/icon_${s}x${s}.png"
  render "$icon/coqo-icon-macos.svg" "$((s * 2))" "$set_dir/icon_${s}x${s}@2x.png"
done
if command -v iconutil >/dev/null 2>&1; then
  iconutil -c icns "$set_dir" -o "$icon/coqo.icns"
else
  python3 "$here/pack_icons.py" icns "$icon/coqo.icns" "$set_dir"
fi

# Windows (not a v1 platform, kept for later): an .ico from the round icon.
ico_pngs=""
for s in 16 24 32 48 64 128 256; do
  if [ -f "$icon/hicolor/${s}x${s}/apps/coqo.png" ]; then
    ico_pngs="$ico_pngs $icon/hicolor/${s}x${s}/apps/coqo.png"
  else
    render "$icon/coqo-icon-linux.svg" "$s" "$work/ico-$s.png"
    ico_pngs="$ico_pngs $work/ico-$s.png"
  fi
done
# shellcheck disable=SC2086 # the list is space-separated paths without spaces
python3 "$here/pack_icons.py" ico "$icon/coqo.ico" $ico_pngs

echo "wrote $icon/hicolor, $icon/coqo.icns and $icon/coqo.ico"
