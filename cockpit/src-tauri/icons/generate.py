"""Regenerate the bimmux app icon set: favicon.svg, PNGs and icon.ico.

    python generate.py        (needs Pillow)

One mark on a 32-unit grid: an isometric block, three legs under one plate ("m").
All slopes are 2:1 and all verticals sit on whole units, so multiples of 32 px are
pixel-exact. 16, 20, 24 and 40 px get their own geometry, snapped to whole pixels.
"""
import io
import struct
from pathlib import Path

from PIL import Image, ImageDraw

ICONS = Path(__file__).resolve().parent
SVG = ICONS.parents[1] / "public" / "favicon.svg"

TILE, EDGE = "#121212", "#262626"
PLATE, BODY, REVEAL = "#e5484d", "#f4f4f4", "#737373"

# half width, outer leg, half of centre leg, lintel, gap under plate, height, top y, reveal
MASTER = dict(u=32, hw=12, leg=4, half=2, lint=4, gap=2, h=12, y0=3, t=1.5)
HINTED = {
    16: dict(u=16, hw=6, leg=2, half=1, lint=2, gap=1, h=6, y0=2, t=0),
    20: dict(u=20, hw=7, leg=2, half=1, lint=3, gap=1, h=8, y0=2, t=0),
    24: dict(u=24, hw=9, leg=3, half=2, lint=3, gap=1, h=9, y0=2.5, t=0),
    40: dict(u=40, hw=15, leg=5, half=3, lint=5, gap=2, h=15, y0=4, t=0),
}


def glyph(u, hw, leg, half, lint, gap, h, y0, t):
    cx, hh = u / 2, hw / 2
    eave = y0 + gap + hh
    shapes = [(PLATE, [(cx, y0), (cx + hw, y0 + hh), (cx, y0 + hw), (cx - hw, y0 + hh)])]

    def side(s):
        pt = lambda a, dy: (cx + s * (hw - a), eave + a / 2 + dy)  # a: distance from outer edge
        b = hw - half
        return [pt(0, 0), pt(hw, 0), pt(hw, h), pt(b, h), pt(b, lint), pt(leg, lint), pt(leg, h), pt(0, h)]

    left, right = side(-1), side(1)
    if t:  # wall thickness seen through each opening
        for s in (-1, 1):
            x, y = cx + s * (hw - leg), eave + leg / 2
            shapes.append((REVEAL, [(x, y + lint), (x - s * t, y + lint + t / 2), (x - s * t, y + h - t / 2), (x, y + h)]))
    # one outline for both faces, so no seam shows on the fold
    shapes.append((BODY, left[:2] + right[:1] + right[:1:-1] + left[3:]))
    return shapes


def render(size, ss=16):
    g = dict(HINTED.get(size, MASTER))
    if size < 48:
        g["t"] = 0
    if size >= 256:
        ss = 8
    n, k = size * ss, size * ss / g["u"]
    img = Image.new("RGB", (n, n), EDGE)
    d = ImageDraw.Draw(img)
    b, r = max(1, size / 128) * ss, n * 6 / 32
    d.rounded_rectangle([b, b, n - b - 1, n - b - 1], r - b, fill=TILE)
    for colour, pts in glyph(**g):
        d.polygon([(x * k, y * k) for x, y in pts], fill=colour)
    mask = Image.new("L", (n, n))
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, n - 1, n - 1], r, fill=255)
    out = img.resize((size, size), Image.BOX)
    out.putalpha(mask.resize((size, size), Image.BOX))
    return out


def svg():
    num = lambda v: f"{v:g}"
    path = lambda pts: "M" + "L".join(f"{num(x)} {num(y)}" for x, y in pts) + "Z"
    cls = {REVEAL: ' class="reveal"'}
    rows = [f'  <path{cls.get(c, "")} fill="{c}" d="{path(p)}"/>' for c, p in glyph(**MASTER)]
    return "\n".join([
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">',
        "  <title>bimmux</title>",
        "  <style>@media (max-width: 47px) { .reveal { display: none } }</style>",
        f'  <rect width="32" height="32" rx="6" fill="{EDGE}"/>',
        f'  <rect x=".25" y=".25" width="31.5" height="31.5" rx="5.75" fill="{TILE}"/>',
        *rows, "</svg>", ""])


def ico_entry(img):
    if img.width == 256:
        buf = io.BytesIO()
        img.save(buf, "PNG", optimize=True)
        return buf.getvalue()
    n = img.width
    head = struct.pack("<IiiHHIIiiII", 40, n, n * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = img.transpose(Image.FLIP_TOP_BOTTOM).tobytes("raw", "BGRA")
    return head + pixels + bytes((n + 31) // 32 * 4 * n)  # empty AND mask, alpha is used


def ico(sizes):
    blobs = [(s, ico_entry(render(s))) for s in sizes]
    out, offset = struct.pack("<HHH", 0, 1, len(blobs)), 6 + 16 * len(blobs)
    for s, b in blobs:
        out += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(b), offset)
        offset += len(b)
    return out + b"".join(b for _, b in blobs)


if __name__ == "__main__":
    SVG.parent.mkdir(exist_ok=True)
    SVG.write_text(svg(), encoding="utf-8", newline="\n")
    for name, size in {"32x32": 32, "128x128": 128, "128x128@2x": 256, "icon": 512}.items():
        render(size).save(ICONS / f"{name}.png", optimize=True)
    # Tauri uses the first ICO entry as the window icon, so 32 px leads.
    (ICONS / "icon.ico").write_bytes(ico([32, 16, 20, 24, 40, 48, 64, 128, 256]))
