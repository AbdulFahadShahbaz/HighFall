"""Regenerates the tray and app icons (valid 32-bit BMP-format .ico files).

Run from anywhere: python make_icons.py. Pure standard library, so the icons
are reproducible and need no image editor. A falling drop: a filled circle
with a tail; the busy variants add a ring segment.
"""

import math
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))


def pixels(size, fg, busy):
    """Rows top-down of (b, g, r, a)."""
    rows = []
    c = (size - 1) / 2.0
    r_body = size * 0.28
    cy = c + size * 0.08
    for y in range(size):
        row = []
        for x in range(size):
            a = 0
            # The drop: a circle with a pointed top.
            d = math.hypot(x - c, y - cy)
            if d <= r_body:
                a = 255
            elif y < cy and abs(x - c) <= (y - (cy - r_body * 1.9)) * 0.55 and y >= cy - r_body * 1.9:
                a = 255
            if busy:
                rr = math.hypot(x - c, y - c)
                ang = math.atan2(y - c, x - c)
                if size * 0.40 <= rr <= size * 0.48 and -math.pi / 2 <= ang <= math.pi / 3:
                    a = 255
            b, g, r = fg
            row.append((b, g, r, a))
        rows.append(row)
    return rows


def entry(size, fg, busy):
    rows = pixels(size, fg, busy)
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    xor = b"".join(bytes(p) for row in reversed(rows) for p in row)
    stride = ((size + 31) // 32) * 4
    andmask = bytearray()
    for row in reversed(rows):
        bits = bytearray(stride)
        for x, p in enumerate(row):
            if p[3] == 0:
                bits[x // 8] |= 0x80 >> (x % 8)
        andmask += bits
    return header + xor + bytes(andmask)


def ico(sizes, fg, busy):
    images = [entry(s, fg, busy) for s in sizes]
    out = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for s, img in zip(sizes, images):
        out += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(img), offset)
        offset += len(img)
    return out + b"".join(images)


def main():
    dark_glyph = (0x20, 0x20, 0x20)  # for a light taskbar
    light_glyph = (0xF5, 0xF5, 0xF5)  # for a dark taskbar
    brand = (0xE0, 0x7A, 0x2B)  # BGR: a blue
    files = {
        "tray-light.ico": ([16, 20, 24, 32], dark_glyph, False),
        "tray-dark.ico": ([16, 20, 24, 32], light_glyph, False),
        "tray-busy-light.ico": ([16, 20, 24, 32], dark_glyph, True),
        "tray-busy-dark.ico": ([16, 20, 24, 32], light_glyph, True),
        "app.ico": ([16, 24, 32, 48, 64, 128], brand, False),
    }
    for name, (sizes, fg, busy) in files.items():
        with open(os.path.join(HERE, name), "wb") as f:
            f.write(ico(sizes, fg, busy))


if __name__ == "__main__":
    main()
