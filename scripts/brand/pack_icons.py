#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Pack PNG files into an .icns (macOS) or .ico (Windows) file.

Standard library only, so it runs anywhere. render.sh uses it for the .ico,
and for the .icns when macOS's iconutil isn't there.

usage:
  pack_icons.py icns <out.icns> <iconset-dir>   # iconutil's icon_<n>x<n>[@2x].png names
  pack_icons.py ico <out.ico> <png>...          # square PNGs, 256 px at most
  pack_icons.py check-icns <file.icns>          # every size is there, 16 to 1024 px
"""

import struct
import sys
from pathlib import Path

# iconutil's iconset names and the ICNS chunk types they become (PNG payloads).
ICNS_TYPES = [
    ("icon_16x16.png", b"icp4"),
    ("icon_16x16@2x.png", b"ic11"),
    ("icon_32x32.png", b"icp5"),
    ("icon_32x32@2x.png", b"ic12"),
    ("icon_128x128.png", b"ic07"),
    ("icon_128x128@2x.png", b"ic13"),
    ("icon_256x256.png", b"ic08"),
    ("icon_256x256@2x.png", b"ic14"),
    ("icon_512x512.png", b"ic09"),
    ("icon_512x512@2x.png", b"ic10"),
]

PNG_MAGIC = b"\x89PNG\r\n\x1a\n"


def png_size(data: bytes) -> tuple[int, int]:
    if not data.startswith(PNG_MAGIC) or data[12:16] != b"IHDR":
        raise SystemExit("not a PNG")
    return struct.unpack(">II", data[16:24])


def icns(out: Path, iconset: Path) -> None:
    chunks = []
    for name, kind in ICNS_TYPES:
        data = (iconset / name).read_bytes()
        png_size(data)
        chunks.append(kind + struct.pack(">I", 8 + len(data)) + data)
    body = b"".join(chunks)
    out.write_bytes(b"icns" + struct.pack(">I", 8 + len(body)) + body)


# The pixel size each ICNS chunk type must hold.
ICNS_PIXELS = {
    b"icp4": 16, b"ic11": 32, b"icp5": 32, b"ic12": 64, b"ic07": 128,
    b"ic13": 256, b"ic08": 256, b"ic14": 512, b"ic09": 512, b"ic10": 1024,
}


def check_icns(path: Path) -> None:
    data = path.read_bytes()
    if data[:4] != b"icns" or struct.unpack(">I", data[4:8])[0] != len(data):
        raise SystemExit(f"{path}: not an icns file")
    found = {}
    i = 8
    while i < len(data):
        kind, size = data[i:i + 4], struct.unpack(">I", data[i + 4:i + 8])[0]
        if size < 8 or i + size > len(data):
            raise SystemExit(f"{path}: bad chunk {kind!r}")
        if kind in ICNS_PIXELS:
            found[kind] = png_size(data[i + 8:i + size])
        i += size
    for kind, px in ICNS_PIXELS.items():
        if found.get(kind) != (px, px):
            raise SystemExit(f"{path}: {kind.decode()} should be {px}x{px}, is {found.get(kind)}")
    print(f"{path}: ok, {len(found)} images from 16 to 1024 px")


def ico(out: Path, pngs: list[Path]) -> None:
    images = [p.read_bytes() for p in pngs]
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = len(header) + 16 * len(images)
    entries = b""
    for data in images:
        w, h = png_size(data)
        if w != h or w > 256:
            raise SystemExit(f"ico images must be square and at most 256 px, got {w}x{h}")
        # 0 means 256 in an ICO directory entry.
        entries += struct.pack("<BBBBHHII", w % 256, h % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    out.write_bytes(header + entries + b"".join(images))


def main(argv: list[str]) -> None:
    if len(argv) >= 4 and argv[1] == "icns":
        icns(Path(argv[2]), Path(argv[3]))
    elif len(argv) == 3 and argv[1] == "check-icns":
        check_icns(Path(argv[2]))
    elif len(argv) >= 4 and argv[1] == "ico":
        ico(Path(argv[2]), [Path(p) for p in argv[3:]])
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv)
