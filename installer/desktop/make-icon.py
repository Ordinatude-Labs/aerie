#!/usr/bin/env python3
"""Draw the Aerie desktop icon as a 256x256 RGBA PNG.

The repository holds no icon, and a package needs one. Rather than commit a
binary blob with no provenance, this script draws the icon from geometry written
here: the palette and the panel colour of `crates/desktop/ui/app.slint`, and a
capital A built from two strokes and a crossbar. It uses the Python standard
library only, so it runs on any host that has Python 3.

Usage: python3 installer/desktop/make-icon.py <output.png>
"""

import struct
import sys
import zlib

SIZE = 256
SUPERSAMPLE = 4

TILE = (0x1B, 0x1F, 0x26)
GLYPH = (0xE8, 0xEA, 0xED)

# The tile is the whole canvas inset by 6 px, with a 44 px corner radius.
INSET = 6
RADIUS = 44

# The A: apex, two feet, and a crossbar. These are centre lines; STROKE is the
# thickness in pixels.
APEX = (128.0, 54.0)
LEFT_FOOT = (66.0, 202.0)
RIGHT_FOOT = (190.0, 202.0)
STROKE = 24.0
BAR_TOP = 146.0
BAR_BOTTOM = 170.0


def _distance_to_segment(px, py, ax, ay, bx, by):
    vx, vy = bx - ax, by - ay
    wx, wy = px - ax, py - ay
    dot = vx * vx + vy * vy
    t = 0.0 if dot == 0.0 else max(0.0, min(1.0, (wx * vx + wy * vy) / dot))
    dx, dy = wx - t * vx, wy - t * vy
    return (dx * dx + dy * dy) ** 0.5


def _inside_segment(px, py):
    half = STROKE / 2.0
    for start, end in ((APEX, LEFT_FOOT), (APEX, RIGHT_FOOT)):
        if _distance_to_segment(px, py, start[0], start[1], end[0], end[1]) <= half:
            return True
    if BAR_TOP <= py <= BAR_BOTTOM:
        # The crossbar runs between the two strokes at its own height.
        span = (BAR_TOP + BAR_BOTTOM) / 2.0
        t = (span - APEX[1]) / (LEFT_FOOT[1] - APEX[1])
        left = APEX[0] + (LEFT_FOOT[0] - APEX[0]) * t
        right = APEX[0] + (RIGHT_FOOT[0] - APEX[0]) * t
        return left <= px <= right
    return False


def _inside_tile(px, py):
    lo, hi = INSET, SIZE - INSET
    if not (lo <= px <= hi and lo <= py <= hi):
        return False
    cx, cy = SIZE / 2.0, SIZE / 2.0
    half = (hi - lo) / 2.0
    qx = abs(px - cx) - (half - RADIUS)
    qy = abs(py - cy) - (half - RADIUS)
    if qx <= 0.0 or qy <= 0.0:
        return True
    return (qx * qx + qy * qy) ** 0.5 <= RADIUS


def render():
    step = 1.0 / SUPERSAMPLE
    rows = []
    for y in range(SIZE):
        row = bytearray()
        for x in range(SIZE):
            tile_hits = 0
            glyph_hits = 0
            for sy in range(SUPERSAMPLE):
                for sx in range(SUPERSAMPLE):
                    px = x + (sx + 0.5) * step
                    py = y + (sy + 0.5) * step
                    if _inside_tile(px, py):
                        tile_hits += 1
                        if _inside_segment(px, py):
                            glyph_hits += 1
            total = float(SUPERSAMPLE * SUPERSAMPLE)
            alpha = tile_hits / total
            if alpha == 0.0:
                row += bytes((0, 0, 0, 0))
                continue
            mix = glyph_hits / float(tile_hits)
            colour = tuple(
                round(TILE[i] + (GLYPH[i] - TILE[i]) * mix) for i in range(3)
            )
            row += bytes(colour) + bytes((round(alpha * 255),))
        rows.append(bytes(row))
    return rows


def write_png(path, rows):
    raw = b"".join(b"\x00" + row for row in rows)

    def chunk(kind, data):
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
        )

    header = struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0)
    with open(path, "wb") as handle:
        handle.write(b"\x89PNG\r\n\x1a\n")
        handle.write(chunk(b"IHDR", header))
        handle.write(chunk(b"IDAT", zlib.compress(raw, 9)))
        handle.write(chunk(b"IEND", b""))


def main(argv):
    if len(argv) != 2:
        print("usage: make-icon.py <output.png>", file=sys.stderr)
        return 2
    write_png(argv[1], render())
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
