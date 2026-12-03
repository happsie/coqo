#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Give the bundled Symbols Nerd Font Mono a blank `m` and space.

GPUI's Linux text system (cosmic-text) only accepts a face as a primary font
when it maps `m`: it measures layout with that glyph. Symbols Nerd Font Mono
has icons only, so on Linux `font_family("Symbols Nerd Font Mono")` resolved
to nothing and every Nerd Font icon in the terminal showed as a missing glyph.
Two blank glyphs make it a valid primary font; the icons are untouched.

Usage: python3 -I scripts/fonts/add-primary-glyphs.py <font.ttf>
(needs fontTools; rewrites the file in place, and does nothing if it already
maps `m`).
"""

import sys

from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont


def main(path: str) -> None:
    font = TTFont(path)
    cmap = font.getBestCmap()
    if ord("m") in cmap:
        print(f"{path}: already maps 'm', nothing to do")
        return
    advance = font["head"].unitsPerEm
    order = list(font.getGlyphOrder())
    for name, ch in (("space", " "), ("m", "m")):
        if ord(ch) in cmap:
            continue
        if name in order:
            sys.exit(f"{path}: glyph name {name!r} is taken")
        order.append(name)
        font.setGlyphOrder(order)
        font["glyf"][name] = TTGlyphPen(None).glyph()
        font["hmtx"][name] = (advance, 0)
        for table in font["cmap"].tables:
            if table.isUnicode():
                table.cmap[ord(ch)] = name
    font.save(path)
    print(f"{path}: added blank 'm' and space")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
